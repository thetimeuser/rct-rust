use crate::i18n::Language;
use crate::loader_ui::{self, BtnStyle, IconKind};
use crate::media_engine::{
    self, AudioPlayerHandle, MediaCommand, VideoPlayerHandle, EQ_BARS, WAVEFORM_BARS,
};
use crate::media_meta::{ImageMetadata, MediaKind};
use crate::settings::AppSettings;
use crate::sftp_ui::format_size;
use crate::ssh::RemoteEntry;
use crate::temp_cache::CacheLookup;
use crate::theme;
use chrono::{DateTime, Local, Utc};
use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, FontId, Key, Pos2, Rect, Sense, Stroke,
    TextureHandle, TextureOptions, Vec2,
};
use std::path::PathBuf;
use std::time::Instant;

pub enum MediaUiAction {
    BackToFiles,
    Reload(String, PathBuf),
    Download(String, String),
    CloseTab(usize),
}

pub struct MediaTab {
    pub remote_path: String,
    pub name: String,
    pub kind: MediaKind,
    pub size: u64,
    pub permissions: String,
    pub mtime: Option<u32>,
    pub local_path: Option<PathBuf>,

    pub loading: bool,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub loaded_at: Option<Instant>,
    pub error: Option<String>,

    // Audio / Video engines
    pub audio: Option<AudioPlayerHandle>,
    pub video: Option<VideoPlayerHandle>,
    pub volume: f32,
    pub muted: bool,
    pub speed: f32,
    pub looping: bool,

    // Textures
    pub cover_tex: Option<TextureHandle>,
    cover_attempted: bool,
    pub image_tex: Option<TextureHandle>,
    pub image_meta: Option<ImageMetadata>,
    pub video_tex: Option<TextureHandle>,
    video_tex_seq: u64,

    // Image view transform
    pub zoom: f32,
    pub pan: Vec2,
    pub rotation_steps: u8,

    // Sub-panel toggles matching Picture 2 toolbar
    pub show_info: bool,
    pub show_tags: bool,
    pub show_equalizer: bool,
}

impl MediaTab {
    pub fn new_loading(entry: &RemoteEntry, kind: MediaKind, local_path: PathBuf) -> Self {
        Self {
            remote_path: entry.full_path.clone(),
            name: entry.name.clone(),
            kind,
            size: entry.size,
            permissions: entry.permissions_str.clone(),
            mtime: entry.mtime,
            local_path: Some(local_path),
            loading: true,
            done_bytes: 0,
            total_bytes: entry.size,
            loaded_at: None,
            error: None,
            audio: None,
            video: None,
            volume: 0.85,
            muted: false,
            speed: 1.0,
            looping: false,
            cover_tex: None,
            cover_attempted: false,
            image_tex: None,
            image_meta: None,
            video_tex: None,
            video_tex_seq: 0,
            zoom: 1.0,
            pan: Vec2::ZERO,
            rotation_steps: 0,
            show_info: false,
            show_tags: false,
            show_equalizer: true,
        }
    }

    pub fn release_resources(&mut self) {
        if let Some(mut a) = self.audio.take() {
            a.stop();
        }
        if let Some(mut v) = self.video.take() {
            v.stop();
        }
        self.image_tex = None;
        self.video_tex = None;
        self.cover_tex = None;
    }

    pub fn loader_alpha(&self) -> f32 {
        if self.loading {
            1.0
        } else if let Some(t) = self.loaded_at {
            (1.0 - t.elapsed().as_secs_f32() / 0.22).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn formatted_mtime(&self) -> String {
        self.mtime
            .and_then(|ts| DateTime::<Utc>::from_timestamp(ts as i64, 0))
            .map(|dt| {
                let local: DateTime<Local> = dt.into();
                local.format("%Y-%m-%d %H:%M:%S").to_string()
            })
            .unwrap_or_else(|| "—".to_owned())
    }
}

impl Drop for MediaTab {
    fn drop(&mut self) {
        self.release_resources();
    }
}

#[derive(Default)]
pub struct MediaPreviewState {
    pub tabs: Vec<MediaTab>,
}

impl MediaPreviewState {
    /// Opens an existing tab (updating/re-downloading if metadata changed) or creates a new tab
    /// backed by `cache_lookup`. Returns `(tab_index, Option<download_local_path>)`.
    pub fn open_with_cache(
        &mut self,
        entry: &RemoteEntry,
        kind: MediaKind,
        cache_lookup: CacheLookup,
        ctx: &egui::Context,
    ) -> (usize, Option<PathBuf>) {
        if let Some(pos) = self
            .tabs
            .iter()
            .position(|t| t.remote_path == entry.full_path)
        {
            let tab = &mut self.tabs[pos];
            let unchanged = tab.size == entry.size
                && tab.mtime == entry.mtime
                && tab.permissions == entry.permissions_str;
            if unchanged && tab.error.is_none() {
                return (pos, None);
            }
            tab.release_resources();
            tab.size = entry.size;
            tab.mtime = entry.mtime;
            tab.permissions = entry.permissions_str.clone();
            let dest = match cache_lookup {
                CacheLookup::Hit(p) => {
                    self.on_ready(&entry.full_path, p, ctx);
                    return (pos, None);
                }
                CacheLookup::Stale(p) | CacheLookup::Miss(p) => p,
            };
            let _ = std::fs::remove_file(&dest);
            let tab = &mut self.tabs[pos];
            tab.loading = true;
            tab.done_bytes = 0;
            tab.total_bytes = entry.size;
            tab.error = None;
            tab.local_path = Some(dest.clone());
            return (pos, Some(dest));
        }

        match cache_lookup {
            CacheLookup::Hit(local_path) => {
                self.tabs
                    .push(MediaTab::new_loading(entry, kind, local_path.clone()));
                let idx = self.tabs.len() - 1;
                self.on_ready(&entry.full_path, local_path, ctx);
                (idx, None)
            }
            CacheLookup::Stale(local_path) => {
                let _ = std::fs::remove_file(&local_path);
                self.tabs
                    .push(MediaTab::new_loading(entry, kind, local_path.clone()));
                (self.tabs.len() - 1, Some(local_path))
            }
            CacheLookup::Miss(local_path) => {
                self.tabs
                    .push(MediaTab::new_loading(entry, kind, local_path.clone()));
                (self.tabs.len() - 1, Some(local_path))
            }
        }
    }

    pub fn on_progress(&mut self, remote_path: &str, done: u64, total: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.remote_path == remote_path) {
            tab.done_bytes = done;
            tab.total_bytes = total;
        }
    }

    pub fn on_ready(&mut self, remote_path: &str, local_path: PathBuf, ctx: &egui::Context) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.remote_path == remote_path) else {
            let _ = std::fs::remove_file(&local_path);
            return;
        };
        tab.release_resources();
        tab.loading = false;
        tab.loaded_at = Some(Instant::now());
        tab.error = None;
        tab.local_path = Some(local_path.clone());
        tab.cover_attempted = false;

