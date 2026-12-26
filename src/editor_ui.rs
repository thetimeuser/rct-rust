use crate::loader_ui;
use crate::settings::AppSettings;
use crate::sftp_ui::format_size;
use crate::ssh::SftpCommand;
use crate::theme;
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Galley, Key, Sense, Stroke, Vec2};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;

pub const MAX_AUTO_EDIT_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightPanelTab {
    Files,
    Editor(usize),
    Media(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxLang {
    Rust,
    Python,
    Shell,
    Json,
    TomlIni,
    Yaml,
    JsTs,
    HtmlXml,
    Css,
    Sql,
    Markdown,
    Plain,
}

impl SyntaxLang {
    pub fn from_filename(name: &str) -> Self {
        let lower = name.to_lowercase();
        let base = lower.rsplit('/').next().unwrap_or(&lower);
        if matches!(
            base,
            ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".env" | "dockerfile" | "makefile"
        ) {
            return if base == ".env" {
                Self::TomlIni
            } else {
                Self::Shell
            };
        }
        let ext = base.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        match ext {
            "rs" => Self::Rust,
            "py" | "pyw" => Self::Python,
            "sh" | "bash" | "zsh" | "fish" | "conf" | "cfg" => Self::Shell,
            "json" | "jsonc" => Self::Json,
            "toml" | "ini" | "env" | "properties" => Self::TomlIni,
            "yml" | "yaml" => Self::Yaml,
            "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" => Self::JsTs,
            "html" | "htm" | "xml" | "svg" => Self::HtmlXml,
            "css" | "scss" => Self::Css,
            "sql" => Self::Sql,
            "md" | "markdown" => Self::Markdown,
            _ => Self::Plain,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::Shell => "Shell",
            Self::Json => "JSON",
            Self::TomlIni => "TOML / INI",
            Self::Yaml => "YAML",
            Self::JsTs => "JS / TS",
            Self::HtmlXml => "HTML / XML",
            Self::Css => "CSS",
            Self::Sql => "SQL",
            Self::Markdown => "Markdown",
            Self::Plain => "Text",
        }
    }
}

pub fn is_likely_text_file(name: &str, size: u64) -> bool {
    if size > MAX_AUTO_EDIT_BYTES {
        return false;
    }
    let lower = name.to_lowercase();
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    if matches!(
        base,
        ".bashrc"
            | ".bash_profile"
            | ".bash_logout"
            | ".profile"
            | ".zshrc"
            | ".env"
            | ".gitignore"
            | ".gitattributes"
            | "dockerfile"
            | "makefile"
            | "readme"
            | "license"
            | "caddyfile"
            | "nginx.conf"
    ) {
        return true;
    }
    let Some((_, ext)) = base.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "txt" | "log"
            | "md"
            | "markdown"
            | "rst"
            | "csv"
            | "tsv"
            | "json"
            | "jsonc"
            | "yaml"
            | "yml"
            | "toml"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "service"
            | "timer"
            | "socket"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "bat"
            | "ps1"
            | "py"
            | "pyw"
            | "rs"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "go"
            | "java"
            | "kt"
            | "js"
            | "mjs"
            | "cjs"
            | "jsx"
            | "ts"
            | "tsx"
            | "html"
            | "htm"
            | "xml"
            | "svg"
            | "css"
            | "scss"
            | "sql"
            | "php"
            | "rb"
            | "lua"
            | "pl"
            | "tf"
            | "lock"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct GalleyCacheKey {
    hash: u64,
    len: usize,
    wrap_bits: u32,
    font_bits: u32,
    lang: SyntaxLang,
    theme_light: bool,
}

pub struct EditorBuffer {
    pub remote_path: String,
    pub name: String,
    pub text: String,
    clean_snapshot: String,
    pub is_crlf: bool,
    pub lossy_utf8: bool,
    pub allow_lossy_save: bool,
    pub lang: SyntaxLang,
    pub saving: bool,
    saving_snapshot: Option<String>,
    pub loading: bool,
    pub load_failed: Option<String>,
    pub loading_done: u64,
    pub loading_total: u64,
    pub loaded_at: Option<Instant>,
    pub status_msg: Option<String>,
    cache_key: Option<GalleyCacheKey>,
    cached_galley: Option<Arc<Galley>>,
}

impl EditorBuffer {
    pub fn new_loading(remote_path: String) -> Self {
        let name = remote_path
            .rsplit('/')
            .next()
            .unwrap_or(&remote_path)
            .to_owned();
        let lang = SyntaxLang::from_filename(&name);
        Self {
            remote_path,
            name,
            text: String::new(),
            clean_snapshot: String::new(),
            is_crlf: false,
            lossy_utf8: false,
            allow_lossy_save: false,
            lang,
            saving: false,
            saving_snapshot: None,
            loading: true,
            load_failed: None,
            loading_done: 0,
            loading_total: 0,
            loaded_at: None,
            status_msg: Some("Загрузка с сервера...".to_owned()),
            cache_key: None,
            cached_galley: None,
        }
    }

    pub fn new_loaded(
        remote_path: String,
        content: String,
        is_crlf: bool,
        lossy_utf8: bool,
    ) -> Self {
        let name = remote_path
            .rsplit('/')
            .next()
            .unwrap_or(&remote_path)
            .to_owned();
        let lang = SyntaxLang::from_filename(&name);
        Self {
            remote_path,
            name,
            clean_snapshot: content.clone(),
            text: content,
            is_crlf,
            lossy_utf8,
            allow_lossy_save: false,
            lang,
            saving: false,
            saving_snapshot: None,
            loading: false,
            load_failed: None,
            loading_done: 0,
            loading_total: 0,
            loaded_at: Some(Instant::now()),
            status_msg: None,
            cache_key: None,
            cached_galley: None,
        }
    }

    pub fn is_dirty(&self) -> bool {
        !self.loading && self.load_failed.is_none() && self.text != self.clean_snapshot
    }

    pub fn can_save(&self) -> bool {
        !self.loading
            && self.load_failed.is_none()
            && !self.saving
            && (!self.lossy_utf8 || self.allow_lossy_save)
    }

    pub fn bytes_for_save(&self) -> Vec<u8> {
        let normalized = if self.is_crlf {
            self.text.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            self.text.replace("\r\n", "\n")
        };
        normalized.into_bytes()
    }

    pub fn mark_saved(&mut self) {
        self.clean_snapshot = self
            .saving_snapshot
            .take()
            .unwrap_or_else(|| self.text.clone());
        self.saving = false;
        self.status_msg = Some("Сохранено".to_owned());
    }

    pub fn loader_alpha(&self) -> f32 {
        if self.loading {
            1.0
        } else if let Some(done_at) = self.loaded_at {
            let elapsed = done_at.elapsed().as_secs_f32();
            const FADE_SECS: f32 = 0.22;
            (1.0 - elapsed / FADE_SECS).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

pub struct EditorPaneState {
    pub tabs: Vec<EditorBuffer>,
    pub active_right_tab: RightPanelTab,
    pub font_size: f32,
    pub show_find: bool,
    pub find_text: String,
    pub replace_text: String,
    pub confirm_close_idx: Option<usize>,
    pub confirm_reload_idx: Option<usize>,
    pub last_error: Option<String>,
}

impl Default for EditorPaneState {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active_right_tab: RightPanelTab::Files,
            font_size: 13.5,
            show_find: false,
            find_text: String::new(),
            replace_text: String::new(),
            confirm_close_idx: None,
            confirm_reload_idx: None,
            last_error: None,
        }
    }
}

impl EditorPaneState {
    pub fn has_open_modal(&self) -> bool {
        self.confirm_close_idx.is_some() || self.confirm_reload_idx.is_some()
    }

    /// Immediately opens or focuses a tab in loading state without waiting for SFTP read!
    pub fn open_or_start_loading(&mut self, remote_path: String, switch_to_tab: bool) {
        self.last_error = None;
        let idx = if let Some(pos) = self.tabs.iter().position(|t| t.remote_path == remote_path) {
            let tab = &mut self.tabs[pos];
            tab.loading = true;
            tab.load_failed = None;
            tab.loading_done = 0;
            tab.loading_total = 0;
            tab.loaded_at = None;
            tab.status_msg = Some("Загрузка с сервера...".to_owned());
            pos
        } else {
            self.tabs.push(EditorBuffer::new_loading(remote_path));
            self.tabs.len() - 1
        };
        if switch_to_tab {
            self.active_right_tab = RightPanelTab::Editor(idx);
        }
    }

    pub fn on_file_progress(&mut self, remote_path: &str, done_bytes: u64, total_bytes: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.remote_path == remote_path) {
            tab.loading_done = done_bytes;
            tab.loading_total = total_bytes;
        }
    }

    pub fn on_file_loaded(
        &mut self,
        remote_path: String,
        content: String,
        is_crlf: bool,
        lossy_utf8: bool,
    ) {
        self.last_error = None;
        if let Some(pos) = self.tabs.iter().position(|t| t.remote_path == remote_path) {
            self.tabs[pos] = EditorBuffer::new_loaded(remote_path, content, is_crlf, lossy_utf8);
        } else {
            self.tabs
                .push(EditorBuffer::new_loaded(remote_path, content, is_crlf, lossy_utf8));
            self.active_right_tab = RightPanelTab::Editor(self.tabs.len() - 1);
        }
    }

    pub fn on_file_saved(&mut self, remote_path: &str) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.remote_path == remote_path) {
            tab.mark_saved();
        }
    }

    pub fn on_editor_error(&mut self, remote_path: Option<&str>, err: String) {
        self.last_error = Some(err.clone());
        if let Some(target) = remote_path {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.remote_path == target) {
                if tab.loading {
                    tab.load_failed = Some(err);
                }
                tab.saving = false;
                tab.saving_snapshot = None;
                tab.loading = false;
            }
        } else {
            for tab in &mut self.tabs {
                tab.saving = false;
                tab.saving_snapshot = None;
            }
        }
    }

    pub fn request_close_tab(&mut self, idx: usize) {
        if self.tabs.get(idx).is_some_and(EditorBuffer::is_dirty) {
            self.confirm_close_idx = Some(idx);
        } else {
            self.close_tab_immediate(idx);
        }
    }

    fn close_tab_immediate(&mut self, idx: usize) {
        if idx < self.tabs.len() {
            self.tabs.remove(idx);
            match self.active_right_tab {
                RightPanelTab::Files | RightPanelTab::Media(_) => {}
                RightPanelTab::Editor(cur) => {
                    if self.tabs.is_empty() {
                        self.active_right_tab = RightPanelTab::Files;
                    } else if cur == idx {
                        self.active_right_tab = RightPanelTab::Editor(idx.min(self.tabs.len() - 1));
                    } else if cur > idx {
                        self.active_right_tab = RightPanelTab::Editor(cur - 1);
                    }
                }
            }
        }
    }
}

