use crate::archive::{ArchiveFormat, TarGzWriter, ZipFileWriter};
use anyhow::{Context, Result};
use eframe::egui;
use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys::PublicKeyOrCertificate;
use russh::ChannelMsg;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::FileType;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc as tokio_mpsc;

pub const DEFAULT_TERM_COLS: u16 = 100;
pub const DEFAULT_TERM_ROWS: u16 = 30;
pub const SCROLLBACK_CAPACITY: usize = 2000;
const CHUNK_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ConnectionParams {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone)]
pub struct RemoteEntry {
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub target_is_dir: bool,
    pub size: u64,
    pub permissions_str: String,
    pub mtime: Option<u32>,
}

impl RemoteEntry {
    pub fn navigates_as_dir(&self) -> bool {
        self.is_dir || (self.is_symlink && self.target_is_dir)
    }
}

#[derive(Debug)]
pub enum PtyCommand {
    Write(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Disconnect,
}

#[derive(Debug)]
pub enum SftpCommand {
    ListDir(String),
    GoHome,
    CreateDir(String),
    CreateEmptyFile {
        remote_path: String,
        open_in_editor: bool,
    },
    DeleteMany(Vec<(String, bool)>),
    Rename {
        old_path: String,
        new_path: String,
    },
    Upload {
        local_path: PathBuf,
        remote_path: String,
    },
    UploadMany {
        items: Vec<(PathBuf, bool)>,
        remote_parent_dir: String,
    },
    Download {
        remote_path: String,
        local_path: PathBuf,
    },
    DownloadDir {
        remote_dir: String,
        local_dir: PathBuf,
    },
    DownloadManyToDir {
        items: Vec<(String, bool)>,
        local_parent_dir: PathBuf,
    },
    DownloadAsArchive {
        remote_path: String,
        is_dir: bool,
        local_archive_path: PathBuf,
        format: ArchiveFormat,
    },
    DownloadManyAsArchive {
        items: Vec<(String, bool)>,
        local_archive_path: PathBuf,
        format: ArchiveFormat,
    },
    ArchiveOnServer {
        remote_path: String,
        is_dir: bool,
        archive_path: String,
        format: ArchiveFormat,
    },
    ArchiveManyOnServer {
        items: Vec<(String, bool)>,
        archive_path: String,
        format: ArchiveFormat,
    },
    ExtractOnServer {
        archive_path: String,
        target_dir: String,
    },
    ReadTextFile {
        remote_path: String,
    },
    WriteTextFile {
        remote_path: String,
        bytes: Vec<u8>,
    },
    DownloadTempPreview {
        remote_path: String,
        local_path: PathBuf,
    },
}

#[derive(Debug)]
pub enum SessionEvent {
    Connected { home_dir: String },
    ConnectError(String),
    LatencyUpdated(u32),
    DiskFreeUpdated(u64),
    SftpDirLoaded { path: String, entries: Vec<RemoteEntry> },
    SftpError(String),
    TransferProgress { label: String, done_bytes: u64, total_bytes: u64 },
    TransferFinished(String),
    EditorFileProgress {
        remote_path: String,
        done_bytes: u64,
        total_bytes: u64,
    },
    EditorFileLoaded {
        remote_path: String,
        content: String,
        is_crlf: bool,
        lossy_utf8: bool,
    },
    EditorFileSaved {
        remote_path: String,
    },
    EditorError(String),
    PreviewProgress {
        remote_path: String,
        done_bytes: u64,
        total_bytes: u64,
    },
    PreviewReady {
        remote_path: String,
        local_path: PathBuf,
    },
    PreviewError {
        remote_path: String,
        error: String,
    },
    Disconnected(String),
}

pub struct SessionHandle {
    pub pty_parser: Arc<Mutex<vt100::Parser>>,
    pub pty_tx: tokio_mpsc::UnboundedSender<PtyCommand>,
    pub sftp_tx: tokio_mpsc::UnboundedSender<SftpCommand>,
    pub event_rx: mpsc::Receiver<SessionEvent>,
}

impl SessionHandle {
    pub fn spawn(
        runtime: &tokio::runtime::Runtime,
        params: ConnectionParams,
        egui_ctx: egui::Context,
    ) -> Self {
        let cols = NonZeroU16::new(DEFAULT_TERM_COLS).unwrap();
        let rows = NonZeroU16::new(DEFAULT_TERM_ROWS).unwrap();
        let pty_parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, SCROLLBACK_CAPACITY)));
        let (pty_tx, pty_rx) = tokio_mpsc::unbounded_channel();
        let (sftp_tx, sftp_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel();

        let parser_clone = Arc::clone(&pty_parser);
        runtime.spawn(async move {
            run_session(params, parser_clone, pty_rx, sftp_rx, event_tx, egui_ctx).await;
        });

        Self {
            pty_parser,
            pty_tx,
            sftp_tx,
            event_rx,
        }
    }
}

pub(crate) struct SshClientHandler;

impl client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Accept host keys transparently for the initial release; TOFU known_hosts can be layered on later.
        Ok(true)
    }
}

pub(crate) async fn connect_ssh(
    params: &ConnectionParams,
) -> Result<client::Handle<SshClientHandler>> {
    let mut config = client::Config::default();
    config.inactivity_timeout = None;
    config.keepalive_interval = Some(Duration::from_secs(20));
    config.keepalive_max = 3;
    let config = Arc::new(config);

    let addr = (params.host.as_str(), params.port);
    let mut handle = match tokio::time::timeout(
        Duration::from_secs(12),
        client::connect(config, addr, SshClientHandler),
    )
    .await
    {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => {
            anyhow::bail!("Ошибка подключения к {}:{}: {e}", params.host, params.port);
        }
        Err(_) => {
            anyhow::bail!("Таймаут подключения к {}:{} (12 сек)", params.host, params.port);
        }
    };

    match authenticate(&mut handle, &params.username, &params.password).await {
        Ok(true) => Ok(handle),
        Ok(false) => {
            let _ = handle
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
            anyhow::bail!("Отказано в доступе: неверный логин или пароль");
        }
        Err(e) => {
            anyhow::bail!("Ошибка аутентификации: {e}");
        }
    }
}

pub(crate) async fn authenticate(
    handle: &mut client::Handle<SshClientHandler>,
    username: &str,
    password: &str,
) -> Result<bool> {
    let pw_res = handle.authenticate_password(username, password).await?;
    if pw_res.success() {
        return Ok(true);
    }

    // Many OpenSSH/PAM setups disable plain "password" auth and expect keyboard-interactive.
    let mut ki = handle
        .authenticate_keyboard_interactive_start(username, None)
        .await?;
    for _ in 0..4 {
        match ki {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let responses = prompts.iter().map(|_| password.to_owned()).collect();
                ki = handle
                    .authenticate_keyboard_interactive_respond(responses)
                    .await?;
            }
        }
    }
    Ok(false)
}