        match tab.kind {
            MediaKind::Audio => {
                tab.audio = Some(media_engine::spawn_audio_player(&local_path, ctx.clone()));
            }
            MediaKind::Video => {
                tab.video = Some(media_engine::spawn_video_player(&local_path, ctx.clone()));
            }
            MediaKind::Image => match media_engine::decode_image_wic(&local_path) {
                Ok((w, h, rgba, meta)) => {
                    let img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    let tex = ctx.load_texture(
                        format!("media_img_{}", tab.remote_path),
                        img,
                        TextureOptions::LINEAR,
                    );
                    tab.image_tex = Some(tex);
                    tab.image_meta = Some(meta);
                    tab.zoom = 1.0;
                    tab.pan = Vec2::ZERO;
                    tab.rotation_steps = 0;
                }
                Err(e) => {
                    tab.error = Some(e.to_string());
                }
            },
        }
    }

    pub fn on_error(&mut self, remote_path: &str, error: String) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.remote_path == remote_path) {
            tab.loading = false;
            tab.error = Some(error);
        }
    }

    /// Closes the tab and releases playback/OS file handles, keeping the cached file on disk
    /// for instant metadata-verified reopening until the application exits.
    pub fn close_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() {
            let mut tab = self.tabs.remove(idx);
            tab.release_resources();
        }
    }

    pub fn release_all(&mut self) {
        for mut tab in self.tabs.drain(..) {
            tab.release_resources();
        }
    }
}

fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn show_media_pane(
    ui: &mut egui::Ui,
    tab_idx: usize,
    state: &mut MediaPreviewState,
    disk_free_bytes: Option<u64>,
    settings: &AppSettings,
    lang: Language,
) -> Option<MediaUiAction> {
    if tab_idx >= state.tabs.len() {
        return Some(MediaUiAction::BackToFiles);
    }
    let mut action = None;
    let pane_w = ui.max_rect().width().max(260.0);
    let prev_spacing_y = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;

    // Decode embedded album artwork lazily once metadata arrives
    {
        let tab = &mut state.tabs[tab_idx];
        if tab.kind == MediaKind::Audio
            && !tab.cover_attempted
            && let Some(ref audio) = tab.audio
            && let Ok(meta) = audio.metadata.lock()
            && let Some(ref art_bytes) = meta.cover_art
        {
            tab.cover_attempted = true;
            if let Ok((w, h, rgba)) = media_engine::decode_image_bytes_wic(art_bytes) {
                let img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                tab.cover_tex = Some(ui.ctx().load_texture(
                    format!("art_{}", tab.remote_path),
                    img,
                    TextureOptions::LINEAR,
                ));
            }
        }
    }

    // Spacebar toggles play/pause for audio/video
    let space_pressed = ui.input(|i| i.key_pressed(Key::Space)) && !ui.ctx().egui_wants_keyboard_input();
    if space_pressed {
        let tab = &state.tabs[tab_idx];
        if let Some(ref a) = tab.audio {
            a.send(MediaCommand::TogglePlay);
        } else if let Some(ref v) = tab.video {
            v.send(MediaCommand::TogglePlay);
        }
    }

    // ─── Top Toolbar (matching Picture 2) ─────────────────────────────────────
    let tab_loading = state.tabs[tab_idx].loading;
    let tab_kind = state.tabs[tab_idx].kind;
    let is_playing = match tab_kind {
        MediaKind::Audio => state.tabs[tab_idx]
            .audio
            .as_ref()
            .is_some_and(|a| a.state.is_playing()),
        MediaKind::Video => state.tabs[tab_idx]
            .video
            .as_ref()
            .is_some_and(|v| v.state.is_playing()),
        MediaKind::Image => false,
    };

    egui::Frame::new()
        .fill(theme::BG_SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            let inner_w = (pane_w - 22.0).max(180.0);
            ui.set_width(inner_w);

            let wrap_threshold = if tab_kind == MediaKind::Audio {
                760.0
            } else {
                640.0
            };

            let render_left = |ui: &mut egui::Ui, state: &mut MediaPreviewState, action: &mut Option<MediaUiAction>| {
                if loader_ui::icon_button(ui, IconKind::Back, lang.t("К файлам", "Files"), 26.0, true, BtnStyle::Default).clicked() {
                    *action = Some(MediaUiAction::BackToFiles);
                }
                if loader_ui::icon_button(ui, IconKind::Refresh, lang.t("Перезагрузить", "Reload"), 26.0, !tab_loading, BtnStyle::Default).clicked() {
                    let tab = &state.tabs[tab_idx];
                    if let Some(lp) = tab.local_path.clone() {
                        *action = Some(MediaUiAction::Reload(tab.remote_path.clone(), lp));
                    }
                }
                let tab = &mut state.tabs[tab_idx];
                if loader_ui::icon_button(
                    ui,
                    IconKind::Info,
                    lang.t("Информация", "Info"),
                    26.0,
                    true,
                    if tab.show_info { BtnStyle::Primary } else { BtnStyle::Default },
                )
                .clicked()
                {
                    tab.show_info = !tab.show_info;
                    if tab.show_info {
                        tab.show_tags = false;
                    }
                }
                if tab.kind == MediaKind::Audio {
                    if loader_ui::icon_button(
                        ui,
                        IconKind::Tag,
                        lang.t("Теги / ID3", "Tags / ID3"),
                        26.0,
                        true,
                        if tab.show_tags { BtnStyle::Primary } else { BtnStyle::Default },
                    )
                    .clicked()
                    {
                        tab.show_tags = !tab.show_tags;
                        if tab.show_tags {
                            tab.show_info = false;
                        }
                    }
                    if loader_ui::icon_button(
                        ui,
                        IconKind::Equalizer,
                        lang.t("Эквалайзер", "Equalizer"),
                        26.0,
                        true,
                        if tab.show_equalizer { BtnStyle::Primary } else { BtnStyle::Default },
                    )
                    .clicked()
                    {
                        tab.show_equalizer = !tab.show_equalizer;
                    }
                }
                if tab.kind == MediaKind::Image && !tab.loading {
                    if ui.add(theme::regular_button_sized("−", Vec2::new(24.0, 26.0))).clicked() {
                        tab.zoom = (tab.zoom / 1.25).clamp(0.1, 8.0);
                    }
                    if ui
                        .add(theme::regular_button_sized(&format!("{}%", (tab.zoom * 100.0).round() as u32), Vec2::new(48.0, 26.0)))
                        .on_hover_text(lang.t("Сбросить масштаб", "Reset zoom"))
                        .clicked()
                    {
                        tab.zoom = 1.0;
                        tab.pan = Vec2::ZERO;
                    }
                    if ui.add(theme::regular_button_sized("+", Vec2::new(24.0, 26.0))).clicked() {
                        tab.zoom = (tab.zoom * 1.25).clamp(0.1, 8.0);
                    }
                    if ui
                        .add(theme::regular_button_sized("↻", Vec2::new(26.0, 26.0)))
                        .on_hover_text(lang.t("Повернуть 90°", "Rotate 90°"))
                        .clicked()
                    {
                        tab.rotation_steps = (tab.rotation_steps + 1) % 4;
                    }
                }
            };

            let render_play_btn = |ui: &mut egui::Ui, state: &MediaPreviewState| {
                if matches!(tab_kind, MediaKind::Audio | MediaKind::Video) && !tab_loading {
                    let lbl = if is_playing {
                        lang.t("Пауза (Пробел)", "Pause (Space)")
                    } else {
                        lang.t("Пуск (Пробел)", "Play (Space)")
                    };
                    if loader_ui::icon_button(
                        ui,
                        if is_playing { IconKind::Pause } else { IconKind::Play },
                        lbl,
                        26.0,
                        true,
                        BtnStyle::Default,
                    )
                    .clicked()
                    {
                        let t = &state.tabs[tab_idx];
                        if let Some(ref a) = t.audio {
                            a.send(MediaCommand::TogglePlay);
                        } else if let Some(ref v) = t.video {
                            v.send(MediaCommand::TogglePlay);
                        }
                    }
                }
            };

            if inner_w >= wrap_threshold {
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    ui.spacing_mut().item_spacing.x = 5.0;
                    render_left(ui, state, &mut action);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if loader_ui::icon_button(ui, IconKind::Close, lang.t("Закрыть", "Close"), 26.0, true, BtnStyle::Default).clicked() {
                            action = Some(MediaUiAction::CloseTab(tab_idx));
                        }
                        if loader_ui::icon_button(ui, IconKind::Download, lang.t("Скачать", "Download"), 26.0, true, BtnStyle::Default).clicked() {
                            let t = &state.tabs[tab_idx];
                            action = Some(MediaUiAction::Download(t.remote_path.clone(), t.name.clone()));
                        }
                        render_play_btn(ui, state);
                    });
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                    render_left(ui, state, &mut action);
                    render_play_btn(ui, state);
                    if loader_ui::icon_button(ui, IconKind::Download, lang.t("Скачать", "Download"), 26.0, true, BtnStyle::Default).clicked() {
                        let t = &state.tabs[tab_idx];
                        action = Some(MediaUiAction::Download(t.remote_path.clone(), t.name.clone()));
                    }
                    if loader_ui::icon_button(ui, IconKind::Close, lang.t("Закрыть", "Close"), 26.0, true, BtnStyle::Default).clicked() {
                        action = Some(MediaUiAction::CloseTab(tab_idx));
                    }
                });
            }

            // Breadcrumb bar
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(theme::BG_INPUT)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(egui::Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    ui.set_width((inner_w - 22.0).max(120.0));
                    let tab = &state.tabs[tab_idx];
                    let parent = tab
                        .remote_path
                        .rsplit_once('/')
                        .map(|(p, _)| if p.is_empty() { "/" } else { p })
                        .unwrap_or("/");
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(
                            egui::RichText::new(parent)
                                .monospace()
                                .size(11.5)
                                .color(theme::TEXT_MUTED),
                        );
                        ui.label(
                            egui::RichText::new("/")
                                .monospace()
                                .size(11.5)
                                .color(theme::BORDER_STRONG),
                        );
                        ui.label(
                            egui::RichText::new(&tab.name)
                                .monospace()
                                .strong()
                                .size(11.5)
                                .color(theme::TEXT_PRIMARY),
                        );
                    });
                });
        });

    // ─── Main Content Area ────────────────────────────────────────────────────
    let footer_h = 31.0;
    let body_h = (ui.available_height() - footer_h).max(160.0);
    let body_resp = egui::Frame::new()
        .fill(theme::BG_TERMINAL)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            let inner_w = (pane_w - 30.0).max(200.0);
            ui.set_width(inner_w);
            ui.set_min_height((body_h - 30.0).max(130.0));

            let tab = &mut state.tabs[tab_idx];
            if let Some(ref err) = tab.error {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.label(
                        egui::RichText::new(format!("{} {err}", lang.t("Ошибка:", "Error:")))
                            .color(theme::ACCENT_RED)
                            .size(13.5),
                    );
                });
                return;
            }

            match tab.kind {
                MediaKind::Audio => show_audio_body(ui, tab, inner_w, lang),
                MediaKind::Video => show_video_body(ui, tab, inner_w, (body_h - 34.0).max(160.0), lang),
                MediaKind::Image => show_image_body(ui, tab, inner_w, (body_h - 34.0).max(160.0), lang),
            }
        })
        .response;

    let alpha = state.tabs[tab_idx].loader_alpha();
    if alpha > 0.01 {
        let tab = &state.tabs[tab_idx];
        let progress = if tab.total_bytes > 0 {
            Some((tab.done_bytes as f32 / tab.total_bytes as f32).clamp(0.0, 1.0))
        } else {
            None
        };
        let sub = if tab.total_bytes > 0 {
            Some(format!(
                "{} / {}",
                format_size(tab.done_bytes),
                format_size(tab.total_bytes)
            ))
        } else {
            Some(tab.remote_path.clone())
        };
        loader_ui::paint_blurred_loader(
            ui,
            body_resp.rect,
            alpha,
            settings.blur_backdrop,
            &format!("{} {}...", lang.t("Загрузка", "Loading"), tab.name),
            sub.as_deref(),
            progress,
        );
    }

    // ─── Bottom Status Bar ────────────────────────────────────────────────────
    egui::Frame::new()
        .fill(theme::BG_TITLEBAR)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius {
            nw: 0,
            ne: 0,
            sw: 10,
            se: 10,
        })
        .inner_margin(egui::Margin::symmetric(12, 5))
        .show(ui, |ui| {
            let inner_w = (pane_w - 26.0).max(180.0);
            ui.set_width(inner_w);
            ui.horizontal(|ui| {
                ui.set_min_height(18.0);
                let tab = &state.tabs[tab_idx];
                let mut status = match tab.kind {
                    MediaKind::Audio => {
                        let (pos, dur, pl) = tab
                            .audio
                            .as_ref()
                            .map(|a| {
                                (
                                    a.state.position_secs(),
                                    a.state.duration_secs(),
                                    a.state.is_playing(),
                                )
                            })
                            .unwrap_or((0.0, 0.0, false));
                        let prefix = if pl {
                            lang.t("Воспроизведение:", "Playing:")
                        } else {
                            lang.t("Пауза:", "Paused:")
                        };
                        format!(
                            "{prefix} {}  •  {} / {}",
                            tab.name,
                            format_duration(pos),
                            format_duration(dur)
                        )
                    }
                    MediaKind::Video => {
                        let (pos, dur, pl) = tab
                            .video
                            .as_ref()
                            .map(|v| {
                                (
                                    v.state.position_secs(),
                                    v.state.duration_secs(),
                                    v.state.is_playing(),
                                )
                            })
                            .unwrap_or((0.0, 0.0, false));
                        let prefix = if pl {
                            lang.t("Воспроизведение:", "Playing:")
                        } else {
                            lang.t("Пауза:", "Paused:")
                        };
                        format!(
                            "{prefix} {}  •  {} / {}",
                            tab.name,
                            format_duration(pos),
                            format_duration(dur)
                        )
                    }
                    MediaKind::Image => format!("{}  •  {}", tab.name, format_size(tab.size)),
                };
                if let Some(free) = disk_free_bytes {
                    status.push_str(&format!(
                        "  •  {}: {}",
                        lang.t("Свободно", "Free"),
                        format_size(free)
                    ));
                }
                ui.label(
                    egui::RichText::new(status)
                        .size(11.0)
                        .color(theme::TEXT_MUTED),
                );
            });
        });

    ui.spacing_mut().item_spacing.y = prev_spacing_y;
    action
}

