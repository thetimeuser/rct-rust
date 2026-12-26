use crate::brand_icon;
use crate::editor_ui::{self, EditorPaneState, RightPanelTab};
use crate::i18n::Language;
use crate::loader_ui::{self, BtnStyle, IconKind};
use crate::local_fs_ui::{self, LeftPanelTab, LocalFsState, LocalFsUiAction};
use crate::mcp_config::McpConfig;
use crate::mcp_server::{McpRuntimeState, McpServerHandle};
use crate::mcp_ui::{self, McpUiAction, McpUiState};
use crate::media_ui::{self, MediaPreviewState, MediaUiAction};
use crate::profiles::{parse_host_and_port, ProfileStore, ServerProfile};
use crate::settings::AppSettings;
use crate::sftp_ui::{self, format_size, SftpPaneState, SftpUiAction, TransferStatus};
use crate::ssh::{ConnectionParams, PtyCommand, SessionEvent, SessionHandle, SftpCommand};
use crate::temp_cache::TempCache;
use crate::terminal_ui::{self, TerminalWidgetState};
use crate::theme;
use crate::updater::{self, InstallMode, ReleaseInfo};
use crate::win_drag::{self, OutboundDragOutcome, OutboundDragRequest};
use chrono::{DateTime, Local, Utc};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::Instant;
use uuid::Uuid;

enum UpdateEvent {
    UpToDate,
    Available(ReleaseInfo),
    CheckError(String),
    DownloadProgress { done: u64, total: u64 },
    DownloadReady { path: PathBuf },
    DownloadError(String),
}

enum UpdateUiState {
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Downloading {
        release: ReleaseInfo,
        done: u64,
        total: u64,
    },
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveView {
    Profiles,
    Mcp,
    Session(Uuid),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionStatus {
    Connecting,
    Connected,
    Error(String),
    Disconnected(String),
}

enum InAppFileDrag {
    LocalToRemote {
        tab_id: Uuid,
        items: Vec<(PathBuf, String, bool)>,
    },
    RemoteToLocal {
        tab_id: Uuid,
        items: Vec<(String, String, bool)>,
    },
}

enum DirtyConfirmAction {
    CloseTab(Uuid),
    ReconnectTab(Uuid),
    ApplyUpdate(PathBuf),
    ExitApp,
}

struct ActiveSession {
    tab_id: Uuid,
    profile_id: Uuid,
    title: String,
    endpoint: String,
    subtitle: String,
    status: SessionStatus,
    host_key_mismatch: Option<(String, String, String)>,
    split_ratio: f32,
    handle: SessionHandle,
    left_tab: LeftPanelTab,
    last_left_tab: LeftPanelTab,
    left_tab_anim_at: Instant,
    local_fs_state: LocalFsState,
    term_state: TerminalWidgetState,
    editor_state: EditorPaneState,
    last_right_tab: RightPanelTab,
    right_tab_anim_at: Instant,
    media_state: MediaPreviewState,
    sftp_state: SftpPaneState,
    latency_ms: Option<u32>,
    transfer_speed_bps: f64,
    speed_sample: Option<(u64, Instant)>,
}

impl ActiveSession {
    fn poll_events(
        &mut self,
        ctx: &egui::Context,
        temp_cache: &mut TempCache,
        host_key_queue: &mut Vec<(Uuid, crate::ssh::HostKeyPrompt)>,
    ) {
        while let Ok(ev) = self.handle.event_rx.try_recv() {
            match ev {
                SessionEvent::Connected { home_dir } => {
                    self.status = SessionStatus::Connected;
                    self.host_key_mismatch = None;
                    self.sftp_state.current_path = home_dir.clone();
                    self.sftp_state.path_input = home_dir.clone();
                    self.sftp_state.begin_nav(home_dir);
                    self.term_state.request_focus = true;
                }
                SessionEvent::HostKeyMismatch {
                    host_port,
                    expected_fp,
                    actual_fp,
                } => {
                    self.host_key_mismatch = Some((host_port, expected_fp, actual_fp));
                }
                SessionEvent::ConnectError(err) => {
                    self.status = SessionStatus::Error(err);
                    self.sftp_state.loading = false;
                }
                SessionEvent::LatencyUpdated(ms) => {
                    self.latency_ms = Some(ms);
                }
                SessionEvent::DiskFreeUpdated(bytes) => {
                    self.sftp_state.disk_free_bytes = Some(bytes);
                }
                SessionEvent::SftpDirLoaded { path, entries } => {
                    self.sftp_state.on_dir_loaded(path, entries);
                }
                SessionEvent::SftpError(err) => {
                    self.sftp_state.loading = false;
                    self.sftp_state.last_error = Some(err);
                    self.sftp_state.transfer = None;
                    self.transfer_speed_bps = 0.0;
                    self.speed_sample = None;
                }
                SessionEvent::TransferProgress {
                    label,
                    done_bytes,
                    total_bytes,
                } => {
                    let now = Instant::now();
                    if let Some((prev_done, prev_time)) = self.speed_sample {
                        if done_bytes < prev_done {
                            self.speed_sample = Some((done_bytes, now));
                            self.transfer_speed_bps = 0.0;
                        } else {
                            let dt = now.duration_since(prev_time).as_secs_f64();
                            if dt >= 0.15 {
                                let inst = (done_bytes - prev_done) as f64 / dt;
                                self.transfer_speed_bps = if self.transfer_speed_bps > 1.0 {
                                    self.transfer_speed_bps * 0.65 + inst * 0.35
                                } else {
                                    inst
                                };
                                self.speed_sample = Some((done_bytes, now));
                            }
                        }
                    } else {
                        self.speed_sample = Some((done_bytes, now));
                    }

                    self.sftp_state.transfer = Some(TransferStatus {
                        label,
                        done_bytes,
                        total_bytes,
                    });
                    self.sftp_state.last_error = None;
                }
                SessionEvent::TransferFinished(msg) => {
                    self.sftp_state.transfer = None;
                    self.transfer_speed_bps = 0.0;
                    self.speed_sample = None;
                    self.sftp_state.last_notice = Some(msg);
                    self.sftp_state.last_error = None;
                    if self.local_fs_state.is_initialized() {
                        self.local_fs_state.refresh();
                    }
                }
                SessionEvent::EditorFileProgress {
                    remote_path,
                    done_bytes,
                    total_bytes,
                } => {
                    self.editor_state
                        .on_file_progress(&remote_path, done_bytes, total_bytes);
                }
                SessionEvent::EditorFileLoaded {
                    remote_path,
                    content,
                    is_crlf,
                    lossy_utf8,
                } => {
                    self.editor_state
                        .on_file_loaded(remote_path, content, is_crlf, lossy_utf8);
                }
                SessionEvent::EditorFileSaved { remote_path } => {
                    self.editor_state.on_file_saved(&remote_path);
                    self.sftp_state.last_notice = Some(format!("Сохранено: {remote_path}"));
                }
                SessionEvent::EditorError {
                    remote_path,
                    message,
                } => {
                    self.editor_state
                        .on_editor_error(remote_path.as_deref(), message.clone());
                    self.sftp_state.last_error = Some(message);
                }
                SessionEvent::VerifyHostKey(prompt) => {
                    host_key_queue.push((self.tab_id, prompt));
                }
                SessionEvent::PreviewProgress {
                    remote_path,
                    done_bytes,
                    total_bytes,
                } => {
                    self.media_state
                        .on_progress(&remote_path, done_bytes, total_bytes);
                }
                SessionEvent::PreviewReady {
                    remote_path,
                    local_path,
                } => {
                    if let Some(tab) = self
                        .media_state
                        .tabs
                        .iter()
                        .find(|t| t.remote_path == remote_path)
                    {
                        temp_cache.record_cached(
                            self.profile_id,
                            &remote_path,
                            &tab.name,
                            tab.size,
                            tab.mtime,
                            &tab.permissions,
                            local_path.clone(),
                        );
                    }
                    self.media_state.on_ready(&remote_path, local_path, ctx);
                }
                SessionEvent::PreviewError { remote_path, error } => {
                    self.media_state.on_error(&remote_path, error);
                }
                SessionEvent::Disconnected(reason) => {
                    if matches!(
                        self.status,
                        SessionStatus::Connected | SessionStatus::Connecting
                    ) {
                        self.status = SessionStatus::Disconnected(reason);
                    }
                    self.sftp_state.loading = false;
                    self.sftp_state.transfer = None;
                    self.transfer_speed_bps = 0.0;
                    self.speed_sample = None;
                    self.latency_ms = None;
                }
            }
        }
    }

    fn disconnect(&self) {
        let _ = self.handle.pty_tx.send(PtyCommand::Disconnect);
    }
}

struct ProfileFormState {
    editing_id: Option<Uuid>,
    name: String,
    host: String,
    port_text: String,
    username: String,
    password: String,
    show_password: bool,
    error: Option<String>,
}

impl ProfileFormState {
    fn new_empty() -> Self {
        Self {
            editing_id: None,
            name: String::new(),
            host: String::new(),
            port_text: "22".to_owned(),
            username: "root".to_owned(),
            password: String::new(),
            show_password: false,
            error: None,
        }
    }

    fn from_profile(profile: &ServerProfile, decrypted_password: String) -> Self {
        Self {
            editing_id: Some(profile.id),
            name: profile.name.clone(),
            host: profile.host.clone(),
            port_text: profile.port.to_string(),
            username: profile.username.clone(),
            password: decrypted_password,
            show_password: false,
            error: None,
        }
    }
}

pub struct RctApp {
    runtime: Option<tokio::runtime::Runtime>,
    store: ProfileStore,
    store_error: Option<String>,
    settings: AppSettings,
    show_settings_modal: bool,
    snow: crate::snow_ui::SnowOverlay,
    temp_cache: TempCache,
    install_mode: InstallMode,
    mcp_config: McpConfig,
    mcp_state: Arc<McpRuntimeState>,
    mcp_server: Option<McpServerHandle>,
    mcp_ui_state: McpUiState,
    update_state: UpdateUiState,
    update_dismissed: bool,
    update_rx: mpsc::Receiver<UpdateEvent>,
    update_tx: mpsc::Sender<UpdateEvent>,
    sessions: Vec<ActiveSession>,
    active_view: ActiveView,
    profile_search: String,
    focus_profile_search: bool,
    profile_form: Option<ProfileFormState>,
    delete_profile_confirm: Option<(Uuid, String)>,
    confirm_dirty_action: Option<DirtyConfirmAction>,
    pending_host_keys: Vec<(Uuid, crate::ssh::HostKeyPrompt)>,
    banner_notice: Option<String>,
    pending_outbound_drag: Option<(Uuid, OutboundDragRequest)>,
    in_app_drag: Option<InAppFileDrag>,
    inject_primary_release: bool,

    // System tray & always-minimize-to-tray behavior
    tray: crate::tray::SystemTray,
    hwnd_attached: bool,
    hidden_in_tray: bool,
    allow_real_exit: bool,
    tray_anim: Option<TrayAnim>,
    did_shutdown: bool,

    // Smooth transition animations & cached status clock
    last_active_view: ActiveView,
    view_anim_at: Instant,
    cached_clock: (Instant, String),

    // Built-in FPS benchmark (--bench-fps)
    bench_fps: bool,
    bench_out: Option<PathBuf>,
    bench_frames_total: usize,
    bench_last_frame: Option<Instant>,
    bench_frame_ms: Vec<f64>,
    bench_cpu_ms: Vec<f64>,
    bench_started_at: Option<Instant>,
}

enum TrayAnim {
    Hiding {
        started: Instant,
        was_maximized: bool,
    },
    Showing {
        started: Instant,
    },
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn paint_genie_to_tray(ctx: &egui::Context, full: Rect, eased: f32, is_showing: bool) {
    let anchor = Pos2::new(full.max.x - 36.0, full.max.y + 8.0);
    let mini = Rect::from_center_size(
        Pos2::new(anchor.x - 16.0, anchor.y - 12.0),
        Vec2::new(56.0, 34.0),
    );
    let progress = if is_showing { 1.0 - eased } else { eased };

    let cur_min_x = lerp_f32(full.min.x, mini.min.x, progress);
    let cur_min_y = lerp_f32(full.min.y, mini.min.y, progress);
    let cur_max_x = lerp_f32(full.max.x, mini.max.x, progress);
    let cur_max_y = lerp_f32(full.max.y, mini.max.y, progress);
    let ghost = Rect::from_min_max(Pos2::new(cur_min_x, cur_min_y), Pos2::new(cur_max_x, cur_max_y));

    let p = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("rct_genie_tray_anim"),
    ));

    // Soft curved genie suction ribbon pulling the window toward the bottom-right tray
    let mut ribbon = egui::Mesh::default();
    let accent = theme::accent_blue_hover();
    let ribbon_top_col = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), (42.0 * (1.0 - progress * 0.4)) as u8);
    let ribbon_bot_col = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), (110.0 * (0.35 + 0.65 * progress)) as u8);
    let steps = 16usize;
    for i in 0..=steps {
        let s = (i as f32) / (steps as f32);
        // S-curve pinch toward bottom-right tray icon
        let curve = s * s * (3.0 - 2.0 * s);
        let lx = lerp_f32(ghost.min.x, anchor.x - 10.0, curve);
        let rx = lerp_f32(ghost.max.x, anchor.x + 10.0, curve);
        let y = lerp_f32(ghost.min.y, anchor.y, s);
        let col = Color32::from_rgba_unmultiplied(
            lerp_f32(ribbon_top_col.r() as f32, ribbon_bot_col.r() as f32, s) as u8,
            lerp_f32(ribbon_top_col.g() as f32, ribbon_bot_col.g() as f32, s) as u8,
            lerp_f32(ribbon_top_col.b() as f32, ribbon_bot_col.b() as f32, s) as u8,
            lerp_f32(ribbon_top_col.a() as f32, ribbon_bot_col.a() as f32, s) as u8,
        );
        ribbon.colored_vertex(Pos2::new(lx, y), col);
        ribbon.colored_vertex(Pos2::new(rx, y), col);
    }
    for i in 0..steps as u32 {
        let a = i * 2;
        ribbon.add_triangle(a, a + 1, a + 2);
        ribbon.add_triangle(a + 1, a + 3, a + 2);
    }
    p.add(egui::Shape::mesh(ribbon));

    // Crisp shrinking/expanding rounded glass frame
    let bg = theme::bg_surface();
    let frame_a = if is_showing {
        ((1.0 - eased) * 145.0) as u8
    } else {
        (progress * 175.0) as u8
    };
    p.rect_filled(
        ghost,
        CornerRadius::same((6.0 + progress * 10.0) as u8),
        Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), frame_a),
    );
    p.rect_stroke(
        ghost,
        CornerRadius::same((6.0 + progress * 10.0) as u8),
        Stroke::new(
            1.8,
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 220),
        ),
        egui::StrokeKind::Inside,
    );
}

fn ease_out_cubic(started: Instant, duration_secs: f32) -> f32 {
    let t = (started.elapsed().as_secs_f32() / duration_secs).clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn paint_transition_veil(ctx: &egui::Context, rect: Rect, started: Instant, duration_secs: f32) {
    let elapsed = started.elapsed().as_secs_f32();
    if elapsed >= duration_secs || !rect.is_positive() {
        return;
    }
    let eased = ease_out_cubic(started, duration_secs);
    let veil_a = ((1.0 - eased) * 115.0) as u8;
    let p = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique(("rct_anim_veil", rect.min.x as i32, rect.min.y as i32)),
    ));
    let bg = theme::bg_root();
    p.rect_filled(
        rect,
        CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), veil_a),
    );
    let bar_w = rect.width() * eased;
    p.rect_filled(
        Rect::from_min_size(rect.min, Vec2::new(bar_w, 2.0)),
        CornerRadius::same(1),
        Color32::from_rgba_unmultiplied(
            theme::accent_blue_hover().r(),
            theme::accent_blue_hover().g(),
            theme::accent_blue_hover().b(),
            ((1.0 - eased * 0.65) * 230.0) as u8,
        ),
    );
    ctx.request_repaint();
}