async fn run_session(
    params: ConnectionParams,
    pty_parser: Arc<Mutex<vt100::Parser>>,
    mut pty_rx: tokio_mpsc::UnboundedReceiver<PtyCommand>,
    mut sftp_rx: tokio_mpsc::UnboundedReceiver<SftpCommand>,
    event_tx: mpsc::Sender<SessionEvent>,
    egui_ctx: egui::Context,
) {
    let emit = |ev: SessionEvent| {
        let _ = event_tx.send(ev);
        egui_ctx.request_repaint();
    };

    let handle = match connect_ssh(&params).await {
        Ok(h) => Arc::new(h),
        Err(e) => {
            emit(SessionEvent::ConnectError(e.to_string()));
            return;
        }
    };

    // Open interactive PTY channel
    let pty_channel = match handle.channel_open_session().await {
        Ok(ch) => ch,
        Err(e) => {
            emit(SessionEvent::ConnectError(format!(
                "Не удалось открыть SSH-канал терминала: {e}"
            )));
            return;
        }
    };

    let (init_cols, init_rows) = pty_parser
        .lock()
        .map(|p| {
            let (r, c) = p.screen().size();
            (c.get() as u32, r.get() as u32)
        })
        .unwrap_or((DEFAULT_TERM_COLS as u32, DEFAULT_TERM_ROWS as u32));

    if let Err(e) = pty_channel
        .request_pty(true, "xterm-256color", init_cols, init_rows, 0, 0, &[])
        .await
    {
        emit(SessionEvent::ConnectError(format!(
            "Не удалось запросить PTY (xterm-256color): {e}"
        )));
        return;
    }

    if let Err(e) = pty_channel.request_shell(true).await {
        emit(SessionEvent::ConnectError(format!(
            "Не удалось запустить оболочку shell: {e}"
        )));
        return;
    }

    let (mut pty_read, pty_write) = pty_channel.split();

    // Open multiplexed SFTP subsystem channel on the same SSH connection
    let sftp_result: Result<(SftpSession, String)> = async {
        let sftp_ch = handle.channel_open_session().await?;
        sftp_ch.request_subsystem(true, "sftp").await?;
        let sftp = SftpSession::new(sftp_ch.into_stream()).await?;
        let home_dir = sftp
            .canonicalize(".")
            .await
            .unwrap_or_else(|_| "/".to_owned());
        Ok((sftp, home_dir))
    }
    .await;

    let (sftp_opt, home_dir) = match sftp_result {
        Ok((sftp, home)) => (Some(sftp), home),
        Err(e) => {
            emit(SessionEvent::SftpError(format!(
                "SFTP подсистема недоступна: {e}"
            )));
            (None, "/".to_owned())
        }
    };

    emit(SessionEvent::Connected {
        home_dir: home_dir.clone(),
    });

    // Periodic SSH ping RTT monitor for live latency badge
    let ping_handle = Arc::clone(&handle);
    let ping_tx = event_tx.clone();
    let ping_ctx = egui_ctx.clone();
    let ping_task = tokio::spawn(async move {
        loop {
            let t0 = std::time::Instant::now();
            if ping_handle.send_ping().await.is_err() {
                break;
            }
            let ms = t0.elapsed().as_millis().min(u32::MAX as u128) as u32;
            let _ = ping_tx.send(SessionEvent::LatencyUpdated(ms));
            ping_ctx.request_repaint();
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });

    // Initial remote free disk space probe (tiny 1-line command, silently skipped if unavailable)
    {
        let df_handle = Arc::clone(&handle);
        let df_tx = event_tx.clone();
        let df_ctx = egui_ctx.clone();
        let df_path = home_dir.clone();
        tokio::spawn(async move {
            if let Some(free) = probe_disk_free_bytes(&df_handle, &df_path).await {
                let _ = df_tx.send(SessionEvent::DiskFreeUpdated(free));
                df_ctx.request_repaint();
            }
        });
    }

    // Spawn PTY reader task
    let reader_event_tx = event_tx.clone();
    let reader_ctx = egui_ctx.clone();
    let pty_reader_task = tokio::spawn(async move {
        let mut disconnect_reason = "Соединение закрыто сервером".to_owned();
        while let Some(msg) = pty_read.wait().await {
            match msg {
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    if let Ok(mut parser) = pty_parser.lock() {
                        parser.process(&data);
                    }
                    reader_ctx.request_repaint();
                }
                ChannelMsg::ExitStatus { exit_status } => {
                    disconnect_reason = format!("Оболочка завершилась с кодом {exit_status}");
                }
                ChannelMsg::Eof | ChannelMsg::Close => {
                    break;
                }
                _ => {}
            }
        }
        let _ = reader_event_tx.send(SessionEvent::Disconnected(disconnect_reason));
        reader_ctx.request_repaint();
    });

    // Spawn PTY writer task
    let pty_writer_task = tokio::spawn(async move {
        while let Some(cmd) = pty_rx.recv().await {
            match cmd {
                PtyCommand::Write(bytes) => {
                    if pty_write.data_bytes(bytes).await.is_err() {
                        break;
                    }
                }
                PtyCommand::Resize { cols, rows } => {
                    let _ = pty_write
                        .window_change(cols as u32, rows as u32, 0, 0)
                        .await;
                }
                PtyCommand::Disconnect => {
                    let _ = pty_write.close().await;
                    break;
                }
            }
        }
    });

    // SFTP command loop
    if let Some(sftp) = sftp_opt {
        let sftp = Arc::new(sftp);
        let mut current_dir = home_dir.clone();
        match list_remote_dir(&sftp, &current_dir).await {
            Ok((resolved, entries)) => {
                current_dir = resolved.clone();
                emit(SessionEvent::SftpDirLoaded {
                    path: resolved,
                    entries,
                });
            }
            Err(e) => {
                emit(SessionEvent::SftpError(format!(
                    "Не удалось прочитать {current_dir}: {e}"
                )));
            }
        }

        while let Some(cmd) = sftp_rx.recv().await {
            match cmd {
                SftpCommand::ListDir(path) => match list_remote_dir(&sftp, &path).await {
                    Ok((resolved, entries)) => {
                        current_dir = resolved.clone();
                        emit(SessionEvent::SftpDirLoaded {
                            path: resolved,
                            entries,
                        });
                    }
                    Err(e) => {
                        emit(SessionEvent::SftpError(format!("Ошибка открытия {path}: {e}")));
                    }
                },
                SftpCommand::GoHome => match list_remote_dir(&sftp, &home_dir).await {
                    Ok((resolved, entries)) => {
                        current_dir = resolved.clone();
                        emit(SessionEvent::SftpDirLoaded {
                            path: resolved,
                            entries,
                        });
                    }
                    Err(e) => {
                        emit(SessionEvent::SftpError(format!(
                            "Ошибка перехода домой ({home_dir}): {e}"
                        )));
                    }
                },
                SftpCommand::CreateDir(path) => {
                    if let Err(e) = sftp.create_dir(&path).await {
                        emit(SessionEvent::SftpError(format!(
                            "Не удалось создать папку {path}: {e}"
                        )));
                    } else if let Ok((resolved, entries)) = list_remote_dir(&sftp, &current_dir).await
                    {
                        current_dir = resolved.clone();
                        emit(SessionEvent::SftpDirLoaded {
                            path: resolved,
                            entries,
                        });
                    }
                }
                SftpCommand::CreateEmptyFile {
                    remote_path,
                    open_in_editor,
                } => {
                    match sftp.create(&remote_path).await {
                        Ok(mut f) => {
                            let _ = f.shutdown().await;
                            if open_in_editor {
                                emit(SessionEvent::EditorFileLoaded {
                                    remote_path: remote_path.clone(),
                                    content: String::new(),
                                    is_crlf: false,
                                    lossy_utf8: false,
                                });
                            }
                            if let Ok((resolved, entries)) = list_remote_dir(&sftp, &current_dir).await {
                                current_dir = resolved.clone();
                                emit(SessionEvent::SftpDirLoaded {
                                    path: resolved,
                                    entries,
                                });
                            }
                        }
                        Err(e) => {
                            emit(SessionEvent::SftpError(format!(
                                "Не удалось создать файл {remote_path}: {e}"
                            )));
                        }
                    }
                }
                SftpCommand::ReadTextFile { remote_path } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    tokio::spawn(async move {
                        const MAX_EDIT_BYTES: u64 = 8 * 1024 * 1024;
                        match async {
                            let total_bytes = sftp_bg
                                .metadata(&remote_path)
                                .await
                                .map(|m| m.len())
                                .unwrap_or(0);
                            if total_bytes > MAX_EDIT_BYTES {
                                anyhow::bail!("Файл слишком большой для редактора (>8 МБ)");
                            }
                            let mut remote = sftp_bg.open(&remote_path).await?;
                            let mut bytes = Vec::with_capacity(total_bytes.min(MAX_EDIT_BYTES) as usize);
                            let mut buf = vec![0u8; CHUNK_SIZE];
                            loop {
                                let n = remote.read(&mut buf).await?;
                                if n == 0 {
                                    break;
                                }
                                bytes.extend_from_slice(&buf[..n]);
                                if bytes.len() as u64 > MAX_EDIT_BYTES {
                                    anyhow::bail!("Файл превысил лимит редактора (8 МБ)");
                                }
                                let _ = tx_bg.send(SessionEvent::EditorFileProgress {
                                    remote_path: remote_path.clone(),
                                    done_bytes: bytes.len() as u64,
                                    total_bytes,
                                });
                                ctx_bg.request_repaint();
                            }
                            let _ = remote.shutdown().await;
                            Ok::<Vec<u8>, anyhow::Error>(bytes)
                        }
                        .await
                        {
                            Ok(bytes) => {
                                let (decoded, lossy_utf8) = match String::from_utf8(bytes) {
                                    Ok(s) => (s, false),
                                    Err(err) => {
                                        let raw = err.into_bytes();
                                        (String::from_utf8_lossy(&raw).into_owned(), true)
                                    }
                                };
                                let is_crlf = decoded.contains("\r\n");
                                let content = if is_crlf {
                                    decoded.replace("\r\n", "\n")
                                } else {
                                    decoded
                                };
                                let _ = tx_bg.send(SessionEvent::EditorFileLoaded {
                                    remote_path,
                                    content,
                                    is_crlf,
                                    lossy_utf8,
                                });
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::EditorError(format!(
                                    "Ошибка чтения {remote_path}: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::WriteTextFile { remote_path, bytes } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    let current_snapshot = current_dir.clone();
                    tokio::spawn(async move {
                        match async {
                            let mut f = sftp_bg.create(&remote_path).await?;
                            f.write_all(&bytes).await?;
                            f.flush().await?;
                            f.shutdown().await?;
                            Ok::<(), anyhow::Error>(())
                        }
                        .await
                        {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::EditorFileSaved {
                                    remote_path: remote_path.clone(),
                                });
                                if parent_remote_path(&remote_path) == current_snapshot
                                    && let Ok((resolved, entries)) =
                                        list_remote_dir(&sftp_bg, &current_snapshot).await
                                {
                                    let _ = tx_bg.send(SessionEvent::SftpDirLoaded {
                                        path: resolved,
                                        entries,
                                    });
                                }
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::EditorError(format!(
                                    "Ошибка сохранения {remote_path}: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::DownloadTempPreview {
                    remote_path,
                    local_path,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    tokio::spawn(async move {
                        const MAX_PREVIEW_BYTES: u64 = 256 * 1024 * 1024;
                        let res = async {
                            if let Some(parent) = local_path.parent() {
                                tokio::fs::create_dir_all(parent).await?;
                            }
                            let total_bytes = sftp_bg
                                .metadata(&remote_path)
                                .await
                                .map(|m| m.len())
                                .unwrap_or(0);
                            if total_bytes > MAX_PREVIEW_BYTES {
                                anyhow::bail!("Файл слишком большой для предпросмотра (>256 МБ)");
                            }
                            let mut remote = sftp_bg.open(&remote_path).await?;
                            let mut local = tokio::fs::File::create(&local_path).await?;
                            let mut buf = vec![0u8; CHUNK_SIZE];
                            let mut done_bytes = 0u64;
                            let mut last_emit = std::time::Instant::now();
                            loop {
                                let n = remote.read(&mut buf).await?;
                                if n == 0 {
                                    break;
                                }
                                done_bytes += n as u64;
                                if done_bytes > MAX_PREVIEW_BYTES {
                                    anyhow::bail!("Превышен лимит предпросмотра (256 МБ)");
                                }
                                tokio::io::AsyncWriteExt::write_all(&mut local, &buf[..n]).await?;
                                if last_emit.elapsed().as_millis() >= 60 || done_bytes == total_bytes {
                                    last_emit = std::time::Instant::now();
                                    let _ = tx_bg.send(SessionEvent::PreviewProgress {
                                        remote_path: remote_path.clone(),
                                        done_bytes,
                                        total_bytes,
                                    });
                                    ctx_bg.request_repaint();
                                }
                            }
                            tokio::io::AsyncWriteExt::flush(&mut local).await?;
                            Ok::<(), anyhow::Error>(())
                        }
                        .await;
                        match res {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::PreviewReady {
                                    remote_path,
                                    local_path,
                                });
                            }
                            Err(e) => {
                                let _ = std::fs::remove_file(&local_path);
                                let _ = tx_bg.send(SessionEvent::PreviewError {
                                    remote_path,
                                    error: e.to_string(),
                                });
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::DownloadDir {
                    remote_dir,
                    local_dir,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    tokio::spawn(async move {
                        let mut done_bytes = 0u64;
                        match download_dir_recursive(
                            &sftp_bg,
                            &remote_dir,
                            &local_dir,
                            &mut done_bytes,
                            &tx_bg,
                            &ctx_bg,
                            0,
                        )
                        .await
                        {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::TransferFinished(format!(
                                    "Папка скачана: {}",
                                    local_dir.display()
                                )));
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка скачивания папки {remote_dir}: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::DownloadAsArchive {
                    remote_path,
                    is_dir,
                    local_archive_path,
                    format,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let ssh_bg = Arc::clone(&handle);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    tokio::spawn(async move {
                        let res = download_as_archive(
                            &ssh_bg,
                            &sftp_bg,
                            &remote_path,
                            is_dir,
                            &local_archive_path,
                            format,
                            &tx_bg,
                            &ctx_bg,
                        )
                        .await;
                        match res {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::TransferFinished(format!(
                                    "Архив сохранён: {}",
                                    local_archive_path.display()
                                )));
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка архивации {remote_path}: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::ArchiveOnServer {
                    remote_path,
                    is_dir,
                    archive_path,
                    format,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let ssh_bg = Arc::clone(&handle);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    let refresh_dir = parent_remote_path(&archive_path);
                    tokio::spawn(async move {
                        let res = archive_on_server(
                            &ssh_bg,
                            &sftp_bg,
                            &remote_path,
                            is_dir,
                            &archive_path,
                            format,
                            &tx_bg,
                            &ctx_bg,
                        )
                        .await;
                        match res {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::TransferFinished(format!(
                                    "Архив создан на сервере: {archive_path}"
                                )));
                                if let Ok((resolved, entries)) =
                                    list_remote_dir(&sftp_bg, &refresh_dir).await
                                {
                                    let _ = tx_bg.send(SessionEvent::SftpDirLoaded {
                                        path: resolved,
                                        entries,
                                    });
                                }
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка создания архива на сервере: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::ExtractOnServer {
                    archive_path,
                    target_dir,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let ssh_bg = Arc::clone(&handle);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    tokio::spawn(async move {
                        match extract_on_server(&ssh_bg, &archive_path, &target_dir).await {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::TransferFinished(format!(
                                    "Распаковано в {target_dir}"
                                )));
                                if let Ok((resolved, entries)) =
                                    list_remote_dir(&sftp_bg, &target_dir).await
                                {
                                    let _ = tx_bg.send(SessionEvent::SftpDirLoaded {
                                        path: resolved,
                                        entries,
                                    });
                                }
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка распаковки {archive_path}: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::DownloadManyToDir {
                    items,
                    local_parent_dir,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    tokio::spawn(async move {
                        let mut done_bytes = 0u64;
                        let mut err_msg: Option<String> = None;
                        let count = items.len();
                        for (rpath, is_dir) in items {
                            let base = rpath
                                .trim_end_matches('/')
                                .rsplit('/')
                                .next()
                                .unwrap_or("item");
                            let dest = local_parent_dir.join(base);
                            let res = if is_dir {
                                download_dir_recursive(
                                    &sftp_bg,
                                    &rpath,
                                    &dest,
                                    &mut done_bytes,
                                    &tx_bg,
                                    &ctx_bg,
                                    0,
                                )
                                .await
                            } else {
                                let label = format!("Скачивание: {base}");
                                download_file(&sftp_bg, &rpath, &dest, &label, &tx_bg, &ctx_bg)
                                    .await
                            };
                            if let Err(e) = res {
                                err_msg = Some(format!("Ошибка скачивания {rpath}: {e}"));
                                break;
                            }
                        }
                        if let Some(e) = err_msg {
                            let _ = tx_bg.send(SessionEvent::SftpError(e));
                        } else {
                            let _ = tx_bg.send(SessionEvent::TransferFinished(format!(
                                "Скачано элементов ({count}) в {}",
                                local_parent_dir.display()
                            )));
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::DownloadManyAsArchive {
                    items,
                    local_archive_path,
                    format,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    tokio::spawn(async move {
                        match build_many_archive_via_sftp(
                            &sftp_bg,
                            &items,
                            &local_archive_path,
                            format,
                            &tx_bg,
                            &ctx_bg,
                        )
                        .await
                        {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::TransferFinished(format!(
                                    "Архив сохранён: {}",
                                    local_archive_path.display()
                                )));
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка создания архива: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::ArchiveManyOnServer {
                    items,
                    archive_path,
                    format,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let ssh_bg = Arc::clone(&handle);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    let refresh_dir = parent_remote_path(&archive_path);
                    tokio::spawn(async move {
                        let res = archive_many_on_server(
                            &ssh_bg,
                            &sftp_bg,
                            &items,
                            &archive_path,
                            format,
                            &tx_bg,
                            &ctx_bg,
                        )
                        .await;
                        match res {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::TransferFinished(format!(
                                    "Архив создан на сервере: {archive_path}"
                                )));
                                if let Ok((resolved, entries)) =
                                    list_remote_dir(&sftp_bg, &refresh_dir).await
                                {
                                    let _ = tx_bg.send(SessionEvent::SftpDirLoaded {
                                        path: resolved,
                                        entries,
                                    });
                                }
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка архивации на сервере: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::DeleteMany(items) => {
                    let mut failed = Vec::new();
                    for (path, is_dir) in items {
                        let res = if is_dir {
                            remove_dir_recursive(&sftp, &path, 0).await
                        } else {
                            sftp.remove_file(&path).await.map_err(Into::into)
                        };
                        if let Err(e) = res {
                            failed.push(format!("{path}: {e}"));
                        }
                    }
                    if !failed.is_empty() {
                        emit(SessionEvent::SftpError(format!(
                            "Не удалось удалить: {}",
                            failed.join("; ")
                        )));
                    }
                    if let Ok((resolved, entries)) = list_remote_dir(&sftp, &current_dir).await {
                        current_dir = resolved.clone();
                        emit(SessionEvent::SftpDirLoaded {
                            path: resolved,
                            entries,
                        });
                    }
                }
                SftpCommand::Rename { old_path, new_path } => {
                    if let Err(e) = sftp.rename(&old_path, &new_path).await {
                        emit(SessionEvent::SftpError(format!(
                            "Не удалось переименовать {old_path}: {e}"
                        )));
                    } else if let Ok((resolved, entries)) = list_remote_dir(&sftp, &current_dir).await
                    {
                        current_dir = resolved.clone();
                        emit(SessionEvent::SftpDirLoaded {
                            path: resolved,
                            entries,
                        });
                    }
                }
                SftpCommand::Upload {
                    local_path,
                    remote_path,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    let upload_dir = parent_remote_path(&remote_path);
                    let label = format!(
                        "Загрузка: {}",
                        local_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| remote_path.clone())
                    );
                    tokio::spawn(async move {
                        match upload_file(
                            &sftp_bg,
                            &local_path,
                            &remote_path,
                            &label,
                            &tx_bg,
                            &ctx_bg,
                        )
                        .await
                        {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::TransferFinished(format!(
                                    "Загружено: {remote_path}"
                                )));
                                if let Ok((resolved, entries)) =
                                    list_remote_dir(&sftp_bg, &upload_dir).await
                                {
                                    let _ = tx_bg.send(SessionEvent::SftpDirLoaded {
                                        path: resolved,
                                        entries,
                                    });
                                }
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка загрузки {remote_path}: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::UploadMany {
                    items,
                    remote_parent_dir,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    tokio::spawn(async move {
                        let parent_clone = remote_parent_dir.clone();
                        let plan_res = tokio::task::spawn_blocking(move || {
                            collect_local_upload_plan(&items, &parent_clone)
                        })
                        .await;
                        let (dirs, files, total_bytes) = match plan_res {
                            Ok(Ok(plan)) => plan,
                            Ok(Err(e)) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка подготовки загрузки: {e}"
                                )));
                                ctx_bg.request_repaint();
                                return;
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка потока загрузки: {e}"
                                )));
                                ctx_bg.request_repaint();
                                return;
                            }
                        };

                        for dir in &dirs {
                            let _ = sftp_bg.create_dir(dir).await;
                        }

                        let mut done_bytes = 0u64;
                        let file_count = files.len();
                        let mut err_msg: Option<String> = None;
                        for (idx, (local_path, remote_path, _sz)) in files.iter().enumerate() {
                            let fname = local_path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| remote_path.clone());
                            let label = if file_count > 1 {
                                format!("Загрузка ({}/{}): {}", idx + 1, file_count, fname)
                            } else {
                                format!("Загрузка: {fname}")
                            };
                            if let Err(e) = upload_file_counted(
                                &sftp_bg,
                                local_path,
                                remote_path,
                                &label,
                                &mut done_bytes,
                                total_bytes,
                                &tx_bg,
                                &ctx_bg,
                            )
                            .await
                            {
                                err_msg = Some(format!("Ошибка загрузки {fname}: {e}"));
                                break;
                            }
                        }

                        match err_msg {
                            None => {
                                let msg = if file_count == 0 && !dirs.is_empty() {
                                    format!("Создано папок: {}", dirs.len())
                                } else {
                                    format!("Загружено файлов: {file_count}")
                                };
                                let _ = tx_bg.send(SessionEvent::TransferFinished(msg));
                                if let Ok((resolved, entries)) =
                                    list_remote_dir(&sftp_bg, &remote_parent_dir).await
                                {
                                    let _ = tx_bg.send(SessionEvent::SftpDirLoaded {
                                        path: resolved,
                                        entries,
                                    });
                                }
                            }
                            Some(msg) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(msg));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
                SftpCommand::Download {
                    remote_path,
                    local_path,
                } => {
                    let sftp_bg = Arc::clone(&sftp);
                    let tx_bg = event_tx.clone();
                    let ctx_bg = egui_ctx.clone();
                    let label = format!(
                        "Скачивание: {}",
                        remote_path
                            .rsplit('/')
                            .next()
                            .unwrap_or(&remote_path)
                    );
                    tokio::spawn(async move {
                        match download_file(
                            &sftp_bg,
                            &remote_path,
                            &local_path,
                            &label,
                            &tx_bg,
                            &ctx_bg,
                        )
                        .await
                        {
                            Ok(()) => {
                                let _ = tx_bg.send(SessionEvent::TransferFinished(format!(
                                    "Скачано: {}",
                                    local_path.display()
                                )));
                            }
                            Err(e) => {
                                let _ = tx_bg.send(SessionEvent::SftpError(format!(
                                    "Ошибка скачивания {remote_path}: {e}"
                                )));
                            }
                        }
                        ctx_bg.request_repaint();
                    });
                }
            }
        }
        let _ = sftp.close().await;
    }

    ping_task.abort();
    pty_writer_task.abort();
    pty_reader_task.abort();
    let _ = handle
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await;
}

pub fn join_remote_path(base: &str, name: &str) -> String {
    let base = if base.is_empty() { "/" } else { base };
    if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

pub fn parent_remote_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_owned();
    }
    match trimmed.rsplit_once('/') {
        Some(("", _)) | None => "/".to_owned(),
        Some((parent, _)) => parent.to_owned(),
    }
}

pub fn shell_quote_single(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

const MAX_DELETE_DEPTH: usize = 16;

pub(crate) fn remove_dir_recursive<'a>(
    sftp: &'a SftpSession,
    path: &'a str,
    depth: usize,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        if depth > MAX_DELETE_DEPTH {
            anyhow::bail!("Превышена максимальная глубина вложенности папок ({MAX_DELETE_DEPTH})");
        }
        let dir = sftp
            .read_dir(path)
            .await
            .with_context(|| format!("readdir({path})"))?;
        for entry in dir {
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let child_path = join_remote_path(path, &name);
            let meta = entry.metadata();
            let file_type = entry.file_type();
            let is_symlink = file_type == FileType::Symlink || meta.is_symlink();
            let is_dir = !is_symlink && (file_type == FileType::Dir || meta.is_dir());
            if is_dir {
                remove_dir_recursive(sftp, &child_path, depth + 1).await?;
            } else {
                sftp.remove_file(&child_path)
                    .await
                    .with_context(|| format!("remove_file({child_path})"))?;
            }
        }
        sftp.remove_dir(path)
            .await
            .with_context(|| format!("remove_dir({path})"))?;
        Ok(())
    })
}

pub(crate) async fn list_remote_dir(sftp: &SftpSession, path: &str) -> Result<(String, Vec<RemoteEntry>)> {
    let target = if path.trim().is_empty() { "." } else { path };
    let resolved = sftp
        .canonicalize(target)
        .await
        .unwrap_or_else(|_| target.to_owned());

    let dir = sftp
        .read_dir(&resolved)
        .await
        .with_context(|| format!("readdir({resolved})"))?;

    let mut entries = Vec::new();
    for entry in dir {
        let name = entry.file_name();
        if name == "." || name == ".." {
            continue;
        }
        let meta = entry.metadata();
        let file_type = entry.file_type();
        let full_path = join_remote_path(&resolved, &name);
        let is_dir = file_type == FileType::Dir || meta.is_dir();
        let is_symlink = file_type == FileType::Symlink || meta.is_symlink();
        let target_is_dir = if is_symlink {
            sftp.metadata(&full_path)
                .await
                .map(|m| m.is_dir())
                .unwrap_or(false)
        } else {
            false
        };

        let type_char = if is_dir {
            'd'
        } else if is_symlink {
            'l'
        } else {
            '-'
        };
        let permissions_str = format!("{type_char}{}", meta.permissions());

        entries.push(RemoteEntry {
            name,
            full_path,
            is_dir,
            is_symlink,
            target_is_dir,
            size: meta.len(),
            permissions_str,
            mtime: meta.mtime,
        });
    }

    entries.sort_by(|a, b| {
        b.navigates_as_dir()
            .cmp(&a.navigates_as_dir())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok((resolved, entries))
}

async fn upload_file(
    sftp: &SftpSession,
    local_path: &PathBuf,
    remote_path: &str,
    label: &str,
    event_tx: &mpsc::Sender<SessionEvent>,
    egui_ctx: &egui::Context,
) -> Result<()> {
    let mut local = tokio::fs::File::open(local_path).await?;
    let total_bytes = local.metadata().await?.len();
    let mut remote = sftp.create(remote_path).await?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut done_bytes = 0u64;

    loop {
        let n = local.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        remote.write_all(&buf[..n]).await?;
        done_bytes += n as u64;
        let _ = event_tx.send(SessionEvent::TransferProgress {
            label: label.to_owned(),
            done_bytes,
            total_bytes,
        });
        egui_ctx.request_repaint();
    }
    remote.flush().await?;
    remote.shutdown().await?;
    Ok(())
}

pub type LocalUploadPlan = (Vec<String>, Vec<(PathBuf, String, u64)>, u64);

fn collect_local_dir_recursive(
    local_dir: &Path,
    remote_dir: &str,
    dirs: &mut Vec<String>,
    files: &mut Vec<(PathBuf, String, u64)>,
    total_bytes: &mut u64,
) -> std::result::Result<(), String> {
    dirs.push(remote_dir.to_owned());
    let read = std::fs::read_dir(local_dir)
        .map_err(|e| format!("{}: {e}", local_dir.display()))?;
    let mut entries: Vec<(String, PathBuf, bool, u64)> = Vec::new();
    for item in read {
        let entry = item.map_err(|e| format!("{}: {e}", local_dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "." || name == ".." {
            continue;
        }
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        entries.push((name, path, ft.is_dir(), meta.len()));
    }
    entries.sort_by_key(|a| a.0.to_lowercase());
    for (name, path, is_dir, len) in entries {
        let child_remote = join_remote_path(remote_dir, &name);
        if is_dir {
            collect_local_dir_recursive(&path, &child_remote, dirs, files, total_bytes)?;
        } else {
            *total_bytes = total_bytes.saturating_add(len);
            files.push((path, child_remote, len));
        }
    }
    Ok(())
}

pub fn collect_local_upload_plan(
    items: &[(PathBuf, bool)],
    remote_parent_dir: &str,
) -> std::result::Result<LocalUploadPlan, String> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut total_bytes = 0u64;

    for (local_path, is_dir) in items {
        let name = local_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("Некорректный путь: {}", local_path.display()))?;
        let remote_target = join_remote_path(remote_parent_dir, &name);
        if *is_dir {
            collect_local_dir_recursive(
                local_path,
                &remote_target,
                &mut dirs,
                &mut files,
                &mut total_bytes,
            )?;
        } else {
            let len = std::fs::metadata(local_path)
                .map_err(|e| format!("{}: {e}", local_path.display()))?
                .len();
            total_bytes = total_bytes.saturating_add(len);
            files.push((local_path.clone(), remote_target, len));
        }
    }
    Ok((dirs, files, total_bytes))
}

#[allow(clippy::too_many_arguments)]
async fn upload_file_counted(
    sftp: &SftpSession,
    local_path: &Path,
    remote_path: &str,
    label: &str,
    done_bytes: &mut u64,
    total_bytes: u64,
    event_tx: &mpsc::Sender<SessionEvent>,
    egui_ctx: &egui::Context,
) -> Result<()> {
    let mut local = tokio::fs::File::open(local_path).await?;
    let mut remote = sftp.create(remote_path).await?;
    let mut buf = vec![0u8; CHUNK_SIZE];

    loop {
        let n = local.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        remote.write_all(&buf[..n]).await?;
        *done_bytes = done_bytes.saturating_add(n as u64);
        let _ = event_tx.send(SessionEvent::TransferProgress {
            label: label.to_owned(),
            done_bytes: *done_bytes,
            total_bytes: total_bytes.max(*done_bytes),
        });
        egui_ctx.request_repaint();
    }
    remote.flush().await?;
    remote.shutdown().await?;
    Ok(())
}

async fn download_file(
    sftp: &SftpSession,
    remote_path: &str,
    local_path: &Path,
    label: &str,
    event_tx: &mpsc::Sender<SessionEvent>,
    egui_ctx: &egui::Context,
) -> Result<()> {
    let total_bytes = sftp
        .metadata(remote_path)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let mut remote = sftp.open(remote_path).await?;
    let mut local = tokio::fs::File::create(local_path).await?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut done_bytes = 0u64;

    loop {
        let n = remote.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        local.write_all(&buf[..n]).await?;
        done_bytes += n as u64;
        let _ = event_tx.send(SessionEvent::TransferProgress {
            label: label.to_owned(),
            done_bytes,
            total_bytes,
        });
        egui_ctx.request_repaint();
    }
    local.flush().await?;
    let _ = remote.shutdown().await;
    Ok(())
}

const MAX_WALK_DEPTH: usize = 24;

fn download_dir_recursive<'a>(
    sftp: &'a SftpSession,
    remote_dir: &'a str,
    local_dir: &'a Path,
    done_bytes: &'a mut u64,
    event_tx: &'a mpsc::Sender<SessionEvent>,
    egui_ctx: &'a egui::Context,
    depth: usize,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        if depth > MAX_WALK_DEPTH {
            anyhow::bail!("Превышена максимальная глубина вложенности ({MAX_WALK_DEPTH})");
        }
        tokio::fs::create_dir_all(local_dir).await?;
        let dir = sftp
            .read_dir(remote_dir)
            .await
            .with_context(|| format!("readdir({remote_dir})"))?;
        for entry in dir {
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let child_remote = join_remote_path(remote_dir, &name);
            let child_local = local_dir.join(&name);
            let meta = entry.metadata();
            let file_type = entry.file_type();
            let is_symlink = file_type == FileType::Symlink || meta.is_symlink();
            let is_dir = !is_symlink && (file_type == FileType::Dir || meta.is_dir());
            if is_dir {
                download_dir_recursive(
                    sftp,
                    &child_remote,
                    &child_local,
                    done_bytes,
                    event_tx,
                    egui_ctx,
                    depth + 1,
                )
                .await?;
            } else if !is_symlink {
                let mut remote = sftp.open(&child_remote).await?;
                let mut local = tokio::fs::File::create(&child_local).await?;
                let mut buf = vec![0u8; CHUNK_SIZE];
                let label = format!("Папка: {name}");
                loop {
                    let n = remote.read(&mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    local.write_all(&buf[..n]).await?;
                    *done_bytes += n as u64;
                    let _ = event_tx.send(SessionEvent::TransferProgress {
                        label: label.clone(),
                        done_bytes: *done_bytes,
                        total_bytes: 0,
                    });
                    egui_ctx.request_repaint();
                }
                local.flush().await?;
                let _ = remote.shutdown().await;
            }
        }
        Ok(())
    })
}

async fn probe_disk_free_bytes(
    ssh: &client::Handle<SshClientHandler>,
    path: &str,
) -> Option<u64> {
    let mut ch = ssh.channel_open_session().await.ok()?;
    let cmd = format!(
        "df -B1 --output=avail {} 2>/dev/null | tail -n 1",
        shell_quote_single(path)
    );
    ch.exec(true, cmd).await.ok()?;
    let mut out = Vec::new();
    while let Some(msg) = ch.wait().await {
        match msg {
            ChannelMsg::Data { data } => out.extend_from_slice(&data),
            ChannelMsg::Close | ChannelMsg::Eof => break,
            _ => {}
        }
    }
    String::from_utf8_lossy(&out).trim().parse::<u64>().ok()
}

async fn run_exec_status(
    ssh: &client::Handle<SshClientHandler>,
    command: &str,
) -> Result<(u32, String)> {
    let mut ch = ssh.channel_open_session().await?;
    ch.exec(true, command).await?;
    let mut exit_code = 1u32;
    let mut stderr = Vec::new();
    while let Some(msg) = ch.wait().await {
        match msg {
            ChannelMsg::ExtendedData { data, .. } => stderr.extend_from_slice(&data),
            ChannelMsg::ExitStatus { exit_status } => exit_code = exit_status,
            ChannelMsg::Close | ChannelMsg::Eof => break,
            _ => {}
        }
    }
    Ok((exit_code, String::from_utf8_lossy(&stderr).into_owned()))
}

async fn run_exec_stream_to_file(
    ssh: &client::Handle<SshClientHandler>,
    command: &str,
    local_path: &Path,
    label: &str,
    event_tx: &mpsc::Sender<SessionEvent>,
    egui_ctx: &egui::Context,
) -> Result<u32> {
    let mut ch = ssh.channel_open_session().await?;
    ch.exec(true, command).await?;
    let mut local = tokio::fs::File::create(local_path).await?;
    let mut exit_code = 1u32;
    let mut done_bytes = 0u64;
    while let Some(msg) = ch.wait().await {
        match msg {
            ChannelMsg::Data { data } => {
                local.write_all(&data).await?;
                done_bytes += data.len() as u64;
                let _ = event_tx.send(SessionEvent::TransferProgress {
                    label: label.to_owned(),
                    done_bytes,
                    total_bytes: 0,
                });
                egui_ctx.request_repaint();
            }
            ChannelMsg::ExitStatus { exit_status } => exit_code = exit_status,
            ChannelMsg::Close | ChannelMsg::Eof => break,
            _ => {}
        }
    }
    local.flush().await?;
    Ok(exit_code)
}

#[allow(clippy::too_many_arguments)]
async fn download_as_archive(
    ssh: &client::Handle<SshClientHandler>,
    sftp: &SftpSession,
    remote_path: &str,
    is_dir: bool,
    local_archive_path: &Path,
    format: ArchiveFormat,
    event_tx: &mpsc::Sender<SessionEvent>,
    egui_ctx: &egui::Context,
) -> Result<()> {
    let parent = parent_remote_path(remote_path);
    let name = remote_path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("archive");

    // Fast path for tar.gz: stream server-side tar directly to save metered bandwidth!
    if format == ArchiveFormat::TarGz {
        let cmd = format!(
            "tar -C {} -czf - {}",
            shell_quote_single(&parent),
            shell_quote_single(name)
        );
        let label = format!("Архивация (.tar.gz): {name}");
        if let Ok(0) =
            run_exec_stream_to_file(ssh, &cmd, local_archive_path, &label, event_tx, egui_ctx)
                .await
            && std::fs::metadata(local_archive_path)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        {
            return Ok(());
        }
    }

    build_archive_via_sftp(
        sftp,
        remote_path,
        is_dir,
        local_archive_path,
        format,
        event_tx,
        egui_ctx,
    )
    .await
}

async fn build_archive_via_sftp(
    sftp: &SftpSession,
    remote_path: &str,
    is_dir: bool,
    local_archive_path: &Path,
    format: ArchiveFormat,
    event_tx: &mpsc::Sender<SessionEvent>,
    egui_ctx: &egui::Context,
) -> Result<()> {
    build_many_archive_via_sftp(
        sftp,
        &[(remote_path.to_owned(), is_dir)],
        local_archive_path,
        format,
        event_tx,
        egui_ctx,
    )
    .await
}

async fn build_many_archive_via_sftp(
    sftp: &SftpSession,
    items: &[(String, bool)],
    local_archive_path: &Path,
    format: ArchiveFormat,
    event_tx: &mpsc::Sender<SessionEvent>,
    egui_ctx: &egui::Context,
) -> Result<()> {
    enum ArchiveWriter {
        Zip(ZipFileWriter<std::fs::File>),
        TarGz(TarGzWriter<std::fs::File>),
    }

    let file = std::fs::File::create(local_archive_path)?;
    let mut writer = match format {
        ArchiveFormat::Zip => ArchiveWriter::Zip(ZipFileWriter::new(file)),
        ArchiveFormat::TarGz => ArchiveWriter::TarGz(TarGzWriter::new(file)),
    };

    let mut stack: Vec<(String, String, bool, u32, Option<u32>, usize)> = items
        .iter()
        .rev()
        .map(|(rpath, is_dir)| {
            let root_name = rpath
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("item")
                .to_owned();
            (rpath.clone(), root_name, *is_dir, 0o755, None, 0)
        })
        .collect();
    let mut done_bytes = 0u64;

    while let Some((rpath, rel, entry_is_dir, mode, mtime, depth)) = stack.pop() {
        if depth > MAX_WALK_DEPTH {
            continue;
        }
        if entry_is_dir {
            match &mut writer {
                ArchiveWriter::Zip(z) => z.add_dir(&rel, mtime)?,
                ArchiveWriter::TarGz(t) => t.add_dir(&rel, mtime)?,
            }
            let dir = sftp.read_dir(&rpath).await?;
            for entry in dir {
                let name = entry.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                let child_r = join_remote_path(&rpath, &name);
                let child_rel = format!("{rel}/{name}");
                let meta = entry.metadata();
                let ftype = entry.file_type();
                let is_symlink = ftype == FileType::Symlink || meta.is_symlink();
                if is_symlink {
                    continue;
                }
                let child_dir = ftype == FileType::Dir || meta.is_dir();
                let cmode = meta.permissions.unwrap_or(if child_dir { 0o755 } else { 0o644 });
                stack.push((child_r, child_rel, child_dir, cmode, meta.mtime, depth + 1));
            }
        } else {
            let data = sftp.read(&rpath).await?;
            done_bytes += data.len() as u64;
            match &mut writer {
                ArchiveWriter::Zip(z) => z.add_file(&rel, &data, mtime)?,
                ArchiveWriter::TarGz(t) => t.add_file(&rel, &data, mode, mtime)?,
            }
            let _ = event_tx.send(SessionEvent::TransferProgress {
                label: format!("Архивация (.{}): {rel}", format.extension()),
                done_bytes,
                total_bytes: 0,
            });
            egui_ctx.request_repaint();
        }
    }

    match writer {
        ArchiveWriter::Zip(z) => {
            z.finish()?;
        }
        ArchiveWriter::TarGz(t) => {
            t.finish()?;
        }
    }
    Ok(())
}

async fn archive_many_on_server(
    ssh: &client::Handle<SshClientHandler>,
    sftp: &SftpSession,
    items: &[(String, bool)],
    archive_path: &str,
    format: ArchiveFormat,
    event_tx: &mpsc::Sender<SessionEvent>,
    egui_ctx: &egui::Context,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let parent = parent_remote_path(&items[0].0);
    let all_same_parent = items.iter().all(|(p, _)| parent_remote_path(p) == parent);
    if all_same_parent {
        let quoted_names: Vec<String> = items
            .iter()
            .map(|(p, _)| {
                let n = p.trim_end_matches('/').rsplit('/').next().unwrap_or("");
                shell_quote_single(n)
            })
            .collect();
        let names_arg = quoted_names.join(" ");
        let cmd = match format {
            ArchiveFormat::TarGz => format!(
                "tar -C {} -czf {} {names_arg}",
                shell_quote_single(&parent),
                shell_quote_single(archive_path),
            ),
            ArchiveFormat::Zip => format!(
                "cd {} && (zip -rq {} {names_arg} || python3 -m zipfile -c {} {names_arg})",
                shell_quote_single(&parent),
                shell_quote_single(archive_path),
                shell_quote_single(archive_path),
            ),
        };
        if let Ok((0, _)) = run_exec_status(ssh, &cmd).await {
            return Ok(());
        }
    }

    let tmp_path = std::env::temp_dir().join(format!(
        "rct_srv_arch_{}.{}",
        uuid::Uuid::new_v4().simple(),
        format.extension()
    ));
    build_many_archive_via_sftp(sftp, items, &tmp_path, format, event_tx, egui_ctx).await?;
    let upload_res = upload_file(
        sftp,
        &tmp_path,
        archive_path,
        &format!("Загрузка архива: {archive_path}"),
        event_tx,
        egui_ctx,
    )
    .await;
    let _ = std::fs::remove_file(&tmp_path);
    upload_res
}

#[allow(clippy::too_many_arguments)]
async fn archive_on_server(
    ssh: &client::Handle<SshClientHandler>,
    sftp: &SftpSession,
    remote_path: &str,
    is_dir: bool,
    archive_path: &str,
    format: ArchiveFormat,
    event_tx: &mpsc::Sender<SessionEvent>,
    egui_ctx: &egui::Context,
) -> Result<()> {
    let parent = parent_remote_path(remote_path);
    let name = remote_path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("archive");

    let cmd = match format {
        ArchiveFormat::TarGz => format!(
            "tar -C {} -czf {} {}",
            shell_quote_single(&parent),
            shell_quote_single(archive_path),
            shell_quote_single(name)
        ),
        ArchiveFormat::Zip => format!(
            "cd {} && (zip -rq {} {} || python3 -m zipfile -c {} {})",
            shell_quote_single(&parent),
            shell_quote_single(archive_path),
            shell_quote_single(name),
            shell_quote_single(archive_path),
            shell_quote_single(name)
        ),
    };

    if let Ok((0, _)) = run_exec_status(ssh, &cmd).await {
        return Ok(());
    }

    // Fallback when remote server lacks zip/python3/tar or blocks exec.
    let tmp_path = std::env::temp_dir().join(format!(
        "rct_srv_arch_{}.{}",
        uuid::Uuid::new_v4().simple(),
        format.extension()
    ));
    build_archive_via_sftp(sftp, remote_path, is_dir, &tmp_path, format, event_tx, egui_ctx)
        .await?;
    let upload_res = upload_file(
        sftp,
        &tmp_path,
        archive_path,
        &format!("Загрузка архива: {archive_path}"),
        event_tx,
        egui_ctx,
    )
    .await;
    let _ = std::fs::remove_file(&tmp_path);
    upload_res
}

async fn extract_on_server(
    ssh: &client::Handle<SshClientHandler>,
    archive_path: &str,
    target_dir: &str,
) -> Result<()> {
    let lower = archive_path.to_lowercase();
    let cmd = if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        format!(
            "tar -xzf {} -C {}",
            shell_quote_single(archive_path),
            shell_quote_single(target_dir)
        )
    } else if lower.ends_with(".tar") {
        format!(
            "tar -xf {} -C {}",
            shell_quote_single(archive_path),
            shell_quote_single(target_dir)
        )
    } else if lower.ends_with(".zip") {
        format!(
            "unzip -oq {} -d {} || python3 -m zipfile -e {} {}",
            shell_quote_single(archive_path),
            shell_quote_single(target_dir),
            shell_quote_single(archive_path),
            shell_quote_single(target_dir)
        )
    } else {
        anyhow::bail!("Неподдерживаемый формат архива");
    };

    let (code, stderr) = run_exec_status(ssh, &cmd).await?;
    if code != 0 {
        anyhow::bail!("Код выхода {code}: {}", stderr.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_path_helpers() {
        assert_eq!(join_remote_path("/", "etc"), "/etc");
        assert_eq!(join_remote_path("/var/log", "syslog"), "/var/log/syslog");
        assert_eq!(join_remote_path("/var/log/", "syslog"), "/var/log/syslog");
        assert_eq!(parent_remote_path("/var/log"), "/var");
        assert_eq!(parent_remote_path("/var"), "/");
        assert_eq!(parent_remote_path("/"), "/");
        assert_eq!(shell_quote_single("/tmp/a'b c"), "'/tmp/a'\\''b c'");
    }

    #[test]
    fn live_loopback_ssh_pty_and_sftp() {
        use russh::keys::ssh_key::{LineEnding, PrivateKey};
        use russh::server::{Auth, ChannelOpenHandle, Server as _, Session as ServerSession};
        use russh::{Channel, ChannelId};
        use russh_sftp::protocol::{
            Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status,
            StatusCode, Version,
        };
        use std::collections::HashMap;
        use tokio::net::TcpListener;

        // Deterministic Ed25519 test host key so the test needs no extra rand dependency.
        const TEST_SEED: [u8; 32] = [7u8; 32];
        let ed_key = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&TEST_SEED);
        let host_key = PrivateKey::from(ed_key);
        // Touch LineEnding to avoid unused warning if needed.
        let _ = LineEnding::LF;

        #[derive(Clone)]
        struct TestServer {
            files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
        }

        impl russh::server::Server for TestServer {
            type Handler = TestHandler;

            fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self::Handler {
                TestHandler {
                    channels: Arc::new(Mutex::new(HashMap::new())),
                    pty_channel: None,
                    files: Arc::clone(&self.files),
                }
            }
        }

        struct TestHandler {
            channels: Arc<Mutex<HashMap<ChannelId, Channel<russh::server::Msg>>>>,
            pty_channel: Option<ChannelId>,
            files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
        }

        impl russh::server::Handler for TestHandler {
            type Error = anyhow::Error;

            async fn auth_password(
                &mut self,
                user: &str,
                password: &str,
            ) -> Result<Auth, Self::Error> {
                if user == "tester" && password == "secret123" {
                    Ok(Auth::Accept)
                } else {
                    Ok(Auth::Reject {
                        proceed_with_methods: None,
                        partial_success: false,
                    })
                }
            }

            async fn channel_open_session(
                &mut self,
                channel: Channel<russh::server::Msg>,
                reply: ChannelOpenHandle,
                _session: &mut ServerSession,
            ) -> Result<(), Self::Error> {
                self.channels.lock().unwrap().insert(channel.id(), channel);
                reply.accept().await;
                Ok(())
            }

            async fn pty_request(
                &mut self,
                channel: ChannelId,
                _term: &str,
                _col_width: u32,
                _row_height: u32,
                _pix_width: u32,
                _pix_height: u32,
                _modes: &[(russh::Pty, u32)],
                session: &mut ServerSession,
            ) -> Result<(), Self::Error> {
                self.pty_channel = Some(channel);
                session.channel_success(channel)?;
                Ok(())
            }

            async fn shell_request(
                &mut self,
                channel: ChannelId,
                session: &mut ServerSession,
            ) -> Result<(), Self::Error> {
                session.channel_success(channel)?;
                session.data(channel, b"READY> ".as_slice())?;
                Ok(())
            }

            async fn data(
                &mut self,
                channel: ChannelId,
                data: &[u8],
                session: &mut ServerSession,
            ) -> Result<(), Self::Error> {
                if self.pty_channel == Some(channel) {
                    let mut echoed = b"ECHO:".to_vec();
                    echoed.extend_from_slice(data);
                    session.data(channel, echoed)?;
                }
                Ok(())
            }

            async fn subsystem_request(
                &mut self,
                channel_id: ChannelId,
                name: &str,
                session: &mut ServerSession,
            ) -> Result<(), Self::Error> {
                if name == "sftp" {
                    let ch = self.channels.lock().unwrap().remove(&channel_id).unwrap();
                    let sftp = TestSftp {
                        files: Arc::clone(&self.files),
                        dir_done: false,
                        open_handles: HashMap::new(),
                        next_handle: 1,
                    };
                    session.channel_success(channel_id)?;
                    russh_sftp::server::run(ch.into_stream(), sftp).await;
                } else {
                    session.channel_failure(channel_id)?;
                }
                Ok(())
            }
        }

        struct TestSftp {
            files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
            dir_done: bool,
            open_handles: HashMap<Vec<u8>, (String, bool)>,
            next_handle: u64,
        }

        impl russh_sftp::server::Handler for TestSftp {
            type Error = StatusCode;

            fn unimplemented(&self) -> Self::Error {
                StatusCode::OpUnsupported
            }

            async fn init(
                &mut self,
                _version: u32,
                _extensions: HashMap<String, String>,
            ) -> Result<Version, Self::Error> {
                Ok(Version::new())
            }

            async fn realpath(
                &mut self,
                id: u32,
                _path: SftpString,
            ) -> Result<Name, Self::Error> {
                Ok(Name {
                    id,
                    files: vec![File::dummy("/")],
                })
            }

            async fn opendir(
                &mut self,
                id: u32,
                path: SftpString,
            ) -> Result<Handle, Self::Error> {
                self.dir_done = false;
                Ok(Handle {
                    id,
                    handle: path.into(),
                })
            }

            async fn readdir(
                &mut self,
                id: u32,
                _handle: SftpHandle,
            ) -> Result<Name, Self::Error> {
                if self.dir_done {
                    return Err(StatusCode::Eof);
                }
                self.dir_done = true;
                let files_map = self.files.lock().unwrap();
                let files = files_map
                    .iter()
                    .map(|(k, v)| {
                        let mut attrs = FileAttributes::empty();
                        attrs.size = Some(v.len() as u64);
                        attrs.set_regular(true);
                        File::new(k.trim_start_matches('/').to_owned(), attrs)
                    })
                    .collect();
                Ok(Name { id, files })
            }

            async fn stat(
                &mut self,
                id: u32,
                path: SftpString,
            ) -> Result<russh_sftp::protocol::Attrs, Self::Error> {
                let files_map = self.files.lock().unwrap();
                let bytes = files_map.get(&path).ok_or(StatusCode::NoSuchFile)?;
                let mut attrs = FileAttributes::empty();
                attrs.size = Some(bytes.len() as u64);
                attrs.set_regular(true);
                Ok(russh_sftp::protocol::Attrs { id, attrs })
            }

            async fn open(
                &mut self,
                id: u32,
                filename: SftpString,
                pflags: OpenFlags,
                _attrs: FileAttributes,
            ) -> Result<Handle, Self::Error> {
                let h = format!("h{}", self.next_handle);
                self.next_handle += 1;
                if pflags.contains(OpenFlags::CREATE) {
                    self.files
                        .lock()
                        .unwrap()
                        .insert(filename.clone(), Vec::new());
                }
                self.open_handles
                    .insert(h.as_bytes().to_vec(), (filename, false));
                Ok(Handle {
                    id,
                    handle: h.into(),
                })
            }

            async fn write(
                &mut self,
                id: u32,
                handle: SftpHandle,
                _offset: u64,
                data: Vec<u8>,
            ) -> Result<Status, Self::Error> {
                let (path, _) = self
                    .open_handles
                    .get(handle.as_bytes())
                    .ok_or(StatusCode::NoSuchFile)?;
                self.files
                    .lock()
                    .unwrap()
                    .entry(path.clone())
                    .or_default()
                    .extend_from_slice(&data);
                Ok(Status {
                    id,
                    status_code: StatusCode::Ok,
                    error_message: "Ok".into(),
                    language_tag: "en".into(),
                })
            }

            async fn read(
                &mut self,
                id: u32,
                handle: SftpHandle,
                offset: u64,
                len: u32,
            ) -> Result<Data, Self::Error> {
                let (path, _) = self
                    .open_handles
                    .get(handle.as_bytes())
                    .ok_or(StatusCode::NoSuchFile)?;
                let map = self.files.lock().unwrap();
                let content = map.get(path).ok_or(StatusCode::NoSuchFile)?;
                let start = offset as usize;
                if start >= content.len() {
                    return Err(StatusCode::Eof);
                }
                let end = (start + len as usize).min(content.len());
                Ok(Data {
                    id,
                    data: content[start..end].to_vec(),
                })
            }

            async fn close(
                &mut self,
                id: u32,
                handle: SftpHandle,
            ) -> Result<Status, Self::Error> {
                self.open_handles.remove(handle.as_bytes());
                Ok(Status {
                    id,
                    status_code: StatusCode::Ok,
                    error_message: "Ok".into(),
                    language_tag: "en".into(),
                })
            }
        }

        let rt = tokio::runtime::Runtime::new().unwrap();
        let files = Arc::new(Mutex::new(HashMap::from([(
            "/hello.txt".to_owned(),
            b"hello-sftp".to_vec(),
        )])));

        let port = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let mut server = TestServer {
                files: Arc::clone(&files),
            };
            let mut cfg = russh::server::Config::default();
            cfg.auth_rejection_time = Duration::from_millis(10);
            cfg.auth_rejection_time_initial = Some(Duration::from_millis(0));
            cfg.keys = vec![host_key];
            let cfg = Arc::new(cfg);
            tokio::spawn(async move {
                let _ = server.run_on_socket(cfg, &listener).await;
            });
            port
        });

        let session = SessionHandle::spawn(
            &rt,
            ConnectionParams {
                host: "127.0.0.1".into(),
                port,
                username: "tester".into(),
                password: "secret123".into(),
            },
            egui::Context::default(),
        );

        let mut connected = false;
        let mut saw_dir = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline && (!connected || !saw_dir) {
            if let Ok(ev) = session.event_rx.recv_timeout(Duration::from_millis(100)) {
                match ev {
                    SessionEvent::Connected { .. } => connected = true,
                    SessionEvent::SftpDirLoaded { entries, .. } => {
                        assert!(entries.iter().any(|e| e.name == "hello.txt"));
                        saw_dir = true;
                    }
                    SessionEvent::ConnectError(e) => panic!("unexpected connect error: {e}"),
                    SessionEvent::SftpError(e) => panic!("unexpected sftp error: {e}"),
                    _ => {}
                }
            }
        }
        assert!(connected, "expected SSH connection to succeed");
        assert!(saw_dir, "expected initial SFTP listing");

        // Test PTY roundtrip
        session
            .pty_tx
            .send(PtyCommand::Write(b"ping\n".to_vec()))
            .unwrap();
        let mut saw_echo = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let text = session.pty_parser.lock().unwrap().screen().contents();
            if text.contains("READY>") && text.contains("ECHO:ping") {
                saw_echo = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(saw_echo, "expected PTY shell echo inside vt100 parser");

        // Test SFTP upload & download
        let tmp_dir = std::env::temp_dir().join(format!("rct_sftp_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let up_local = tmp_dir.join("up.txt");
        let down_local = tmp_dir.join("down.txt");
        std::fs::write(&up_local, b"uploaded-payload-2026").unwrap();

        session
            .sftp_tx
            .send(SftpCommand::Upload {
                local_path: up_local,
                remote_path: "/up.txt".into(),
            })
            .unwrap();
        session
            .sftp_tx
            .send(SftpCommand::Download {
                remote_path: "/hello.txt".into(),
                local_path: down_local.clone(),
            })
            .unwrap();

        let mut finished = 0;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && finished < 2 {
            if let Ok(SessionEvent::TransferFinished(_)) =
                session.event_rx.recv_timeout(Duration::from_millis(100))
            {
                finished += 1;
            }
        }
        assert_eq!(finished, 2, "expected upload and download to complete");
        assert_eq!(
            files.lock().unwrap().get("/up.txt").map(|v| v.as_slice()),
            Some(b"uploaded-payload-2026".as_slice())
        );
        assert_eq!(std::fs::read(&down_local).unwrap(), b"hello-sftp");

        let _ = session.pty_tx.send(PtyCommand::Disconnect);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn collect_local_upload_plan_orders_dirs_and_counts_bytes() {
        let root = std::env::temp_dir().join(format!("rct_upplan_{}", uuid::Uuid::new_v4().simple()));
        let sub = root.join("folder");
        let nested = sub.join("nested");
        let empty = sub.join("empty");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&empty).unwrap();

        let top_file = root.join("root.txt");
        let inner_file = nested.join("data.bin");
        std::fs::write(&top_file, b"hello").unwrap();
        std::fs::write(&inner_file, b"0123456789").unwrap();

        let items = vec![(top_file.clone(), false), (sub.clone(), true)];
        let (dirs, files, total_bytes) = collect_local_upload_plan(&items, "/srv/app").unwrap();

        assert_eq!(total_bytes, 15);
        assert_eq!(dirs[0], "/srv/app/folder");
        assert!(dirs.contains(&"/srv/app/folder/empty".to_owned()));
        assert!(dirs.contains(&"/srv/app/folder/nested".to_owned()));
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].1, "/srv/app/root.txt");
        assert_eq!(files[1].1, "/srv/app/folder/nested/data.bin");

        let _ = std::fs::remove_dir_all(&root);
    }
}