/// Top tab strip shared inside the right SFTP panel: `[ SFTP Файлы (N) ]  [ file.py ● × ]  [ test.mp3 × ] ...`
pub fn show_right_panel_tabs(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    state: &mut EditorPaneState,
    media_state: &mut crate::media_ui::MediaPreviewState,
    sftp_count: usize,
    lang: crate::i18n::Language,
) {
    if state.tabs.is_empty() && media_state.tabs.is_empty() {
        return;
    }

    let pane_w = ui.max_rect().width().max(240.0);
    let mut close_req: Option<usize> = None;
    let mut close_media_req: Option<usize> = None;

    egui::Frame::new()
        .fill(theme::bg_titlebar())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .corner_radius(CornerRadius {
            nw: 10,
            ne: 10,
            sw: 0,
            se: 0,
        })
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            let inner_w = (pane_w - 18.0).max(180.0);
            ui.set_width(inner_w);
            egui::ScrollArea::horizontal()
                .id_salt(id_salt.with("right_tabs_scroll"))
                .max_width(inner_w)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(26.0);
                        ui.spacing_mut().item_spacing.x = 5.0;

                        // Tab 0: SFTP Files
                        let files_active = state.active_right_tab == RightPanelTab::Files;
                        let files_label = format!("{}  {sftp_count}", lang.t("SFTP Файлы", "SFTP Files"));
                        let font = FontId::proportional(12.0);
                        let fw = ui.fonts_mut(|f| {
                            f.layout_no_wrap(files_label.clone(), font.clone(), Color32::WHITE)
                                .size()
                                .x
                        }) + 22.0;
                        let (frect, fresp) =
                            ui.allocate_exact_size(Vec2::new(fw, 26.0), Sense::click());
                        let fp = ui.painter_at(frect);
                        fp.rect_filled(
                            frect,
                            CornerRadius::same(7),
                            if files_active {
                                theme::bg_surface_alt()
                            } else if fresp.hovered() {
                                theme::palette().bg_tab_active
                            } else {
                                Color32::TRANSPARENT
                            },
                        );
                        fp.rect_stroke(
                            frect,
                            CornerRadius::same(7),
                            Stroke::new(
                                1.0,
                                if files_active {
                                    theme::accent_blue()
                                } else {
                                    theme::border_subtle()
                                },
                            ),
                            egui::StrokeKind::Inside,
                        );
                        fp.text(
                            frect.center(),
                            Align2::CENTER_CENTER,
                            files_label,
                            font.clone(),
                            if files_active {
                                theme::palette().text_strong
                            } else {
                                theme::text_muted()
                            },
                        );
                        if fresp.clicked() {
                            state.active_right_tab = RightPanelTab::Files;
                        }

                        // Open Editor File Tabs
                        for (idx, tab) in state.tabs.iter().enumerate() {
                            let is_active = state.active_right_tab == RightPanelTab::Editor(idx);
                            let suffix = if tab.loading {
                                " ..."
                            } else if tab.is_dirty() {
                                " ●"
                            } else {
                                ""
                            };
                            let label = format!("{}{suffix}", tab.name);
                            let text_w = ui.fonts_mut(|f| {
                                f.layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
                                    .size()
                                    .x
                            });
                            let tw = (text_w + 32.0).clamp(80.0, 195.0);
                            let (trect, tresp) =
                                ui.allocate_exact_size(Vec2::new(tw, 26.0), Sense::click());
                            let xrect = egui::Rect::from_center_size(
                                egui::pos2(trect.max.x - 13.0, trect.center().y),
                                Vec2::new(16.0, 16.0),
                            );
                            let xresp = ui.interact(
                                xrect,
                                id_salt.with(("right_ed_tab_x", idx)),
                                Sense::click(),
                            );

                            let tp = ui.painter_at(trect);
                            tp.rect_filled(
                                trect,
                                CornerRadius::same(7),
                                if is_active {
                                    theme::bg_surface_alt()
                                } else if tresp.hovered() {
                                    theme::palette().bg_tab_active
                                } else {
                                    Color32::TRANSPARENT
                                },
                            );
                            tp.rect_stroke(
                                trect,
                                CornerRadius::same(7),
                                Stroke::new(
                                    1.0,
                                    if is_active {
                                        theme::accent_blue()
                                    } else {
                                        theme::border_subtle()
                                    },
                                ),
                                egui::StrokeKind::Inside,
                            );

                            let clip = egui::Rect::from_min_max(
                                egui::pos2(trect.min.x + 8.0, trect.min.y),
                                egui::pos2(xrect.min.x - 2.0, trect.max.y),
                            );
                            tp.with_clip_rect(clip).text(
                                egui::pos2(clip.min.x, trect.center().y),
                                Align2::LEFT_CENTER,
                                label,
                                font.clone(),
                                if is_active {
                                    theme::palette().text_strong
                                } else if tab.is_dirty() {
                                    theme::accent_amber()
                                } else if tab.loading {
                                    theme::accent_blue_hover()
                                } else {
                                    theme::text_muted()
                                },
                            );

                            if xresp.hovered() {
                                tp.rect_filled(
                                    xrect,
                                    CornerRadius::same(4),
                                    Color32::from_rgba_unmultiplied(239, 68, 68, 60),
                                );
                            }
                            let xc = xrect.center();
                            let xcol = if xresp.hovered() {
                                theme::palette().text_danger
                            } else {
                                theme::text_muted()
                            };
                            tp.line_segment(
                                [
                                    egui::pos2(xc.x - 3.0, xc.y - 3.0),
                                    egui::pos2(xc.x + 3.0, xc.y + 3.0),
                                ],
                                Stroke::new(1.2, xcol),
                            );
                            tp.line_segment(
                                [
                                    egui::pos2(xc.x + 3.0, xc.y - 3.0),
                                    egui::pos2(xc.x - 3.0, xc.y + 3.0),
                                ],
                                Stroke::new(1.2, xcol),
                            );

                            if xresp.clicked() || tresp.middle_clicked() {
                                close_req = Some(idx);
                            } else if tresp.clicked() {
                                state.active_right_tab = RightPanelTab::Editor(idx);
                            }
                        }

                        // Open Media Preview Tabs (Audio / Video / Image) matching Picture 2
                        for (midx, mtab) in media_state.tabs.iter().enumerate() {
                            let is_active = state.active_right_tab == RightPanelTab::Media(midx);
                            let dot = match mtab.kind {
                                crate::media_meta::MediaKind::Audio => theme::accent_purple(),
                                crate::media_meta::MediaKind::Video => Color32::from_rgb(56, 189, 248),
                                crate::media_meta::MediaKind::Image => theme::accent_emerald(),
                            };
                            let suffix = if mtab.loading { " ..." } else { "" };
                            let label = format!("{}{suffix}", mtab.name);
                            let text_w = ui.fonts_mut(|f| {
                                f.layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
                                    .size()
                                    .x
                            });
                            let tw = (text_w + 46.0).clamp(92.0, 205.0);
                            let (trect, tresp) =
                                ui.allocate_exact_size(Vec2::new(tw, 26.0), Sense::click());
                            let xrect = egui::Rect::from_center_size(
                                egui::pos2(trect.max.x - 13.0, trect.center().y),
                                Vec2::new(16.0, 16.0),
                            );
                            let xresp = ui.interact(
                                xrect,
                                id_salt.with(("right_media_tab_x", midx)),
                                Sense::click(),
                            );
                            let tp = ui.painter_at(trect);
                            tp.rect_filled(
                                trect,
                                CornerRadius::same(7),
                                if is_active {
                                    theme::bg_surface_alt()
                                } else if tresp.hovered() {
                                    theme::palette().bg_tab_active
                                } else {
                                    Color32::TRANSPARENT
                                },
                            );
                            tp.rect_stroke(
                                trect,
                                CornerRadius::same(7),
                                Stroke::new(
                                    1.0,
                                    if is_active {
                                        Color32::from_rgb(99, 102, 241)
                                    } else {
                                        theme::border_subtle()
                                    },
                                ),
                                egui::StrokeKind::Inside,
                            );
                            tp.circle_filled(
                                egui::pos2(trect.min.x + 11.0, trect.center().y),
                                3.5,
                                dot,
                            );
                            let clip = egui::Rect::from_min_max(
                                egui::pos2(trect.min.x + 20.0, trect.min.y),
                                egui::pos2(xrect.min.x - 2.0, trect.max.y),
                            );
                            tp.with_clip_rect(clip).text(
                                egui::pos2(clip.min.x, trect.center().y),
                                Align2::LEFT_CENTER,
                                label,
                                font.clone(),
                                if is_active {
                                    Color32::WHITE
                                } else {
                                    theme::text_muted()
                                },
                            );
                            if xresp.hovered() {
                                tp.rect_filled(
                                    xrect,
                                    CornerRadius::same(4),
                                    Color32::from_rgba_unmultiplied(239, 68, 68, 60),
                                );
                            }
                            let xc = xrect.center();
                            let xcol = if xresp.hovered() {
                                theme::palette().text_danger
                            } else {
                                theme::text_muted()
                            };
                            tp.line_segment(
                                [
                                    egui::pos2(xc.x - 3.0, xc.y - 3.0),
                                    egui::pos2(xc.x + 3.0, xc.y + 3.0),
                                ],
                                Stroke::new(1.2, xcol),
                            );
                            tp.line_segment(
                                [
                                    egui::pos2(xc.x + 3.0, xc.y - 3.0),
                                    egui::pos2(xc.x - 3.0, xc.y + 3.0),
                                ],
                                Stroke::new(1.2, xcol),
                            );

                            if xresp.clicked() || tresp.middle_clicked() {
                                close_media_req = Some(midx);
                            } else if tresp.clicked() {
                                state.active_right_tab = RightPanelTab::Media(midx);
                            }
                        }
                    });
                });
        });

    if let Some(idx) = close_req {
        state.request_close_tab(idx);
    }
    if let Some(midx) = close_media_req {
        media_state.close_tab(midx);
        if let RightPanelTab::Media(cur) = state.active_right_tab {
            if media_state.tabs.is_empty() {
                state.active_right_tab = RightPanelTab::Files;
            } else if cur == midx {
                state.active_right_tab = RightPanelTab::Media(midx.min(media_state.tabs.len() - 1));
            } else if cur > midx {
                state.active_right_tab = RightPanelTab::Media(cur - 1);
            }
        }
    }
}