impl RctApp {
    pub fn new_with_bench(
        cc: &eframe::CreationContext<'_>,
        bench_fps: bool,
        bench_out: Option<PathBuf>,
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("failed to initialize tokio runtime");

        let (store, store_error) = match ProfileStore::open_default() {
            Ok(s) => (s, None),
            Err(e) => (
                ProfileStore::open_readonly_empty(),
                Some(format!(
                    "Ошибка открытия хранилища профилей (режим только чтение): {e}"
                )),
            ),
        };

        let settings = store
            .data_dir()
            .map(AppSettings::load_from_dir)
            .unwrap_or_default();
        theme::install_theme(&cc.egui_ctx, settings.theme);

        // Immediately open the "Новый профиль" window on first launch when vault is empty.
        let initial_form = if !bench_fps && store.profiles().is_empty() {
            Some(ProfileFormState::new_empty())
        } else {
            None
        };

        let temp_cache = TempCache::new();
        let install_mode = InstallMode::detect();
        let (update_tx, update_rx) = mpsc::channel();

        let data_dir = store
            .data_dir()
            .map(PathBuf::from)
            .unwrap_or_else(ProfileStore::default_data_dir);
        let (mcp_config, mcp_warn) = McpConfig::load_from_dir_checked(&data_dir);
        let mut mcp_ui_state = McpUiState::new(mcp_config.port);
        if let Some(w) = mcp_warn {
            mcp_ui_state.error = Some(w);
        }
        let mcp_state = Arc::new(McpRuntimeState::new(
            data_dir,
            mcp_config.clone(),
            Some(cc.egui_ctx.clone()),
        ));
        let mcp_server = if !bench_fps && mcp_config.enabled {
            McpServerHandle::start(&runtime, Arc::clone(&mcp_state), mcp_config.port).ok()
        } else {
            None
        };

        let tray = if bench_fps {
            crate::tray::SystemTray::disabled()
        } else {
            crate::tray::SystemTray::start(cc.egui_ctx.clone(), settings.language == Language::En)
        };
        let now = Instant::now();
        let clock_str = Local::now().format("%Y-%m-%d %H:%M").to_string();
        let past_anim = now
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or(now);

        let mut app = Self {
            runtime: Some(runtime),
            store,
            store_error,
            settings,
            show_settings_modal: false,
            snow: crate::snow_ui::SnowOverlay::new(),
            temp_cache,
            install_mode,
            mcp_config,
            mcp_state,
            mcp_server,
            mcp_ui_state,
            update_state: UpdateUiState::Idle,
            update_dismissed: false,
            update_rx,
            update_tx,
            sessions: Vec::new(),
            active_view: ActiveView::Profiles,
            profile_search: String::new(),
            focus_profile_search: false,
            profile_form: initial_form,
            delete_profile_confirm: None,
            confirm_dirty_action: None,
            pending_host_keys: Vec::new(),
            banner_notice: None,
            pending_outbound_drag: None,
            in_app_drag: None,
            inject_primary_release: false,
            tray,
            hwnd_attached: false,
            hidden_in_tray: false,
            allow_real_exit: bench_fps,
            tray_anim: None,
            did_shutdown: false,
            last_active_view: ActiveView::Profiles,
            view_anim_at: past_anim,
            cached_clock: (now, clock_str),
            bench_fps,
            bench_out,
            bench_frames_total: 0,
            bench_last_frame: None,
            bench_frame_ms: Vec::with_capacity(200),
            bench_cpu_ms: Vec::with_capacity(200),
            bench_started_at: None,
        };

        if !bench_fps && app.settings.auto_check_updates {
            app.start_update_check(cc.egui_ctx.clone());
        }
        app
    }

    fn rt(&self) -> &tokio::runtime::Runtime {
        self.runtime.as_ref().expect("tokio runtime active")
    }

    fn has_any_dirty_editor(&self) -> bool {
        self.sessions
            .iter()
            .any(|s| s.editor_state.tabs.iter().any(|t| t.is_dirty()))
    }

