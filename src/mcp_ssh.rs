use crate::ssh::{
    connect_ssh, list_remote_dir, remove_dir_recursive, ConnectionParams, RemoteEntry,
    SshClientHandler,
};
use anyhow::{bail, Result};
use russh::client::Handle;
use russh::ChannelMsg;
use russh_sftp::client::SftpSession;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;
use uuid::Uuid;

const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_EXEC_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_SFTP_READ_BYTES: usize = 2 * 1024 * 1024;

struct PooledHandle {
    handle: Arc<Handle<SshClientHandler>>,
    endpoint_key: String,
    last_used: Instant,
}

#[derive(Default)]
pub struct McpSshPool {
    conns: Mutex<HashMap<Uuid, PooledHandle>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SftpStatInfo {
    pub path: String,
    pub is_dir: bool,
    pub is_file: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub permissions: Option<u32>,
    pub mtime: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SftpReadOutput {
    pub path: String,
    pub content: String,
    pub total_bytes: u64,
    pub returned_bytes: usize,
    pub total_lines: Option<usize>,
    pub truncated: bool,
    pub lossy_utf8: bool,
}

impl McpSshPool {
    pub fn new() -> Self {
        Self::default()
    }

    fn endpoint_key(params: &ConnectionParams) -> String {
        format!("{}@{}:{}", params.username, params.host, params.port)
    }

    async fn get_or_connect(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
    ) -> Result<Arc<Handle<SshClientHandler>>> {
        let key = Self::endpoint_key(params);
        {
            let mut map = self.conns.lock().await;
            if let Some(entry) = map.get_mut(&profile_id) {
                if entry.endpoint_key == key && entry.last_used.elapsed() < POOL_IDLE_TIMEOUT {
                    entry.last_used = Instant::now();
                    return Ok(Arc::clone(&entry.handle));
                }
                map.remove(&profile_id);
            }
        }
        let handle = Arc::new(connect_ssh(params).await?);
        let mut map = self.conns.lock().await;
        map.insert(
            profile_id,
            PooledHandle {
                handle: Arc::clone(&handle),
                endpoint_key: key,
                last_used: Instant::now(),
            },
        );
        Ok(handle)
    }

    async fn evict(&self, profile_id: Uuid) {
        let removed = self.conns.lock().await.remove(&profile_id);
        if let Some(entry) = removed {
            let _ = entry
                .handle
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        }
    }

    pub async fn evict_all(&self) {
        let drained: Vec<PooledHandle> = {
            let mut map = self.conns.lock().await;
            map.drain().map(|(_, v)| v).collect()
        };
        for entry in drained {
            let _ = entry
                .handle
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        }
    }

    async fn open_sftp(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
    ) -> Result<SftpSession> {
        for attempt in 0..2 {
            let ssh = self.get_or_connect(profile_id, params).await?;
            match async {
                let ch = ssh.channel_open_session().await?;
                ch.request_subsystem(true, "sftp").await?;
                let sftp = SftpSession::new(ch.into_stream()).await?;
                Ok::<SftpSession, anyhow::Error>(sftp)
            }
            .await
            {
                Ok(sftp) => return Ok(sftp),
                Err(e) if attempt == 0 => {
                    self.evict(profile_id).await;
                    let _ = e;
                }
                Err(e) => return Err(e),
            }
        }
        bail!("Failed to open SFTP session")
    }

    pub async fn exec_command(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        command: &str,
        timeout_secs: u32,
    ) -> Result<McpExecOutput> {
        let start = Instant::now();
        let timeout = Duration::from_secs(timeout_secs.clamp(5, 300) as u64);

        let mut last_err = None;
        for attempt in 0..2 {
            let ssh = self.get_or_connect(profile_id, params).await?;
            let open_res = ssh.channel_open_session().await;
            let mut ch = match open_res {
                Ok(c) => c,
                Err(e) if attempt == 0 => {
                    last_err = Some(e.into());
                    self.evict(profile_id).await;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };

            if let Err(e) = ch.exec(true, command).await {
                if attempt == 0 {
                    last_err = Some(e.into());
                    self.evict(profile_id).await;
                    continue;
                }
                return Err(e.into());
            }

            let mut stdout_buf = Vec::<u8>::new();
            let mut stderr_buf = Vec::<u8>::new();
            let mut exit_code: i32 = -1;
            let mut truncated = false;

            let wait_res = tokio::time::timeout(timeout, async {
                while let Some(msg) = ch.wait().await {
                    match msg {
                        ChannelMsg::Data { data } => {
                            let rem = MAX_EXEC_OUTPUT_BYTES
                                .saturating_sub(stdout_buf.len() + stderr_buf.len());
                            if rem > 0 {
                                let take = rem.min(data.len());
                                stdout_buf.extend_from_slice(&data[..take]);
                                if take < data.len() {
                                    truncated = true;
                                }
                            } else {
                                truncated = true;
                            }
                        }
                        ChannelMsg::ExtendedData { data, .. } => {
                            let rem = MAX_EXEC_OUTPUT_BYTES
                                .saturating_sub(stdout_buf.len() + stderr_buf.len());
                            if rem > 0 {
                                let take = rem.min(data.len());
                                stderr_buf.extend_from_slice(&data[..take]);
                                if take < data.len() {
                                    truncated = true;
                                }
                            } else {
                                truncated = true;
                            }
                        }
                        ChannelMsg::ExitStatus { exit_status } => {
                            exit_code = exit_status as i32;
                        }
                        ChannelMsg::Close => break,
                        _ => {}
                    }
                }
            })
            .await;

            if wait_res.is_err() {
                let _ = ch.close().await;
                bail!("Command timed out after {}s", timeout.as_secs());
            }

            return Ok(McpExecOutput {
                stdout: String::from_utf8_lossy(&stdout_buf).into_owned(),
                stderr: String::from_utf8_lossy(&stderr_buf).into_owned(),
                exit_code,
                duration_ms: start.elapsed().as_millis() as u64,
                truncated,
            });
        }

        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("SSH execution failed")))
    }

    pub async fn sftp_list(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
    ) -> Result<(String, Vec<RemoteEntry>)> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let target = if path.trim().is_empty() { "." } else { path };
        let res = list_remote_dir(&sftp, target).await;
        let _ = sftp.close().await;
        res
    }