pub fn show_editor_pane(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    state: &mut EditorPaneState,
    active_idx: usize,
    sftp_tx: &UnboundedSender<SftpCommand>,
    connected: bool,
    settings: &AppSettings,
) {
    if active_idx >= state.tabs.len() {
        state.active_right_tab = RightPanelTab::Files;
        return;
    }

    let pane_w = ui.max_rect().width().max(240.0);
    let prev_spacing_y = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;

    let ctrl_s = ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::S));
    let ctrl_f = ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::F));
    if ctrl_f && !state.has_open_modal() {
        state.show_find = !state.show_find;
    }

    // ─── Editor Action Bar ────────────────────────────────────────────────────
    let mut save_clicked = false;
    let mut reload_clicked = false;
    let mut toggle_eol = false;
    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            let inner_w = (pane_w - 22.0).max(180.0);
            ui.set_width(inner_w);
            let is_loading = state.tabs[active_idx].loading;
            let is_dirty = state.tabs[active_idx].is_dirty();
            let is_saving = state.tabs[active_idx].saving;
            let save_label = if is_saving {
                "Сохранение..."
            } else if is_dirty {
                "Сохранить * (Ctrl+S)"
            } else {
                "Сохранить (Ctrl+S)"
            };
            let eol = if state.tabs[active_idx].is_crlf {
                "CRLF"
            } else {
                "LF"
            };
            let lang_name = state.tabs[active_idx].lang.display_name();

            if inner_w >= 540.0 {
                ui.horizontal(|ui| {
                    ui.set_min_height(26.0);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui
                        .add_enabled(
                            connected && state.tabs[active_idx].can_save(),
                            theme::primary_button_sized(save_label, Vec2::new(0.0, 26.0)),
                        )
                        .clicked()
                    {
                        save_clicked = true;
                    }
                    if ui
                        .add_enabled(
                            connected && !is_loading,
                            theme::regular_button_sized("Перезагрузить", Vec2::new(0.0, 26.0)),
                        )
                        .clicked()
                    {
                        reload_clicked = true;
                    }
                    if ui
                        .add_enabled(
                            !is_loading,
                            theme::regular_button_sized("Поиск", Vec2::new(0.0, 26.0)),
                        )
                        .on_hover_text("Найти / заменить (Ctrl+F)")
                        .clicked()
                    {
                        state.show_find = !state.show_find;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if ui.add(theme::regular_button_sized("A+", Vec2::new(28.0, 26.0))).clicked() {
                            state.font_size = (state.font_size + 1.0).min(24.0);
                        }
                        if ui.add(theme::regular_button_sized("A-", Vec2::new(28.0, 26.0))).clicked() {
                            state.font_size = (state.font_size - 1.0).max(10.0);
                        }
                        if ui
                            .add(theme::regular_button_sized(eol, Vec2::new(46.0, 26.0)))
                            .on_hover_text("Переключить формат переносов строк")
                            .clicked()
                        {
                            toggle_eol = true;
                        }
                        egui::Frame::new()
                            .fill(theme::bg_surface_alt())
                            .stroke(Stroke::new(1.0, theme::border_subtle()))
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(egui::Margin::symmetric(7, 4))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new(lang_name).size(11.0).color(theme::accent_blue_hover()));
                            });
                    });
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                    if ui
                        .add_enabled(
                            connected && state.tabs[active_idx].can_save(),
                            theme::primary_button_sized(save_label, Vec2::new(0.0, 26.0)),
                        )
                        .clicked()
                    {
                        save_clicked = true;
                    }
                    if ui
                        .add_enabled(
                            connected && !is_loading,
                            theme::regular_button_sized("Перезагрузить", Vec2::new(0.0, 26.0)),
                        )
                        .clicked()
                    {
                        reload_clicked = true;
                    }
                    if ui
                        .add_enabled(
                            !is_loading,
                            theme::regular_button_sized("Поиск", Vec2::new(0.0, 26.0)),
                        )
                        .clicked()
                    {
                        state.show_find = !state.show_find;
                    }
                    egui::Frame::new()
                        .fill(theme::bg_surface_alt())
                        .stroke(Stroke::new(1.0, theme::border_subtle()))
                        .corner_radius(CornerRadius::same(5))
                        .inner_margin(egui::Margin::symmetric(7, 4))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(lang_name).size(11.0).color(theme::accent_blue_hover()));
                        });
                    if ui.add(theme::regular_button_sized(eol, Vec2::new(46.0, 26.0))).clicked() {
                        toggle_eol = true;
                    }
                    if ui.add(theme::regular_button_sized("A-", Vec2::new(28.0, 26.0))).clicked() {
                        state.font_size = (state.font_size - 1.0).max(10.0);
                    }
                    if ui.add(theme::regular_button_sized("A+", Vec2::new(28.0, 26.0))).clicked() {
                        state.font_size = (state.font_size + 1.0).min(24.0);
                    }
                });
            }
        });

    if toggle_eol {
        state.tabs[active_idx].is_crlf = !state.tabs[active_idx].is_crlf;
    }
    if (save_clicked || (ctrl_s && !state.has_open_modal()))
        && connected
        && state.tabs[active_idx].can_save()
    {
        let tab = &mut state.tabs[active_idx];
        tab.saving = true;
        tab.saving_snapshot = Some(tab.text.clone());
        tab.status_msg = Some("Сохранение...".to_owned());
        let _ = sftp_tx.send(SftpCommand::WriteTextFile {
            remote_path: tab.remote_path.clone(),
            bytes: tab.bytes_for_save(),
        });
    }
    if reload_clicked && connected {
        if state.tabs[active_idx].is_dirty() {
            state.confirm_reload_idx = Some(active_idx);
        } else {
            let path = state.tabs[active_idx].remote_path.clone();
            state.open_or_start_loading(path.clone(), true);
            let _ = sftp_tx.send(SftpCommand::ReadTextFile { remote_path: path });
        }
    }

    if let Some(ref fail_msg) = state.tabs[active_idx].load_failed.clone() {
        egui::Frame::new()
            .fill(theme::palette().bg_banner_error)
            .stroke(Stroke::new(1.0, theme::accent_red()))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "Не удалось загрузить файл — сохранение заблокировано ({fail_msg})"
                    ))
                    .size(12.0)
                    .color(theme::palette().text_danger),
                );
            });
    } else if state.tabs[active_idx].lossy_utf8 {
        egui::Frame::new()
            .fill(theme::palette().bg_banner_warn)
            .stroke(Stroke::new(1.0, theme::accent_amber()))
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(
                            "Файл содержит некорректную кодировку символов. Сохранение заблокировано во избежание повреждения данных.",
                        )
                        .size(11.5)
                        .color(theme::accent_amber()),
                    );
                    ui.checkbox(
                        &mut state.tabs[active_idx].allow_lossy_save,
                        egui::RichText::new("Разрешить сохранение")
                            .size(11.5)
                            .color(theme::text_primary()),
                    );
                });
            });
    }

    // ─── Optional Find & Replace Strip ────────────────────────────────────────
    if state.show_find {
        egui::Frame::new()
            .fill(theme::bg_surface_alt())
            .stroke(Stroke::new(1.0, theme::border_subtle()))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                let inner_w = (pane_w - 22.0).max(180.0);
                ui.set_width(inner_w);
                ui.horizontal_wrapped(|ui| {
                    ui.set_min_height(24.0);
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    let field_w = ((inner_w - 260.0) * 0.5).clamp(80.0, 190.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut state.find_text)
                            .hint_text("Найти...")
                            .min_size(Vec2::new(field_w, 24.0))
                            .desired_width(field_w)
                            .align(Align2::LEFT_CENTER),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.replace_text)
                            .hint_text("Заменить на...")
                            .min_size(Vec2::new(field_w, 24.0))
                            .desired_width(field_w)
                            .align(Align2::LEFT_CENTER),
                    );
                    let matches = if state.find_text.is_empty() {
                        0
                    } else {
                        state.tabs[active_idx].text.matches(&state.find_text).count()
                    };
                    ui.label(
                        egui::RichText::new(format!("({matches})"))
                            .monospace()
                            .size(11.5)
                            .color(theme::text_muted()),
                    );
                    if ui
                        .add_enabled(
                            matches > 0,
                            theme::regular_button_sized("Заменить 1", Vec2::new(0.0, 24.0)),
                        )
                        .clicked()
                    {
                        let buf = &mut state.tabs[active_idx].text;
                        if let Some(pos) = buf.find(&state.find_text) {
                            buf.replace_range(pos..pos + state.find_text.len(), &state.replace_text);
                        }
                    }
                    if ui
                        .add_enabled(
                            matches > 0,
                            theme::regular_button_sized("Заменить всё", Vec2::new(0.0, 24.0)),
                        )
                        .clicked()
                    {
                        let buf = &mut state.tabs[active_idx].text;
                        *buf = buf.replace(&state.find_text, &state.replace_text);
                    }
                    if ui
                        .add(theme::regular_button_sized("×", Vec2::new(24.0, 24.0)))
                        .clicked()
                    {
                        state.show_find = false;
                    }
                });
            });
    }

    // ─── Code Editor Body + Blurred Non-Blocking Loading Overlay ──────────────
    let status_h = 31.0;
    let body_h = (ui.available_height() - status_h).max(120.0);
    let font_size = state.font_size;
    let font_id = FontId::monospace(font_size);

    let body_resp = egui::Frame::new()
        .fill(theme::bg_terminal())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .inner_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            let body_w = (pane_w - 2.0).max(200.0);
            ui.set_width(body_w);
            ui.set_min_height((body_h - 2.0).max(80.0));

            let line_count = state.tabs[active_idx].text.lines().count().max(1)
                + usize::from(state.tabs[active_idx].text.ends_with('\n'));
            let digits = line_count.to_string().len().max(3);
            let gutter_w = (digits as f32 * font_size * 0.65 + 18.0).max(46.0);
            let code_w = (body_w - gutter_w - 18.0).max(120.0);

            egui::ScrollArea::vertical()
                .id_salt(id_salt.with(("editor_scroll", active_idx)))
                .max_height((body_h - 2.0).max(80.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;

                        let row_h = ui.fonts_mut(|f| f.row_height(&font_id));
                        let mut nums = String::with_capacity(line_count * (digits + 1));
                        for n in 1..=line_count {
                            nums.push_str(&format!("{n:>digits$}\n"));
                        }
                        let gutter_h = (line_count as f32 * row_h + 16.0).max(body_h - 12.0);
                        let (grect, _) =
                            ui.allocate_exact_size(Vec2::new(gutter_w, gutter_h), Sense::hover());
                        let gp = ui.painter_at(grect);
                        gp.rect_filled(grect, 0.0, theme::palette().bg_row_alt);
                        gp.line_segment(
                            [
                                egui::pos2(grect.max.x - 0.5, grect.min.y),
                                egui::pos2(grect.max.x - 0.5, grect.max.y),
                            ],
                            Stroke::new(1.0, theme::border_subtle()),
                        );
                        gp.text(
                            egui::pos2(grect.max.x - 8.0, grect.min.y + 6.0),
                            Align2::RIGHT_TOP,
                            nums,
                            font_id.clone(),
                            theme::text_muted(),
                        );

                        let tab = &mut state.tabs[active_idx];
                        let lang = tab.lang;
                        let is_loading = tab.loading;
                        let mut cache_key = tab.cache_key;
                        let mut cached_galley = tab.cached_galley.clone();

                        let mut layouter =
                            |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
                                let s = buf.as_str();
                                let mut hasher = DefaultHasher::new();
                                s.hash(&mut hasher);
                                let key = GalleyCacheKey {
                                    hash: hasher.finish(),
                                    len: s.len(),
                                    wrap_bits: wrap_width.to_bits(),
                                    font_bits: font_size.to_bits(),
                                    lang,
                                    theme_light: theme::is_light(),
                                };
                                if cache_key == Some(key)
                                    && let Some(ref g) = cached_galley
                                {
                                    return g.clone();
                                }
                                let job = highlight_to_layout_job(s, lang, font_size, wrap_width);
                                let galley = ui.fonts_mut(|f| f.layout_job(job));
                                cache_key = Some(key);
                                cached_galley = Some(galley.clone());
                                galley
                            };

                        ui.add_space(6.0);
                        ui.add_enabled(
                            !is_loading,
                            egui::TextEdit::multiline(&mut tab.text)
                                .id_salt(("code_editor_input", active_idx))
                                .code_editor()
                                .font(font_id.clone())
                                .frame(
                                    egui::Frame::new().inner_margin(egui::Margin::symmetric(2, 6)),
                                )
                                .desired_width(code_w)
                                .desired_rows(28)
                                .lock_focus(true)
                                .layouter(&mut layouter),
                        );

                        tab.cache_key = cache_key;
                        tab.cached_galley = cached_galley;
                    });
                });
        })
        .response;

    // Blurred non-blocking loading overlay while reading or fading out after load
    let tab = &state.tabs[active_idx];
    let loader_alpha = tab.loader_alpha();
    if loader_alpha > 0.01 {
        let progress = if tab.loading && tab.loading_total > 0 {
            Some(tab.loading_done as f32 / tab.loading_total as f32)
        } else {
            None
        };
        let sub = if tab.loading_total > 0 {
            Some(format!(
                "{} / {}",
                format_size(tab.loading_done),
                format_size(tab.loading_total)
            ))
        } else {
            Some(tab.remote_path.clone())
        };
        loader_ui::paint_blurred_loader(
            ui,
            body_resp.rect,
            loader_alpha,
            settings.blur_backdrop,
            &format!("Открытие {}...", tab.name),
            sub.as_deref(),
            progress,
        );
    }

    // ─── Bottom Status Bar ────────────────────────────────────────────────────
    egui::Frame::new()
        .fill(theme::bg_titlebar())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .corner_radius(CornerRadius {
            nw: 0,
            ne: 0,
            sw: 10,
            se: 10,
        })
        .inner_margin(egui::Margin::symmetric(12, 5))
        .show(ui, |ui| {
            let inner_w = (pane_w - 22.0).max(180.0);
            ui.set_width(inner_w);
            ui.horizontal(|ui| {
                ui.set_min_height(18.0);
                let tab = &state.tabs[active_idx];
                ui.label(
                    egui::RichText::new(&tab.remote_path)
                        .monospace()
                        .size(11.0)
                        .color(theme::text_muted()),
                );
                if let Some(ref err) = state.last_error {
                    ui.label(
                        egui::RichText::new(format!("• {err}"))
                            .size(11.0)
                            .color(theme::accent_red()),
                    );
                } else if let Some(ref msg) = tab.status_msg {
                    ui.label(
                        egui::RichText::new(format!("• {msg}"))
                            .size(11.0)
                            .color(theme::accent_emerald()),
                    );
                } else if tab.lossy_utf8 {
                    ui.label(
                        egui::RichText::new("• Бинарные байты заменены")
                            .size(11.0)
                            .color(theme::accent_amber()),
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let lines = tab.text.lines().count().max(1);
                    let bytes = tab.text.len();
                    let status = if tab.loading {
                        "Загрузка..."
                    } else if tab.is_dirty() {
                        "Изменён"
                    } else {
                        "Сохранён"
                    };
                    ui.label(
                        egui::RichText::new(format!("{status}  •  {lines} стр.  •  {bytes} Б"))
                            .size(11.0)
                            .color(if tab.is_dirty() {
                                theme::accent_amber()
                            } else {
                                theme::text_muted()
                            }),
                    );
                });
            });
        });

    ui.spacing_mut().item_spacing.y = prev_spacing_y;

    // ─── Confirm close dirty tab modal ────────────────────────────────────────
    if let Some(idx) = state.confirm_close_idx.take()
        && let Some(name) = state.tabs.get(idx).map(|t| t.name.clone())
    {
        let mut keep_open = true;
        let modal = egui::Modal::new(id_salt.with("editor_close_dirty")).show(ui.ctx(), |ui| {
            ui.set_min_width(340.0);
            ui.heading("Несохранённые изменения");
            ui.add_space(6.0);
            ui.label(format!("Закрыть «{name}» без сохранения?"));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui
                    .add(theme::regular_button_sized("Отмена", Vec2::new(84.0, 28.0)))
                    .clicked()
                {
                    keep_open = false;
                }
                if ui
                    .add(theme::danger_button_sized(
                        "Закрыть без сохранения",
                        Vec2::new(0.0, 28.0),
                    ))
                    .clicked()
                {
                    state.close_tab_immediate(idx);
                    keep_open = false;
                }
            });
        });
        if keep_open && !modal.should_close() {
            state.confirm_close_idx = Some(idx);
        }
    }

    // ─── Confirm reload dirty tab modal ───────────────────────────────────────
    if let Some(idx) = state.confirm_reload_idx.take()
        && let Some((name, remote_path)) = state
            .tabs
            .get(idx)
            .map(|t| (t.name.clone(), t.remote_path.clone()))
    {
        let mut keep_open = true;
        let modal = egui::Modal::new(id_salt.with("editor_reload_dirty")).show(ui.ctx(), |ui| {
            ui.set_min_width(340.0);
            ui.heading("Несохранённые изменения");
            ui.add_space(6.0);
            ui.label(format!(
                "Перезагрузить «{name}» с сервера и потерять локальные правки?"
            ));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui
                    .add(theme::regular_button_sized("Отмена", Vec2::new(84.0, 28.0)))
                    .clicked()
                {
                    keep_open = false;
                }
                if ui
                    .add(theme::danger_button_sized(
                        "Перезагрузить",
                        Vec2::new(0.0, 28.0),
                    ))
                    .clicked()
                {
                    state.open_or_start_loading(remote_path.clone(), true);
                    let _ = sftp_tx.send(SftpCommand::ReadTextFile { remote_path });
                    keep_open = false;
                }
            });
        });
        if keep_open && !modal.should_close() {
            state.confirm_reload_idx = Some(idx);
        }
    }
}