    fn session_has_dirty_editor(&self, tab_id: Uuid) -> bool {
        self.sessions
            .iter()
            .find(|s| s.tab_id == tab_id)
            .is_some_and(|s| s.editor_state.tabs.iter().any(|t| t.is_dirty()))
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        if !self.tray.is_active() {
            self.allow_real_exit = true;
            self.shutdown_fast();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.hidden_in_tray || matches!(self.tray_anim, Some(TrayAnim::Hiding { .. })) {
            return;
        }
        let egui_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let was_maximized = self.tray.capture_window_state(egui_max);
        self.tray_anim = Some(TrayAnim::Hiding {
            started: Instant::now(),
            was_maximized,
        });
        ctx.request_repaint();
    }

    fn shutdown_fast(&mut self) {
        if self.did_shutdown {
            return;
        }
        self.did_shutdown = true;
        self.hidden_in_tray = true;
        self.tray_anim = None;
        // Hide window and tray icon IMMEDIATELY (<1 ms) so exit never hangs in dark background
        self.tray.hide_main_window();
        self.tray.shutdown();
        if let Some(srv) = self.mcp_server.take() {
            srv.stop();
        }
        for sess in &mut self.sessions {
            sess.media_state.release_all();
            sess.disconnect();
        }
        self.sessions.clear();
        self.temp_cache.cleanup_now();
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }

    fn start_update_check(&mut self, ctx: egui::Context) {
        if matches!(
            self.update_state,
            UpdateUiState::Checking | UpdateUiState::Downloading { .. }
        ) {
            return;
        }
        self.update_state = UpdateUiState::Checking;
        self.update_dismissed = false;
        let tx = self.update_tx.clone();
        std::thread::spawn(move || {
            match updater::fetch_latest_release() {
                Ok(rel) => {
                    if updater::is_newer(&rel.version, updater::CURRENT_VERSION) {
                        let _ = tx.send(UpdateEvent::Available(rel));
                    } else {
                        let _ = tx.send(UpdateEvent::UpToDate);
                    }
                }
                Err(e) => {
                    let _ = tx.send(UpdateEvent::CheckError(e.to_string()));
                }
            }
            ctx.request_repaint();
        });
    }

    fn start_update_download(&mut self, release: ReleaseInfo, ctx: egui::Context) {
        let Some((url, name)) = release.asset_for_mode(&self.install_mode) else {
            self.update_state = UpdateUiState::Error("No compatible asset in release".to_owned());
            return;
        };
        let Some(sums_url) = release.sha256sums_url.clone() else {
            self.update_state = UpdateUiState::Error(
                "В релизе отсутствует файл проверки целостности; обновление отменено".to_owned(),
            );
            return;
        };
        let url = url.to_owned();
        let name = name.to_owned();
        let dest = std::env::temp_dir().join(format!("rct_update_{}_{name}", std::process::id()));
        self.update_state = UpdateUiState::Downloading {
            release: release.clone(),
            done: 0,
            total: 0,
        };
        let tx = self.update_tx.clone();
        std::thread::spawn(move || {
            let res = updater::download_file_with_progress(&url, &dest, |done, total| {
                let _ = tx.send(UpdateEvent::DownloadProgress { done, total });
                ctx.request_repaint();
            });
            match res {
                Ok(()) => {
                    if let Err(e) = updater::verify_asset_sha256(&sums_url, &name, &dest) {
                        let _ = std::fs::remove_file(&dest);
                        let _ = tx.send(UpdateEvent::DownloadError(e.to_string()));
                        ctx.request_repaint();
                        return;
                    }
                    let _ = tx.send(UpdateEvent::DownloadReady { path: dest });
                }
                Err(e) => {
                    let _ = tx.send(UpdateEvent::DownloadError(e.to_string()));
                }
            }
            ctx.request_repaint();
        });
    }

    fn poll_update_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.update_rx.try_recv() {
            match ev {
                UpdateEvent::UpToDate => {
                    self.update_state = UpdateUiState::UpToDate;
                }
                UpdateEvent::Available(rel) => {
                    self.update_state = UpdateUiState::Available(rel);
                    self.update_dismissed = false;
                }
                UpdateEvent::CheckError(e) => {
                    self.update_state = UpdateUiState::Error(e);
                }
                UpdateEvent::DownloadProgress { done, total } => {
                    if let UpdateUiState::Downloading {
                        done: d,
                        total: t,
                        ..
                    } = &mut self.update_state
                    {
                        *d = done;
                        *t = total;
                    }
                }
                UpdateEvent::DownloadReady { path, .. } => {
                    if self.has_any_dirty_editor() {
                        self.hidden_in_tray = false;
                        self.tray_anim = Some(TrayAnim::Showing {
                            started: Instant::now(),
                        });
                        self.tray.restore_main_window();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(
                            self.tray.was_maximized(),
                        ));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        self.confirm_dirty_action = Some(DirtyConfirmAction::ApplyUpdate(path));
                        ctx.request_repaint();
                    } else {
                        self.apply_update_now(&path, ctx);
                    }
                }
                UpdateEvent::DownloadError(e) => {
                    self.update_state = UpdateUiState::Error(e);
                }
            }
        }
    }

    fn save_settings(&self) {
        self.tray.set_english(self.settings.language == Language::En);
        if let Some(dir) = self.store.data_dir() {
            let _ = self.settings.save_to_dir(dir);
        }
    }

    fn connect_profile(&mut self, profile_id: Uuid, ctx: &egui::Context) {
        let Some(profile) = self.store.find(profile_id).cloned() else {
            self.banner_notice = Some("Профиль не найден".to_owned());
            return;
        };
        let password = match self.store.decrypt_password(&profile) {
            Ok(p) => p,
            Err(e) => {
                self.store_error = Some(format!("Не удалось расшифровать пароль: {e}"));
                return;
            }
        };
        let _ = self.store.touch_last_connected(profile.id);

        let params = ConnectionParams {
            host: profile.host.clone(),
            port: profile.port,
            username: profile.username.clone(),
            password,
            known_hosts_dir: self.store.data_dir().map(PathBuf::from),
        };
        let tab_id = Uuid::new_v4();
        let handle = SessionHandle::spawn(self.rt(), params, ctx.clone());
        let subtitle = format!("{}@{}", profile.username, profile.host);
        let session = ActiveSession {
            tab_id,
            profile_id: profile.id,
            title: profile.name.clone(),
            endpoint: profile.endpoint_label(),
            subtitle,
            status: SessionStatus::Connecting,
            host_key_mismatch: None,
            split_ratio: 0.49,
            handle,
            left_tab: LeftPanelTab::Console,
            last_left_tab: LeftPanelTab::Console,
            left_tab_anim_at: Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            local_fs_state: LocalFsState::default(),
            term_state: TerminalWidgetState::default(),
            editor_state: EditorPaneState::default(),
            last_right_tab: RightPanelTab::Files,
            right_tab_anim_at: Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            media_state: MediaPreviewState::default(),
            sftp_state: SftpPaneState::default(),
            latency_ms: None,
            transfer_speed_bps: 0.0,
            speed_sample: None,
        };
        self.sessions.push(session);
        self.active_view = ActiveView::Session(tab_id);
        self.banner_notice = None;
    }

    fn reconnect_tab(&mut self, tab_id: Uuid, ctx: &egui::Context) {
        let Some(pos) = self.sessions.iter().position(|s| s.tab_id == tab_id) else {
            return;
        };
        let profile_id = self.sessions[pos].profile_id;
        self.sessions[pos].disconnect();
        self.sessions.remove(pos);
        self.connect_profile(profile_id, ctx);
    }

    fn close_tab(&mut self, tab_id: Uuid) {
        self.pending_host_keys.retain(|(t, _)| *t != tab_id);
        if let Some(pos) = self.sessions.iter().position(|s| s.tab_id == tab_id) {
            self.sessions[pos].media_state.release_all();
            self.sessions[pos].disconnect();
            self.sessions.remove(pos);
            if self.active_view == ActiveView::Session(tab_id) {
                self.active_view = self
                    .sessions
                    .last()
                    .map(|s| ActiveView::Session(s.tab_id))
                    .unwrap_or(ActiveView::Profiles);
            }
        }
    }

    fn open_edit_profile(&mut self, profile_id: Uuid) {
        if let Some(profile) = self.store.find(profile_id).cloned() {
            match self.store.decrypt_password(&profile) {
                Ok(pw) => {
                    self.profile_form = Some(ProfileFormState::from_profile(&profile, pw));
                }
                Err(e) => {
                    self.store_error = Some(format!("Ошибка расшифровки пароля: {e}"));
                }
            }
        }
    }

    fn handle_frameless_resize(ctx: &egui::Context) {
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if is_maximized {
            return;
        }
        let rect = ctx.content_rect();
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };

        let edge = 5.0;
        let corner = 12.0;
        let near_left = pos.x <= rect.min.x + edge;
        let near_right = pos.x >= rect.max.x - edge;
        let near_top = pos.y <= rect.min.y + edge;
        let near_bottom = pos.y >= rect.max.y - edge;
        let c_left = pos.x <= rect.min.x + corner;
        let c_right = pos.x >= rect.max.x - corner;
        let c_top = pos.y <= rect.min.y + corner;
        let c_bottom = pos.y >= rect.max.y - corner;

        let dir = if (near_left && c_top) || (near_top && c_left) {
            Some((egui::ResizeDirection::NorthWest, egui::CursorIcon::ResizeNwSe))
        } else if (near_right && c_top) || (near_top && c_right) {
            Some((egui::ResizeDirection::NorthEast, egui::CursorIcon::ResizeNeSw))
        } else if (near_left && c_bottom) || (near_bottom && c_left) {
            Some((egui::ResizeDirection::SouthWest, egui::CursorIcon::ResizeNeSw))
        } else if (near_right && c_bottom) || (near_bottom && c_right) {
            Some((egui::ResizeDirection::SouthEast, egui::CursorIcon::ResizeNwSe))
        } else if near_left {
            Some((egui::ResizeDirection::West, egui::CursorIcon::ResizeHorizontal))
        } else if near_right {
            Some((egui::ResizeDirection::East, egui::CursorIcon::ResizeHorizontal))
        } else if near_top {
            Some((egui::ResizeDirection::North, egui::CursorIcon::ResizeVertical))
        } else if near_bottom {
            Some((egui::ResizeDirection::South, egui::CursorIcon::ResizeVertical))
        } else {
            None
        };

        if let Some((resize_dir, cursor)) = dir {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(resize_dir));
            }
        }
    }

    /// Two-tier frameless header matching the attached design mockup:
    /// Tier 1 (34px): R brand + RCT + `>_ SSH · SFTP` pill + drag zone + minimalist window controls
    /// Tier 2 (54px): `[⊞] Профили`, two-line session tabs with bottom accent, `[+]`, search + `+ Новый профиль`
    fn show_top_bar(&mut self, ui: &mut egui::Ui) {
        let mut close_req: Option<Uuid> = None;
        let ctx = ui.ctx().clone();
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

        // ── Tier 1: Frameless Titlebar (34px) ─────────────────────────────────
        egui::Panel::top("win_titlebar")
            .exact_size(34.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_titlebar())
                    .inner_margin(egui::Margin::symmetric(12, 4)),
            )
            .show(ui, |ui| {
                let bar_rect = ui.max_rect();
                let center_y = bar_rect.center().y;

                // Subtle bottom hairline
                ui.painter().line_segment(
                    [
                        Pos2::new(bar_rect.min.x - 12.0, bar_rect.max.y + 3.5),
                        Pos2::new(bar_rect.max.x + 12.0, bar_rect.max.y + 3.5),
                    ],
                    Stroke::new(1.0, theme::border_subtle()),
                );

                // Brand mark (logo.png) + RCT + `>_ SSH · SFTP` pill
                let logo_rect = Rect::from_center_size(
                    Pos2::new(bar_rect.min.x + 12.0, center_y),
                    Vec2::splat(24.0),
                );
                if let Some(tex) = brand_icon::logo_texture(ui.ctx()) {
                    ui.painter().image(
                        tex.id(),
                        logo_rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }

                let rct_pos = Pos2::new(logo_rect.max.x + 6.0, center_y);
                let rct_galley = ui.painter().layout_no_wrap(
                    "RCT".to_owned(),
                    FontId::proportional(15.5),
                    Color32::WHITE,
                );
                let rct_w = rct_galley.size().x;
                ui.painter().text(
                    rct_pos,
                    Align2::LEFT_CENTER,
                    "RCT",
                    FontId::proportional(15.5),
                    Color32::WHITE,
                );

                let pill_x = rct_pos.x + rct_w + 10.0;
                let pill_rect = Rect::from_min_size(
                    Pos2::new(pill_x, center_y - 10.0),
                    Vec2::new(92.0, 20.0),
                );
                let pp = ui.painter_at(pill_rect);
                pp.rect_filled(pill_rect, CornerRadius::same(5), theme::bg_surface_alt());
                pp.rect_stroke(
                    pill_rect,
                    CornerRadius::same(5),
                    Stroke::new(1.0, theme::border_subtle()),
                    egui::StrokeKind::Inside,
                );
                pp.text(
                    pill_rect.center(),
                    Align2::CENTER_CENTER,
                    ">_ SSH · SFTP",
                    FontId::monospace(10.5),
                    theme::text_muted(),
                );

                // Right: minimalist — / □ / × window controls
                let win_btn_w = 34.0;
                let win_btn_h = 24.0;
                let win_gap = 2.0;

                let close_rect = Rect::from_center_size(
                    Pos2::new(bar_rect.max.x - win_btn_w * 0.5, center_y),
                    Vec2::new(win_btn_w, win_btn_h),
                );
                let max_rect = Rect::from_center_size(
                    Pos2::new(close_rect.min.x - win_gap - win_btn_w * 0.5, center_y),
                    Vec2::new(win_btn_w, win_btn_h),
                );
                let min_rect = Rect::from_center_size(
                    Pos2::new(max_rect.min.x - win_gap - win_btn_w * 0.5, center_y),
                    Vec2::new(win_btn_w, win_btn_h),
                );

                let min_resp = ui.interact(
                    min_rect,
                    egui::Id::unique("win_btn_min"),
                    Sense::click(),
                );
                let max_resp = ui.interact(
                    max_rect,
                    egui::Id::unique("win_btn_max"),
                    Sense::click(),
                );
                let close_resp = ui.interact(
                    close_rect,
                    egui::Id::unique("win_btn_close"),
                    Sense::click(),
                );

                // Minimize
                {
                    let p = ui.painter_at(min_rect);
                    if min_resp.hovered() {
                        p.rect_filled(min_rect, CornerRadius::same(5), theme::bg_surface_alt());
                    }
                    let c = min_rect.center();
                    p.line_segment(
                        [Pos2::new(c.x - 5.0, c.y), Pos2::new(c.x + 5.0, c.y)],
                        Stroke::new(
                            1.25,
                            if min_resp.hovered() {
                                theme::palette().text_strong
                            } else {
                                theme::text_muted()
                            },
                        ),
                    );
                }
                // Maximize / Restore
                {
                    let p = ui.painter_at(max_rect);
                    if max_resp.hovered() {
                        p.rect_filled(max_rect, CornerRadius::same(5), theme::bg_surface_alt());
                    }
                    let c = max_rect.center();
                    let col = if max_resp.hovered() {
                        theme::palette().text_strong
                    } else {
                        theme::text_muted()
                    };
                    if is_maximized {
                        let back = Rect::from_center_size(
                            Pos2::new(c.x + 1.5, c.y - 1.5),
                            Vec2::splat(7.5),
                        );
                        let front = Rect::from_center_size(
                            Pos2::new(c.x - 1.5, c.y + 1.5),
                            Vec2::splat(7.5),
                        );
                        p.rect_stroke(back, 1.0, Stroke::new(1.1, col), egui::StrokeKind::Inside);
                        p.rect_filled(
                            front,
                            1.0,
                            if max_resp.hovered() {
                                theme::bg_surface_alt()
                            } else {
                                theme::bg_titlebar()
                            },
                        );
                        p.rect_stroke(front, 1.0, Stroke::new(1.1, col), egui::StrokeKind::Inside);
                    } else {
                        let sq = Rect::from_center_size(c, Vec2::splat(8.5));
                        p.rect_stroke(sq, 1.0, Stroke::new(1.15, col), egui::StrokeKind::Inside);
                    }
                }
                // Close
                {
                    let p = ui.painter_at(close_rect);
                    if close_resp.hovered() {
                        p.rect_filled(close_rect, CornerRadius::same(5), theme::close_hover_bg());
                    }
                    let c = close_rect.center();
                    let col = if close_resp.hovered() {
                        Color32::WHITE
                    } else {
                        theme::text_muted()
                    };
                    let d = 4.3;
                    p.line_segment(
                        [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                        Stroke::new(1.25, col),
                    );
                    p.line_segment(
                        [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                        Stroke::new(1.25, col),
                    );
                }

                if min_resp.clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                if max_resp.clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                }
                if close_resp
                    .on_hover_text(self.settings.language.t(
                        "Свернуть в трей (выход — ПКМ по иконке в трее)",
                        "Minimize to tray (exit via tray right-click menu)",
                    ))
                    .clicked()
                {
                    self.hide_to_tray(&ctx);
                }

                // Drag-to-move zone across the entire remaining titlebar
                let drag_rect = Rect::from_min_max(
                    Pos2::new(bar_rect.min.x, bar_rect.min.y),
                    Pos2::new((min_rect.min.x - 6.0).max(bar_rect.min.x), bar_rect.max.y),
                );
                let drag_resp = ui.interact(
                    drag_rect,
                    egui::Id::unique("titlebar_drag_zone"),
                    Sense::click_and_drag(),
                );
                if drag_resp.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            });

        // ── Tier 2: Session Tabs (full width for 5-6+ open servers) (54px) ────
        egui::Panel::top("session_tabbar")
            .exact_size(54.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_tabbar())
                    .stroke(Stroke::new(1.0, theme::border_subtle()))
                    .inner_margin(egui::Margin::symmetric(12, 7)),
            )
            .show(ui, |ui| {
                let lang = self.settings.language;
                let bar_rect = ui.max_rect();
                let center_y = bar_rect.center().y;

                // ── Left: [⊞ Профили] button ──
                let prof_w = 98.0;
                let prof_h = 34.0;
                let prof_rect = Rect::from_center_size(
                    Pos2::new(bar_rect.min.x + prof_w * 0.5, center_y),
                    Vec2::new(prof_w, prof_h),
                );
                let prof_resp = ui.interact(
                    prof_rect,
                    egui::Id::unique("tabbar_profiles_btn"),
                    Sense::click(),
                );
                let prof_active = self.active_view == ActiveView::Profiles;
                {
                    let p = ui.painter_at(prof_rect);
                    let fill = if prof_active {
                        theme::palette().bg_tab_active
                    } else if prof_resp.hovered() {
                        theme::palette().bg_tab_hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if prof_active {
                        Stroke::new(1.0, theme::accent_blue())
                    } else if prof_resp.hovered() {
                        Stroke::new(1.0, theme::border_strong())
                    } else {
                        Stroke::NONE
                    };
                    if fill != Color32::TRANSPARENT {
                        p.rect_filled(prof_rect, CornerRadius::same(8), fill);
                    }
                    if stroke != Stroke::NONE {
                        p.rect_stroke(prof_rect, CornerRadius::same(8), stroke, egui::StrokeKind::Inside);
                    }
                    let icon_rect = Rect::from_center_size(
                        Pos2::new(prof_rect.min.x + 18.0, center_y),
                        Vec2::splat(14.0),
                    );
                    let col = if prof_active || prof_resp.hovered() {
                        theme::palette().text_strong
                    } else {
                        theme::text_muted()
                    };
                    loader_ui::paint_icon(&p, icon_rect, IconKind::Grid, col);
                    p.text(
                        Pos2::new(icon_rect.max.x + 7.0, center_y),
                        Align2::LEFT_CENTER,
                        lang.t("Профили", "Profiles"),
                        FontId::proportional(13.0),
                        if prof_active || prof_resp.hovered() {
                            theme::palette().text_strong
                        } else {
                            theme::text_primary()
                        },
                    );
                }
                if prof_resp.clicked() {
                    self.active_view = ActiveView::Profiles;
                }

                // ── [🔌 MCP] button with live indicator & agent count badge ──
                let mcp_status = self.mcp_state.status_snapshot();
                let mcp_w = if mcp_status.agents_count > 0 { 96.0 } else { 74.0 };
                let mcp_rect = Rect::from_center_size(
                    Pos2::new(prof_rect.max.x + 6.0 + mcp_w * 0.5, center_y),
                    Vec2::new(mcp_w, prof_h),
                );
                let mcp_resp = ui.interact(
                    mcp_rect,
                    egui::Id::unique("tabbar_mcp_btn"),
                    Sense::click(),
                );
                let mcp_active = self.active_view == ActiveView::Mcp;
                {
                    let p = ui.painter_at(mcp_rect);
                    let fill = if mcp_active {
                        theme::palette().bg_tab_active
                    } else if mcp_resp.hovered() {
                        theme::palette().bg_tab_hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if mcp_active {
                        Stroke::new(1.0, theme::accent_blue())
                    } else if mcp_status.pending_approvals_count > 0 {
                        Stroke::new(1.0, theme::accent_amber())
                    } else if mcp_resp.hovered() {
                        Stroke::new(1.0, theme::border_strong())
                    } else {
                        Stroke::NONE
                    };
                    if fill != Color32::TRANSPARENT {
                        p.rect_filled(mcp_rect, CornerRadius::same(8), fill);
                    }
                    if stroke != Stroke::NONE {
                        p.rect_stroke(mcp_rect, CornerRadius::same(8), stroke, egui::StrokeKind::Inside);
                    }
                    let icon_rect = Rect::from_center_size(
                        Pos2::new(mcp_rect.min.x + 17.0, center_y),
                        Vec2::splat(13.5),
                    );
                    let col = if mcp_status.pending_approvals_count > 0 {
                        theme::accent_amber()
                    } else if mcp_status.running {
                        theme::accent_emerald()
                    } else if mcp_active || mcp_resp.hovered() {
                        theme::palette().text_strong
                    } else {
                        theme::text_muted()
                    };
                    loader_ui::paint_icon(&p, icon_rect, IconKind::Plug, col);
                    p.text(
                        Pos2::new(icon_rect.max.x + 6.0, center_y),
                        Align2::LEFT_CENTER,
                        "MCP",
                        FontId::proportional(13.0),
                        if mcp_active || mcp_resp.hovered() {
                            theme::palette().text_strong
                        } else {
                            theme::text_primary()
                        },
                    );
                    if mcp_status.agents_count > 0 {
                        let badge_rect = Rect::from_center_size(
                            Pos2::new(mcp_rect.max.x - 14.0, center_y),
                            Vec2::new(18.0, 16.0),
                        );
                        p.rect_filled(badge_rect, CornerRadius::same(6), theme::accent_emerald());
                        p.text(
                            badge_rect.center(),
                            Align2::CENTER_CENTER,
                            mcp_status.agents_count.to_string(),
                            FontId::monospace(10.0),
                            Color32::from_rgb(8, 24, 16),
                        );
                    } else if mcp_status.running {
                        p.circle_filled(
                            Pos2::new(mcp_rect.max.x - 10.0, center_y),
                            3.0,
                            theme::accent_emerald(),
                        );
                    }
                }
                if mcp_resp.clicked() {
                    self.active_view = ActiveView::Mcp;
                }

                // Subtle vertical divider
                let div_x = mcp_rect.max.x + 10.0;
                ui.painter().line_segment(
                    [Pos2::new(div_x, center_y - 12.0), Pos2::new(div_x, center_y + 12.0)],
                    Stroke::new(1.0, theme::border_subtle()),
                );

                // ── Middle: Two-line Session Tab Cards + [+] button ──
                let tabs_start_x = div_x + 12.0;
                let tabs_limit_x = (bar_rect.max.x - 6.0).max(tabs_start_x + 40.0);
                let mut cursor_x = tabs_start_x;
                let tab_h = 40.0;
                let title_font = FontId::proportional(12.5);
                let sub_font = FontId::monospace(10.5);

                for sess in &self.sessions {
                    let is_active = self.active_view == ActiveView::Session(sess.tab_id);
                    let dot_color = match sess.status {
                        SessionStatus::Connected => theme::accent_emerald(),
                        SessionStatus::Connecting => theme::accent_amber(),
                        SessionStatus::Error(_) | SessionStatus::Disconnected(_) => theme::accent_red(),
                    };

                    let sub_label = format!("({})", sess.endpoint);
                    let max_text_w = ui.fonts_mut(|f| {
                        let w1 = f
                            .layout_no_wrap(sess.title.clone(), title_font.clone(), Color32::WHITE)
                            .size()
                            .x;
                        let w2 = f
                            .layout_no_wrap(sub_label.clone(), sub_font.clone(), Color32::WHITE)
                            .size()
                            .x;
                        w1.max(w2)
                    });
                    let tab_w = (max_text_w + 76.0).clamp(172.0, 245.0);
                    if cursor_x + tab_w + 38.0 > tabs_limit_x {
                        break;
                    }

                    let tab_rect = Rect::from_min_size(
                        Pos2::new(cursor_x, center_y - tab_h * 0.5),
                        Vec2::new(tab_w, tab_h),
                    );
                    let close_x_rect = Rect::from_center_size(
                        Pos2::new(tab_rect.max.x - 14.0, center_y),
                        Vec2::splat(18.0),
                    );
                    let term_icon_rect = Rect::from_center_size(
                        Pos2::new(close_x_rect.min.x - 11.0, center_y),
                        Vec2::splat(14.0),
                    );

                    let tab_resp = ui.interact(
                        tab_rect,
                        egui::Id::unique(("tab_card", sess.tab_id)),
                        Sense::click(),
                    );
                    let x_resp = ui.interact(
                        close_x_rect,
                        egui::Id::unique(("tab_card_close", sess.tab_id)),
                        Sense::click(),
                    );

                    let tp = ui.painter_at(tab_rect);
                    let bg = if is_active {
                        theme::palette().bg_tab_active
                    } else if tab_resp.hovered() {
                        theme::palette().bg_tab_hover
                    } else {
                        theme::bg_surface()
                    };
                    let stroke = if is_active {
                        Stroke::new(1.0, theme::palette().border_tab_active)
                    } else {
                        Stroke::new(1.0, theme::border_subtle())
                    };
                    tp.rect_filled(tab_rect, CornerRadius::same(9), bg);
                    tp.rect_stroke(tab_rect, CornerRadius::same(9), stroke, egui::StrokeKind::Inside);

                    // Active glowing blue accent line along the bottom of the tab
                    if is_active {
                        let line_y = tab_rect.max.y - 1.5;
                        tp.line_segment(
                            [
                                Pos2::new(tab_rect.min.x + 12.0, line_y),
                                Pos2::new(tab_rect.max.x - 12.0, line_y),
                            ],
                            Stroke::new(2.0, theme::accent_blue_hover()),
                        );
                    }

                    // Glowing status dot
                    let dot_center = Pos2::new(tab_rect.min.x + 15.0, center_y);
                    tp.circle_filled(
                        dot_center,
                        7.0,
                        Color32::from_rgba_unmultiplied(dot_color.r(), dot_color.g(), dot_color.b(), 42),
                    );
                    tp.circle_filled(dot_center, 3.8, dot_color);

                    // Two-line text (title + endpoint)
                    let text_clip = Rect::from_min_max(
                        Pos2::new(tab_rect.min.x + 28.0, tab_rect.min.y + 3.0),
                        Pos2::new(term_icon_rect.min.x - 6.0, tab_rect.max.y - 3.0),
                    );
                    let cp = tp.with_clip_rect(text_clip);
                    cp.text(
                        Pos2::new(text_clip.min.x, center_y - 7.5),
                        Align2::LEFT_CENTER,
                        &sess.title,
                        title_font.clone(),
                        if is_active {
                            theme::palette().text_strong
                        } else {
                            theme::text_primary()
                        },
                    );
                    cp.text(
                        Pos2::new(text_clip.min.x, center_y + 8.0),
                        Align2::LEFT_CENTER,
                        sub_label,
                        sub_font.clone(),
                        theme::text_muted(),
                    );

                    // Mini terminal icon
                    loader_ui::paint_icon(
                        &tp,
                        term_icon_rect,
                        IconKind::Terminal,
                        if is_active {
                            Color32::from_rgb(160, 178, 204)
                        } else {
                            theme::text_muted()
                        },
                    );

                    // Close × button
                    if x_resp.hovered() {
                        tp.rect_filled(
                            close_x_rect,
                            CornerRadius::same(4),
                            Color32::from_rgba_unmultiplied(239, 68, 68, 60),
                        );
                    }
                    let xc = close_x_rect.center();
                    let xcol = if x_resp.hovered() {
                        theme::palette().text_danger
                    } else {
                        theme::text_muted()
                    };
                    tp.line_segment(
                        [Pos2::new(xc.x - 3.5, xc.y - 3.5), Pos2::new(xc.x + 3.5, xc.y + 3.5)],
                        Stroke::new(1.25, xcol),
                    );
                    tp.line_segment(
                        [Pos2::new(xc.x + 3.5, xc.y - 3.5), Pos2::new(xc.x - 3.5, xc.y + 3.5)],
                        Stroke::new(1.25, xcol),
                    );

                    if x_resp.clicked() || tab_resp.middle_clicked() {
                        close_req = Some(sess.tab_id);
                    } else if tab_resp.clicked() {
                        self.active_view = ActiveView::Session(sess.tab_id);
                    }

                    cursor_x += tab_w + 8.0;
                }

                // Square [+] button next to tabs
                if cursor_x + 32.0 <= tabs_limit_x {
                    let plus_rect = Rect::from_center_size(
                        Pos2::new(cursor_x + 16.0, center_y),
                        Vec2::splat(32.0),
                    );
                    let plus_resp = ui
                        .interact(plus_rect, egui::Id::unique("tabbar_plus_btn"), Sense::click())
                        .on_hover_text("Открыть список профилей / создать новое подключение");
                    let pp = ui.painter_at(plus_rect);
                    pp.rect_filled(
                        plus_rect,
                        CornerRadius::same(8),
                        if plus_resp.hovered() {
                            theme::bg_surface_alt()
                        } else {
                            theme::bg_surface()
                        },
                    );
                    pp.rect_stroke(
                        plus_rect,
                        CornerRadius::same(8),
                        Stroke::new(
                            1.0,
                            if plus_resp.hovered() {
                                theme::border_strong()
                            } else {
                                theme::border_subtle()
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    let pc = plus_rect.center();
                    let pcol = if plus_resp.hovered() {
                        Color32::WHITE
                    } else {
                        theme::text_muted()
                    };
                    pp.line_segment(
                        [Pos2::new(pc.x - 4.5, pc.y), Pos2::new(pc.x + 4.5, pc.y)],
                        Stroke::new(1.5, pcol),
                    );
                    pp.line_segment(
                        [Pos2::new(pc.x, pc.y - 4.5), Pos2::new(pc.x, pc.y + 4.5)],
                        Stroke::new(1.5, pcol),
                    );
                    if plus_resp.clicked() {
                        self.active_view = ActiveView::Profiles;
                    }
                }
            });

        if let Some(id) = close_req {
            if self.session_has_dirty_editor(id) {
                self.confirm_dirty_action = Some(DirtyConfirmAction::CloseTab(id));
            } else {
                self.close_tab(id);
            }
        }
    }

    fn show_bottom_status_bar(&mut self, ui: &mut egui::Ui) {
        let lang = self.settings.language;
        if self.cached_clock.0.elapsed() >= std::time::Duration::from_secs(5) {
            self.cached_clock = (
                Instant::now(),
                Local::now().format("%Y-%m-%d %H:%M").to_string(),
            );
        }
        let now_str = self.cached_clock.1.clone();

        let (conn_label, conn_color, ping_ms, speed_text) = match self.active_view {
            ActiveView::Session(tab_id) => {
                if let Some(sess) = self.sessions.iter().find(|s| s.tab_id == tab_id) {
                    let (lbl, col) = match &sess.status {
                        SessionStatus::Connected => (
                            format!(
                                "{} {}",
                                lang.t("Подключено к", "Connected to"),
                                sess.endpoint
                            ),
                            theme::text_muted(),
                        ),
                        SessionStatus::Connecting => (
                            format!(
                                "{} {}...",
                                lang.t("Подключение к", "Connecting to"),
                                sess.endpoint
                            ),
                            theme::accent_amber(),
                        ),
                        SessionStatus::Disconnected(_) => (
                            format!("{}: {}", lang.t("Отключено", "Disconnected"), sess.endpoint),
                            theme::accent_amber(),
                        ),
                        SessionStatus::Error(_) => (
                            format!("{}: {}", lang.t("Ошибка", "Error"), sess.endpoint),
                            theme::accent_red(),
                        ),
                    };
                    let spd = if sess.transfer_speed_bps >= 1.0 {
                        Some(format_speed(sess.transfer_speed_bps))
                    } else if matches!(sess.status, SessionStatus::Connected) {
                        Some("0 B/s".to_owned())
                    } else {
                        None
                    };
                    let ping = if matches!(sess.status, SessionStatus::Connected) {
                        sess.latency_ms
                    } else {
                        None
                    };
                    (lbl, col, ping, spd)
                } else {
                    (lang.t("Готово", "Ready").to_owned(), theme::text_muted(), None, None)
                }
            }
            ActiveView::Mcp => {
                let st = self.mcp_state.status_snapshot();
                let lbl = if st.running {
                    format!(
                        "MCP: 127.0.0.1:{}  •  {}: {}  •  {}: {}",
                        st.bound_port,
                        lang.t("Агентов", "Agents"),
                        st.agents_count,
                        lang.t("Запросов", "Requests"),
                        st.total_requests
                    )
                } else {
                    lang.t("MCP: остановлен", "MCP: stopped").to_owned()
                };
                let col = if st.running {
                    theme::accent_emerald()
                } else {
                    theme::text_muted()
                };
                (lbl, col, None, None)
            }
            ActiveView::Profiles => (
                format!(
                    "{}: {}  •  {}: {}",
                    lang.t("Профилей", "Profiles"),
                    self.store.profiles().len(),
                    lang.t("Сессий", "Sessions"),
                    self.sessions.len()
                ),
                theme::text_muted(),
                None,
                None,
            ),
        };

        egui::Panel::bottom("global_status_bar")
            .exact_size(32.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_statusbar())
                    .inner_margin(egui::Margin::symmetric(14, 5)),
            )
            .show(ui, |ui| {
                let bar_rect = ui.max_rect();
                let center_y = bar_rect.center().y;

                // Crisp 1px top hairline separating the status bar from the floating cards above
                ui.painter().line_segment(
                    [
                        Pos2::new(bar_rect.min.x - 14.0, bar_rect.min.y - 4.5),
                        Pos2::new(bar_rect.max.x + 14.0, bar_rect.min.y - 4.5),
                    ],
                    Stroke::new(1.0, theme::border_subtle()),
                );

                // Right-side deterministic custom-painted SSH console font size control
                let pill_h = 22.0;
                let step_w = 22.0;
                let val_w = 50.0;
                let pill_w = step_w + val_w + step_w;
                let pill_rect = Rect::from_min_size(
                    Pos2::new(bar_rect.max.x - pill_w, center_y - pill_h * 0.5),
                    Vec2::new(pill_w, pill_h),
                );
                let minus_rect = Rect::from_min_size(
                    Pos2::new(pill_rect.min.x, pill_rect.min.y + 1.0),
                    Vec2::new(step_w, pill_h - 2.0),
                );
                let val_rect = Rect::from_min_size(
                    Pos2::new(minus_rect.max.x, pill_rect.min.y + 1.0),
                    Vec2::new(val_w, pill_h - 2.0),
                );
                let plus_rect = Rect::from_min_size(
                    Pos2::new(val_rect.max.x, pill_rect.min.y + 1.0),
                    Vec2::new(step_w, pill_h - 2.0),
                );

                let font_label = lang.t("Шрифт", "Font");
                let label_galley = ui.painter().layout_no_wrap(
                    font_label.to_owned(),
                    FontId::proportional(11.0),
                    theme::text_muted(),
                );
                let label_x = pill_rect.min.x - 8.0 - label_galley.size().x;

                let minus_resp = ui
                    .interact(
                        minus_rect,
                        egui::Id::unique("statusbar_font_minus"),
                        Sense::click(),
                    )
                    .on_hover_text("Уменьшить шрифт консоли (−0.5 px)");
                let val_resp = ui
                    .interact(
                        val_rect,
                        egui::Id::unique("statusbar_font_reset"),
                        Sense::click(),
                    )
                    .on_hover_text("Размер шрифта консоли (клик — сбросить 14.0 px)");
                let plus_resp = ui
                    .interact(
                        plus_rect,
                        egui::Id::unique("statusbar_font_plus"),
                        Sense::click(),
                    )
                    .on_hover_text("Увеличить шрифт консоли (+0.5 px)");

                let pp = ui.painter_at(pill_rect);
                pp.rect_filled(pill_rect, CornerRadius::same(6), theme::bg_surface());
                pp.rect_stroke(
                    pill_rect,
                    CornerRadius::same(6),
                    Stroke::new(1.0, theme::border_subtle()),
                    egui::StrokeKind::Inside,
                );

                // Hover fills
                if minus_resp.hovered() {
                    pp.rect_filled(
                        minus_rect.shrink(1.0),
                        CornerRadius {
                            nw: 5,
                            ne: 0,
                            sw: 5,
                            se: 0,
                        },
                        theme::bg_surface_alt(),
                    );
                }
                if val_resp.hovered() {
                    pp.rect_filled(val_rect.shrink(1.0), CornerRadius::ZERO, theme::bg_surface_alt());
                }
                if plus_resp.hovered() {
                    pp.rect_filled(
                        plus_rect.shrink(1.0),
                        CornerRadius {
                            nw: 0,
                            ne: 5,
                            sw: 0,
                            se: 5,
                        },
                        theme::bg_surface_alt(),
                    );
                }

                // Subtle internal vertical dividers
                pp.line_segment(
                    [
                        Pos2::new(minus_rect.max.x, pill_rect.min.y + 4.0),
                        Pos2::new(minus_rect.max.x, pill_rect.max.y - 4.0),
                    ],
                    Stroke::new(1.0, theme::border_subtle()),
                );
                pp.line_segment(
                    [
                        Pos2::new(val_rect.max.x, pill_rect.min.y + 4.0),
                        Pos2::new(val_rect.max.x, pill_rect.max.y - 4.0),
                    ],
                    Stroke::new(1.0, theme::border_subtle()),
                );

                pp.text(
                    minus_rect.center(),
                    Align2::CENTER_CENTER,
                    "−",
                    FontId::proportional(13.0),
                    if minus_resp.hovered() {
                        theme::palette().text_strong
                    } else {
                        theme::text_primary()
                    },
                );
                pp.text(
                    val_rect.center(),
                    Align2::CENTER_CENTER,
                    format!("{:.1} px", self.settings.terminal_font_size),
                    FontId::monospace(10.5),
                    if val_resp.hovered() {
                        theme::palette().text_strong
                    } else {
                        theme::text_primary()
                    },
                );
                pp.text(
                    plus_rect.center(),
                    Align2::CENTER_CENTER,
                    "+",
                    FontId::proportional(13.0),
                    if plus_resp.hovered() {
                        theme::palette().text_strong
                    } else {
                        theme::text_primary()
                    },
                );

                ui.painter().text(
                    Pos2::new(label_x, center_y),
                    Align2::LEFT_CENTER,
                    font_label,
                    FontId::proportional(11.0),
                    theme::text_muted(),
                );

                let mut font_changed = false;
                if minus_resp.clicked() {
                    self.settings.terminal_font_size =
                        (self.settings.terminal_font_size - 0.5).max(11.0);
                    font_changed = true;
                }
                if val_resp.clicked() && (self.settings.terminal_font_size - 14.0).abs() > 0.01 {
                    self.settings.terminal_font_size = 14.0;
                    font_changed = true;
                }
                if plus_resp.clicked() {
                    self.settings.terminal_font_size =
                        (self.settings.terminal_font_size + 0.5).min(20.0);
                    font_changed = true;
                }
                if font_changed {
                    self.save_settings();
                }

                // Left status info, safely clipped before the font control
                let left_limit_x = (label_x - 14.0).max(bar_rect.min.x);
                let left_rect = Rect::from_min_max(
                    bar_rect.min,
                    Pos2::new(left_limit_x, bar_rect.max.y),
                );
                let mut left_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("statusbar_left_info")
                        .max_rect(left_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                left_ui.set_clip_rect(left_rect.intersect(ui.clip_rect()));
                left_ui.spacing_mut().item_spacing.x = 8.0;

                left_ui.label(egui::RichText::new(conn_label).size(11.0).color(conn_color));

                if let Some(ms) = ping_ms {
                    left_ui.label(egui::RichText::new("•").size(11.0).color(theme::border_strong()));
                    let ping_col = if ms < 80 {
                        theme::accent_emerald()
                    } else if ms < 200 {
                        theme::accent_amber()
                    } else {
                        theme::accent_red()
                    };
                    let ping_txt = match lang {
                        Language::Ru => format!("Пинг: {ms} мс"),
                        Language::En => format!("Ping: {ms} ms"),
                    };
                    left_ui.label(
                        egui::RichText::new(ping_txt)
                            .monospace()
                            .size(11.0)
                            .color(ping_col),
                    );
                }

                if let Some(spd) = speed_text {
                    left_ui.label(egui::RichText::new("•").size(11.0).color(theme::border_strong()));
                    let spd_col = if spd == "0 B/s" {
                        theme::text_muted()
                    } else {
                        theme::accent_blue_hover()
                    };
                    left_ui.label(
                        egui::RichText::new(format!("{}: {spd}", lang.t("Скорость", "Speed")))
                            .size(11.0)
                            .color(spd_col),
                    );
                }

                let mcp_st = self.mcp_state.status_snapshot();
                if mcp_st.running && self.active_view != ActiveView::Mcp {
                    left_ui.label(egui::RichText::new("•").size(11.0).color(theme::border_strong()));
                    let mcp_lbl = if mcp_st.agents_count > 0 {
                        format!("MCP :{} ({})", mcp_st.bound_port, mcp_st.agents_count)
                    } else {
                        format!("MCP :{}", mcp_st.bound_port)
                    };
                    left_ui.label(
                        egui::RichText::new(mcp_lbl)
                            .monospace()
                            .size(10.5)
                            .color(theme::accent_emerald()),
                    );
                }

                left_ui.label(egui::RichText::new("•").size(11.0).color(theme::border_strong()));
                left_ui.label(
                    egui::RichText::new(now_str)
                        .monospace()
                        .size(10.5)
                        .color(theme::text_muted()),
                );
            });
    }

    fn show_profiles_view(&mut self, ui: &mut egui::Ui) {
        let mut connect_req: Option<Uuid> = None;
        let mut edit_req: Option<Uuid> = None;
        let mut delete_req: Option<(Uuid, String)> = None;

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_root())
                    .inner_margin(egui::Margin::same(22)),
            )
            .show(ui, |ui| {
                let lang = self.settings.language;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    ui.heading(
                        egui::RichText::new(lang.t("Профили подключений", "Connection Profiles"))
                            .size(20.0)
                            .strong()
                            .color(theme::text_primary()),
                    );
                    egui::Frame::new()
                        .fill(theme::bg_surface_alt())
                        .stroke(Stroke::new(1.0, theme::border_subtle()))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(7, 2))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(self.store.profiles().len().to_string())
                                    .monospace()
                                    .size(11.5)
                                    .color(theme::text_muted()),
                            );
                        });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if loader_ui::icon_button(
                            ui,
                            IconKind::Settings,
                            lang.t("Настройки", "Settings"),
                            30.0,
                            true,
                            loader_ui::BtnStyle::Default,
                        )
                        .clicked()
                        {
                            self.show_settings_modal = true;
                        }
                        if ui
                            .add_enabled(
                                !self.store.is_readonly(),
                                theme::primary_button_sized(
                                    lang.t("+ Новый профиль", "+ New profile"),
                                    Vec2::new(136.0, 30.0),
                                ),
                            )
                            .clicked()
                        {
                            self.profile_form = Some(ProfileFormState::new_empty());
                        }
                        let search_w = (ui.available_width() - 24.0).clamp(160.0, 260.0);
                        let search_resp = ui.add(
                            egui::TextEdit::singleline(&mut self.profile_search)
                                .hint_text(lang.t(
                                    "Поиск... (Ctrl+K)",
                                    "Search... (Ctrl+K)",
                                ))
                                .margin(egui::Margin {
                                    left: 26,
                                    right: 8,
                                    top: 6,
                                    bottom: 6,
                                })
                                .min_size(Vec2::new(search_w, 30.0))
                                .desired_width(search_w)
                                .align(Align2::LEFT_CENTER),
                        );
                        if self.focus_profile_search {
                            search_resp.request_focus();
                            self.focus_profile_search = false;
                        }
                        let s_icon_rect = Rect::from_center_size(
                            Pos2::new(search_resp.rect.min.x + 14.0, search_resp.rect.center().y),
                            Vec2::splat(13.0),
                        );
                        loader_ui::paint_icon(
                            &ui.painter_at(s_icon_rect),
                            s_icon_rect,
                            IconKind::Search,
                            theme::text_muted(),
                        );
                    });
                });

                if let Some(ref err) = self.store_error {
                    ui.add_space(10.0);
                    egui::Frame::new()
                        .fill(theme::accent_red_bg())
                        .stroke(Stroke::new(1.0, theme::accent_red()))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(err)
                                    .color(Color32::from_rgb(254, 202, 202)),
                            );
                        });
                }

                if let Some(ref notice) = self.banner_notice {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(notice).color(theme::accent_emerald()));
                }

                ui.add_space(16.0);

                let q = self.profile_search.trim().to_lowercase();
                let filtered: Vec<ServerProfile> = self
                    .store
                    .profiles()
                    .iter()
                    .filter(|p| {
                        if q.is_empty() {
                            return true;
                        }
                        p.name.to_lowercase().contains(&q)
                            || p.host.to_lowercase().contains(&q)
                            || p.username.to_lowercase().contains(&q)
                    })
                    .cloned()
                    .collect();

                if filtered.is_empty() {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        theme::card_frame().show(ui, |ui| {
                            ui.set_max_width(460.0);
                            ui.vertical_centered(|ui| {
                                ui.heading(if q.is_empty() {
                                    "Список профилей пуст"
                                } else {
                                    "Ничего не найдено"
                                });
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(if q.is_empty() {
                                        "Добавьте сервер (название, IP, логин и пароль).\nПосле подключения откроется SSH-консоль слева и SFTP-файлы справа."
                                    } else {
                                        "Попробуйте изменить поисковый запрос."
                                    })
                                    .color(theme::text_muted()),
                                );
                                ui.add_space(14.0);
                                if q.is_empty()
                                    && ui
                                        .add(theme::primary_button("+ Создать первый профиль"))
                                        .clicked()
                                {
                                    self.profile_form = Some(ProfileFormState::new_empty());
                                }
                            });
                        });
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("profiles_grid_scroll")
                        .show(ui, |ui| {
                            for profile in &filtered {
                                theme::card_frame().show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.set_min_height(48.0);

                                        // Monogram server avatar
                                        let (av_rect, _) = ui.allocate_exact_size(
                                            Vec2::splat(40.0),
                                            Sense::hover(),
                                        );
                                        let ap = ui.painter_at(av_rect);
                                        ap.rect_filled(
                                            av_rect,
                                            CornerRadius::same(9),
                                            theme::palette().bg_avatar,
                                        );
                                        ap.rect_stroke(
                                            av_rect,
                                            CornerRadius::same(9),
                                            Stroke::new(1.0, theme::border_strong()),
                                            egui::StrokeKind::Inside,
                                        );
                                        let initials: String = profile
                                            .name
                                            .chars()
                                            .filter(|c| c.is_alphanumeric())
                                            .take(2)
                                            .collect::<String>()
                                            .to_uppercase();
                                        let av_label = if initials.is_empty() {
                                            "SS".to_owned()
                                        } else {
                                            initials
                                        };
                                        ap.text(
                                            av_rect.center(),
                                            Align2::CENTER_CENTER,
                                            av_label,
                                            FontId::proportional(13.5),
                                            theme::accent_blue_hover(),
                                        );

                                        ui.add_space(6.0);

                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing.y = 3.0;
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new(&profile.name)
                                                        .size(15.0)
                                                        .strong()
                                                        .color(theme::text_primary()),
                                                );
                                            });
                                            ui.label(
                                                egui::RichText::new(profile.endpoint_label())
                                                    .monospace()
                                                    .size(12.0)
                                                    .color(theme::text_muted()),
                                            );
                                            if let Some(ts) = profile.last_connected_at
                                                && let Some(dt_utc) =
                                                    DateTime::<Utc>::from_timestamp(ts, 0)
                                            {
                                                let local: DateTime<Local> = dt_utc.into();
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "Последнее подключение: {}",
                                                        local.format("%Y-%m-%d %H:%M")
                                                    ))
                                                    .size(11.0)
                                                    .color(theme::text_muted()),
                                                );
                                            }
                                        });

                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                if ui
                                                    .add(theme::danger_button_sized(
                                                        "Удалить",
                                                        Vec2::new(78.0, 30.0),
                                                    ))
                                                    .clicked()
                                                {
                                                    delete_req =
                                                        Some((profile.id, profile.name.clone()));
                                                }
                                                if ui
                                                    .add(theme::regular_button_sized(
                                                        "Изменить",
                                                        Vec2::new(82.0, 30.0),
                                                    ))
                                                    .clicked()
                                                {
                                                    edit_req = Some(profile.id);
                                                }
                                                if ui
                                                    .add(theme::primary_button_sized(
                                                        "Подключиться",
                                                        Vec2::new(118.0, 30.0),
                                                    ))
                                                    .clicked()
                                                {
                                                    connect_req = Some(profile.id);
                                                }
                                            },
                                        );
                                    });
                                });
                                ui.add_space(6.0);
                            }
                        });
                }
            });

        if let Some(id) = connect_req {
            let ctx = ui.ctx().clone();
            self.connect_profile(id, &ctx);
        }
        if let Some(id) = edit_req {
            self.open_edit_profile(id);
        }
        if let Some(del) = delete_req {
            self.delete_profile_confirm = Some(del);
        }
    }

    fn show_session_view(&mut self, ui: &mut egui::Ui, tab_id: Uuid) {
        let Some(pos) = self.sessions.iter().position(|s| s.tab_id == tab_id) else {
            self.active_view = ActiveView::Profiles;
            return;
        };

        let mut reconnect_req = false;
        let mut reset_host_key_req: Option<String> = None;
        let mut edit_profile_req: Option<Uuid> = None;
        let mut open_settings_req = false;
        let outer_modal_open = self.profile_form.is_some()
            || self.delete_profile_confirm.is_some()
            || self.confirm_dirty_action.is_some()
            || !self.pending_host_keys.is_empty()
            || self.show_settings_modal;
        let settings_snapshot = self.settings.clone();

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_root())
                    .inner_margin(egui::Margin {
                        left: 12,
                        right: 12,
                        top: 10,
                        bottom: 12,
                    }),
            )
            .show(ui, |ui| {
                let avail = ui.available_rect_before_wrap();
                let total_w = avail.width().max(1.0);
                let splitter_w = 10.0;
                let usable_w = (total_w - splitter_w).max(2.0);
                let min_left = 300.0_f32.min(usable_w * 0.45);
                let min_right = 360.0_f32.min(usable_w * 0.45);

                let sess = &mut self.sessions[pos];
                let left_w = (usable_w * sess.split_ratio)
                    .clamp(min_left, (usable_w - min_right).max(min_left));

                let left_rect = Rect::from_min_max(
                    avail.min,
                    Pos2::new(avail.min.x + left_w, avail.max.y),
                );
                let splitter_rect = Rect::from_min_max(
                    Pos2::new(left_rect.max.x, avail.min.y),
                    Pos2::new(left_rect.max.x + splitter_w, avail.max.y),
                );
                let right_rect = Rect::from_min_max(
                    Pos2::new(splitter_rect.max.x, avail.min.y),
                    avail.max,
                );

                // Interactive splitter with centered 3-dot grip matching the mockup
                let splitter_resp = ui.interact(
                    splitter_rect,
                    egui::Id::unique(("session_splitter", tab_id)),
                    Sense::click_and_drag(),
                );
                if splitter_resp.hovered() || splitter_resp.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if splitter_resp.dragged()
                    && let Some(pointer) = splitter_resp.interact_pointer_pos()
                {
                    let new_ratio = (pointer.x - avail.min.x) / usable_w;
                    sess.split_ratio = new_ratio.clamp(0.24, 0.76);
                }
                if splitter_resp.double_clicked() {
                    sess.split_ratio = 0.49;
                }

                let active_splitter = splitter_resp.hovered() || splitter_resp.dragged();
                let cx = splitter_rect.center().x;
                let cy = splitter_rect.center().y;
                if active_splitter {
                    ui.painter().line_segment(
                        [
                            Pos2::new(cx, splitter_rect.min.y + 8.0),
                            Pos2::new(cx, splitter_rect.max.y - 8.0),
                        ],
                        Stroke::new(2.0, theme::accent_blue()),
                    );
                }
                for dy in [-8.0, 0.0, 8.0] {
                    ui.painter().circle_filled(
                        Pos2::new(cx, cy + dy),
                        1.6,
                        if active_splitter {
                            theme::accent_blue_hover()
                        } else {
                            theme::border_strong()
                        },
                    );
                }

                let connected = matches!(sess.status, SessionStatus::Connected);
                let any_modal_open = outer_modal_open
                    || sess.sftp_state.has_open_modal()
                    || sess.editor_state.has_open_modal()
                    || sess.local_fs_state.has_open_modal();

                let in_app_drag_active = matches!(
                    self.in_app_drag,
                    Some(InAppFileDrag::LocalToRemote { tab_id: t, .. })
                        | Some(InAppFileDrag::RemoteToLocal { tab_id: t, .. })
                        if t == tab_id
                );
                let lang = self.settings.language;

                // ── Left Pane: Tab switcher (SSH Console | Local Device Files) ──
                let mut left_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("left_ssh_pane", tab_id))
                        .max_rect(left_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                left_ui.set_clip_rect(left_rect.intersect(ui.clip_rect()));

                let local_count = if sess.local_fs_state.is_initialized() {
                    Some(sess.local_fs_state.entries.len())
                } else {
                    None
                };
                local_fs_ui::show_left_panel_tabs(
                    &mut left_ui,
                    egui::Id::unique(("left_panel_tabs", sess.tab_id)),
                    &mut sess.left_tab,
                    local_count,
                    lang,
                );
                if sess.left_tab != sess.last_left_tab {
                    sess.last_left_tab = sess.left_tab;
                    sess.left_tab_anim_at = Instant::now();
                }
                paint_transition_veil(
                    ui.ctx(),
                    Rect::from_min_max(Pos2::new(left_rect.min.x, left_rect.min.y + 38.0), left_rect.max),
                    sess.left_tab_anim_at,
                    0.16,
                );

                match sess.left_tab {
                    LeftPanelTab::Console => {
                        match &sess.status {
                            SessionStatus::Connecting => {
                                egui::Frame::new()
                                    .fill(theme::bg_surface())
                                    .stroke(Stroke::new(1.0, theme::accent_amber()))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(egui::Margin::symmetric(12, 8))
                                    .show(&mut left_ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "Подключение к {}...",
                                                    sess.endpoint
                                                ))
                                                .color(theme::accent_amber()),
                                            );
                                        });
                                    });
                                left_ui.add_space(6.0);
                            }
                            SessionStatus::Error(err) => {
                                let err_msg = err.clone();
                                let mismatch_info = sess.host_key_mismatch.clone();
                                let pid = sess.profile_id;
                                egui::Frame::new()
                                    .fill(theme::accent_red_bg())
                                    .stroke(Stroke::new(1.0, theme::accent_red()))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(egui::Margin::same(10))
                                    .show(&mut left_ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(&err_msg)
                                                .color(Color32::from_rgb(254, 202, 202))
                                                .strong(),
                                        );
                                        if let Some((hp, old_fp, new_fp)) = &mismatch_info {
                                            ui.add_space(4.0);
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "{}: {hp}\n{}: {old_fp}\n{}: {new_fp}",
                                                    lang.t("Сервер", "Server"),
                                                    lang.t("Сохранённый ключ", "Saved key"),
                                                    lang.t("Новый ключ", "New key"),
                                                ))
                                                .monospace()
                                                .size(11.0)
                                                .color(theme::accent_amber()),
                                            );
                                        }
                                        ui.add_space(6.0);
                                        ui.horizontal_wrapped(|ui| {
                                            if let Some((hp, _, _)) = &mismatch_info
                                                && ui
                                                    .add(theme::danger_button(lang.t(
                                                        "Сбросить ключ и переподключиться",
                                                        "Reset key & reconnect",
                                                    )))
                                                    .clicked()
                                            {
                                                reset_host_key_req = Some(hp.clone());
                                            }
                                            if ui
                                                .add(theme::primary_button(lang.t(
                                                    "Переподключить",
                                                    "Reconnect",
                                                )))
                                                .clicked()
                                            {
                                                reconnect_req = true;
                                            }
                                            if ui
                                                .button(lang.t(
                                                    "Редактировать профиль",
                                                    "Edit profile",
                                                ))
                                                .clicked()
                                            {
                                                edit_profile_req = Some(pid);
                                            }
                                        });
                                    });
                                left_ui.add_space(6.0);
                            }
                            SessionStatus::Disconnected(reason) => {
                                let msg = reason.clone();
                                egui::Frame::new()
                                    .fill(theme::bg_surface())
                                    .stroke(Stroke::new(1.0, theme::accent_amber()))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(egui::Margin::same(10))
                                    .show(&mut left_ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(format!("Отключено: {msg}"))
                                                    .color(theme::accent_amber()),
                                            );
                                            if ui
                                                .add(theme::primary_button("Переподключить"))
                                                .clicked()
                                            {
                                                reconnect_req = true;
                                            }
                                        });
                                    });
                                left_ui.add_space(6.0);
                            }
                            SessionStatus::Connected => {}
                        }

                        let hint = match &sess.status {
                            SessionStatus::Connecting => Some("Подключение..."),
                            SessionStatus::Disconnected(_) => Some("Отключено"),
                            SessionStatus::Error(_) => Some("Ошибка соединения"),
                            SessionStatus::Connected => None,
                        };

                        if terminal_ui::show_terminal(
                            &mut left_ui,
                            egui::Id::unique(("term_pane", sess.tab_id)),
                            &sess.handle.pty_parser,
                            &sess.handle.pty_tx,
                            &mut sess.term_state,
                            &sess.subtitle,
                            sess.latency_ms,
                            settings_snapshot.terminal_font_size,
                            connected,
                            any_modal_open,
                            hint,
                            lang,
                        ) {
                            open_settings_req = true;
                        }
                    }
                    LeftPanelTab::LocalFiles => {
                        let local_actions = local_fs_ui::show_local_fs_pane(
                            &mut left_ui,
                            egui::Id::unique(("local_fs_pane", sess.tab_id)),
                            &mut sess.local_fs_state,
                            connected,
                            in_app_drag_active,
                            lang,
                        );
                        for act in local_actions {
                            match act {
                                LocalFsUiAction::UploadToServer(items) => {
                                    let _ = sess.handle.sftp_tx.send(SftpCommand::UploadMany {
                                        items,
                                        remote_parent_dir: sess.sftp_state.current_path.clone(),
                                    });
                                }
                                LocalFsUiAction::StartInAppDrag(items) => {
                                    self.in_app_drag = Some(InAppFileDrag::LocalToRemote {
                                        tab_id: sess.tab_id,
                                        items,
                                    });
                                }
                            }
                        }
                    }
                }

                // ── Right Pane: SFTP Files + Non-Blocking Editor & Media Preview Tabs ──
                let mut right_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("right_sftp_pane", tab_id))
                        .max_rect(right_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                right_ui.set_clip_rect(right_rect.intersect(ui.clip_rect()));

                let has_top_tabs =
                    !sess.editor_state.tabs.is_empty() || !sess.media_state.tabs.is_empty();
                editor_ui::show_right_panel_tabs(
                    &mut right_ui,
                    egui::Id::unique(("right_panel_tabs", sess.tab_id)),
                    &mut sess.editor_state,
                    &mut sess.media_state,
                    sess.sftp_state.entries.len(),
                    lang,
                );
                if sess.editor_state.active_right_tab != sess.last_right_tab {
                    sess.last_right_tab = sess.editor_state.active_right_tab;
                    sess.right_tab_anim_at = Instant::now();
                }
                paint_transition_veil(
                    ui.ctx(),
                    Rect::from_min_max(Pos2::new(right_rect.min.x, right_rect.min.y + 38.0), right_rect.max),
                    sess.right_tab_anim_at,
                    0.16,
                );

                let local_files_visible = sess.left_tab == LeftPanelTab::LocalFiles;
                match sess.editor_state.active_right_tab {
                    RightPanelTab::Files => {
                        let sftp_actions = sftp_ui::show_sftp_pane(
                            &mut right_ui,
                            egui::Id::unique(("sftp_pane", sess.tab_id)),
                            &mut sess.sftp_state,
                            &sess.handle.sftp_tx,
                            &sess.handle.pty_tx,
                            connected,
                            has_top_tabs,
                            local_files_visible,
                            in_app_drag_active,
                            &settings_snapshot,
                            lang,
                        );
                        for action in sftp_actions {
                            match action {
                                SftpUiAction::OpenInEditor(remote_paths) => {
                                    for (i, remote_path) in remote_paths.into_iter().enumerate() {
                                        let switch = i == 0;
                                        // Do not clobber unsaved edits if the file is already open & dirty
                                        if let Some(existing_idx) = sess
                                            .editor_state
                                            .tabs
                                            .iter()
                                            .position(|t| t.remote_path == remote_path)
                                            && sess.editor_state.tabs[existing_idx].is_dirty()
                                        {
                                            if switch {
                                                sess.editor_state.active_right_tab =
                                                    RightPanelTab::Editor(existing_idx);
                                            }
                                            continue;
                                        }
                                        sess.editor_state
                                            .open_or_start_loading(remote_path.clone(), switch);
                                        let _ = sess
                                            .handle
                                            .sftp_tx
                                            .send(SftpCommand::ReadTextFile { remote_path });
                                    }
                                }
                                SftpUiAction::OpenMediaPreview(entry, kind) => {
                                    let lookup = self.temp_cache.lookup_or_prepare(
                                        sess.profile_id,
                                        &entry.full_path,
                                        &entry.name,
                                        entry.size,
                                        entry.mtime,
                                        &entry.permissions_str,
                                    );
                                    let (idx, download_to) = sess.media_state.open_with_cache(
                                        &entry,
                                        kind,
                                        lookup,
                                        ui.ctx(),
                                    );
                                    sess.editor_state.active_right_tab = RightPanelTab::Media(idx);
                                    if let Some(local_path) = download_to {
                                        let _ = sess.handle.sftp_tx.send(
                                            SftpCommand::DownloadTempPreview {
                                                remote_path: entry.full_path,
                                                local_path,
                                            },
                                        );
                                    }
                                }
                                SftpUiAction::StartOutboundDrag(req) => {
                                    self.pending_outbound_drag = Some((sess.tab_id, req));
                                }
                                SftpUiAction::StartInAppDrag(items) => {
                                    self.in_app_drag = Some(InAppFileDrag::RemoteToLocal {
                                        tab_id: sess.tab_id,
                                        items,
                                    });
                                }
                                SftpUiAction::DownloadManyToLocalDir(items) => {
                                    sess.local_fs_state.ensure_initialized();
                                    let _ = sess.handle.sftp_tx.send(
                                        SftpCommand::DownloadManyToDir {
                                            items,
                                            local_parent_dir: sess
                                                .local_fs_state
                                                .current_path
                                                .clone(),
                                        },
                                    );
                                }
                            }
                        }
                    }
                    RightPanelTab::Editor(ed_idx) => {
                        editor_ui::show_editor_pane(
                            &mut right_ui,
                            egui::Id::unique(("editor_pane", sess.tab_id)),
                            &mut sess.editor_state,
                            ed_idx,
                            &sess.handle.sftp_tx,
                            connected,
                            &settings_snapshot,
                        );
                    }
                    RightPanelTab::Media(m_idx) => {
                        if let Some(act) = media_ui::show_media_pane(
                            &mut right_ui,
                            m_idx,
                            &mut sess.media_state,
                            sess.sftp_state.disk_free_bytes,
                            &settings_snapshot,
                            lang,
                        ) {
                            match act {
                                MediaUiAction::BackToFiles => {
                                    sess.editor_state.active_right_tab = RightPanelTab::Files;
                                }
                                MediaUiAction::Reload(remote_path, local_path) => {
                                    if let Some(t) = sess.media_state.tabs.get_mut(m_idx) {
                                        t.release_resources();
                                        t.loading = true;
                                        t.done_bytes = 0;
                                        t.error = None;
                                    }
                                    let _ = sess.handle.sftp_tx.send(
                                        SftpCommand::DownloadTempPreview {
                                            remote_path,
                                            local_path,
                                        },
                                    );
                                }
                                MediaUiAction::Download(remote_path, file_name) => {
                                    sess.sftp_state.spawn_download_picker(
                                        remote_path,
                                        file_name,
                                        ui.ctx().clone(),
                                    );
                                }
                                MediaUiAction::CloseTab(ci) => {
                                    sess.media_state.close_tab(ci);
                                    if sess.media_state.tabs.is_empty() {
                                        sess.editor_state.active_right_tab = RightPanelTab::Files;
                                    } else {
                                        sess.editor_state.active_right_tab = RightPanelTab::Media(
                                            ci.min(sess.media_state.tabs.len() - 1),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }

                // ── In-app Drag & Drop overlay & completion (Local <-> Remote) ──
                let active_drag_for_tab = matches!(
                    self.in_app_drag,
                    Some(InAppFileDrag::LocalToRemote { tab_id: t, .. })
                        | Some(InAppFileDrag::RemoteToLocal { tab_id: t, .. })
                        if t == tab_id
                );
                if active_drag_for_tab {
                    let (primary_down, ptr_pos) = ui.ctx().input(|i| {
                        (
                            i.pointer.primary_down(),
                            i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()),
                        )
                    });
                    let content_rect = ui.ctx().content_rect();
                    let overlay = ui.ctx().layer_painter(egui::LayerId::new(
                        egui::Order::Tooltip,
                        egui::Id::unique("rct_in_app_drag_overlay"),
                    ));

                    if primary_down {
                        if let Some(pos) = ptr_pos {
                            match &self.in_app_drag {
                                Some(InAppFileDrag::LocalToRemote { items, .. }) => {
                                    let over_right = right_rect.contains(pos)
                                        && sess.editor_state.active_right_tab
                                            == RightPanelTab::Files;
                                    if connected
                                        && sess.editor_state.active_right_tab
                                            == RightPanelTab::Files
                                    {
                                        let alpha = if over_right { 52 } else { 20 };
                                        overlay.rect_filled(
                                            right_rect.shrink(3.0),
                                            CornerRadius::same(10),
                                            Color32::from_rgba_unmultiplied(37, 99, 235, alpha),
                                        );
                                        overlay.rect_stroke(
                                            right_rect.shrink(3.0),
                                            CornerRadius::same(10),
                                            Stroke::new(
                                                if over_right { 2.2 } else { 1.2 },
                                                theme::accent_blue_hover(),
                                            ),
                                            egui::StrokeKind::Inside,
                                        );
                                        if over_right {
                                            let drop_lbl = format!(
                                                "{} {}",
                                                lang.t(
                                                    "Отпустите для загрузки в",
                                                    "Drop to upload into"
                                                ),
                                                sess.sftp_state.current_path
                                            );
                                            overlay.text(
                                                right_rect.center(),
                                                Align2::CENTER_CENTER,
                                                drop_lbl,
                                                FontId::proportional(14.5),
                                                theme::palette().text_strong,
                                            );
                                        }
                                    }
                                    let badge = if items.len() == 1 {
                                        format!("↑ {}", items[0].1)
                                    } else {
                                        format!(
                                            "↑ {} {}",
                                            items.len(),
                                            lang.t("объектов", "items")
                                        )
                                    };
                                    let brect = Rect::from_min_size(
                                        pos + Vec2::new(14.0, 14.0),
                                        Vec2::new((badge.len() as f32 * 7.8 + 26.0).clamp(90.0, 320.0), 28.0),
                                    );
                                    overlay.rect_filled(
                                        brect,
                                        CornerRadius::same(7),
                                        Color32::from_rgba_unmultiplied(20, 32, 54, 240),
                                    );
                                    overlay.rect_stroke(
                                        brect,
                                        CornerRadius::same(7),
                                        Stroke::new(1.2, theme::accent_blue_hover()),
                                        egui::StrokeKind::Inside,
                                    );
                                    overlay.text(
                                        brect.center(),
                                        Align2::CENTER_CENTER,
                                        badge,
                                        FontId::proportional(12.5),
                                        Color32::WHITE,
                                    );
                                }
                                Some(InAppFileDrag::RemoteToLocal { items, .. }) => {
                                    // If pointer leaves the app window, fall back seamlessly to Win32 OLE drag!
                                    if !content_rect.shrink(2.0).contains(pos) {
                                        if let Some(InAppFileDrag::RemoteToLocal {
                                            tab_id: t,
                                            items,
                                        }) = self.in_app_drag.take()
                                        {
                                            let out_items = items
                                                .into_iter()
                                                .map(|(remote_path, display_name, is_dir)| {
                                                    crate::win_drag::OutboundDragItem {
                                                        remote_path,
                                                        display_name,
                                                        is_dir,
                                                    }
                                                })
                                                .collect();
                                            self.pending_outbound_drag = Some((
                                                t,
                                                OutboundDragRequest { items: out_items },
                                            ));
                                        }
                                    } else {
                                        let over_left = left_rect.contains(pos)
                                            && sess.left_tab == LeftPanelTab::LocalFiles;
                                        if connected && sess.left_tab == LeftPanelTab::LocalFiles {
                                            let alpha = if over_left { 48 } else { 18 };
                                            overlay.rect_filled(
                                                left_rect.shrink(3.0),
                                                CornerRadius::same(10),
                                                Color32::from_rgba_unmultiplied(
                                                    34, 197, 94, alpha,
                                                ),
                                            );
                                            overlay.rect_stroke(
                                                left_rect.shrink(3.0),
                                                CornerRadius::same(10),
                                                Stroke::new(
                                                    if over_left { 2.2 } else { 1.2 },
                                                    theme::accent_emerald(),
                                                ),
                                                egui::StrokeKind::Inside,
                                            );
                                            if over_left {
                                                let drop_lbl = format!(
                                                    "{} {}",
                                                    lang.t(
                                                        "Отпустите для скачивания в",
                                                        "Drop to download into"
                                                    ),
                                                    sess.local_fs_state.current_path.display()
                                                );
                                                overlay.text(
                                                    left_rect.center(),
                                                    Align2::CENTER_CENTER,
                                                    drop_lbl,
                                                    FontId::proportional(14.0),
                                                    theme::palette().text_strong,
                                                );
                                            }
                                        }
                                        let badge = if items.len() == 1 {
                                            format!("↓ {}", items[0].1)
                                        } else {
                                            format!(
                                                "↓ {} {}",
                                                items.len(),
                                                lang.t("объектов", "items")
                                            )
                                        };
                                        let brect = Rect::from_min_size(
                                            pos + Vec2::new(14.0, 14.0),
                                            Vec2::new((badge.len() as f32 * 7.8 + 26.0).clamp(90.0, 320.0), 28.0),
                                        );
                                        overlay.rect_filled(
                                            brect,
                                            CornerRadius::same(7),
                                            Color32::from_rgba_unmultiplied(16, 40, 32, 240),
                                        );
                                        overlay.rect_stroke(
                                            brect,
                                            CornerRadius::same(7),
                                            Stroke::new(1.2, theme::accent_emerald()),
                                            egui::StrokeKind::Inside,
                                        );
                                        overlay.text(
                                            brect.center(),
                                            Align2::CENTER_CENTER,
                                            badge,
                                            FontId::proportional(12.5),
                                            Color32::WHITE,
                                        );
                                    }
                                }
                                None => {}
                            }
                            ui.ctx().request_repaint();
                        }
                    } else if let Some(drag) = self.in_app_drag.take()
                        && let Some(pos) = ptr_pos
                        && connected
                    {
                        match drag {
                            InAppFileDrag::LocalToRemote { items, .. } => {
                                if right_rect.contains(pos)
                                    && sess.editor_state.active_right_tab == RightPanelTab::Files
                                {
                                    let upload_items =
                                        items.into_iter().map(|(p, _, d)| (p, d)).collect();
                                    let _ = sess.handle.sftp_tx.send(SftpCommand::UploadMany {
                                        items: upload_items,
                                        remote_parent_dir: sess.sftp_state.current_path.clone(),
                                    });
                                }
                            }
                            InAppFileDrag::RemoteToLocal { items, .. } => {
                                if left_rect.contains(pos)
                                    && sess.left_tab == LeftPanelTab::LocalFiles
                                {
                                    sess.local_fs_state.ensure_initialized();
                                    let dl_items =
                                        items.into_iter().map(|(r, _, d)| (r, d)).collect();
                                    let _ = sess.handle.sftp_tx.send(
                                        SftpCommand::DownloadManyToDir {
                                            items: dl_items,
                                            local_parent_dir: sess
                                                .local_fs_state
                                                .current_path
                                                .clone(),
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
            });

        if open_settings_req {
            self.show_settings_modal = true;
        }
        if let Some(hp) = reset_host_key_req {
            if let Some(dir) = self.store.data_dir() {
                if let Err(e) = crate::known_hosts::KnownHostsStore::remove_host_atomic(dir, &hp) {
                    self.store_error = Some(format!("Не удалось сбросить ключ сервера {hp}: {e}"));
                } else {
                    let ctx = ui.ctx().clone();
                    self.reconnect_tab(tab_id, &ctx);
                }
            }
        } else if reconnect_req {
            if self.session_has_dirty_editor(tab_id) {
                self.confirm_dirty_action = Some(DirtyConfirmAction::ReconnectTab(tab_id));
            } else {
                let ctx = ui.ctx().clone();
                self.reconnect_tab(tab_id, &ctx);
            }
        }
        if let Some(pid) = edit_profile_req {
            self.open_edit_profile(pid);
        }
    }

    fn show_settings_modal_ui(&mut self, ui: &mut egui::Ui) {
        if !self.show_settings_modal {
            return;
        }

        let lang = self.settings.language;
        let mut keep_open = true;
        let mut changed = false;
        let mut trigger_check = false;
        let mut trigger_download: Option<ReleaseInfo> = None;

        let modal = egui::Modal::new(egui::Id::unique("rct_settings_modal"))
            .backdrop_color(theme::palette().modal_backdrop)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_surface())
                    .stroke(Stroke::new(1.0, theme::border_strong()))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(22)),
            )
            .show(ui.ctx(), |ui| {
                ui.set_width(440.0);

                ui.heading(
                    egui::RichText::new(lang.t("Настройки приложения", "Application Settings"))
                        .size(18.5)
                        .strong()
                        .color(theme::text_primary()),
                );
                ui.add_space(12.0);

                // Language selector (Русский / English)
                ui.horizontal(|ui| {
                    ui.set_min_height(30.0);
                    ui.label(
                        egui::RichText::new(lang.t("Язык интерфейса:", "Interface language:"))
                            .size(13.0)
                            .color(theme::text_primary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for opt in [Language::En, Language::Ru] {
                            let active = self.settings.language == opt;
                            let btn = if active {
                                theme::primary_button_sized(opt.display_name(), Vec2::new(88.0, 28.0))
                            } else {
                                theme::regular_button_sized(opt.display_name(), Vec2::new(88.0, 28.0))
                            };
                            if ui.add(btn).clicked() && !active {
                                self.settings.language = opt;
                                changed = true;
                            }
                        }
                    });
                });

                ui.add_space(12.0);

                // Visual Theme Picker (Light / Dark preview cards matching mockup)
                ui.label(
                    egui::RichText::new(lang.t("Тема оформления", "Appearance"))
                        .size(13.0)
                        .strong()
                        .color(theme::text_primary()),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let card_w = (440.0 - 12.0) * 0.5;
                    for mode in [crate::settings::AppTheme::Light, crate::settings::AppTheme::Dark] {
                        let active = self.settings.theme == mode;
                        let label = match mode {
                            crate::settings::AppTheme::Light => lang.t("Светлая", "Light"),
                            crate::settings::AppTheme::Dark => lang.t("Тёмная", "Dark"),
                        };
                        if draw_theme_preview_card(ui, mode, label, active, Vec2::new(card_w, 128.0))
                            && !active
                        {
                            self.settings.theme = mode;
                            theme::apply_theme(ui.ctx(), mode);
                            changed = true;
                        }
                    }
                });

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(10.0);

                // Console Font Size
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    ui.label(
                        egui::RichText::new(lang.t(
                            "Размер шрифта SSH-консоли:",
                            "SSH console font size:",
                        ))
                        .size(12.5)
                        .color(theme::text_primary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if ui
                            .add(theme::regular_button_sized("+", Vec2::new(28.0, 26.0)))
                            .clicked()
                        {
                            self.settings.terminal_font_size =
                                (self.settings.terminal_font_size + 0.5).min(20.0);
                            changed = true;
                        }
                        ui.label(
                            egui::RichText::new(format!(
                                "{:.1} px",
                                self.settings.terminal_font_size
                            ))
                            .monospace()
                            .size(12.5)
                            .color(theme::text_primary()),
                        );
                        if ui
                            .add(theme::regular_button_sized("−", Vec2::new(28.0, 26.0)))
                            .clicked()
                        {
                            self.settings.terminal_font_size =
                                (self.settings.terminal_font_size - 0.5).max(11.0);
                            changed = true;
                        }
                    });
                });

                ui.add_space(8.0);
                if ui
                    .checkbox(
                        &mut self.settings.blur_backdrop,
                        egui::RichText::new(lang.t(
                            "Размытие фона при загрузке",
                            "Background blur while loading",
                        ))
                        .size(12.5)
                        .color(theme::text_primary()),
                    )
                    .changed()
                {
                    changed = true;
                }
                if ui
                    .checkbox(
                        &mut self.settings.snow_effect,
                        egui::RichText::new(lang.t(
                            "Анимация снега",
                            "Snowfall animation",
                        ))
                        .size(12.5)
                        .color(theme::text_primary()),
                    )
                    .changed()
                {
                    changed = true;
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(10.0);

                // Updates Section
                let mode_badge = if self.install_mode.is_installed() {
                    lang.t("Установленная", "Installed")
                } else {
                    lang.t("Переносимая", "Portable")
                };
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{}: v{}  •  {mode_badge}",
                            lang.t("Версия", "Version"),
                            updater::CURRENT_VERSION
                        ))
                        .monospace()
                        .size(12.0)
                        .color(theme::text_muted()),
                    );
                });
                ui.add_space(6.0);
                if ui
                    .checkbox(
                        &mut self.settings.auto_check_updates,
                        egui::RichText::new(lang.t(
                            "Автоматически проверять обновления при запуске",
                            "Automatically check for updates on startup",
                        ))
                        .size(12.5)
                        .color(theme::text_primary()),
                    )
                    .changed()
                {
                    changed = true;
                }
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    let is_busy = matches!(
                        self.update_state,
                        UpdateUiState::Checking | UpdateUiState::Downloading { .. }
                    );
                    if loader_ui::icon_button(
                        ui,
                        IconKind::Update,
                        lang.t("Проверить обновления", "Check for updates"),
                        28.0,
                        !is_busy,
                        BtnStyle::Default,
                    )
                    .clicked()
                    {
                        trigger_check = true;
                    }

                    match &self.update_state {
                        UpdateUiState::Idle => {}
                        UpdateUiState::Checking => {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(lang.t("Проверка...", "Checking..."))
                                    .size(12.0)
                                    .color(theme::text_muted()),
                            );
                        }
                        UpdateUiState::UpToDate => {
                            ui.label(
                                egui::RichText::new(lang.t("Последняя версия", "Up to date"))
                                    .size(12.0)
                                    .color(theme::accent_emerald()),
                            );
                        }
                        UpdateUiState::Available(rel) => {
                            if ui
                                .add(theme::primary_button_sized(
                                    &format!(
                                        "{} v{}",
                                        lang.t("Обновить до", "Update to"),
                                        rel.version
                                    ),
                                    Vec2::new(130.0, 28.0),
                                ))
                                .clicked()
                            {
                                trigger_download = Some(rel.clone());
                            }
                        }
                        UpdateUiState::Downloading { done, total, .. } => {
                            let pct = if *total > 0 {
                                format!("{}%", ((*done as f64 / *total as f64) * 100.0).round() as u32)
                            } else {
                                format_size(*done)
                            };
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} {pct}",
                                    lang.t("Загрузка:", "Downloading:")
                                ))
                                .size(12.0)
                                .color(theme::accent_blue_hover()),
                            );
                        }
                        UpdateUiState::Error(e) => {
                            ui.label(
                                egui::RichText::new(e)
                                    .size(11.0)
                                    .color(theme::accent_red()),
                            );
                        }
                    }
                });

                if let Some(dir) = self.store.data_dir() {
                    let dir_str = dir.display().to_string();
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(lang.t("Каталог данных:", "Data directory:"))
                            .size(11.5)
                            .color(theme::text_muted()),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut dir_str.clone())
                                .font(FontId::monospace(11.0))
                                .desired_width((ui.available_width() - 90.0).max(160.0))
                                .interactive(false),
                        );
                        if ui
                            .add(theme::regular_button_sized(
                                lang.t("Копировать", "Copy"),
                                Vec2::new(82.0, 24.0),
                            ))
                            .clicked()
                        {
                            ui.ctx().copy_text(dir_str);
                        }
                    });
                }

                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(theme::primary_button_sized(
                                lang.t("Готово", "Done"),
                                Vec2::new(100.0, 30.0),
                            ))
                            .clicked()
                        {
                            keep_open = false;
                        }
                    });
                });
            });

        if changed {
            self.save_settings();
        }
        if trigger_check {
            self.start_update_check(ui.ctx().clone());
        }
        if let Some(rel) = trigger_download {
            self.start_update_download(rel, ui.ctx().clone());
        }
        if !keep_open || modal.should_close() {
            self.show_settings_modal = false;
        }
    }

    fn show_update_toast(&mut self, ctx: &egui::Context) {
        if self.update_dismissed {
            return;
        }
        let lang = self.settings.language;
        let show = matches!(
            self.update_state,
            UpdateUiState::Available(_) | UpdateUiState::Downloading { .. }
        );
        if !show {
            return;
        }

        let mut start_dl: Option<ReleaseInfo> = None;
        let mut dismiss = false;

        egui::Area::new(egui::Id::unique("rct_update_toast"))
            .order(egui::Order::Foreground)
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -44.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::bg_surface())
                    .stroke(Stroke::new(1.2, theme::accent_blue()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_width(310.0);
                        match &self.update_state {
                            UpdateUiState::Available(rel) => {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{} v{}",
                                            lang.t("Доступно обновление", "Update available"),
                                            rel.version
                                        ))
                                        .strong()
                                        .size(13.5)
                                        .color(theme::palette().text_strong),
                                    );
                                });
                                let mode_note = if self.install_mode.is_installed() {
                                    lang.t(
                                        "Обновятся только изменённые файлы",
                                        "Only changed files will be updated",
                                    )
                                } else {
                                    lang.t(
                                        "Исполняемый файл обновится автоматически",
                                        "The executable will be updated automatically",
                                    )
                                };
                                ui.label(
                                    egui::RichText::new(mode_note)
                                        .size(11.5)
                                        .color(theme::text_muted()),
                                );
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(theme::primary_button_sized(
                                            lang.t("Обновить сейчас", "Update now"),
                                            Vec2::new(132.0, 28.0),
                                        ))
                                        .clicked()
                                    {
                                        start_dl = Some(rel.clone());
                                    }
                                    if ui
                                        .add(theme::regular_button_sized(
                                            lang.t("Позже", "Later"),
                                            Vec2::new(72.0, 28.0),
                                        ))
                                        .clicked()
                                    {
                                        dismiss = true;
                                    }
                                });
                            }
                            UpdateUiState::Downloading {
                                release,
                                done,
                                total,
                            } => {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} v{}...",
                                        lang.t("Загрузка обновления", "Downloading update"),
                                        release.version
                                    ))
                                    .strong()
                                    .size(13.0)
                                    .color(theme::palette().text_strong),
                                );
                                ui.add_space(6.0);
                                let frac = if *total > 0 {
                                    (*done as f32 / *total as f32).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                let txt = if *total > 0 {
                                    format!("{} / {}", format_size(*done), format_size(*total))
                                } else {
                                    format_size(*done)
                                };
                                ui.add(
                                    egui::ProgressBar::new(frac)
                                        .desired_width(282.0)
                                        .text(txt)
                                        .animate(true),
                                );
                            }
                            _ => {}
                        }
                    });
            });

        if dismiss {
            self.update_dismissed = true;
        }
        if let Some(rel) = start_dl {
            self.start_update_download(rel, ctx.clone());
        }
    }

    fn show_profile_form_modal(&mut self, ui: &mut egui::Ui) {
        let Some(mut form) = self.profile_form.take() else {
            return;
        };

        let mut keep_open = true;
        let mut save_action: Option<bool> = None; // Some(connect_after_save)

        let modal = egui::Modal::new(egui::Id::unique("profile_form_modal"))
            .backdrop_color(theme::palette().modal_backdrop)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_surface())
                    .stroke(Stroke::new(1.0, theme::border_strong()))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(22)),
            )
            .show(ui.ctx(), |ui| {
                const FORM_W: f32 = 420.0;
                const GAP: f32 = 8.0;
                ui.set_width(FORM_W);

                let title = if form.editing_id.is_some() {
                    "Редактирование профиля"
                } else {
                    "Новый профиль сервера"
                };
                ui.heading(egui::RichText::new(title).size(19.0).strong());
                ui.label(
                    egui::RichText::new("Данные подключения сохраняются локально.")
                        .size(11.5)
                        .color(theme::text_muted()),
                );
                ui.add_space(12.0);

                // Field: Название профиля
                ui.label(egui::RichText::new("Название профиля").strong().size(12.5));
                ui.add(
                    egui::TextEdit::singleline(&mut form.name)
                        .hint_text("Например: Мой VPS / Production")
                        .min_size(Vec2::new(FORM_W, 28.0))
                        .desired_width(FORM_W)
                        .align(Align2::LEFT_CENTER),
                );
                ui.add_space(8.0);

                // Fields: IP / Хост (316) + gap (8) + Порт (96) = 420
                let host_w = 316.0;
                let port_w = FORM_W - host_w - GAP;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("IP / Хост *").strong().size(12.5));
                        let host_resp = ui.add(
                            egui::TextEdit::singleline(&mut form.host)
                                .hint_text("192.168.1.10 или server.com:2222")
                                .min_size(Vec2::new(host_w, 28.0))
                                .desired_width(host_w)
                                .align(Align2::LEFT_CENTER),
                        );
                        if host_resp.changed() {
                            let parsed_port = form.port_text.trim().parse::<u16>().unwrap_or(22);
                            let (clean_host, extracted_port) =
                                parse_host_and_port(&form.host, parsed_port);
                            if extracted_port != parsed_port && form.host.contains(':') {
                                form.host = clean_host;
                                form.port_text = extracted_port.to_string();
                            }
                        }
                    });
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Порт").strong().size(12.5));
                        ui.add(
                            egui::TextEdit::singleline(&mut form.port_text)
                                .hint_text("22")
                                .min_size(Vec2::new(port_w, 28.0))
                                .desired_width(port_w)
                                .align(Align2::LEFT_CENTER),
                        );
                    });
                });
                ui.add_space(8.0);

                // Field: Логин
                ui.label(egui::RichText::new("Логин *").strong().size(12.5));
                ui.add(
                    egui::TextEdit::singleline(&mut form.username)
                        .hint_text("root / ubuntu / admin")
                        .min_size(Vec2::new(FORM_W, 28.0))
                        .desired_width(FORM_W)
                        .align(Align2::LEFT_CENTER),
                );
                ui.add_space(8.0);

                // Field: Пароль (324) + gap (8) + Показать/Скрыть (88) = 420
                let toggle_w = 88.0;
                let pass_w = FORM_W - toggle_w - GAP;
                ui.label(egui::RichText::new("Пароль").strong().size(12.5));
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    ui.spacing_mut().item_spacing.x = GAP;
                    ui.add(
                        egui::TextEdit::singleline(&mut form.password)
                            .password(!form.show_password)
                            .hint_text("Введите пароль SSH")
                            .min_size(Vec2::new(pass_w, 28.0))
                            .desired_width(pass_w)
                            .align(Align2::LEFT_CENTER),
                    );
                    let toggle_label = if form.show_password {
                        "Скрыть"
                    } else {
                        "Показать"
                    };
                    if ui
                        .add(theme::regular_button_sized(
                            toggle_label,
                            Vec2::new(toggle_w, 28.0),
                        ))
                        .clicked()
                    {
                        form.show_password = !form.show_password;
                    }
                });

                if let Some(ref err) = form.error {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(err).color(theme::accent_red()).size(12.0));
                }

                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.set_min_height(30.0);
                    if ui
                        .add(theme::regular_button_sized("Отмена", Vec2::new(84.0, 30.0)))
                        .clicked()
                    {
                        keep_open = false;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if ui
                            .add(theme::primary_button_sized(
                                "Сохранить и подключиться",
                                Vec2::new(180.0, 30.0),
                            ))
                            .clicked()
                        {
                            save_action = Some(true);
                        }
                        if ui
                            .add(theme::regular_button_sized("Сохранить", Vec2::new(96.0, 30.0)))
                            .clicked()
                        {
                            save_action = Some(false);
                        }
                    });
                });
            });

        if let Some(connect_after) = save_action {
            let fallback_port = form.port_text.trim().parse::<u16>().unwrap_or(0);
            let (host, port) = parse_host_and_port(
                &form.host,
                if fallback_port == 0 { 22 } else { fallback_port },
            );
            let username = form.username.trim().to_owned();
            if host.is_empty() {
                form.error = Some("Укажите IP-адрес или домен сервера.".to_owned());
            } else if username.is_empty() {
                form.error = Some("Укажите логин для входа.".to_owned());
            } else if port == 0 {
                form.error = Some("Порт должен быть числом от 1 до 65535.".to_owned());
            } else {
                let name = if form.name.trim().is_empty() {
                    format!("{username}@{host}")
                } else {
                    form.name.trim().to_owned()
                };
                match self.store.upsert_profile(
                    form.editing_id,
                    name,
                    host,
                    port,
                    username,
                    &form.password,
                ) {
                    Ok(saved) => {
                        keep_open = false;
                        self.store_error = None;
                        self.banner_notice = Some(format!("Профиль «{}» сохранён.", saved.name));
                        if connect_after {
                            let ctx = ui.ctx().clone();
                            self.connect_profile(saved.id, &ctx);
                        }
                    }
                    Err(e) => {
                        form.error = Some(format!("Не удалось сохранить профиль: {e}"));
                    }
                }
            }
        }

        if keep_open && !modal.should_close() {
            self.profile_form = Some(form);
        }
    }

    fn show_delete_profile_modal(&mut self, ui: &mut egui::Ui) {
        let Some((id, name)) = self.delete_profile_confirm.take() else {
            return;
        };
        let mut keep_open = true;
        let modal = egui::Modal::new(egui::Id::unique("delete_profile_modal")).show(ui.ctx(), |ui| {
            ui.set_min_width(320.0);
            ui.heading("Удалить профиль?");
            ui.add_space(6.0);
            ui.label(format!(
                "Профиль «{name}» и его сохранённый пароль будут удалены."
            ));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Отмена").clicked() {
                    keep_open = false;
                }
                if ui.add(theme::danger_button("Удалить")).clicked() {
                    if let Err(e) = self.store.delete_profile(id) {
                        self.store_error = Some(format!("Ошибка удаления профиля: {e}"));
                    }
                    keep_open = false;
                }
            });
        });
        if keep_open && !modal.should_close() {
            self.delete_profile_confirm = Some((id, name));
        }
    }

    fn show_dirty_confirm_modal(&mut self, ui: &mut egui::Ui) {
        let Some(action) = self.confirm_dirty_action.take() else {
            return;
        };
        let lang = self.settings.language;
        let mut keep_open = true;
        let mut proceed = false;
        let modal = egui::Modal::new(egui::Id::unique("rct_dirty_confirm_modal"))
            .backdrop_color(theme::palette().modal_backdrop)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_surface())
                    .stroke(Stroke::new(1.2, theme::accent_amber()))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ui.ctx(), |ui| {
                ui.set_min_width(360.0);
                ui.heading(
                    egui::RichText::new(lang.t("Несохранённые изменения", "Unsaved Changes"))
                        .size(17.0)
                        .strong()
                        .color(theme::palette().text_strong),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(lang.t(
                        "В открытом редакторе есть несохранённые файлы. Продолжить без сохранения?",
                        "There are unsaved files in the editor. Continue without saving?",
                    ))
                    .size(12.5)
                    .color(theme::text_primary()),
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(theme::regular_button(lang.t("Отмена", "Cancel")))
                        .clicked()
                    {
                        keep_open = false;
                    }
                    if ui
                        .add(theme::danger_button(lang.t(
                            "Закрыть без сохранения",
                            "Discard & continue",
                        )))
                        .clicked()
                    {
                        proceed = true;
                        keep_open = false;
                    }
                });
            });
        if proceed {
            let ctx = ui.ctx().clone();
            match action {
                DirtyConfirmAction::CloseTab(id) => self.close_tab(id),
                DirtyConfirmAction::ReconnectTab(id) => self.reconnect_tab(id, &ctx),
                DirtyConfirmAction::ApplyUpdate(path) => self.apply_update_now(&path, &ctx),
                DirtyConfirmAction::ExitApp => {
                    self.allow_real_exit = true;
                    self.shutdown_fast();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        } else if keep_open && !modal.should_close() {
            self.confirm_dirty_action = Some(action);
        }
    }

    fn apply_update_now(&mut self, path: &std::path::Path, ctx: &egui::Context) {
        // Release all open media preview handles before relaunching
        for sess in &mut self.sessions {
            sess.media_state.release_all();
        }
        match updater::apply_update_and_relaunch(&self.install_mode, path) {
            Ok(()) => {
                self.allow_real_exit = true;
                self.shutdown_fast();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => {
                self.update_state = UpdateUiState::Error(e.to_string());
            }
        }
    }

    fn show_host_key_modal(&mut self, ui: &mut egui::Ui) {
        if self.pending_host_keys.is_empty() {
            return;
        }
        let lang = self.settings.language;
        let (tab_id, prompt) = self.pending_host_keys.remove(0);
        let mut decision: Option<bool> = None;

        egui::Modal::new(egui::Id::unique("rct_host_key_modal"))
            .backdrop_color(theme::palette().modal_backdrop)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_surface())
                    .stroke(Stroke::new(1.5, theme::accent_amber()))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(22)),
            )
            .show(ui.ctx(), |ui| {
                ui.set_width(470.0);
                ui.heading(
                    egui::RichText::new(lang.t(
                        "Проверка ключа SSH-сервера",
                        "Verify SSH Host Key",
                    ))
                    .size(17.5)
                    .strong()
                    .color(theme::palette().text_strong),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(lang.t(
                        "Первый вход на этот сервер. Сверьте отпечаток ключа перед подключением:",
                        "First time connecting to this host. Verify the fingerprint before continuing:",
                    ))
                    .size(12.0)
                    .color(theme::text_muted()),
                );
                ui.add_space(8.0);
                egui::Frame::new()
                    .fill(theme::bg_terminal())
                    .stroke(Stroke::new(1.0, theme::border_subtle()))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(444.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "{}: {}",
                                lang.t("Сервер", "Host"),
                                prompt.host_port
                            ))
                            .monospace()
                            .size(12.0)
                            .color(theme::text_primary()),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "{}: {}",
                                lang.t("Алгоритм", "Algorithm"),
                                prompt.algorithm
                            ))
                            .monospace()
                            .size(12.0)
                            .color(theme::text_muted()),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "{}: {}",
                                lang.t("Отпечаток", "Fingerprint"),
                                prompt.fingerprint
                            ))
                            .monospace()
                            .size(11.0)
                            .color(theme::accent_amber()),
                        );
                    });
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(theme::primary_button(lang.t(
                            "Доверять и подключиться",
                            "Trust & connect",
                        )))
                        .clicked()
                    {
                        decision = Some(true);
                    }
                    if ui
                        .add(theme::regular_button(lang.t("Отмена", "Cancel")))
                        .clicked()
                    {
                        decision = Some(false);
                    }
                });
            });

        if let Some(accepted) = decision {
            let _ = prompt.reply_tx.send(accepted);
        } else {
            self.pending_host_keys.insert(0, (tab_id, prompt));
        }
    }
}