fn paint_vinyl_artwork(painter: &egui::Painter, rect: Rect, time: f32, playing: bool) {
    // Soft glowing glass frame
    painter.rect_filled(rect, CornerRadius::same(18), Color32::from_rgb(13, 18, 30));
    painter.rect_stroke(
        rect,
        CornerRadius::same(18),
        Stroke::new(1.2, Color32::from_rgba_unmultiplied(110, 145, 225, 110)),
        egui::StrokeKind::Inside,
    );

    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.36;

    // Ambient neon glow
    painter.circle_filled(
        Pos2::new(c.x - 16.0, c.y),
        r * 1.15,
        Color32::from_rgba_unmultiplied(34, 211, 238, 22),
    );
    painter.circle_filled(
        Pos2::new(c.x + 16.0, c.y),
        r * 1.15,
        Color32::from_rgba_unmultiplied(168, 85, 247, 24),
    );

    // Subtle side waveform bars behind vinyl disc
    for i in 0..11 {
        let side = if i < 5 { -1.0 } else { 1.0 };
        let k = if i < 5 { 5 - i } else { i - 5 } as f32;
        let x = c.x + side * (r + 6.0 + k * 4.2);
        let h_base = (22.0 - k * 3.5).max(6.0);
        let anim = if playing {
            0.55 + 0.45 * (time * 5.0 + i as f32 * 0.9).sin().abs()
        } else {
            0.55
        };
        let half = h_base * anim;
        let col = if side < 0.0 {
            Color32::from_rgba_unmultiplied(56, 189, 248, 200)
        } else {
            Color32::from_rgba_unmultiplied(168, 85, 247, 200)
        };
        painter.line_segment(
            [Pos2::new(x, c.y - half), Pos2::new(x, c.y + half)],
            Stroke::new(2.3, col),
        );
    }

    // Vinyl disc grooves
    painter.circle_filled(c, r, Color32::from_rgb(16, 20, 30));
    painter.circle_stroke(
        c,
        r,
        Stroke::new(2.0, Color32::from_rgb(66, 78, 108)),
    );
    for frac in [0.84, 0.72, 0.60, 0.49] {
        painter.circle_stroke(
            c,
            r * frac,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(148, 163, 184, 34)),
        );
    }

    // Center gradient label
    painter.circle_filled(c, r * 0.34, Color32::from_rgb(124, 92, 236));
    painter.circle_filled(
        Pos2::new(c.x - r * 0.08, c.y - r * 0.06),
        r * 0.24,
        Color32::from_rgba_unmultiplied(56, 189, 248, 160),
    );
    painter.circle_filled(c, r * 0.08, Color32::from_rgb(10, 14, 22));
    painter.circle_stroke(
        c,
        r * 0.34,
        Stroke::new(1.2, Color32::from_rgba_unmultiplied(226, 232, 240, 130)),
    );
}