// ─── Lightweight Pure-Rust Syntax Highlighter ─────────────────────────────────

fn syntax_palette() -> (Color32, Color32, Color32, Color32, Color32, Color32, Color32) {
    if theme::is_light() {
        (
            Color32::from_rgb(15, 23, 42),   // plain
            Color32::from_rgb(100, 116, 139),// comment
            Color32::from_rgb(21, 128, 61),  // string
            Color32::from_rgb(124, 58, 237), // keyword
            Color32::from_rgb(180, 83, 9),   // number
            Color32::from_rgb(3, 105, 161),  // type or key
            Color32::from_rgb(71, 85, 105),  // punct
        )
    } else {
        (
            Color32::from_rgb(226, 232, 240), // plain
            Color32::from_rgb(100, 116, 139), // comment
            Color32::from_rgb(134, 239, 172), // string
            Color32::from_rgb(192, 132, 252), // keyword
            Color32::from_rgb(251, 191, 36),  // number
            Color32::from_rgb(125, 211, 252), // type or key
            Color32::from_rgb(148, 163, 184), // punct
        )
    }
}

pub fn highlight_to_layout_job(
    text: &str,
    lang: SyntaxLang,
    font_size: f32,
    wrap_width: f32,
) -> LayoutJob {
    let (
        col_plain,
        col_comment,
        col_string,
        col_keyword,
        col_number,
        col_type_or_key,
        col_punct,
    ) = syntax_palette();
    let _ = (col_plain, col_comment, col_string, col_keyword, col_number, col_type_or_key, col_punct);
    let font_id = FontId::monospace(font_size);
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;

    let push = |job: &mut LayoutJob, slice: &str, color: Color32| {
        if !slice.is_empty() {
            job.append(
                slice,
                0.0,
                TextFormat {
                    font_id: font_id.clone(),
                    color,
                    ..Default::default()
                },
            );
        }
    };

    if lang == SyntaxLang::Plain {
        push(&mut job, text, col_plain);
        return job;
    }

    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];

        if matches!(
            lang,
            SyntaxLang::Python | SyntaxLang::Shell | SyntaxLang::Yaml | SyntaxLang::TomlIni
        ) && b == b'#'
        {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            push(&mut job, &text[start..i], col_comment);
            continue;
        }
        if matches!(
            lang,
            SyntaxLang::Rust | SyntaxLang::JsTs | SyntaxLang::Css | SyntaxLang::Json
        ) && b == b'/'
            && i + 1 < len
            && bytes[i + 1] == b'/'
        {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            push(&mut job, &text[start..i], col_comment);
            continue;
        }
        if lang == SyntaxLang::Sql && b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            push(&mut job, &text[start..i], col_comment);
            continue;
        }
        if lang == SyntaxLang::Markdown && b == b'#' && (i == 0 || bytes[i - 1] == b'\n') {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            push(&mut job, &text[start..i], col_type_or_key);
            continue;
        }

        if b == b'"' || b == b'\'' {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' && lang != SyntaxLang::Python {
                    break;
                }
                i += 1;
            }
            let slice = &text[start..i];
            let mut color = col_string;
            if lang == SyntaxLang::Json {
                let mut k = i;
                while k < len && (bytes[k] == b' ' || bytes[k] == b'\t') {
                    k += 1;
                }
                if k < len && bytes[k] == b':' {
                    color = col_type_or_key;
                }
            }
            push(&mut job, slice, color);
            continue;
        }

        if b.is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let start = i;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            push(&mut job, &text[start..i], col_number);
            continue;
        }

        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || bytes[i] == b'-' && matches!(lang, SyntaxLang::Css | SyntaxLang::HtmlXml))
            {
                i += 1;
            }
            let word = &text[start..i];
            let is_key_or_type = (matches!(lang, SyntaxLang::Yaml | SyntaxLang::TomlIni)
                && bytes.get(i).is_some_and(|&nb| nb == b':' || nb == b'='))
                || (matches!(lang, SyntaxLang::Rust)
                    && word.starts_with(|c: char| c.is_ascii_uppercase()));
            let color = if is_keyword(lang, word) {
                col_keyword
            } else if is_key_or_type {
                col_type_or_key
            } else {
                col_plain
            };
            push(&mut job, word, color);
            continue;
        }

        let ch = text[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        let col = if matches!(
            b,
            b'{' | b'}' | b'[' | b']' | b'(' | b')' | b':' | b';' | b',' | b'=' | b'<' | b'>'
        ) {
            col_punct
        } else {
            col_plain
        };
        push(&mut job, &text[i..next], col);
        i = next;
    }

    job
}