fn format_speed(bps: f64) -> String {
    if bps >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", bps / (1024.0 * 1024.0))
    } else if bps >= 1024.0 {
        format!("{:.1} KB/s", bps / 1024.0)
    } else {
        format!("{}/s", format_size(bps.round().max(0.0) as u64))
    }
}

impl eframe::App for RctApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if self.inject_primary_release {
            self.inject_primary_release = false;
            raw_input.events.push(egui::Event::PointerButton {
                pos: raw_input
                    .events
                    .iter()
                    .rev()
                    .find_map(|e| match e {
                        egui::Event::PointerMoved(p) => Some(*p),
                        _ => None,
                    })
                    .unwrap_or(Pos2::ZERO),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }

    fn output_hook(&mut self, ctx: &egui::Context, _output: &mut egui::FullOutput) {
        if let Some((tab_id, req)) = self.pending_outbound_drag.take() {
            match win_drag::execute_outbound_drag(&req) {
                Ok(OutboundDragOutcome::Dropped { items }) => {
                    if let Some(sess) = self.sessions.iter_mut().find(|s| s.tab_id == tab_id) {
                        if items.len() == 1 {
                            let (remote_path, is_dir, local_dest_path) =
                                items.into_iter().next().unwrap();
                            sess.sftp_state.last_notice = Some(format!(
                                "Перетащено → {}",
                                local_dest_path.display()
                            ));
                            if is_dir {
                                let _ = sess.handle.sftp_tx.send(SftpCommand::DownloadDir {
                                    remote_dir: remote_path,
                                    local_dir: local_dest_path,
                                });
                            } else {
                                let _ = sess.handle.sftp_tx.send(SftpCommand::Download {
                                    remote_path,
                                    local_path: local_dest_path,
                                });
                            }
                        } else if !items.is_empty() {
                            let count = items.len();
                            let dest_parent = items[0]
                                .2
                                .parent()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default();
                            sess.sftp_state.last_notice = Some(format!(
                                "Перетащено объектов ({count}) → {dest_parent}"
                            ));
                            for (remote_path, is_dir, local_dest_path) in items {
                                if is_dir {
                                    let _ = sess.handle.sftp_tx.send(SftpCommand::DownloadDir {
                                        remote_dir: remote_path,
                                        local_dir: local_dest_path,
                                    });
                                } else {
                                    let _ = sess.handle.sftp_tx.send(SftpCommand::Download {
                                        remote_path,
                                        local_path: local_dest_path,
                                    });
                                }
                            }
                        }
                    }
                }
                Ok(OutboundDragOutcome::Cancelled) => {}
                Err(e) => {
                    if let Some(sess) = self.sessions.iter_mut().find(|s| s.tab_id == tab_id) {
                        sess.sftp_state.last_error = Some(format!("Ошибка перетаскивания: {e}"));
                    }
                }
            }
            self.inject_primary_release = true;
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ui_start = Instant::now();
        let ctx = ui.ctx().clone();

        if !self.bench_fps && !self.hwnd_attached {
            let hwnd = crate::tray::current_foreground_or_rct_hwnd();
            if hwnd != 0 {
                self.tray.attach_main_hwnd(hwnd);
                self.hwnd_attached = true;
            }
        }

        // Keep tray menu synced with MCP server state
        self.tray
            .set_mcp_running(self.mcp_state.status_snapshot().running);

        // Poll native Windows system tray menu actions
        for cmd in self.tray.poll_commands() {
            match cmd {
                crate::tray::TrayCommand::ShowWindow => {
                    self.hidden_in_tray = false;
                    self.tray_anim = Some(TrayAnim::Showing {
                        started: Instant::now(),
                    });
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    if self.tray.was_maximized() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                    } else {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                }
                crate::tray::TrayCommand::StopMcp => {
                    if let Some(srv) = self.mcp_server.take() {
                        srv.stop();
                    }
                    self.mcp_config.enabled = false;
                    self.save_mcp_config();
                    self.tray.set_mcp_running(false);
                }
                crate::tray::TrayCommand::ExitApp => {
                    if self.has_any_dirty_editor() {
                        self.hidden_in_tray = false;
                        self.tray_anim = Some(TrayAnim::Showing {
                            started: Instant::now(),
                        });
                        self.tray.restore_main_window();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(
                            self.tray.was_maximized(),
                        ));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        self.confirm_dirty_action = Some(DirtyConfirmAction::ExitApp);
                        ctx.request_repaint();
                    } else {
                        self.allow_real_exit = true;
                        self.shutdown_fast();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return;
                    }
                }
            }
        }

        // Intercept Alt+F4 / OS close: minimize to tray only if tray icon is active
        if !self.bench_fps && ctx.input(|i| i.viewport().close_requested()) {
            if self.allow_real_exit || self.tray.exit_requested() {
                self.shutdown_fast();
                return;
            } else if !self.tray.is_active() {
                if self.has_any_dirty_editor() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    self.confirm_dirty_action = Some(DirtyConfirmAction::ExitApp);
                    ctx.request_repaint();
                } else {
                    self.shutdown_fast();
                    return;
                }
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_to_tray(&ctx);
            }
        }

        let is_minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let mut paused_hidden = self.hidden_in_tray || is_minimized;

        // Auto-restore window from tray if an MCP agent is waiting for manual command approval!
        if paused_hidden && self.mcp_state.has_pending_approval() {
            self.hidden_in_tray = false;
            self.tray_anim = Some(TrayAnim::Showing {
                started: Instant::now(),
            });
            self.tray.restore_main_window();
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(
                self.tray.was_maximized(),
            ));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
            paused_hidden = false;
        }

