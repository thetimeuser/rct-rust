use crate::mcp_config::{normalize_posix_path, McpPermissions};
use crate::ssh::{
    connect_ssh_with_policy, join_remote_path, list_remote_dir, remove_dir_recursive,
    shell_quote_single, ConnectionParams, HostKeyPolicy, RemoteEntry, SshClientHandler,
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
        let handle = Arc::new(
            connect_ssh_with_policy(params, HostKeyPolicy::StrictKnownOnly).await?,
        );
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

            let secs = timeout_secs.clamp(5, 300);
            let q = shell_quote_single(command);
            let inner = format!(
                "SHELL_BIN=sh; command -v bash >/dev/null 2>&1 && SHELL_BIN=bash; if command -v timeout >/dev/null 2>&1; then exec timeout -k 2 {secs} \"$SHELL_BIN\" -c {q}; else exec \"$SHELL_BIN\" -c {q}; fi"
            );
            let wrapped_cmd = format!("sh -c {}", shell_quote_single(&inner));
            if let Err(e) = ch.exec(true, wrapped_cmd).await {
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
                bail!(
                    "Command timed out after {}s (SSH channel closed; if remote 'timeout' is missing, the process may still be running)",
                    timeout.as_secs()
                );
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

    async fn canonicalize_allowed_prefixes(
        sftp: &SftpSession,
        perms: &McpPermissions,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for raw in &perms.allowed_paths {
            let norm = normalize_posix_path(raw);
            if norm.is_empty() {
                continue;
            }
            match sftp.canonicalize(&norm).await {
                Ok(c) if !c.is_empty() => out.push(normalize_posix_path(&c)),
                _ => out.push(norm),
            }
        }
        out
    }

    fn path_under_prefixes(target: &str, prefixes: &[String]) -> bool {
        if prefixes.is_empty() {
            return true;
        }
        let norm_target = normalize_posix_path(target);
        prefixes.iter().any(|prefix| {
            if prefix == "/" {
                norm_target.starts_with('/')
            } else if norm_target == *prefix {
                true
            } else {
                norm_target.starts_with(&format!("{prefix}/"))
            }
        })
    }

    async fn resolve_path_no_follow(
        sftp: &SftpSession,
        raw_path: &str,
        perms: &McpPermissions,
    ) -> Result<String> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains('\\') {
            bail!("Invalid path: {raw_path}");
        }
        if !perms.allowed_paths.is_empty() && !trimmed.starts_with('/') {
            bail!("Permission denied: relative path not permitted when allowed_paths is set: {raw_path}");
        }
        let prefixes = Self::canonicalize_allowed_prefixes(sftp, perms).await;
        let clean = trimmed.trim_end_matches('/');
        if clean.is_empty() {
            if !Self::path_under_prefixes("/", &prefixes) {
                bail!("Permission denied: path outside allowed_paths: /");
            }
            return Ok("/".to_owned());
        }
        let (parent, leaf) = if clean.starts_with('/') {
            match clean.rsplit_once('/') {
                Some(("", l)) => ("/", l),
                Some((p, l)) => (p, l),
                None => ("/", clean),
            }
        } else {
            match clean.rsplit_once('/') {
                Some((p, l)) => (p, l),
                None => (".", clean),
            }
        };
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            bail!("Invalid leaf segment in path: {raw_path}");
        }
        let canon_parent = sftp.canonicalize(parent).await?;
        let resolved = join_remote_path(&canon_parent, leaf);
        if !Self::path_under_prefixes(&resolved, &prefixes) {
            bail!("Permission denied: path outside allowed_paths: {resolved}");
        }
        Ok(resolved)
    }

    async fn resolve_and_check_path(
        sftp: &SftpSession,
        raw_path: &str,
        perms: &McpPermissions,
        allow_missing_leaf: bool,
    ) -> Result<String> {
        let trimmed = raw_path.trim();
        let target = if trimmed.is_empty() { "." } else { trimmed };
        if target.contains('\0') || target.contains('\\') {
            bail!("Invalid path characters: {raw_path}");
        }
        if target != "." && !perms.allowed_paths.is_empty() && !target.starts_with('/') {
            bail!("Permission denied: relative path not permitted when allowed_paths is set: {raw_path}");
        }

        let canonical = match sftp.canonicalize(target).await {
            Ok(c) => c,
            Err(e) if allow_missing_leaf && target.starts_with('/') => {
                let mut missing = Vec::new();
                let mut cur = target.trim_end_matches('/').to_owned();
                let mut found: Option<String> = None;
                for _ in 0..32 {
                    if cur.is_empty() || cur == "/" {
                        if let Ok(root) = sftp.canonicalize("/").await {
                            found = Some(root);
                        }
                        break;
                    }
                    let Some((parent, leaf)) = cur.rsplit_once('/') else {
                        break;
                    };
                    if leaf == ".." || leaf == "." || leaf.is_empty() {
                        bail!("Invalid path segment in: {raw_path}");
                    }
                    missing.push(leaf.to_owned());
                    let next = if parent.is_empty() { "/" } else { parent };
                    if let Ok(canon_parent) = sftp.canonicalize(next).await {
                        found = Some(canon_parent);
                        break;
                    }
                    cur = next.to_owned();
                }
                let Some(mut resolved) = found else {
                    return Err(e.into());
                };
                for seg in missing.into_iter().rev() {
                    resolved = join_remote_path(&resolved, &seg);
                }
                resolved
            }
            Err(e) => return Err(e.into()),
        };

        let prefixes = Self::canonicalize_allowed_prefixes(sftp, perms).await;
        if !Self::path_under_prefixes(&canonical, &prefixes) {
            bail!("Permission denied: canonical path outside allowed_paths: {canonical}");
        }
        Ok(canonical)
    }

    pub async fn sftp_list(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
        perms: &McpPermissions,
    ) -> Result<(String, Vec<RemoteEntry>)> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let res = async {
            let resolved = Self::resolve_and_check_path(&sftp, path, perms, false).await?;
            list_remote_dir(&sftp, &resolved).await
        }
        .await;
        let _ = sftp.close().await;
        res
    }

    pub async fn sftp_stat(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
        perms: &McpPermissions,
    ) -> Result<SftpStatInfo> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let res = async {
            let resolved = Self::resolve_path_no_follow(&sftp, path, perms).await?;
            let m = sftp.symlink_metadata(&resolved).await?;
            Ok::<SftpStatInfo, anyhow::Error>(SftpStatInfo {
                path: resolved,
                is_dir: m.is_dir(),
                is_file: !m.is_dir() && !m.is_symlink(),
                is_symlink: m.is_symlink(),
                size: m.len(),
                permissions: m.permissions,
                mtime: m.mtime,
            })
        }
        .await;
        let _ = sftp.close().await;
        res
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn sftp_read(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
        perms: &McpPermissions,
        offset_lines: Option<usize>,
        limit_lines: Option<usize>,
        max_bytes: Option<usize>,
    ) -> Result<SftpReadOutput> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let cap = max_bytes
            .unwrap_or(512 * 1024)
            .clamp(1024, MAX_SFTP_READ_BYTES);
        let res = async {
            let resolved = Self::resolve_and_check_path(&sftp, path, perms, false).await?;
            let total_bytes = sftp.metadata(&resolved).await.map(|m| m.len()).unwrap_or(0);
            let mut file = sftp.open(&resolved).await?;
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
                let end = start.saturating_add(count).min(total_lines);
                let sliced = all_lines[start..end].join("\n");
                let returned_bytes = sliced.len();
                Ok(SftpReadOutput {
                    path: resolved,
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
                    path: resolved,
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
        perms: &McpPermissions,
        content: &str,
        create_dirs: bool,
    ) -> Result<usize> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let res = async {
            let resolved = Self::resolve_and_check_path(&sftp, path, perms, true).await?;
            if create_dirs
                && let Some((parent, _)) = resolved.rsplit_once('/')
                && !parent.is_empty()
            {
                let prefixes = Self::canonicalize_allowed_prefixes(&sftp, perms).await;
                let mut cur = String::new();
                for seg in parent.split('/').filter(|s| !s.is_empty()) {
                    cur.push('/');
                    cur.push_str(seg);
                    if Self::path_under_prefixes(&cur, &prefixes) {
                        let _ = sftp.create_dir(&cur).await;
                    }
                }
            }
            let bytes = content.as_bytes();
            let mut file = sftp.create(&resolved).await?;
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
        perms: &McpPermissions,
    ) -> Result<()> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let res = async {
            let resolved = Self::resolve_and_check_path(&sftp, path, perms, true).await?;
            let prefixes = Self::canonicalize_allowed_prefixes(&sftp, perms).await;
            let mut cur = String::new();
            let mut last_err = None;
            for seg in resolved.split('/').filter(|s| !s.is_empty()) {
                cur.push('/');
                cur.push_str(seg);
                if !Self::path_under_prefixes(&cur, &prefixes) {
                    continue;
                }
                if let Err(e) = sftp.create_dir(&cur).await {
                    last_err = Some(e);
                } else {
                    last_err = None;
                }
            }
            let exists = sftp
                .metadata(&resolved)
                .await
                .map(|m| m.is_dir())
                .unwrap_or(false);
            if exists {
                Ok(())
            } else if let Some(e) = last_err {
                Err(e.into())
            } else {
                bail!("Failed to create directory: {resolved}")
            }
        }
        .await;
        let _ = sftp.close().await;
        res
    }

    pub async fn sftp_delete(
        &self,
        profile_id: Uuid,
        params: &ConnectionParams,
        path: &str,
        perms: &McpPermissions,
        recursive: bool,
    ) -> Result<()> {
        let sftp = self.open_sftp(profile_id, params).await?;
        let res = async {
            let resolved = Self::resolve_path_no_follow(&sftp, path, perms).await?;
            if resolved == "/" {
                bail!("Refusing to delete filesystem root '/'");
            }
            let meta = sftp.symlink_metadata(&resolved).await?;
            if meta.is_symlink() {
                sftp.remove_file(&resolved).await?;
            } else if meta.is_dir() {
                if recursive {
                    remove_dir_recursive(&sftp, &resolved, 0).await?;
                } else {
                    sftp.remove_dir(&resolved).await?;
                }
            } else {
                sftp.remove_file(&resolved).await?;
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        let _ = sftp.close().await;
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_config::McpPreset;
    use russh::keys::ssh_key::PrivateKey;
    use russh::server::{Auth, ChannelOpenHandle, Msg, Server as _, Session};
    use russh::{Channel, ChannelId};
    use russh_sftp::protocol::{
        Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, Status, StatusCode,
    };
    use tokio::net::TcpListener;

    #[derive(Clone, Debug)]
    enum FakeNode {
        Dir,
        File(Vec<u8>),
        Symlink(String),
    }

    type NodeMap = Arc<std::sync::Mutex<HashMap<String, FakeNode>>>;

    #[derive(Clone)]
    struct SymlinkServer(NodeMap);
    impl russh::server::Server for SymlinkServer {
        type Handler = SymlinkHandler;
        fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self::Handler {
            SymlinkHandler {
                nodes: Arc::clone(&self.0),
                channels: Arc::new(std::sync::Mutex::new(HashMap::new())),
            }
        }
    }
    struct SymlinkHandler {
        nodes: NodeMap,
        channels: Arc<std::sync::Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    }
    impl russh::server::Handler for SymlinkHandler {
        type Error = anyhow::Error;
        async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
            Ok(Auth::Accept)
        }
        async fn channel_open_session(
            &mut self,
            channel: Channel<Msg>,
            reply: ChannelOpenHandle,
            _: &mut Session,
        ) -> Result<(), Self::Error> {
            self.channels.lock().unwrap().insert(channel.id(), channel);
            reply.accept().await;
            Ok(())
        }
        async fn subsystem_request(
            &mut self,
            channel_id: ChannelId,
            name: &str,
            session: &mut Session,
        ) -> Result<(), Self::Error> {
            if name == "sftp" {
                let ch = self.channels.lock().unwrap().remove(&channel_id).unwrap();
                let sftp = SymlinkSftp {
                    nodes: Arc::clone(&self.nodes),
                    handles: HashMap::new(),
                    dir_done: false,
                    next: 1,
                };
                session.channel_success(channel_id)?;
                russh_sftp::server::run(ch.into_stream(), sftp).await;
            } else {
                session.channel_failure(channel_id)?;
            }
            Ok(())
        }
    }
    struct SymlinkSftp {
        nodes: NodeMap,
        handles: HashMap<Vec<u8>, String>,
        dir_done: bool,
        next: u32,
    }
    impl SymlinkSftp {
        fn resolve_canon(nodes: &HashMap<String, FakeNode>, path: &str) -> Result<String, StatusCode> {
            let mut cur = normalize_posix_path(path);
            for _ in 0..8 {
                if let Some(FakeNode::Symlink(target)) = nodes.get(&cur) {
                    cur = normalize_posix_path(target);
                    continue;
                }
                // Resolve symlinked parent prefixes (e.g. /var/www/app -> /srv/www/app)
                let mut replaced = false;
                for (k, v) in nodes {
                    if let FakeNode::Symlink(target) = v
                        && let Some(rest) = cur.strip_prefix(&format!("{k}/"))
                    {
                        cur = normalize_posix_path(&format!("{target}/{rest}"));
                        replaced = true;
                        break;
                    }
                }
                if !replaced {
                    break;
                }
            }
            if nodes.contains_key(&cur) {
                Ok(cur)
            } else {
                Err(StatusCode::NoSuchFile)
            }
        }
        fn attrs_for(node: &FakeNode) -> FileAttributes {
            let mut attrs = FileAttributes::empty();
            match node {
                FakeNode::Dir => {
                    attrs.set_dir(true);
                    attrs.permissions = Some(0o040755);
                }
                FakeNode::File(b) => {
                    attrs.set_regular(true);
                    attrs.size = Some(b.len() as u64);
                    attrs.permissions = Some(0o100644);
                }
                FakeNode::Symlink(_) => {
                    attrs.set_symlink(true);
                    attrs.permissions = Some(0o120777);
                }
            }
            attrs
        }
    }
    impl russh_sftp::server::Handler for SymlinkSftp {
        type Error = StatusCode;
        fn unimplemented(&self) -> Self::Error {
            StatusCode::OpUnsupported
        }
        async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
            let nodes = self.nodes.lock().unwrap();
            let resolved = Self::resolve_canon(&nodes, &path)?;
            Ok(Name {
                id,
                files: vec![File::dummy(resolved)],
            })
        }
        async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
            let nodes = self.nodes.lock().unwrap();
            let node = nodes.get(&path).ok_or(StatusCode::NoSuchFile)?;
            Ok(Attrs {
                id,
                attrs: Self::attrs_for(node),
            })
        }
        async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
            let nodes = self.nodes.lock().unwrap();
            let resolved = Self::resolve_canon(&nodes, &path)?;
            let node = nodes.get(&resolved).ok_or(StatusCode::NoSuchFile)?;
            Ok(Attrs {
                id,
                attrs: Self::attrs_for(node),
            })
        }
        async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
            self.dir_done = false;
            Ok(Handle {
                id,
                handle: path.into(),
            })
        }
        async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
            if self.dir_done {
                return Err(StatusCode::Eof);
            }
            self.dir_done = true;
            let nodes = self.nodes.lock().unwrap();
            let h_str = String::from_utf8_lossy(handle.as_bytes());
            let prefix = format!("{}/", h_str.trim_end_matches('/'));
            let files = nodes
                .iter()
                .filter_map(|(k, v)| {
                    let rest = k.strip_prefix(&prefix)?;
                    if rest.contains('/') || rest.is_empty() {
                        return None;
                    }
                    Some(File::new(rest.to_owned(), Self::attrs_for(v)))
                })
                .collect();
            Ok(Name { id, files })
        }
        async fn open(
            &mut self,
            id: u32,
            filename: String,
            _pflags: OpenFlags,
            _attrs: FileAttributes,
        ) -> Result<Handle, Self::Error> {
            let h = format!("h{}", self.next);
            self.next += 1;
            self.handles.insert(h.as_bytes().to_vec(), filename);
            Ok(Handle {
                id,
                handle: h.into(),
            })
        }
        async fn read(
            &mut self,
            id: u32,
            handle: SftpHandle,
            offset: u64,
            len: u32,
        ) -> Result<Data, Self::Error> {
            let path = self.handles.get(handle.as_bytes()).ok_or(StatusCode::NoSuchFile)?;
            let nodes = self.nodes.lock().unwrap();
            let Some(FakeNode::File(bytes)) = nodes.get(path) else {
                return Err(StatusCode::NoSuchFile);
            };
            let s = offset as usize;
            if s >= bytes.len() {
                return Err(StatusCode::Eof);
            }
            let e = (s + len as usize).min(bytes.len());
            Ok(Data {
                id,
                data: bytes[s..e].to_vec(),
            })
        }
        async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
            self.handles.remove(handle.as_bytes());
            Ok(Status {
                id,
                status_code: StatusCode::Ok,
                error_message: "Ok".into(),
                language_tag: "en".into(),
            })
        }
        async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
            self.nodes.lock().unwrap().remove(&filename);
            Ok(Status {
                id,
                status_code: StatusCode::Ok,
                error_message: "Ok".into(),
                language_tag: "en".into(),
            })
        }
    }

    fn spawn_symlink_server(nodes: NodeMap) -> (tokio::runtime::Runtime, u16, std::path::PathBuf) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let host_key = PrivateKey::from(
            russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[7u8; 32]),
        );
        let host_pub = host_key.public_key().clone();
        let port = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let mut cfg = russh::server::Config::default();
            cfg.auth_rejection_time_initial = Some(Duration::from_millis(0));
            cfg.keys = vec![host_key];
            let mut server = SymlinkServer(nodes);
            tokio::spawn(async move {
                let _ = server.run_on_socket(Arc::new(cfg), &listener).await;
            });
            port
        });
        let kh_dir = std::env::temp_dir().join(format!("rct_kh_sym_{}", Uuid::new_v4().simple()));
        let mut store = crate::known_hosts::KnownHostsStore::load(&kh_dir);
        let alg = host_pub.algorithm().as_str().to_owned();
        let blob = host_pub.to_bytes().unwrap();
        let fp = crate::known_hosts::fingerprint_sha256(&blob);
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD_NO_PAD, &blob);
        store
            .trust_and_save(&format!("127.0.0.1:{port}"), &alg, &fp, &b64)
            .unwrap();
        (rt, port, kh_dir)
    }

    #[test]
    fn sftp_delete_symlink_leaves_target_intact() {
        let nodes: NodeMap = Arc::new(std::sync::Mutex::new(HashMap::from([
            ("/srv".to_owned(), FakeNode::Dir),
            ("/srv/real_data".to_owned(), FakeNode::Dir),
            (
                "/srv/real_data/keep.txt".to_owned(),
                FakeNode::File(b"important".to_vec()),
            ),
            ("/srv/link_dir".to_owned(), FakeNode::Symlink("/srv/real_data".to_owned())),
        ])));
        let (rt, port, kh_dir) = spawn_symlink_server(Arc::clone(&nodes));
        let pool = McpSshPool::new();
        let params = ConnectionParams {
            host: "127.0.0.1".into(),
            port,
            username: "root".into(),
            password: "pw".into(),
            known_hosts_dir: Some(kh_dir.clone()),
        };
        let perms = McpPermissions {
            allow_sftp_delete: true,
            allowed_paths: vec!["/srv".to_owned()],
            ..McpPermissions::from_preset(McpPreset::FullAccess)
        };

        rt.block_on(pool.sftp_delete(Uuid::new_v4(), &params, "/srv/link_dir", &perms, true))
            .unwrap();

        let map = nodes.lock().unwrap();
        assert!(!map.contains_key("/srv/link_dir"), "symlink itself must be removed");
        assert!(map.contains_key("/srv/real_data"), "target dir must remain intact");
        assert!(map.contains_key("/srv/real_data/keep.txt"), "target file must remain intact");
        let _ = std::fs::remove_dir_all(&kh_dir);
    }

    #[test]
    fn sftp_allowed_paths_canonicalizes_symlinked_prefix() {
        let nodes: NodeMap = Arc::new(std::sync::Mutex::new(HashMap::from([
            ("/srv".to_owned(), FakeNode::Dir),
            ("/srv/www".to_owned(), FakeNode::Dir),
            (
                "/srv/www/index.html".to_owned(),
                FakeNode::File(b"<h1>ok</h1>".to_vec()),
            ),
            ("/var".to_owned(), FakeNode::Dir),
            ("/var/www".to_owned(), FakeNode::Symlink("/srv/www".to_owned())),
        ])));
        let (rt, port, kh_dir) = spawn_symlink_server(Arc::clone(&nodes));
        let pool = McpSshPool::new();
        let params = ConnectionParams {
            host: "127.0.0.1".into(),
            port,
            username: "root".into(),
            password: "pw".into(),
            known_hosts_dir: Some(kh_dir.clone()),
        };
        let perms = McpPermissions {
            allowed_paths: vec!["/var/www".to_owned()],
            ..McpPermissions::from_preset(McpPreset::ReadOnly)
        };

        let (resolved_dir, entries) = rt
            .block_on(pool.sftp_list(Uuid::new_v4(), &params, "/var/www", &perms))
            .unwrap();
        assert_eq!(resolved_dir, "/srv/www");
        assert!(entries.iter().any(|e| e.name == "index.html"));

        let out = rt
            .block_on(pool.sftp_read(
                Uuid::new_v4(),
                &params,
                "/var/www/index.html",
                &perms,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out.content, "<h1>ok</h1>");
        let _ = std::fs::remove_dir_all(&kh_dir);
    }
}