fn is_keyword(lang: SyntaxLang, word: &str) -> bool {
    match lang {
        SyntaxLang::Rust => matches!(
            word,
            "fn" | "let" | "mut" | "pub" | "struct" | "enum" | "impl" | "trait" | "for" | "in"
                | "while" | "loop" | "if" | "else" | "match" | "return" | "use" | "mod" | "async"
                | "await" | "move" | "const" | "static" | "true" | "false" | "where" | "type"
        ),
        SyntaxLang::Python => matches!(
            word,
            "def" | "class" | "import" | "from" | "as" | "return" | "if" | "elif" | "else"
                | "for" | "while" | "in" | "with" | "try" | "except" | "finally" | "async"
                | "await" | "True" | "False" | "None" | "and" | "or" | "not" | "pass" | "lambda"
        ),
        SyntaxLang::Shell => matches!(
            word,
            "if" | "then" | "else" | "elif" | "fi" | "for" | "do" | "done" | "while" | "case"
                | "esac" | "function" | "export" | "local" | "return" | "echo" | "exit" | "true"
                | "false" | "sudo" | "cd" | "set"
        ),
        SyntaxLang::JsTs => matches!(
            word,
            "function" | "const" | "let" | "var" | "return" | "if" | "else" | "for" | "while"
                | "import" | "export" | "from" | "class" | "async" | "await" | "try" | "catch"
                | "true" | "false" | "null" | "undefined" | "type" | "interface"
        ),
        SyntaxLang::Json | SyntaxLang::Yaml | SyntaxLang::TomlIni => {
            matches!(word, "true" | "false" | "null" | "True" | "False" | "None")
        }
        SyntaxLang::Sql => {
            let up = word.to_ascii_uppercase();
            matches!(
                up.as_str(),
                "SELECT" | "FROM" | "WHERE" | "INSERT" | "INTO" | "UPDATE" | "DELETE" | "CREATE"
                    | "TABLE" | "DROP" | "ALTER" | "JOIN" | "LEFT" | "RIGHT" | "ON" | "AND" | "OR"
                    | "NOT" | "NULL" | "VALUES" | "ORDER" | "BY" | "GROUP" | "LIMIT" | "AS"
            )
        }
        SyntaxLang::HtmlXml | SyntaxLang::Css | SyntaxLang::Markdown | SyntaxLang::Plain => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_file_detection_and_lang_mapping() {
        assert!(is_likely_text_file("app.py", 1200));
        assert!(is_likely_text_file(".bashrc", 500));
        assert!(is_likely_text_file("docker-compose.yml", 2048));
        assert!(!is_likely_text_file("archive.zip", 1200));
        assert!(!is_likely_text_file("huge.log", MAX_AUTO_EDIT_BYTES + 1));
        assert_eq!(SyntaxLang::from_filename("main.rs"), SyntaxLang::Rust);
        assert_eq!(SyntaxLang::from_filename("config.json"), SyntaxLang::Json);
        assert_eq!(SyntaxLang::from_filename(".bashrc"), SyntaxLang::Shell);
    }

    #[test]
    fn syntax_highlighter_preserves_exact_text() {
        let src = "fn main() {\n    let x = 42; // test\n    println!(\"привет\");\n}\n";
        let job = highlight_to_layout_job(src, SyntaxLang::Rust, 13.5, 600.0);
        assert_eq!(job.text, src);
        assert!(job.sections.len() > 5);
    }

    #[test]
    fn editor_guards_load_failed_and_lossy_utf8() {
        let mut st = EditorPaneState::default();
        st.open_or_start_loading("/etc/a.conf".to_owned(), true);
        st.open_or_start_loading("/etc/b.conf".to_owned(), false);

        // Per-tab error isolation: error for a.conf must NOT corrupt b.conf
        st.on_editor_error(Some("/etc/a.conf"), "permission denied".to_owned());
        assert!(st.tabs[0].load_failed.is_some());
        assert!(!st.tabs[0].can_save());
        assert!(st.tabs[1].load_failed.is_none());

        // Lossy UTF-8 blocks saving until explicitly allowed
        st.on_file_loaded("/etc/b.conf".to_owned(), "abc\u{FFFD}".to_owned(), false, true);
        assert!(!st.tabs[1].can_save());
        st.tabs[1].allow_lossy_save = true;
        assert!(st.tabs[1].can_save());
    }

    #[test]
    fn editor_saving_snapshot_preserves_dirty_edits() {
        let mut st = EditorPaneState::default();
        st.open_or_start_loading("/tmp/test.txt".to_owned(), true);
        st.on_file_loaded("/tmp/test.txt".to_owned(), "v1".to_owned(), false, false);
        st.tabs[0].text = "v2".to_owned();
        st.tabs[0].saving = true;
        st.tabs[0].saving_snapshot = Some("v2".to_owned());
        // User types more while write is in flight
        st.tabs[0].text = "v3".to_owned();
        st.on_file_saved("/tmp/test.txt");
        assert!(st.tabs[0].is_dirty(), "edits made during save must stay dirty");
        assert_eq!(st.tabs[0].clean_snapshot, "v2");
    }
}