        theme::enforce_theme(&ctx, self.settings.theme);
        Self::handle_frameless_resize(&ctx);

        for sess in &mut self.sessions {
            sess.poll_events(&ctx, &mut self.temp_cache, &mut self.pending_host_keys);
        }
        self.poll_update_events(&ctx);

        // If hidden in tray, skip painting heavy effects / animations for near-zero CPU/GPU load
        if paused_hidden {
            return;
        }

        // Global Ctrl+K shortcut -> jump to Profiles and focus search (leave Ctrl+K to SSH shell when active)
        let any_modal = self.profile_form.is_some()
            || self.delete_profile_confirm.is_some()
            || self.confirm_dirty_action.is_some()
            || !self.pending_host_keys.is_empty()
            || self.show_settings_modal;
        let in_live_console = matches!(
            self.active_view,
            ActiveView::Session(tid)
                if self.sessions.iter().any(|s| {
                    s.tab_id == tid
                        && s.left_tab == LeftPanelTab::Console
                        && matches!(s.status, SessionStatus::Connected)
                })
        );
        if !any_modal
            && !in_live_console
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K))
        {
            self.active_view = ActiveView::Profiles;
            self.focus_profile_search = true;
        }

        // Detect view changes for smooth 180ms transition animation
        if self.active_view != self.last_active_view {
            self.last_active_view = self.active_view;
            self.view_anim_at = Instant::now();
        }

        self.show_top_bar(ui);
        self.show_bottom_status_bar(ui);

        let content_rect = ui.available_rect_before_wrap();
        match self.active_view {
            ActiveView::Profiles => self.show_profiles_view(ui),
            ActiveView::Mcp => self.show_mcp_view(ui),
            ActiveView::Session(tab_id) => self.show_session_view(ui, tab_id),
        }
        paint_transition_veil(&ctx, content_rect, self.view_anim_at, 0.18);

        self.snow.paint(&ctx, self.settings.snow_effect, paused_hidden || self.tray_anim.is_some());
        self.show_profile_form_modal(ui);
        self.show_delete_profile_modal(ui);
        self.show_dirty_confirm_modal(ui);
        self.show_host_key_modal(ui);
        self.show_settings_modal_ui(ui);
        mcp_ui::show_mcp_approval_modal(ui, &self.mcp_state, self.settings.language);
        self.show_update_toast(&ctx);

        // Drive macOS-style genie minimize/restore animation to & from the system tray
        if let Some(anim) = self.tray_anim.as_ref() {
            let full = ctx.content_rect();
            match *anim {
                TrayAnim::Hiding {
                    started,
                    was_maximized,
                } => {
                    let t = (started.elapsed().as_secs_f32() / 0.21).clamp(0.0, 1.0);
                    let eased = t * t * (3.0 - 2.0 * t);
                    let alpha = ((1.0 - eased) * 255.0).round() as u8;
                    self.tray.set_window_alpha(alpha);
                    if !was_maximized {
                        self.tray
                            .offset_window_from_saved((eased * 22.0) as i32, (eased * 32.0) as i32);
                    }
                    paint_genie_to_tray(&ctx, full, eased, false);
                    if t >= 1.0 {
                        self.tray_anim = None;
                        self.hidden_in_tray = true;
                        self.tray.hide_main_window();
                        self.tray.restore_saved_position();
                        self.tray.clear_window_layered();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    } else {
                        ctx.request_repaint();
                    }
                }
                TrayAnim::Showing { started } => {
                    let t = (started.elapsed().as_secs_f32() / 0.17).clamp(0.0, 1.0);
                    let eased = 1.0 - (1.0 - t).powi(3);
                    let alpha = (eased * 255.0).round().clamp(1.0, 255.0) as u8;
                    self.tray.set_window_alpha(alpha);
                    paint_genie_to_tray(&ctx, full, eased, true);
                    if t >= 1.0 {
                        self.tray.clear_window_layered();
                        self.tray_anim = None;
                    } else {
                        ctx.request_repaint();
                    }
                }
            }
        }

        // Crisp 1px outer frame border around the frameless window when not maximized
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if !is_maximized {
            let border_painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("window_outer_border"),
            ));
            border_painter.rect_stroke(
                ctx.content_rect(),
                CornerRadius::ZERO,
                Stroke::new(1.0, theme::border_strong()),
                egui::StrokeKind::Inside,
            );
        }

        // Built-in FPS & CPU frame benchmark (--bench-fps)
        if self.bench_fps {
            let cpu_ms = ui_start.elapsed().as_secs_f64() * 1000.0;
            let now = Instant::now();
            self.bench_frames_total += 1;

            // Warm up 15 frames, then measure 180 frames with snow + animated view switches
            const WARMUP: usize = 15;
            const MEASURE: usize = 180;
            if self.bench_frames_total == WARMUP {
                self.bench_started_at = Some(now);
                self.bench_last_frame = Some(now);
            } else if self.bench_frames_total > WARMUP {
                if let Some(prev) = self.bench_last_frame {
                    self.bench_frame_ms
                        .push(now.duration_since(prev).as_secs_f64() * 1000.0);
                    self.bench_cpu_ms.push(cpu_ms);
                }
                self.bench_last_frame = Some(now);
                let m = self.bench_frame_ms.len();
                if m == 45 || m == 135 {
                    self.active_view = ActiveView::Mcp;
                } else if m == 90 {
                    self.active_view = ActiveView::Profiles;
                }
                if m >= MEASURE {
                    let elapsed_s = self
                        .bench_started_at
                        .map(|s| now.duration_since(s).as_secs_f64())
                        .unwrap_or(1.0)
                        .max(0.001);
                    let avg_fps = (m as f64) / elapsed_s;
                    let avg_frame_ms =
                        self.bench_frame_ms.iter().sum::<f64>() / (m as f64).max(1.0);
                    let avg_cpu_ms = self.bench_cpu_ms.iter().sum::<f64>() / (m as f64).max(1.0);
                    let mut sf = self.bench_frame_ms.clone();
                    sf.sort_by(|a, b| a.total_cmp(b));
                    let p95_frame_ms = sf[((m as f64 * 0.95) as usize).min(m - 1)];
                    let mut sc = self.bench_cpu_ms.clone();
                    sc.sort_by(|a, b| a.total_cmp(b));
                    let p95_cpu_ms = sc[((m as f64 * 0.95) as usize).min(m - 1)];
                    let report = format!(
                        "frames={m}\nelapsed_s={elapsed_s:.3}\navg_fps={avg_fps:.2}\navg_frame_ms={avg_frame_ms:.2}\np95_frame_ms={p95_frame_ms:.2}\navg_cpu_ui_ms={avg_cpu_ms:.3}\np95_cpu_ui_ms={p95_cpu_ms:.3}\n"
                    );
                    if let Some(ref out_path) = self.bench_out {
                        let _ = std::fs::write(out_path, &report);
                    }
                    eprintln!("{report}");
                    self.allow_real_exit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
            }
            ctx.request_repaint();
        }
    }
}