fn show_audio_body(ui: &mut egui::Ui, tab: &mut MediaTab, inner_w: f32, lang: Language) {
    let (playing, pos_secs, dur_secs, eq_bars) = tab
        .audio
        .as_ref()
        .map(|a| {
            (
                a.state.is_playing(),
                a.state.position_secs(),
                a.state.duration_secs(),
                a.state.eq_snapshot(),
            )
        })
        .unwrap_or((false, 0.0, 0.0, [0.0; EQ_BARS]));

    let meta = tab
        .audio
        .as_ref()
        .and_then(|a| a.metadata.lock().ok().map(|m| m.clone()))
        .unwrap_or_default();
    let waveform = tab
        .audio
        .as_ref()
        .and_then(|a| a.waveform.lock().ok().map(|w| w.clone()))
        .unwrap_or_else(|| vec![0.18; WAVEFORM_BARS]);

    let time = ui.input(|i| i.time) as f32;
    if playing {
        ui.ctx().request_repaint();
    }

    ui.vertical_centered(|ui| {
        ui.add_space(4.0);
        // Center artwork square
        let art_sz = 176.0_f32.min((inner_w * 0.34).max(120.0));
        let (art_rect, _) = ui.allocate_exact_size(Vec2::splat(art_sz), Sense::hover());
        if let Some(ref tex) = tab.cover_tex {
            let p = ui.painter_at(art_rect);
            p.rect_filled(art_rect, CornerRadius::same(18), theme::BG_SURFACE);
            p.image(
                tex.id(),
                art_rect.shrink(3.0),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            p.rect_stroke(
                art_rect,
                CornerRadius::same(18),
                Stroke::new(1.2, Color32::from_rgba_unmultiplied(110, 145, 225, 110)),
                egui::StrokeKind::Inside,
            );
        } else {
            paint_vinyl_artwork(&ui.painter_at(art_rect), art_rect, time, playing);
        }

        ui.add_space(12.0);
        let display_title = meta.title.as_deref().unwrap_or(&tab.name);
        ui.label(
            egui::RichText::new(display_title)
                .size(21.0)
                .strong()
                .color(Color32::WHITE),
        );
        ui.add_space(4.0);

        let mut subtitle_parts = Vec::new();
        let fmt = if meta.format_label.is_empty() {
            "AUDIO"
        } else {
            &meta.format_label
        };
        subtitle_parts.push(format!("{} {fmt}", lang.t("Аудиофайл", "Audio file")));
        if let Some(br) = meta.bitrate_kbps {
            subtitle_parts.push(format!("{br} kbps"));
        }
        if let Some(sr) = meta.sample_rate_hz {
            subtitle_parts.push(format!("{:.1} kHz", sr as f32 / 1000.0));
        }
        subtitle_parts.push(format_size(tab.size));
        ui.label(
            egui::RichText::new(subtitle_parts.join("  •  "))
                .size(12.0)
                .color(theme::TEXT_MUTED),
        );

        // Expandable Info / Tags overlay panel
        if tab.show_info || tab.show_tags {
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(theme::BG_SURFACE)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(9))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width((inner_w - 30.0).max(200.0));
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(if tab.show_tags {
                                lang.t("Теги / ID3 метаданные", "Tags / ID3 Metadata")
                            } else {
                                lang.t("Техническая информация", "Technical Information")
                            })
                            .strong()
                            .size(12.5)
                            .color(Color32::WHITE),
                        );
                    });
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("audio_meta_scroll", &tab.remote_path))
                        .max_height(110.0)
                        .show(ui, |ui| {
                            if tab.show_tags {
                                if meta.tags.is_empty() {
                                    ui.label(
                                        egui::RichText::new(lang.t(
                                            "В файле не найдены ID3 / Vorbis / INFO теги.",
                                            "No ID3 / Vorbis / INFO tags found in this file.",
                                        ))
                                        .size(11.5)
                                        .color(theme::TEXT_MUTED),
                                    );
                                } else {
                                    for (k, v) in &meta.tags {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(format!("{k}:"))
                                                    .monospace()
                                                    .size(11.5)
                                                    .color(theme::ACCENT_BLUE_HOVER),
                                            );
                                            ui.label(
                                                egui::RichText::new(v)
                                                    .size(11.5)
                                                    .color(theme::TEXT_PRIMARY),
                                            );
                                        });
                                    }
                                }
                            } else {
                                let pairs = [
                                    (lang.t("Путь", "Path"), tab.remote_path.clone()),
                                    (lang.t("Формат", "Format"), fmt.to_owned()),
                                    (lang.t("Кодек", "Codec"), if meta.codec.is_empty() { "—".to_owned() } else { meta.codec.clone() }),
                                    (lang.t("Битрейт", "Bitrate"), meta.bitrate_kbps.map(|b| format!("{b} kbps")).unwrap_or_else(|| "—".to_owned())),
                                    (lang.t("Частота", "Sample rate"), meta.sample_rate_hz.map(|s| format!("{s} Hz")).unwrap_or_else(|| "—".to_owned())),
                                    (lang.t("Каналы", "Channels"), meta.channels.map(|c| if c == 1 { "Mono (1)".to_owned() } else if c == 2 { "Stereo (2)".to_owned() } else { c.to_string() }).unwrap_or_else(|| "—".to_owned())),
                                    (lang.t("Длительность", "Duration"), format_duration(dur_secs)),
                                    (lang.t("Размер", "Size"), format!("{} ({} B)", format_size(tab.size), tab.size)),
                                    (lang.t("Права", "Permissions"), tab.permissions.clone()),
                                    (lang.t("Изменён", "Modified"), tab.formatted_mtime()),
                                ];
                                for (k, v) in pairs {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(format!("{k}:"))
                                                .size(11.5)
                                                .color(theme::TEXT_MUTED),
                                        );
                                        ui.label(
                                            egui::RichText::new(v)
                                                .monospace()
                                                .size(11.5)
                                                .color(theme::TEXT_PRIMARY),
                                        );
                                    });
                                }
                            }
                        });
                });
        }
    });

    ui.add_space(16.0);

    // ─── Interactive Waveform Scrubber ────────────────────────────────────────
    let wave_w = (inner_w - 8.0).max(160.0);
    let wave_h = 54.0;
    let frac = if dur_secs > 0.01 {
        (pos_secs / dur_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let (wave_rect, wave_resp) =
        ui.allocate_exact_size(Vec2::new(wave_w, wave_h), Sense::click_and_drag());
    if (wave_resp.clicked() || wave_resp.dragged())
        && dur_secs > 0.01
        && let Some(p) = wave_resp.interact_pointer_pos()
    {
        let f = ((p.x - wave_rect.min.x) / wave_rect.width()).clamp(0.0, 1.0);
        if let Some(ref a) = tab.audio {
            a.send(MediaCommand::Seek(dur_secs * f as f64));
        }
    }
    let wp = ui.painter_at(wave_rect);
    let bar_count = waveform.len().max(1);
    let step = wave_rect.width() / bar_count as f32;
    let cy = wave_rect.center().y - 6.0;
    for (i, amp) in waveform.iter().enumerate() {
        let bx = wave_rect.min.x + i as f32 * step + step * 0.5;
        let played = (i as f32 / bar_count as f32) <= frac;
        let bh = (amp * (wave_h * 0.36)).max(2.0);
        let col = if played {
            let t = (i as f32 / bar_count as f32).clamp(0.0, 1.0);
            Color32::from_rgb(
                (56.0 + 75.0 * t) as u8,
                (189.0 - 20.0 * t) as u8,
                248,
            )
        } else {
            Color32::from_rgba_unmultiplied(100, 116, 139, 120)
        };
        wp.line_segment(
            [Pos2::new(bx, cy - bh), Pos2::new(bx, cy + bh)],
            Stroke::new((step * 0.52).clamp(1.5, 3.0), col),
        );
    }

    // Scrubber rail underneath waveform
    let rail_y = wave_rect.max.y - 6.0;
    let play_x = wave_rect.min.x + wave_rect.width() * frac;
    wp.line_segment(
        [Pos2::new(wave_rect.min.x, rail_y), Pos2::new(wave_rect.max.x, rail_y)],
        Stroke::new(3.0, Color32::from_rgb(30, 41, 59)),
    );
    wp.line_segment(
        [Pos2::new(wave_rect.min.x, rail_y), Pos2::new(play_x, rail_y)],
        Stroke::new(3.0, Color32::from_rgb(56, 189, 248)),
    );
    wp.circle_filled(Pos2::new(play_x, rail_y), 5.0, Color32::from_rgb(56, 189, 248));

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format_duration(pos_secs))
                .monospace()
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(format_duration(dur_secs))
                    .monospace()
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
            );
        });
    });

    ui.add_space(10.0);

    // ─── Transport Controls Row ───────────────────────────────────────────────
    show_transport_row(ui, tab, inner_w, playing, pos_secs, dur_secs, true);

    // ─── Equalizer Spectrum Bar Visualizer ────────────────────────────────────
    if tab.show_equalizer {
        ui.add_space(12.0);
        let eq_h = 46.0;
        let (eq_rect, _) = ui.allocate_exact_size(Vec2::new(wave_w, eq_h), Sense::hover());
        let ep = ui.painter_at(eq_rect);
        let n = EQ_BARS;
        let ew = eq_rect.width() / n as f32;
        for (i, v) in eq_bars.iter().enumerate() {
            let t = i as f32 / (n - 1).max(1) as f32;
            let bar_col = Color32::from_rgb(
                (56.0 + 112.0 * t) as u8,
                (189.0 - 104.0 * t) as u8,
                (248.0 - 2.0 * t) as u8,
            );
            let h = (v * eq_h).max(2.0);
            let x = eq_rect.min.x + i as f32 * ew + 1.5;
            let bw = (ew - 3.0).max(2.0);
            let r = Rect::from_min_max(
                Pos2::new(x, eq_rect.max.y - h),
                Pos2::new(x + bw, eq_rect.max.y),
            );
            ep.rect_filled(r, CornerRadius::same(2), bar_col);
        }
    }

    ui.add_space(12.0);

    // ─── 5-Column Metadata Footer Card (matching Picture 2) ───────────────────
    let codec_str = if meta.codec.is_empty() {
        "MP3 / Audio"
    } else {
        &meta.codec
    };
    show_5col_metadata_card(
        ui,
        inner_w,
        [
            (lang.t("Путь", "Path"), tab.remote_path.clone()),
            (lang.t("Размер", "Size"), format_size(tab.size)),
            (lang.t("Права", "Permissions"), tab.permissions.clone()),
            (lang.t("Изменён", "Modified"), tab.formatted_mtime()),
            (lang.t("Кодек", "Codec"), codec_str.to_owned()),
        ],
    );
}