    pub async fn sftp_stat(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
    ) -> Result<SftpStatInfo> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let meta = sftp.metadata(path).await;
        let _ = sftp.close().await;
        let m = meta?;
        Ok(SftpStatInfo {
            path: path.to_owned(),
            is_dir: m.is_dir(),
            is_file: !m.is_dir() && !m.is_symlink(),
            is_symlink: m.is_symlink(),
            size: m.len(),
            permissions: m.permissions,
            mtime: m.mtime,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn sftp_read(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
        offset_lines: Option<usize>,
        limit_lines: Option<usize>,
        max_bytes: Option<usize>,
    ) -> Result<SftpReadOutput> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let cap = max_bytes
            .unwrap_or(512 * 1024)
            .clamp(1024, MAX_SFTP_READ_BYTES);
        let res = async {
            let total_bytes = sftp.metadata(path).await.map(|m| m.len()).unwrap_or(0);
            let mut file = sftp.open(path).await?;
            let mut bytes = Vec::with_capacity((total_bytes as usize).min(cap));
            let mut chunk = vec![0u8; 32 * 1024];
            let mut byte_truncated = false;
            loop {
                let rem = cap.saturating_sub(bytes.len());
                if rem == 0 {
                    byte_truncated = total_bytes as usize > cap;
                    break;
                }
                let to_read = chunk.len().min(rem);
                let n = file.read(&mut chunk[..to_read]).await?;
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..n]);
            }
            let _ = file.shutdown().await;
            let (full_text, lossy_utf8) = match String::from_utf8(bytes) {
                Ok(s) => (s, false),
                Err(err) => {
                    let raw = err.into_bytes();
                    (String::from_utf8_lossy(&raw).into_owned(), true)
                }
            };

            if offset_lines.is_some() || limit_lines.is_some() {
                let all_lines: Vec<&str> = full_text.lines().collect();
                let total_lines = all_lines.len();
                let start = offset_lines.unwrap_or(1).saturating_sub(1).min(total_lines);
                let count = limit_lines.unwrap_or(total_lines.saturating_sub(start));
                let end = (start + count).min(total_lines);
                let sliced = all_lines[start..end].join("\n");
                let returned_bytes = sliced.len();
                Ok(SftpReadOutput {
                    path: path.to_owned(),
                    content: sliced,
                    total_bytes,
                    returned_bytes,
                    total_lines: Some(total_lines),
                    truncated: byte_truncated || end < total_lines,
                    lossy_utf8,
                })
            } else {
                let returned_bytes = full_text.len();
                Ok(SftpReadOutput {
                    path: path.to_owned(),
                    content: full_text,
                    total_bytes,
                    returned_bytes,
                    total_lines: None,
                    truncated: byte_truncated,
                    lossy_utf8,
                })
            }
        }
        .await;
        let _ = sftp.close().await;
        res
    }

    pub async fn sftp_write(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
        content: &str,
        create_dirs: bool,
    ) -> Result<usize> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let res = async {
            if create_dirs
                && let Some((parent, _)) = path.rsplit_once('/')
                && !parent.is_empty()
            {
                let mut cur = String::new();
                for seg in parent.split('/').filter(|s| !s.is_empty()) {
                    cur.push('/');
                    cur.push_str(seg);
                    let _ = sftp.create_dir(&cur).await;
                }
            }
            let bytes = content.as_bytes();
            let mut file = sftp.create(path).await?;
            file.write_all(bytes).await?;
            file.flush().await?;
            file.shutdown().await?;
            Ok::<usize, anyhow::Error>(bytes.len())
        }
        .await;
        let _ = sftp.close().await;
        res
    }

    pub async fn sftp_mkdir(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
    ) -> Result<()> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let mut cur = String::new();
        let mut last_err = None;
        for seg in path.split('/').filter(|s| !s.is_empty()) {
            cur.push('/');
            cur.push_str(seg);
            if let Err(e) = sftp.create_dir(&cur).await {
                last_err = Some(e);
            } else {
                last_err = None;
            }
        }
        let exists = sftp.metadata(path).await.map(|m| m.is_dir()).unwrap_or(false);
        let _ = sftp.close().await;
        if exists {
            Ok(())
        } else if let Some(e) = last_err {
            Err(e.into())
        } else {
            bail!("Failed to create directory: {path}")
        }
    }

    pub async fn sftp_delete(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
        recursive: bool,
    ) -> Result<()> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let res = async {
            let meta = sftp.metadata(path).await?;
            if meta.is_dir() {
                if recursive {
                    remove_dir_recursive(&sftp, path, 0).await?;
                } else {
                    sftp.remove_dir(path).await?;
                }
            } else {
                sftp.remove_file(path).await?;
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        let _ = sftp.close().await;
        res
    }
}