impl RctApp {
    fn save_mcp_config(&mut self) {
        self.mcp_state.reload_config(self.mcp_config.clone());
        if let Some(dir) = self.store.data_dir() {
            let _ = self.mcp_config.save_to_dir(dir);
        }
    }

    fn show_mcp_view(&mut self, ui: &mut egui::Ui) {
        let action = mcp_ui::show_mcp_view(
            ui,
            &mut self.mcp_ui_state,
            &mut self.mcp_config,
            &self.mcp_state,
            &self.store,
            self.settings.language,
        );
        match action {
            McpUiAction::None => {}
            McpUiAction::SaveConfig => {
                self.save_mcp_config();
            }
            McpUiAction::StopServer => {
                if let Some(srv) = self.mcp_server.take() {
                    srv.stop();
                }
                self.mcp_config.enabled = false;
                self.save_mcp_config();
            }
            McpUiAction::StartServer => {
                if let Some(srv) = self.mcp_server.take() {
                    srv.stop();
                }
                self.mcp_config.enabled = true;
                self.save_mcp_config();
                match McpServerHandle::start(
                    self.rt(),
                    Arc::clone(&self.mcp_state),
                    self.mcp_config.port,
                ) {
                    Ok(h) => {
                        self.mcp_server = Some(h);
                        self.mcp_ui_state.error = None;
                    }
                    Err(e) => {
                        self.mcp_config.enabled = false;
                        self.mcp_ui_state.error = Some(e.to_string());
                        self.save_mcp_config();
                    }
                }
            }
            McpUiAction::RestartServer(port) => {
                if let Some(srv) = self.mcp_server.take() {
                    srv.stop();
                }
                self.mcp_config.port = port;
                self.mcp_config.enabled = true;
                self.save_mcp_config();
                match McpServerHandle::start(self.rt(), Arc::clone(&self.mcp_state), port) {
                    Ok(h) => {
                        self.mcp_server = Some(h);
                        self.mcp_ui_state.error = None;
                    }
                    Err(e) => {
                        self.mcp_config.enabled = false;
                        self.mcp_ui_state.error = Some(e.to_string());
                        self.save_mcp_config();
                    }
                }
            }
        }
    }
}