fn show_video_body(
    ui: &mut egui::Ui,
    tab: &mut MediaTab,
    inner_w: f32,
    avail_h: f32,
    lang: Language,
) {
    let (playing, pos_secs, dur_secs) = tab
        .video
        .as_ref()
        .map(|v| {
            (
                v.state.is_playing(),
                v.state.position_secs(),
                v.state.duration_secs(),
            )
        })
        .unwrap_or((false, 0.0, 0.0));
    let vmeta = tab
        .video
        .as_ref()
        .and_then(|v| v.metadata.lock().ok().map(|m| m.clone()))
        .unwrap_or_default();

    // Upload newest decoded RGB frame to GPU texture
    if let Some(ref v) = tab.video
        && let Ok(mut guard) = v.frame.lock()
        && let Some(buf) = guard.take()
        && buf.seq != tab.video_tex_seq
    {
        tab.video_tex_seq = buf.seq;
        let img = ColorImage::from_rgba_unmultiplied(
            [buf.width as usize, buf.height as usize],
            &buf.rgba,
        );
        if let Some(ref mut tex) = tab.video_tex {
            tex.set(img, TextureOptions::LINEAR);
        } else {
            tab.video_tex = Some(ui.ctx().load_texture(
                format!("vid_{}", tab.remote_path),
                img,
                TextureOptions::LINEAR,
            ));
        }
    }

    if playing {
        ui.ctx().request_repaint();
    }

    let footer_reserve = 152.0;
    let vp_h = (avail_h - footer_reserve).clamp(140.0, 560.0);
    let (vp_rect, vp_resp) =
        ui.allocate_exact_size(Vec2::new(inner_w, vp_h), Sense::click());
    let vp_p = ui.painter_at(vp_rect);
    vp_p.rect_filled(vp_rect, CornerRadius::same(10), Color32::from_rgb(4, 6, 10));
    vp_p.rect_stroke(
        vp_rect,
        CornerRadius::same(10),
        Stroke::new(1.0, theme::BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    if let Some(ref tex) = tab.video_tex {
        let ts = tex.resolution_vec2();
        let aspect = (ts.x / ts.y.max(1.0)).max(0.1);
        let max_w = vp_rect.width() - 8.0;
        let max_h = vp_rect.height() - 8.0;
        let (dw, dh) = if max_w / max_h > aspect {
            (max_h * aspect, max_h)
        } else {
            (max_w, max_w / aspect)
        };
        let draw_rect = Rect::from_center_size(vp_rect.center(), Vec2::new(dw, dh));
        vp_p.image(
            tex.id(),
            draw_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        vp_p.text(
            vp_rect.center(),
            Align2::CENTER_CENTER,
            lang.t("Декодирование видео...", "Decoding video..."),
            FontId::proportional(13.0),
            theme::TEXT_MUTED,
        );
    }
    if vp_resp.clicked()
        && let Some(ref v) = tab.video
    {
        v.send(MediaCommand::TogglePlay);
    }

    if tab.show_info {
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width((inner_w - 22.0).max(160.0));
                let audio_str = vmeta.audio_codec.as_deref().unwrap_or("—");
                ui.label(
                    egui::RichText::new(format!(
                        "{}: {}×{}  •  FPS: {:.2}  •  Video: {}  •  Audio: {audio_str}  •  Bitrate: {}",
                        lang.t("Потоки", "Streams"),
                        vmeta.width,
                        vmeta.height,
                        vmeta.fps.unwrap_or(0.0),
                        vmeta.video_codec,
                        vmeta
                            .bitrate_kbps
                            .map(|b| format!("{b} kbps"))
                            .unwrap_or_else(|| "—".to_owned()),
                    ))
                    .monospace()
                    .size(11.0)
                    .color(theme::TEXT_PRIMARY),
                );
            });
    }

    ui.add_space(10.0);
    // Scrubber bar
    let frac = if dur_secs > 0.01 {
        (pos_secs / dur_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let (sc_rect, sc_resp) =
        ui.allocate_exact_size(Vec2::new(inner_w, 16.0), Sense::click_and_drag());
    if (sc_resp.clicked() || sc_resp.dragged())
        && dur_secs > 0.01
        && let Some(p) = sc_resp.interact_pointer_pos()
    {
        let f = ((p.x - sc_rect.min.x) / sc_rect.width()).clamp(0.0, 1.0);
        if let Some(ref v) = tab.video {
            v.send(MediaCommand::Seek(dur_secs * f as f64));
        }
    }
    let sp = ui.painter_at(sc_rect);
    let ry = sc_rect.center().y;
    let px = sc_rect.min.x + sc_rect.width() * frac;
    sp.line_segment(
        [Pos2::new(sc_rect.min.x, ry), Pos2::new(sc_rect.max.x, ry)],
        Stroke::new(4.0, Color32::from_rgb(30, 41, 59)),
    );
    sp.line_segment(
        [Pos2::new(sc_rect.min.x, ry), Pos2::new(px, ry)],
        Stroke::new(4.0, Color32::from_rgb(56, 189, 248)),
    );
    sp.circle_filled(Pos2::new(px, ry), 5.5, Color32::from_rgb(56, 189, 248));

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format_duration(pos_secs))
                .monospace()
                .size(11.0)
                .color(theme::TEXT_MUTED),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(format_duration(dur_secs))
                    .monospace()
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
            );
        });
    });

    ui.add_space(6.0);
    show_transport_row(ui, tab, inner_w, playing, pos_secs, dur_secs, false);

    ui.add_space(10.0);
    let res_fps = if vmeta.width > 0 {
        format!(
            "{}×{} • {:.1} fps",
            vmeta.width,
            vmeta.height,
            vmeta.fps.unwrap_or(0.0)
        )
    } else {
        "—".to_owned()
    };
    show_5col_metadata_card(
        ui,
        inner_w,
        [
            (lang.t("Путь", "Path"), tab.remote_path.clone()),
            (lang.t("Разрешение", "Resolution"), res_fps),
            (lang.t("Размер", "Size"), format_size(tab.size)),
            (lang.t("Изменён", "Modified"), tab.formatted_mtime()),
            (
                lang.t("Кодек", "Codec"),
                if vmeta.video_codec.is_empty() {
                    vmeta.format_label
                } else {
                    vmeta.video_codec
                },
            ),
        ],
    );
}

fn show_image_body(
    ui: &mut egui::Ui,
    tab: &mut MediaTab,
    inner_w: f32,
    avail_h: f32,
    lang: Language,
) {
    let vp_h = (avail_h - 86.0).clamp(160.0, 620.0);
    let (vp_rect, vp_resp) =
        ui.allocate_exact_size(Vec2::new(inner_w, vp_h), Sense::click_and_drag());
    let p = ui.painter_at(vp_rect);
    p.rect_filled(vp_rect, CornerRadius::same(10), Color32::from_rgb(10, 14, 21));

    // Subtle transparency checkerboard
    let tile = 16.0;
    let c_dark = Color32::from_rgb(14, 19, 28);
    let c_light = Color32::from_rgb(19, 26, 38);
    let cols = (vp_rect.width() / tile).ceil() as usize;
    let rows = (vp_rect.height() / tile).ceil() as usize;
    for r in 0..rows {
        for c in 0..cols {
            let col = if (r + c) % 2 == 0 { c_dark } else { c_light };
            let tr = Rect::from_min_size(
                Pos2::new(vp_rect.min.x + c as f32 * tile, vp_rect.min.y + r as f32 * tile),
                Vec2::splat(tile),
            );
            p.rect_filled(tr, 0.0, col);
        }
    }

    if vp_resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.5 {
            let factor = if scroll > 0.0 { 1.12 } else { 1.0 / 1.12 };
            tab.zoom = (tab.zoom * factor).clamp(0.1, 8.0);
        }
    }
    if vp_resp.dragged() {
        tab.pan += vp_resp.drag_delta();
    }
    if vp_resp.double_clicked() {
        tab.zoom = 1.0;
        tab.pan = Vec2::ZERO;
    }

    if let Some(ref tex) = tab.image_tex {
        let ts = tex.resolution_vec2();
        let rotated = tab.rotation_steps % 2 == 1;
        let eff_w = if rotated { ts.y } else { ts.x };
        let eff_h = if rotated { ts.x } else { ts.y };
        let fit = ((vp_rect.width() - 24.0) / eff_w.max(1.0))
            .min((vp_rect.height() - 24.0) / eff_h.max(1.0))
            .min(1.0);
        let draw_sz = Vec2::new(ts.x * fit * tab.zoom, ts.y * fit * tab.zoom);
        let center = vp_rect.center() + tab.pan;
        let mut mesh = egui::Mesh::with_texture(tex.id());
        let angle = (tab.rotation_steps as f32) * std::f32::consts::FRAC_PI_2;
        let (sa, ca) = angle.sin_cos();
        let hw = draw_sz.x * 0.5;
        let hh = draw_sz.y * 0.5;
        let corners = [
            (Vec2::new(-hw, -hh), Pos2::new(0.0, 0.0)),
            (Vec2::new(hw, -hh), Pos2::new(1.0, 0.0)),
            (Vec2::new(hw, hh), Pos2::new(1.0, 1.0)),
            (Vec2::new(-hw, hh), Pos2::new(0.0, 1.0)),
        ];
        for (v, uv) in corners {
            let rx = v.x * ca - v.y * sa;
            let ry = v.x * sa + v.y * ca;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: Pos2::new(center.x + rx, center.y + ry),
                uv,
                color: Color32::WHITE,
            });
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        p.add(egui::Shape::mesh(mesh));
    }
    p.rect_stroke(
        vp_rect,
        CornerRadius::same(10),
        Stroke::new(1.0, theme::BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    if tab.show_info
        && let Some(ref im) = tab.image_meta
    {
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(theme::BG_SURFACE)
            .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width((inner_w - 22.0).max(160.0));
                let dpi = match (im.dpi_x, im.dpi_y) {
                    (Some(x), Some(y)) => format!("{x:.0}×{y:.0} DPI"),
                    _ => "—".to_owned(),
                };
                ui.label(
                    egui::RichText::new(format!(
                        "{}: {}  •  DPI: {dpi}  •  Frames: {}",
                        lang.t("Формат пикселей", "Pixel format"),
                        im.pixel_format,
                        im.frames
                    ))
                    .monospace()
                    .size(11.0)
                    .color(theme::TEXT_PRIMARY),
                );
                for (k, v) in im.tags.iter().take(6) {
                    ui.label(
                        egui::RichText::new(format!("{k}: {v}"))
                            .monospace()
                            .size(10.5)
                            .color(theme::TEXT_MUTED),
                    );
                }
            });
    }

    ui.add_space(10.0);
    let (res, fmt, pf) = tab
        .image_meta
        .as_ref()
        .map(|im| {
            (
                format!("{}×{}", im.width, im.height),
                im.format_label.clone(),
                im.pixel_format.clone(),
            )
        })
        .unwrap_or_else(|| ("—".to_owned(), "IMG".to_owned(), "—".to_owned()));
    show_5col_metadata_card(
        ui,
        inner_w,
        [
            (lang.t("Путь", "Path"), tab.remote_path.clone()),
            (lang.t("Разрешение", "Resolution"), res),
            (lang.t("Формат", "Format"), fmt),
            (lang.t("Размер", "Size"), format_size(tab.size)),
            (lang.t("Глубина", "Depth"), pf),
        ],
    );
}