impl Drop for RctApp {
    fn drop(&mut self) {
        self.shutdown_fast();
    }
}

fn draw_theme_preview_card(
    ui: &mut egui::Ui,
    mode: crate::settings::AppTheme,
    label: &str,
    active: bool,
    size: Vec2,
) -> bool {
    let p = theme::palette();
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter_at(rect);

    let card_bg = if active {
        if theme::is_light() {
            Color32::from_rgb(239, 246, 255)
        } else {
            Color32::from_rgb(20, 32, 52)
        }
    } else if resp.hovered() {
        p.bg_surface_hover
    } else {
        p.bg_surface_alt
    };
    let card_stroke = if active {
        Stroke::new(1.8, theme::accent_blue_hover())
    } else if resp.hovered() {
        Stroke::new(1.2, p.border_strong)
    } else {
        Stroke::new(1.0, p.border_subtle)
    };

    painter.rect_filled(rect, CornerRadius::same(10), card_bg);
    painter.rect_stroke(rect, CornerRadius::same(10), card_stroke, egui::StrokeKind::Inside);

    // Miniature window preview illustration
    let is_card_light = mode == crate::settings::AppTheme::Light;
    let win_rect = Rect::from_min_max(
        Pos2::new(rect.min.x + 14.0, rect.min.y + 12.0),
        Pos2::new(rect.max.x - 14.0, rect.max.y - 34.0),
    );
    let win_bg = if is_card_light {
        Color32::from_rgb(241, 245, 249)
    } else {
        Color32::from_rgb(13, 18, 27)
    };
    let win_border = if is_card_light {
        Color32::from_rgb(203, 213, 225)
    } else {
        Color32::from_rgb(47, 62, 84)
    };
    let tb_bg = if is_card_light {
        Color32::from_rgb(226, 232, 240)
    } else {
        Color32::from_rgb(20, 27, 39)
    };
    let left_bg = if is_card_light {
        Color32::WHITE
    } else {
        Color32::from_rgb(7, 10, 15)
    };
    let right_bg = if is_card_light {
        Color32::WHITE
    } else {
        Color32::from_rgb(17, 23, 34)
    };
    let line_col = if is_card_light {
        Color32::from_rgb(203, 213, 225)
    } else {
        Color32::from_rgb(51, 65, 85)
    };
    let prompt_col = if is_card_light {
        Color32::from_rgb(71, 85, 105)
    } else {
        Color32::from_rgb(148, 163, 184)
    };
    let folder_col = if is_card_light {
        Color32::from_rgb(59, 130, 246)
    } else {
        Color32::from_rgb(96, 165, 250)
    };

    painter.rect_filled(win_rect, CornerRadius::same(6), win_bg);
    painter.rect_filled(
        Rect::from_min_max(win_rect.min, Pos2::new(win_rect.max.x, win_rect.min.y + 13.0)),
        CornerRadius {
            nw: 6,
            ne: 6,
            sw: 0,
            se: 0,
        },
        tb_bg,
    );
    // Traffic light dots
    for (i, c) in [
        Color32::from_rgb(239, 68, 68),
        Color32::from_rgb(245, 158, 11),
        Color32::from_rgb(34, 197, 94),
    ]
    .iter()
    .enumerate()
    {
        painter.circle_filled(
            Pos2::new(win_rect.min.x + 8.0 + (i as f32) * 7.5, win_rect.min.y + 6.5),
            2.1,
            *c,
        );
    }

    let body_top = win_rect.min.y + 16.0;
    let body_bot = win_rect.max.y - 4.0;
    let mid_x = win_rect.center().x;
    let left_pane = Rect::from_min_max(
        Pos2::new(win_rect.min.x + 4.0, body_top),
        Pos2::new(mid_x - 2.0, body_bot),
    );
    let right_pane = Rect::from_min_max(
        Pos2::new(mid_x + 2.0, body_top),
        Pos2::new(win_rect.max.x - 4.0, body_bot),
    );

    painter.rect_filled(left_pane, CornerRadius::same(3), left_bg);
    painter.rect_filled(right_pane, CornerRadius::same(3), right_bg);

    // Console prompt glyph ">_"
    painter.text(
        Pos2::new(left_pane.min.x + 5.0, left_pane.min.y + 10.0),
        Align2::LEFT_CENTER,
        ">_",
        FontId::monospace(8.5),
        prompt_col,
    );
    for row in 0..3 {
        let ly = left_pane.min.y + 22.0 + (row as f32) * 8.0;
        if ly < left_pane.max.y - 4.0 {
            let lw = (left_pane.width() - 14.0) * if row == 2 { 0.55 } else { 0.85 };
            painter.line_segment(
                [Pos2::new(left_pane.min.x + 5.0, ly), Pos2::new(left_pane.min.x + 5.0 + lw, ly)],
                Stroke::new(2.0, line_col),
            );
        }
    }

    // SFTP folder rows
    for row in 0..5 {
        let ry = right_pane.min.y + 8.0 + (row as f32) * 9.5;
        if ry < right_pane.max.y - 4.0 {
            let icon_r = Rect::from_min_size(
                Pos2::new(right_pane.min.x + 5.0, ry - 2.5),
                Vec2::new(6.0, 4.8),
            );
            painter.rect_filled(icon_r, CornerRadius::same(1), if row < 3 { folder_col } else { line_col });
            let lw = (right_pane.width() - 22.0) * if row % 2 == 0 { 0.82 } else { 0.62 };
            painter.line_segment(
                [Pos2::new(right_pane.min.x + 14.0, ry), Pos2::new(right_pane.min.x + 14.0 + lw, ry)],
                Stroke::new(2.2, line_col),
            );
        }
    }

    painter.rect_stroke(win_rect, CornerRadius::same(6), Stroke::new(1.0, win_border), egui::StrokeKind::Inside);

    // Active blue checkmark badge in top-right corner
    if active {
        let badge_c = Pos2::new(rect.max.x - 14.0, rect.min.y + 14.0);
        painter.circle_filled(badge_c, 8.5, theme::accent_blue());
        painter.circle_stroke(badge_c, 8.5, Stroke::new(1.2, card_bg));
        painter.line_segment(
            [Pos2::new(badge_c.x - 3.3, badge_c.y + 0.1), Pos2::new(badge_c.x - 0.9, badge_c.y + 2.6)],
            Stroke::new(1.6, Color32::WHITE),
        );
        painter.line_segment(
            [Pos2::new(badge_c.x - 0.9, badge_c.y + 2.6), Pos2::new(badge_c.x + 3.6, badge_c.y - 2.4)],
            Stroke::new(1.6, Color32::WHITE),
        );
    }

    // Icon (sun or crescent moon) + label underneath
    let label_y = rect.max.y - 17.0;
    let text_col = if active { p.text_strong } else { p.text_muted };
    let icon_col = if active {
        theme::accent_blue_hover()
    } else {
        p.text_muted
    };
    let label_font = FontId::proportional(12.5);
    let text_w = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), label_font.clone(), text_col).size().x);
    let total_w = 14.0 + 6.0 + text_w;
    let start_x = rect.center().x - total_w * 0.5;
    let icon_c = Pos2::new(start_x + 6.0, label_y);
    if is_card_light {
        painter.circle_stroke(icon_c, 3.6, Stroke::new(1.2, icon_col));
        for i in 0..8 {
            let a = (i as f32) * (std::f32::consts::TAU / 8.0);
            let dir = Vec2::new(a.cos(), a.sin());
            painter.line_segment([icon_c + dir * 5.0, icon_c + dir * 6.5], Stroke::new(1.1, icon_col));
        }
    } else {
        painter.circle_filled(icon_c, 5.0, icon_col);
        painter.circle_filled(Pos2::new(icon_c.x + 2.4, icon_c.y - 1.8), 4.2, card_bg);
    }
    painter.text(
        Pos2::new(start_x + 19.0, label_y),
        Align2::LEFT_CENTER,
        label,
        label_font,
        text_col,
    );

    resp.clicked()
}