fn show_transport_row(
    ui: &mut egui::Ui,
    tab: &mut MediaTab,
    inner_w: f32,
    playing: bool,
    pos_secs: f64,
    dur_secs: f64,
    is_audio: bool,
) {
    let send = |tab: &MediaTab, cmd: MediaCommand| {
        if is_audio {
            if let Some(ref a) = tab.audio {
                a.send(cmd);
            }
        } else if let Some(ref v) = tab.video {
            v.send(cmd);
        }
    };

    let draw_volume = |ui: &mut egui::Ui, tab: &mut MediaTab, slider_w: f32| {
        let vol_btn = loader_ui::icon_button(
            ui,
            IconKind::Volume,
            "",
            26.0,
            true,
            if tab.muted { BtnStyle::Danger } else { BtnStyle::Default },
        );
        if vol_btn.clicked() {
            tab.muted = !tab.muted;
            send(tab, MediaCommand::SetMute(tab.muted));
        }
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = slider_w;
            let slider = ui.add(
                egui::Slider::new(&mut tab.volume, 0.0..=1.0)
                    .show_value(false)
                    .trailing_fill(true),
            );
            if slider.changed() {
                tab.muted = false;
                send(tab, MediaCommand::SetMute(false));
                send(tab, MediaCommand::SetVolume(tab.volume));
            }
        });
    };

    let draw_center = |ui: &mut egui::Ui, tab: &mut MediaTab| {
        if ui.add(theme::regular_button_sized("−5s", Vec2::new(34.0, 28.0))).clicked() {
            send(tab, MediaCommand::Seek((pos_secs - 5.0).max(0.0)));
        }
        let (play_rect, play_resp) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::click());
        let pp = ui.painter_at(play_rect);
        let c = play_rect.center();
        pp.circle_filled(c, 20.0, Color32::from_rgba_unmultiplied(129, 140, 248, if play_resp.hovered() { 70 } else { 42 }));
        pp.circle_filled(c, 16.5, if play_resp.hovered() { Color32::from_rgb(165, 180, 252) } else { Color32::from_rgb(139, 156, 248) });
        loader_ui::paint_icon(
            &pp,
            Rect::from_center_size(c, Vec2::splat(14.0)),
            if playing { IconKind::Pause } else { IconKind::Play },
            Color32::from_rgb(10, 14, 24),
        );
        if play_resp.clicked() {
            send(tab, MediaCommand::TogglePlay);
        }
        if ui.add(theme::regular_button_sized("+5s", Vec2::new(34.0, 28.0))).clicked() {
            send(tab, MediaCommand::Seek((pos_secs + 5.0).min(dur_secs.max(0.0))));
        }
        if ui
            .add(
                egui::Button::new(egui::RichText::new("↻").size(13.0).color(if tab.looping { Color32::WHITE } else { theme::TEXT_MUTED }))
                    .fill(if tab.looping { theme::ACCENT_BLUE } else { theme::BG_SURFACE_ALT })
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(28.0, 28.0)),
            )
            .on_hover_text("Loop")
            .clicked()
        {
            tab.looping = !tab.looping;
            send(tab, MediaCommand::SetLoop(tab.looping));
        }
    };

    let draw_speed = |ui: &mut egui::Ui, tab: &mut MediaTab| {
        if ui
            .add(theme::regular_button_sized(
                &format!("{:.2}x", tab.speed).replace(".00x", ".0x").replace(".50x", ".5x"),
                Vec2::new(48.0, 28.0),
            ))
            .clicked()
        {
            tab.speed = match tab.speed {
                s if (s - 1.0).abs() < 0.05 => 1.25,
                s if (s - 1.25).abs() < 0.05 => 1.5,
                s if (s - 1.5).abs() < 0.05 => 2.0,
                s if (s - 2.0).abs() < 0.05 => 0.75,
                _ => 1.0,
            };
            send(tab, MediaCommand::SetSpeed(tab.speed));
        }
    };

    if inner_w >= 430.0 {
        let slider_w = ((inner_w - 290.0) * 0.48).clamp(50.0, 108.0);
        let left_slot_w = (36.0 + slider_w).max(86.0);
        let right_slot_w = 56.0;
        let center_w = 166.0;
        let gap_left = ((inner_w - center_w) * 0.5 - left_slot_w).max(6.0);
        ui.horizontal(|ui| {
            ui.set_min_height(42.0);
            ui.set_width(inner_w);
            draw_volume(ui, tab, slider_w);
            ui.add_space(gap_left);
            draw_center(ui, tab);
            let used = left_slot_w + gap_left + center_w;
            let gap_right = (inner_w - used - right_slot_w).max(6.0);
            ui.add_space(gap_right);
            draw_speed(ui, tab);
        });
    } else {
        ui.vertical_centered(|ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(40.0);
                draw_center(ui, tab);
            });
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                draw_volume(ui, tab, 72.0);
                ui.add_space(12.0);
                draw_speed(ui, tab);
            });
        });
    }
}

fn show_5col_metadata_card(ui: &mut egui::Ui, inner_w: f32, cols: [(&str, String); 5]) {
    egui::Frame::new()
        .fill(theme::BG_SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::symmetric(12, 9))
        .show(ui, |ui| {
            let cw = ((inner_w - 26.0) / 5.0).max(56.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (i, (label, value)) in cols.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.set_width(if i == 0 || i == 4 { cw * 1.15 } else { cw * 0.9 });
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            egui::RichText::new(*label)
                                .size(10.5)
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(value)
                                    .monospace()
                                    .size(11.0)
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .truncate(),
                        );
                    });
                }
            });
        });
}
