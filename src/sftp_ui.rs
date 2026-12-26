use crate::archive::ArchiveFormat;
use crate::editor_ui;
use crate::i18n::Language;
use crate::loader_ui::{self, BtnStyle, IconKind};
use crate::media_meta::{self, MediaKind};
use crate::settings::AppSettings;
use crate::ssh::{
    join_remote_path, parent_remote_path, shell_quote_single, PtyCommand, RemoteEntry, SftpCommand,
};
use crate::theme;
use crate::win_drag::{OutboundDragItem, OutboundDragRequest};
use chrono::{DateTime, Local, Utc};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Key, Pos2, Rect, Sense, Stroke, Vec2,
};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug)]
pub enum SftpUiAction {
    OpenInEditor(Vec<String>),
    OpenMediaPreview(RemoteEntry, MediaKind),
    StartOutboundDrag(OutboundDragRequest),
    StartInAppDrag(Vec<(String, String, bool)>),
    DownloadManyToLocalDir(Vec<(String, bool)>),
}

pub fn compute_marquee_selection(
    marquee: Rect,
    visible_viewport: Rect,
    rows: &[(String, Rect)],
    base: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut out = base.clone();
    let clipped_marquee = marquee.intersect(visible_viewport);
    if !clipped_marquee.is_positive() {
        return out;
    }
    for (path, row_rect) in rows {
        if !row_rect.intersects(visible_viewport) {
            continue;
        }
        let vis_row = row_rect.intersect(visible_viewport);
        if vis_row.intersects(clipped_marquee) {
            out.insert(path.clone());
        }
    }
    out
}

pub struct TransferStatus {
    pub label: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Size,
    Modified,
}

enum PickerResult {
    UploadFiles(Vec<PathBuf>),
    DownloadTarget {
        remote_path: String,
        local_path: PathBuf,
    },
    DownloadDirTarget {
        remote_dir: String,
        local_dir: PathBuf,
    },
    DownloadManyTarget {
        items: Vec<(String, bool)>,
        local_parent_dir: PathBuf,
    },
    DownloadArchiveTarget {
        items: Vec<(String, bool)>,
        local_archive_path: PathBuf,
        format: ArchiveFormat,
    },
}

#[derive(Debug, Clone, Copy)]
struct Columns {
    icon_x: f32,
    icon_w: f32,
    name_x: f32,
    name_w: f32,
    size_x: f32,
    size_w: f32,
    perms_x: f32,
    perms_w: f32,
    mtime_x: f32,
    mtime_w: f32,
}

fn compute_columns(total_w: f32) -> Columns {
    let icon_w = 28.0;
    let size_w = 78.0;
    let perms_w = if total_w >= 430.0 { 88.0 } else { 0.0 };
    let mtime_w = if total_w >= 540.0 { 118.0 } else { 0.0 };
    let name_w = (total_w - icon_w - size_w - perms_w - mtime_w).max(80.0);

    let icon_x = 0.0;
    let name_x = icon_x + icon_w;
    let size_x = name_x + name_w;
    let perms_x = size_x + size_w;
    let mtime_x = perms_x + perms_w;

    Columns {
        icon_x,
        icon_w,
        name_x,
        name_w,
        size_x,
        size_w,
        perms_x,
        perms_w,
        mtime_x,
        mtime_w,
    }
}

pub struct SftpPaneState {
    pub current_path: String,
    pub path_input: String,
    pub editing_path: bool,
    focus_path_input: bool,
    pub entries: Vec<RemoteEntry>,
    pub selected_paths: BTreeSet<String>,
    selection_anchor: Option<String>,
    selection_cursor: Option<String>,
    pub filter: String,
    pub show_hidden: bool,
    pub loading: bool,
    pub loading_target: String,
    loading_finished_at: Option<Instant>,
    pub disk_free_bytes: Option<u64>,
    pub last_error: Option<String>,
    pub last_notice: Option<String>,
    pub transfer: Option<TransferStatus>,

    pub sort_col: SortColumn,
    pub sort_asc: bool,

    // Dialog states
    pub show_mkdir_modal: bool,
    pub mkdir_name: String,
    pub show_mkfile_modal: bool,
    pub mkfile_name: String,
    pub rename_target: Option<(String, String)>,
    pub delete_targets: Option<Vec<(String, String, bool)>>,
    focus_modal_input: bool,
    drag_origin: Option<(String, Pos2)>,
    marquee_origin: Option<Pos2>,
    marquee_current: Option<Pos2>,
    marquee_base: BTreeSet<String>,
    marquee_active: bool,
    suppress_next_click: bool,

    picker_rx: mpsc::Receiver<PickerResult>,
    picker_tx: mpsc::Sender<PickerResult>,
}

impl Default for SftpPaneState {
    fn default() -> Self {
        let (picker_tx, picker_rx) = mpsc::channel();
        Self {
            current_path: "/".to_owned(),
            path_input: "/".to_owned(),
            editing_path: false,
            focus_path_input: false,
            entries: Vec::new(),
            selected_paths: BTreeSet::new(),
            selection_anchor: None,
            selection_cursor: None,
            filter: String::new(),
            show_hidden: true,
            loading: false,
            loading_target: "/".to_owned(),
            loading_finished_at: None,
            disk_free_bytes: None,
            last_error: None,
            last_notice: None,
            transfer: None,
            sort_col: SortColumn::Name,
            sort_asc: true,
            show_mkdir_modal: false,
            mkdir_name: String::new(),
            show_mkfile_modal: false,
            mkfile_name: String::new(),
            rename_target: None,
            delete_targets: None,
            focus_modal_input: false,
            drag_origin: None,
            marquee_origin: None,
            marquee_current: None,
            marquee_base: BTreeSet::new(),
            marquee_active: false,
            suppress_next_click: false,
            picker_rx,
            picker_tx,
        }
    }
}

impl SftpPaneState {
    pub fn has_open_modal(&self) -> bool {
        self.show_mkdir_modal
            || self.show_mkfile_modal
            || self.rename_target.is_some()
            || self.delete_targets.is_some()
    }

    pub fn begin_nav(&mut self, target_label: String) {
        self.loading = true;
        self.loading_target = target_label;
        self.loading_finished_at = None;
    }

    pub fn on_dir_loaded(&mut self, path: String, entries: Vec<RemoteEntry>) {
        let changed_dir = self.current_path != path;
        self.current_path = path.clone();
        self.path_input = path;
        self.editing_path = false;
        self.focus_path_input = false;
        self.entries = entries;
        self.loading = false;
        self.loading_finished_at = Some(Instant::now());
        self.last_error = None;
        if changed_dir {
            self.selected_paths.clear();
            self.selection_anchor = None;
            self.selection_cursor = None;
        } else {
            self.selected_paths
                .retain(|p| self.entries.iter().any(|e| &e.full_path == p));
        }
    }

    pub fn folder_loader_alpha(&self) -> f32 {
        if self.loading {
            1.0
        } else if let Some(done_at) = self.loading_finished_at {
            let elapsed = done_at.elapsed().as_secs_f32();
            const FADE_SECS: f32 = 0.24;
            (1.0 - elapsed / FADE_SECS).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn poll_pickers(&mut self, sftp_tx: &UnboundedSender<SftpCommand>) {
        while let Ok(res) = self.picker_rx.try_recv() {
            match res {
                PickerResult::UploadFiles(files) => {
                    for local_path in files {
                        if let Some(name) =
                            local_path.file_name().map(|n| n.to_string_lossy().into_owned())
                        {
                            let remote_path = join_remote_path(&self.current_path, &name);
                            let _ = sftp_tx.send(SftpCommand::Upload {
                                local_path,
                                remote_path,
                            });
                        }
                    }
                }
                PickerResult::DownloadTarget {
                    remote_path,
                    local_path,
                } => {
                    let _ = sftp_tx.send(SftpCommand::Download {
                        remote_path,
                        local_path,
                    });
                }
                PickerResult::DownloadDirTarget {
                    remote_dir,
                    local_dir,
                } => {
                    let _ = sftp_tx.send(SftpCommand::DownloadDir {
                        remote_dir,
                        local_dir,
                    });
                }
                PickerResult::DownloadManyTarget {
                    items,
                    local_parent_dir,
                } => {
                    let _ = sftp_tx.send(SftpCommand::DownloadManyToDir {
                        items,
                        local_parent_dir,
                    });
                }
                PickerResult::DownloadArchiveTarget {
                    items,
                    local_archive_path,
                    format,
                } => {
                    if items.len() == 1 {
                        let (remote_path, is_dir) = items[0].clone();
                        let _ = sftp_tx.send(SftpCommand::DownloadAsArchive {
                            remote_path,
                            is_dir,
                            local_archive_path,
                            format,
                        });
                    } else {
                        let _ = sftp_tx.send(SftpCommand::DownloadManyAsArchive {
                            items,
                            local_archive_path,
                            format,
                        });
                    }
                }
            }
        }
    }

    fn spawn_upload_picker(&self, ctx: egui::Context) {
        let tx = self.picker_tx.clone();
        std::thread::spawn(move || {
            if let Some(files) = rfd::FileDialog::new()
                .set_title("Выберите файлы для загрузки на сервер")
                .pick_files()
            {
                let _ = tx.send(PickerResult::UploadFiles(files));
                ctx.request_repaint();
            }
        });
    }

    pub fn spawn_download_picker(&self, remote_path: String, file_name: String, ctx: egui::Context) {
        let tx = self.picker_tx.clone();
        std::thread::spawn(move || {
            if let Some(local_path) = rfd::FileDialog::new()
                .set_title("Сохранить файл локально")
                .set_file_name(&file_name)
                .save_file()
            {
                let _ = tx.send(PickerResult::DownloadTarget {
                    remote_path,
                    local_path,
                });
                ctx.request_repaint();
            }
        });
    }

    fn spawn_download_dir_picker(
        &self,
        remote_dir: String,
        folder_name: String,
        ctx: egui::Context,
    ) {
        let tx = self.picker_tx.clone();
        std::thread::spawn(move || {
            if let Some(parent_dir) = rfd::FileDialog::new()
                .set_title("Выберите папку на ПК для сохранения")
                .pick_folder()
            {
                let local_dir = parent_dir.join(&folder_name);
                let _ = tx.send(PickerResult::DownloadDirTarget {
                    remote_dir,
                    local_dir,
                });
                ctx.request_repaint();
            }
        });
    }

    fn spawn_download_many_picker(&self, items: Vec<(String, bool)>, ctx: egui::Context) {
        let tx = self.picker_tx.clone();
        std::thread::spawn(move || {
            if let Some(local_parent_dir) = rfd::FileDialog::new()
                .set_title("Выберите папку на ПК для скачивания выбранных файлов")
                .pick_folder()
            {
                let _ = tx.send(PickerResult::DownloadManyTarget {
                    items,
                    local_parent_dir,
                });
                ctx.request_repaint();
            }
        });
    }

    fn spawn_download_archive_picker(
        &self,
        items: Vec<(String, bool)>,
        suggested_base: String,
        format: ArchiveFormat,
        ctx: egui::Context,
    ) {
        let tx = self.picker_tx.clone();
        let suggested = format!("{suggested_base}.{}", format.extension());
        std::thread::spawn(move || {
            if let Some(local_archive_path) = rfd::FileDialog::new()
                .set_title("Сохранить архив на ПК")
                .set_file_name(&suggested)
                .save_file()
            {
                let _ = tx.send(PickerResult::DownloadArchiveTarget {
                    items,
                    local_archive_path,
                    format,
                });
                ctx.request_repaint();
            }
        });
    }

    fn toggle_sort(&mut self, col: SortColumn) {
        if self.sort_col == col {
            self.sort_asc = !self.sort_asc;
        } else {
            self.sort_col = col;
            self.sort_asc = matches!(col, SortColumn::Name);
        }
    }

    pub fn apply_click_selection(
        &mut self,
        visible_paths: &[String],
        clicked_idx: usize,
        ctrl: bool,
        shift: bool,
    ) {
        let Some(clicked_path) = visible_paths.get(clicked_idx).cloned() else {
            return;
        };

        if shift {
            let anchor_idx = self
                .selection_anchor
                .as_ref()
                .and_then(|a| visible_paths.iter().position(|p| p == a))
                .unwrap_or(clicked_idx);
            let (lo, hi) = if anchor_idx <= clicked_idx {
                (anchor_idx, clicked_idx)
            } else {
                (clicked_idx, anchor_idx)
            };
            if !ctrl {
                self.selected_paths.clear();
            }
            for p in &visible_paths[lo..=hi] {
                self.selected_paths.insert(p.clone());
            }
            self.selection_cursor = Some(clicked_path);
        } else if ctrl {
            if !self.selected_paths.remove(&clicked_path) {
                self.selected_paths.insert(clicked_path.clone());
            }
            self.selection_anchor = Some(clicked_path.clone());
            self.selection_cursor = Some(clicked_path);
        } else {
            self.selected_paths.clear();
            self.selected_paths.insert(clicked_path.clone());
            self.selection_anchor = Some(clicked_path.clone());
            self.selection_cursor = Some(clicked_path);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn show_sftp_pane(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    state: &mut SftpPaneState,
    sftp_tx: &UnboundedSender<SftpCommand>,
    pty_tx: &UnboundedSender<PtyCommand>,
    connected: bool,
    has_top_tabs: bool,
    local_files_visible: bool,
    in_app_drag_active: bool,
    settings: &AppSettings,
    lang: Language,
) -> Vec<SftpUiAction> {
    let mut actions = Vec::new();
    state.poll_pickers(sftp_tx);

    let pane_rect = ui.max_rect();
    let pane_w = pane_rect.width().max(240.0);
    ui.set_max_width(pane_w);

    let table_id = id_salt.with("sftp_table_focus");
    let prev_spacing_y = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;

    let top_corners = if has_top_tabs {
        CornerRadius::ZERO
    } else {
        CornerRadius {
            nw: 10,
            ne: 10,
            sw: 0,
            se: 0,
        }
    };

    // ─── Section 1: Header, Breadcrumbs & Path Bar ────────────────────────────
    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .corner_radius(top_corners)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let inner_w = (pane_w - 26.0).max(180.0);
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);

            // Row 1: Folder icon + "SFTP Файлы" + count pill | nav buttons (responsive wrap on narrow panes)
            let draw_sftp_title = |ui: &mut egui::Ui| {
                let (fi_rect, _) = ui.allocate_exact_size(Vec2::new(15.0, 15.0), Sense::hover());
                paint_folder_icon(&ui.painter_at(fi_rect), fi_rect, theme::text_muted());
                ui.label(
                    egui::RichText::new(lang.t("SFTP Файлы", "SFTP Files"))
                        .strong()
                        .size(13.5)
                        .color(theme::text_primary()),
                );
                egui::Frame::new()
                    .fill(theme::bg_surface_alt())
                    .stroke(Stroke::new(1.0, theme::border_subtle()))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(egui::Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(format!("{}", state.entries.len()))
                                .monospace()
                                .size(11.0)
                                .color(theme::text_muted()),
                        );
                    });
            };
            let mut nav_up = false;
            let mut nav_home = false;
            let mut nav_refresh = false;
            let mut nav_cd = false;

            if inner_w >= 510.0 {
                ui.horizontal(|ui| {
                    ui.set_min_height(26.0);
                    draw_sftp_title(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        nav_cd = loader_ui::icon_button(ui, IconKind::Terminal, lang.t("cd в консоли", "cd in console"), 26.0, connected, BtnStyle::Default)
                            .on_hover_text(lang.t("Перейти в текущую папку в SSH-консоли слева", "cd into current folder in SSH console"))
                            .clicked();
                        nav_refresh = loader_ui::icon_button(ui, IconKind::Refresh, lang.t("Обновить", "Refresh"), 26.0, connected, BtnStyle::Default)
                            .on_hover_text(lang.t("Обновить список (F5)", "Refresh list (F5)"))
                            .clicked();
                        nav_home = loader_ui::icon_button(ui, IconKind::Home, lang.t("Домой", "Home"), 26.0, connected, BtnStyle::Default)
                            .clicked();
                        nav_up = loader_ui::icon_button(ui, IconKind::Up, lang.t("Вверх", "Up"), 26.0, connected && state.current_path != "/", BtnStyle::Default)
                            .on_hover_text(lang.t("На уровень выше (Backspace)", "Parent folder (Backspace)"))
                            .clicked();
                    });
                });
            } else {
                ui.horizontal(|ui| {
                    ui.set_min_height(24.0);
                    draw_sftp_title(ui);
                });
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                    nav_up = loader_ui::icon_button(ui, IconKind::Up, lang.t("Вверх", "Up"), 25.0, connected && state.current_path != "/", BtnStyle::Default).clicked();
                    nav_home = loader_ui::icon_button(ui, IconKind::Home, lang.t("Домой", "Home"), 25.0, connected, BtnStyle::Default).clicked();
                    nav_refresh = loader_ui::icon_button(ui, IconKind::Refresh, lang.t("Обновить", "Refresh"), 25.0, connected, BtnStyle::Default).clicked();
                    nav_cd = loader_ui::icon_button(ui, IconKind::Terminal, lang.t("cd в консоли", "cd in console"), 25.0, connected, BtnStyle::Default).clicked();
                });
            }
            if nav_cd {
                let cmd = format!("cd {}\r", shell_quote_single(&state.current_path));
                let _ = pty_tx.send(PtyCommand::Write(cmd.into_bytes()));
            }
            if nav_refresh {
                let cur = state.current_path.clone();
                state.begin_nav(cur.clone());
                let _ = sftp_tx.send(SftpCommand::ListDir(cur));
            }
            if nav_home {
                state.begin_nav("~".to_owned());
                let _ = sftp_tx.send(SftpCommand::GoHome);
            }
            if nav_up {
                let parent = parent_remote_path(&state.current_path);
                state.begin_nav(parent.clone());
                let _ = sftp_tx.send(SftpCommand::ListDir(parent));
            }

            // Ctrl+L activates inline path editing
            if connected
                && !state.has_open_modal()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::L))
            {
                state.path_input = state.current_path.clone();
                state.editing_path = true;
                state.focus_path_input = true;
            }

            // Row 2: Unified Breadcrumbs / Editable Address Bar (like Explorer / VS Code)
            let addr_stroke = if state.editing_path {
                Stroke::new(1.0, theme::accent_blue())
            } else {
                Stroke::new(1.0, theme::border_subtle())
            };
            if !state.editing_path {
                let segments = split_breadcrumbs(&state.current_path);
                let mut crumb_nav: Option<String> = None;
                let mut enter_edit = false;
                egui::Frame::new()
                    .fill(theme::bg_input())
                    .stroke(addr_stroke)
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(egui::Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.set_width((inner_w - 18.0).max(80.0));
                        ui.set_min_height(22.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let edit_btn_w = 22.0;
                            let scroll_w = (ui.available_width() - edit_btn_w - 4.0).max(40.0);
                            egui::ScrollArea::horizontal()
                                .id_salt(id_salt.with("breadcrumbs_scroll"))
                                .auto_shrink([false, true])
                                .max_width(scroll_w)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.set_min_height(20.0);
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        for (idx, (label, full_path)) in segments.iter().enumerate() {
                                            let is_last = idx + 1 == segments.len();
                                            let color = if is_last {
                                                theme::text_primary()
                                            } else {
                                                theme::accent_blue_hover()
                                            };
                                            let btn = egui::Button::new(
                                                egui::RichText::new(label)
                                                    .size(12.0)
                                                    .monospace()
                                                    .color(color),
                                            )
                                            .frame(false);
                                            if ui.add_enabled(connected, btn).clicked() && !is_last {
                                                crumb_nav = Some(full_path.clone());
                                            }
                                            if !is_last && label != "/" {
                                                ui.label(
                                                    egui::RichText::new("/")
                                                        .size(11.5)
                                                        .color(theme::text_muted()),
                                                );
                                            }
                                        }
                                        // Empty trailing clickable area -> switch to text input
                                        let rem_w = ui.available_width().max(24.0);
                                        let (_r, trail_resp) = ui.allocate_exact_size(
                                            Vec2::new(rem_w, 20.0),
                                            Sense::click(),
                                        );
                                        if connected
                                            && trail_resp
                                                .on_hover_cursor(egui::CursorIcon::Text)
                                                .on_hover_text(lang.t(
                                                    "Клик — редактировать путь (Ctrl+L)",
                                                    "Click to edit path (Ctrl+L)",
                                                ))
                                                .clicked()
                                        {
                                            enter_edit = true;
                                        }
                                    });
                                });
                            if loader_ui::icon_button(
                                ui,
                                IconKind::Edit,
                                "",
                                20.0,
                                connected,
                                BtnStyle::Default,
                            )
                            .on_hover_text(lang.t(
                                "Редактировать путь (Ctrl+L)",
                                "Edit path (Ctrl+L)",
                            ))
                            .clicked()
                            {
                                enter_edit = true;
                            }
                        });
                    });
                if let Some(target) = crumb_nav {
                    state.begin_nav(target.clone());
                    let _ = sftp_tx.send(SftpCommand::ListDir(target));
                } else if enter_edit {
                    state.path_input = state.current_path.clone();
                    state.editing_path = true;
                    state.focus_path_input = true;
                }
            } else {
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    let go_w = 34.0;
                    let path_w = (inner_w - go_w - 6.0).max(80.0);
                    let resp = ui.add_enabled(
                        connected,
                        egui::TextEdit::singleline(&mut state.path_input)
                            .id(id_salt.with("path_input_edit"))
                            .font(FontId::monospace(12.0))
                            .min_size(Vec2::new(path_w, 28.0))
                            .desired_width(path_w)
                            .align(Align2::LEFT_CENTER)
                            .hint_text("/root"),
                    );
                    if state.focus_path_input {
                        resp.request_focus();
                        state.focus_path_input = false;
                    }
                    let esc = resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape));
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let go_resp = ui
                        .add_enabled(
                            connected,
                            theme::regular_button_sized("→", Vec2::new(go_w, 28.0)),
                        )
                        .on_hover_text(lang.t("Перейти по указанному пути", "Go to path"));
                    let go_clicked = go_resp.clicked();
                    if esc {
                        state.path_input = state.current_path.clone();
                        state.editing_path = false;
                        resp.surrender_focus();
                    } else if enter || go_clicked {
                        let target = state.path_input.trim().to_owned();
                        state.editing_path = false;
                        if !target.is_empty() {
                            state.begin_nav(target.clone());
                            let _ = sftp_tx.send(SftpCommand::ListDir(target));
                        }
                    } else if resp.lost_focus() && !go_resp.hovered() && !go_resp.is_pointer_button_down_on() {
                        state.path_input = state.current_path.clone();
                        state.editing_path = false;
                    }
                });
            }
        });

    // ─── Section 2: Action Toolbar & Filter Bar ───────────────────────────────
    let selected_entries: Vec<RemoteEntry> = state
        .entries
        .iter()
        .filter(|e| state.selected_paths.contains(&e.full_path))
        .cloned()
        .collect();
    let sel_count = selected_entries.len();
    let single_entry = if sel_count == 1 {
        selected_entries.first().cloned()
    } else {
        None
    };

    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let inner_w = (pane_w - 26.0).max(180.0);
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);

            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(28.0);
                if loader_ui::icon_button(
                    ui,
                    IconKind::Upload,
                    "Загрузить",
                    28.0,
                    connected,
                    BtnStyle::Primary,
                )
                .on_hover_text("Загрузить файлы с ПК (можно также перетащить мышью)")
                .clicked()
                {
                    state.spawn_upload_picker(ui.ctx().clone());
                }

                let dl_label = if sel_count > 1 {
                    format!("Скачать ({sel_count})")
                } else {
                    "Скачать".to_owned()
                };
                if loader_ui::icon_button(
                    ui,
                    IconKind::Download,
                    &dl_label,
                    28.0,
                    connected && sel_count > 0,
                    BtnStyle::Default,
                )
                .on_hover_text("Скачать выбранные файлы или папки")
                .clicked()
                {
                    if let Some(entry) = single_entry.clone() {
                        if entry.navigates_as_dir() {
                            state.spawn_download_dir_picker(
                                entry.full_path,
                                entry.name,
                                ui.ctx().clone(),
                            );
                        } else {
                            state.spawn_download_picker(
                                entry.full_path,
                                entry.name,
                                ui.ctx().clone(),
                            );
                        }
                    } else if sel_count > 1 {
                        let items = selected_entries
                            .iter()
                            .map(|e| (e.full_path.clone(), e.navigates_as_dir()))
                            .collect();
                        state.spawn_download_many_picker(items, ui.ctx().clone());
                    }
                }

                if local_files_visible {
                    let to_pc_label = if lang == Language::En {
                        if sel_count > 1 {
                            format!("← To PC ({sel_count})")
                        } else {
                            "← To PC".to_owned()
                        }
                    } else if sel_count > 1 {
                        format!("← На ПК ({sel_count})")
                    } else {
                        "← На ПК".to_owned()
                    };
                    let to_pc_tip = if lang == Language::En {
                        "Download selected items into the open local folder"
                    } else {
                        "Скачать выбранное прямо в открытую папку на этом устройстве"
                    };
                    if ui
                        .add_enabled(
                            connected && sel_count > 0,
                            theme::regular_button_sized(&to_pc_label, Vec2::new(0.0, 28.0)),
                        )
                        .on_hover_text(to_pc_tip)
                        .clicked()
                    {
                        let items = selected_entries
                            .iter()
                            .map(|e| (e.full_path.clone(), e.navigates_as_dir()))
                            .collect();
                        actions.push(SftpUiAction::DownloadManyToLocalDir(items));
                    }
                }

                let selected_files: Vec<String> = selected_entries
                    .iter()
                    .filter(|e| !e.navigates_as_dir())
                    .map(|e| e.full_path.clone())
                    .collect();
                if loader_ui::icon_button(
                    ui,
                    IconKind::Edit,
                    "Редактор",
                    28.0,
                    connected && !selected_files.is_empty(),
                    BtnStyle::Default,
                )
                .on_hover_text("Открыть выбранные файлы во вкладке редактора кода")
                .clicked()
                {
                    actions.push(SftpUiAction::OpenInEditor(
                        selected_files.into_iter().take(8).collect(),
                    ));
                }

                if loader_ui::icon_button(
                    ui,
                    IconKind::NewFile,
                    "Файл",
                    28.0,
                    connected,
                    BtnStyle::Default,
                )
                .clicked()
                {
                    state.mkfile_name.clear();
                    state.show_mkfile_modal = true;
                    state.focus_modal_input = true;
                }

                if loader_ui::icon_button(
                    ui,
                    IconKind::NewFolder,
                    "Папка",
                    28.0,
                    connected,
                    BtnStyle::Default,
                )
                .clicked()
                {
                    state.mkdir_name.clear();
                    state.show_mkdir_modal = true;
                    state.focus_modal_input = true;
                }

                let arch_enabled = connected && sel_count > 0;
                let arch_label = if sel_count > 1 {
                    format!("Архив ({sel_count}) ▾")
                } else {
                    "Архив ▾".to_owned()
                };
                let arch_btn = loader_ui::icon_button(
                    ui,
                    IconKind::Archive,
                    &arch_label,
                    28.0,
                    arch_enabled,
                    BtnStyle::Default,
                )
                .on_hover_text("Скачать как архив или заархивировать на сервере");

                if arch_enabled {
                    let arch_items: Vec<(String, bool)> = selected_entries
                        .iter()
                        .map(|e| (e.full_path.clone(), e.navigates_as_dir()))
                        .collect();
                    let base_name = single_entry
                        .as_ref()
                        .map(|e| e.name.clone())
                        .unwrap_or_else(|| format!("selected_{sel_count}"));

                    egui::Popup::menu(&arch_btn).show(|ui| {
                        if ui.button("Скачать как .zip на ПК...").clicked() {
                            state.spawn_download_archive_picker(
                                arch_items.clone(),
                                base_name.clone(),
                                ArchiveFormat::Zip,
                                ui.ctx().clone(),
                            );
                            ui.close();
                        }
                        if ui.button("Скачать как .tar.gz на ПК...").clicked() {
                            state.spawn_download_archive_picker(
                                arch_items.clone(),
                                base_name.clone(),
                                ArchiveFormat::TarGz,
                                ui.ctx().clone(),
                            );
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Заархивировать на сервере (.tar.gz)").clicked() {
                            let archive_path = join_remote_path(
                                &state.current_path,
                                &format!("{base_name}.tar.gz"),
                            );
                            if arch_items.len() == 1 {
                                let _ = sftp_tx.send(SftpCommand::ArchiveOnServer {
                                    remote_path: arch_items[0].0.clone(),
                                    is_dir: arch_items[0].1,
                                    archive_path,
                                    format: ArchiveFormat::TarGz,
                                });
                            } else {
                                let _ = sftp_tx.send(SftpCommand::ArchiveManyOnServer {
                                    items: arch_items.clone(),
                                    archive_path,
                                    format: ArchiveFormat::TarGz,
                                });
                            }
                            ui.close();
                        }
                        if ui.button("Заархивировать на сервере (.zip)").clicked() {
                            let archive_path = join_remote_path(
                                &state.current_path,
                                &format!("{base_name}.zip"),
                            );
                            if arch_items.len() == 1 {
                                let _ = sftp_tx.send(SftpCommand::ArchiveOnServer {
                                    remote_path: arch_items[0].0.clone(),
                                    is_dir: arch_items[0].1,
                                    archive_path,
                                    format: ArchiveFormat::Zip,
                                });
                            } else {
                                let _ = sftp_tx.send(SftpCommand::ArchiveManyOnServer {
                                    items: arch_items.clone(),
                                    archive_path,
                                    format: ArchiveFormat::Zip,
                                });
                            }
                            ui.close();
                        }
                        if let Some(ref single) = single_entry
                            && is_archive_name(&single.name)
                        {
                            ui.separator();
                            if ui.button("Распаковать здесь на сервере").clicked() {
                                let _ = sftp_tx.send(SftpCommand::ExtractOnServer {
                                    archive_path: single.full_path.clone(),
                                    target_dir: state.current_path.clone(),
                                });
                                ui.close();
                            }
                        }
                    });
                }

                if loader_ui::icon_button(
                    ui,
                    IconKind::Rename,
                    "Переименовать",
                    28.0,
                    connected && single_entry.is_some(),
                    BtnStyle::Default,
                )
                .on_hover_text("Переименовать (F2)")
                .clicked()
                    && let Some(entry) = single_entry.clone()
                {
                    state.rename_target = Some((entry.full_path, entry.name));
                    state.focus_modal_input = true;
                }

                let del_label = if sel_count > 1 {
                    format!("Удалить ({sel_count})")
                } else {
                    "Удалить".to_owned()
                };
                if loader_ui::icon_button(
                    ui,
                    IconKind::Trash,
                    &del_label,
                    28.0,
                    connected && sel_count > 0,
                    BtnStyle::Danger,
                )
                .on_hover_text("Удалить выбранные элементы рекурсивно (Delete)")
                .clicked()
                {
                    let list = selected_entries
                        .iter()
                        .map(|e| (e.full_path.clone(), e.name.clone(), e.is_dir))
                        .collect();
                    state.delete_targets = Some(list);
                }
            });

            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                let has_filter = !state.filter.is_empty();
                let reserve = if has_filter { 148.0 } else { 118.0 };
                let filter_w = (inner_w - reserve).max(80.0);
                ui.add(
                    egui::TextEdit::singleline(&mut state.filter)
                        .hint_text("Фильтр по имени...")
                        .min_size(Vec2::new(filter_w, 26.0))
                        .desired_width(filter_w)
                        .align(Align2::LEFT_CENTER),
                );
                if has_filter
                    && ui
                        .add(theme::regular_button_sized("×", Vec2::new(26.0, 26.0)))
                        .on_hover_text("Очистить фильтр")
                        .clicked()
                {
                    state.filter.clear();
                }
                ui.checkbox(&mut state.show_hidden, "Скрытые (.*)");
            });
        });

    // ─── Prepare sorted & filtered view ───────────────────────────────────────
    let filter_lower = state.filter.trim().to_lowercase();
    let mut visible_entries: Vec<RemoteEntry> = state
        .entries
        .iter()
        .filter(|e| state.show_hidden || !e.name.starts_with('.'))
        .filter(|e| filter_lower.is_empty() || e.name.to_lowercase().contains(&filter_lower))
        .cloned()
        .collect();

    visible_entries.sort_by(|a, b| {
        let dir_ord = b.navigates_as_dir().cmp(&a.navigates_as_dir());
        if dir_ord != Ordering::Equal {
            return dir_ord;
        }
        let ord = match state.sort_col {
            SortColumn::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortColumn::Size => a.size.cmp(&b.size),
            SortColumn::Modified => a.mtime.unwrap_or(0).cmp(&b.mtime.unwrap_or(0)),
        };
        let ord = if state.sort_asc { ord } else { ord.reverse() };
        if ord == Ordering::Equal {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        } else {
            ord
        }
    });
    let visible_paths: Vec<String> = visible_entries.iter().map(|e| e.full_path.clone()).collect();

    // ─── Keyboard navigation & Ctrl+A inside file table ───────────────────────
    let table_focused = ui.memory(|m| m.has_focus(table_id));
    if table_focused && connected && !state.has_open_modal() {
        let mods = ui.input(|i| i.modifiers);
        if ui.input(|i| i.key_pressed(Key::F5)) {
            let cur = state.current_path.clone();
            state.begin_nav(cur.clone());
            let _ = sftp_tx.send(SftpCommand::ListDir(cur));
        }
        if ui.input(|i| i.key_pressed(Key::Backspace)) && state.current_path != "/" {
            let parent = parent_remote_path(&state.current_path);
            state.begin_nav(parent.clone());
            let _ = sftp_tx.send(SftpCommand::ListDir(parent));
        }
        if mods.ctrl && ui.input(|i| i.key_pressed(Key::A)) {
            state.selected_paths = visible_paths.iter().cloned().collect();
            if let Some(first) = visible_paths.first() {
                state.selection_anchor = Some(first.clone());
            }
            if let Some(last) = visible_paths.last() {
                state.selection_cursor = Some(last.clone());
            }
        }
        if !visible_entries.is_empty() {
            if ui.input(|i| i.key_pressed(Key::ArrowDown)) {
                let cur_idx = state
                    .selection_cursor
                    .as_ref()
                    .and_then(|c| visible_paths.iter().position(|p| p == c));
                let next_idx = cur_idx
                    .map(|idx| (idx + 1).min(visible_paths.len() - 1))
                    .unwrap_or(0);
                state.apply_click_selection(&visible_paths, next_idx, false, mods.shift);
            }
            if ui.input(|i| i.key_pressed(Key::ArrowUp)) {
                let cur_idx = state
                    .selection_cursor
                    .as_ref()
                    .and_then(|c| visible_paths.iter().position(|p| p == c));
                let prev_idx = cur_idx.map(|idx| idx.saturating_sub(1)).unwrap_or(0);
                state.apply_click_selection(&visible_paths, prev_idx, false, mods.shift);
            }
            if ui.input(|i| i.key_pressed(Key::Enter)) && sel_count == 1
                && let Some(sel) = single_entry.clone()
            {
                if sel.navigates_as_dir() {
                    state.begin_nav(sel.full_path.clone());
                    let _ = sftp_tx.send(SftpCommand::ListDir(sel.full_path));
                } else if editor_ui::is_likely_text_file(&sel.name, sel.size) {
                    actions.push(SftpUiAction::OpenInEditor(vec![sel.full_path]));
                } else {
                    state.spawn_download_picker(sel.full_path, sel.name, ui.ctx().clone());
                }
            } else if ui.input(|i| i.key_pressed(Key::F2)) && sel_count == 1
                && let Some(sel) = single_entry.clone()
            {
                state.rename_target = Some((sel.full_path, sel.name));
                state.focus_modal_input = true;
            } else if ui.input(|i| i.key_pressed(Key::Delete)) && sel_count > 0 {
                let list = selected_entries
                    .iter()
                    .map(|e| (e.full_path.clone(), e.name.clone(), e.is_dir))
                    .collect();
                state.delete_targets = Some(list);
            }
        }
    }

    // ─── Section 3: Deterministic Painted File Table ──────────────────────────
    let status_bar_h = 31.0;
    let table_frame_h = (ui.available_height() - status_bar_h).max(120.0);

    let mut navigate_to: Option<String> = None;
    let mut download_req: Option<(String, String)> = None;
    let mut download_dir_req: Option<(String, String)> = None;
    let mut download_many_req: Option<Vec<(String, bool)>> = None;
    type DownloadArchiveReq = (Vec<(String, bool)>, String, ArchiveFormat);
    let mut download_archive_req: Option<DownloadArchiveReq> = None;
    let mut edit_req: Option<Vec<String>> = None;
    let mut cd_req: Option<String> = None;
    let mut insert_path_req: Option<String> = None;
    let mut copy_path_req: Option<String> = None;
    let mut rename_req: Option<(String, String)> = None;
    let mut delete_req: Option<Vec<(String, String, bool)>> = None;
    let mut request_table_focus = false;

    let table_resp = egui::Frame::new()
        .fill(theme::bg_terminal())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .inner_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            let table_w = (pane_w - 2.0).max(200.0);
            ui.set_width(table_w);
            ui.set_min_height((table_frame_h - 2.0).max(100.0));
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let row_w = (table_w - 12.0).max(180.0);
            let cols = compute_columns(row_w);

            // Column headers
            let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(table_w, 26.0), Sense::hover());
            let hdr_painter = ui.painter_at(hdr_rect);
            hdr_painter.rect_filled(hdr_rect, 0.0, theme::bg_surface());
            hdr_painter.line_segment(
                [
                    Pos2::new(hdr_rect.min.x, hdr_rect.max.y - 0.5),
                    Pos2::new(hdr_rect.max.x, hdr_rect.max.y - 0.5),
                ],
                Stroke::new(1.0, theme::border_subtle()),
            );

            let hdr_font = FontId::proportional(11.5);
            let sort_arrow = |col: SortColumn| -> &'static str {
                if state.sort_col == col {
                    if state.sort_asc { " ▲" } else { " ▼" }
                } else {
                    ""
                }
            };

            let name_hdr_rect = Rect::from_min_size(
                Pos2::new(hdr_rect.min.x + cols.name_x, hdr_rect.min.y),
                Vec2::new(cols.name_w, 26.0),
            );
            let size_hdr_rect = Rect::from_min_size(
                Pos2::new(hdr_rect.min.x + cols.size_x, hdr_rect.min.y),
                Vec2::new(cols.size_w, 26.0),
            );

            let name_hdr_resp = ui.interact(name_hdr_rect, id_salt.with("hdr_name"), Sense::click());
            let size_hdr_resp = ui.interact(size_hdr_rect, id_salt.with("hdr_size"), Sense::click());

            if name_hdr_resp.hovered() {
                hdr_painter.rect_filled(name_hdr_rect, 0.0, theme::palette().bg_table_header_hover);
            }
            if size_hdr_resp.hovered() {
                hdr_painter.rect_filled(size_hdr_rect, 0.0, theme::palette().bg_table_header_hover);
            }

            hdr_painter.text(
                Pos2::new(name_hdr_rect.min.x + 6.0, name_hdr_rect.center().y),
                Align2::LEFT_CENTER,
                format!("Имя{}", sort_arrow(SortColumn::Name)),
                hdr_font.clone(),
                if state.sort_col == SortColumn::Name {
                    theme::text_primary()
                } else {
                    theme::text_muted()
                },
            );
            hdr_painter.text(
                Pos2::new(size_hdr_rect.max.x - 8.0, size_hdr_rect.center().y),
                Align2::RIGHT_CENTER,
                format!("Размер{}", sort_arrow(SortColumn::Size)),
                hdr_font.clone(),
                if state.sort_col == SortColumn::Size {
                    theme::text_primary()
                } else {
                    theme::text_muted()
                },
            );
            if cols.perms_w > 0.0 {
                let perms_hdr_rect = Rect::from_min_size(
                    Pos2::new(hdr_rect.min.x + cols.perms_x, hdr_rect.min.y),
                    Vec2::new(cols.perms_w, 26.0),
                );
                hdr_painter.text(
                    Pos2::new(perms_hdr_rect.min.x + 6.0, perms_hdr_rect.center().y),
                    Align2::LEFT_CENTER,
                    "Права",
                    hdr_font.clone(),
                    theme::text_muted(),
                );
            }
            if cols.mtime_w > 0.0 {
                let mtime_hdr_rect = Rect::from_min_size(
                    Pos2::new(hdr_rect.min.x + cols.mtime_x, hdr_rect.min.y),
                    Vec2::new(cols.mtime_w, 26.0),
                );
                let mtime_hdr_resp =
                    ui.interact(mtime_hdr_rect, id_salt.with("hdr_mtime"), Sense::click());
                if mtime_hdr_resp.hovered() {
                    hdr_painter.rect_filled(mtime_hdr_rect, 0.0, theme::palette().bg_table_header_hover);
                }
                hdr_painter.text(
                    Pos2::new(mtime_hdr_rect.min.x + 6.0, mtime_hdr_rect.center().y),
                    Align2::LEFT_CENTER,
                    format!("Изменён{}", sort_arrow(SortColumn::Modified)),
                    hdr_font,
                    if state.sort_col == SortColumn::Modified {
                        theme::text_primary()
                    } else {
                        theme::text_muted()
                    },
                );
                if mtime_hdr_resp.clicked() {
                    state.toggle_sort(SortColumn::Modified);
                }
            }

            if name_hdr_resp.clicked() {
                state.toggle_sort(SortColumn::Name);
            }
            if size_hdr_resp.clicked() {
                state.toggle_sort(SortColumn::Size);
            }

            // Scrollable rows
            let scroll_h = (table_frame_h - 28.0).max(80.0);
            let row_h = 27.0;
            let name_font = FontId::proportional(13.0);
            let mono_font = FontId::monospace(11.5);
            let click_mods = ui.input(|i| i.modifiers);
            let table_viewport_rect = ui.available_rect_before_wrap();
            let table_viewport_rect = Rect::from_min_size(
                table_viewport_rect.min,
                Vec2::new(table_viewport_rect.width().max(1.0), scroll_h),
            );
            let table_content_rect = Rect::from_min_max(
                table_viewport_rect.min,
                Pos2::new(
                    (table_viewport_rect.max.x - 14.0).max(table_viewport_rect.min.x),
                    table_viewport_rect.max.y,
                ),
            );
            let mut row_rects: Vec<(String, Rect)> = Vec::with_capacity(visible_entries.len());
            let mut row_clicked_on: Option<(usize, String)> = None;
            let was_marquee_active = state.marquee_active;
            if !was_marquee_active && !ui.input(|i| i.pointer.primary_down()) {
                state.suppress_next_click = false;
            }

            egui::ScrollArea::vertical()
                .id_salt(id_salt.with("sftp_scroll"))
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .scroll_source(egui::scroll_area::ScrollSource {
                    scroll_bar: true,
                    drag: egui::scroll_area::DragScroll::Never,
                    mouse_wheel: true,
                })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    let mut visual_row = 0usize;

                    // Parent directory ".." row
                    if state.current_path != "/" {
                        let (rrect, rresp) =
                            ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
                        let p = ui.painter_at(rrect);
                        if rresp.hovered() {
                            p.rect_filled(rrect, 0.0, theme::palette().bg_row_hover);
                        }
                        paint_folder_icon(
                            &p,
                            Rect::from_min_size(
                                Pos2::new(rrect.min.x + cols.icon_x, rrect.min.y),
                                Vec2::new(cols.icon_w, row_h),
                            ),
                            theme::accent_blue_hover(),
                        );
                        p.text(
                            Pos2::new(rrect.min.x + cols.name_x + 6.0, rrect.center().y),
                            Align2::LEFT_CENTER,
                            "..",
                            name_font.clone(),
                            theme::text_primary(),
                        );
                        if rresp.clicked() {
                            request_table_focus = true;
                        }
                        if rresp.double_clicked() && connected {
                            navigate_to = Some(parent_remote_path(&state.current_path));
                        }
                        visual_row += 1;
                    }

                    for (entry_idx, entry) in visible_entries.iter().enumerate() {
                        let (rrect, rresp) = ui
                            .allocate_exact_size(Vec2::new(row_w, row_h), Sense::click_and_drag());
                        row_rects.push((entry.full_path.clone(), rrect));
                        let is_selected = state.selected_paths.contains(&entry.full_path);
                        let p = ui.painter_at(rrect);

                        if is_selected {
                            // Sleek blue selection highlight matching mockup
                            p.rect_filled(
                                rrect,
                                0.0,
                                theme::palette().bg_row_selected,
                            );
                            p.rect_filled(
                                Rect::from_min_size(rrect.min, Vec2::new(3.0, row_h)),
                                0.0,
                                theme::accent_blue_hover(),
                            );
                        } else if rresp.hovered() {
                            p.rect_filled(rrect, 0.0, theme::palette().bg_row_hover);
                        } else if visual_row % 2 == 1 {
                            p.rect_filled(rrect, 0.0, theme::palette().bg_row_alt);
                        }

                        let icon_rect = Rect::from_min_size(
                            Pos2::new(rrect.min.x + cols.icon_x, rrect.min.y),
                            Vec2::new(cols.icon_w, row_h),
                        );
                        if entry.navigates_as_dir() {
                            let icon_color = if entry.is_symlink {
                                theme::accent_amber()
                            } else {
                                theme::accent_blue_hover()
                            };
                            paint_folder_icon(&p, icon_rect, icon_color);
                        } else if let Some(mk) = media_meta::classify_media_kind(&entry.name) {
                            match mk {
                                MediaKind::Audio => paint_music_icon(&p, icon_rect, theme::accent_purple()),
                                MediaKind::Video => paint_video_icon(&p, icon_rect, Color32::from_rgb(56, 189, 248)),
                                MediaKind::Image => paint_image_icon(&p, icon_rect, theme::accent_emerald()),
                            }
                        } else {
                            let is_exec = entry.permissions_str.contains('x');
                            let icon_color = if entry.is_symlink || is_archive_name(&entry.name) {
                                theme::accent_amber()
                            } else if is_exec {
                                theme::accent_emerald()
                            } else {
                                theme::text_muted()
                            };
                            paint_file_icon(&p, icon_rect, icon_color);
                        }

                        let name_rect = Rect::from_min_size(
                            Pos2::new(rrect.min.x + cols.name_x, rrect.min.y),
                            Vec2::new(cols.name_w, row_h),
                        );
                        let name_color = if is_selected {
                            theme::palette().text_strong
                        } else if entry.navigates_as_dir() {
                            theme::palette().text_dir_remote
                        } else if entry.is_symlink {
                            theme::accent_amber()
                        } else {
                            theme::text_primary()
                        };
                        let name_clip = p.with_clip_rect(name_rect.shrink2(Vec2::new(4.0, 0.0)));
                        name_clip.text(
                            Pos2::new(name_rect.min.x + 6.0, name_rect.center().y),
                            Align2::LEFT_CENTER,
                            &entry.name,
                            name_font.clone(),
                            name_color,
                        );

                        let size_rect = Rect::from_min_size(
                            Pos2::new(rrect.min.x + cols.size_x, rrect.min.y),
                            Vec2::new(cols.size_w, row_h),
                        );
                        let size_str = if entry.is_dir {
                            "—".to_owned()
                        } else {
                            format_size(entry.size)
                        };
                        p.text(
                            Pos2::new(size_rect.max.x - 8.0, size_rect.center().y),
                            Align2::RIGHT_CENTER,
                            size_str,
                            mono_font.clone(),
                            if is_selected {
                                theme::palette().text_selected_sub
                            } else {
                                theme::text_muted()
                            },
                        );

                        if cols.perms_w > 0.0 {
                            let perms_rect = Rect::from_min_size(
                                Pos2::new(rrect.min.x + cols.perms_x, rrect.min.y),
                                Vec2::new(cols.perms_w, row_h),
                            );
                            p.text(
                                Pos2::new(perms_rect.min.x + 6.0, perms_rect.center().y),
                                Align2::LEFT_CENTER,
                                &entry.permissions_str,
                                mono_font.clone(),
                                theme::text_muted(),
                            );
                        }

                        if cols.mtime_w > 0.0 {
                            let mtime_rect = Rect::from_min_size(
                                Pos2::new(rrect.min.x + cols.mtime_x, rrect.min.y),
                                Vec2::new(cols.mtime_w, row_h),
                            );
                            p.text(
                                Pos2::new(mtime_rect.min.x + 6.0, mtime_rect.center().y),
                                Align2::LEFT_CENTER,
                                format_mtime(entry.mtime),
                                mono_font.clone(),
                                theme::text_muted(),
                            );
                        }

                        // Interactions: multi-select click, right-click, double-click, drag (in-app or Win32 OLE)
                        if rresp.clicked() && !state.suppress_next_click && !state.marquee_active {
                            row_clicked_on = Some((entry_idx, entry.full_path.clone()));
                            request_table_focus = true;
                        }
                        if rresp.secondary_clicked() {
                            if !state.selected_paths.contains(&entry.full_path) {
                                state.apply_click_selection(&visible_paths, entry_idx, false, false);
                            }
                            request_table_focus = true;
                        }
                        if !in_app_drag_active
                            && !state.marquee_active
                            && state.marquee_origin.is_none()
                            && rresp.drag_started_by(egui::PointerButton::Primary)
                            && state.selected_paths.contains(&entry.full_path)
                            && let Some(pos) = ui.input(|i| i.pointer.press_origin())
                        {
                            state.drag_origin = Some((entry.full_path.clone(), pos));
                        }
                        if connected
                            && !in_app_drag_active
                            && !state.marquee_active
                            && rresp.dragged_by(egui::PointerButton::Primary)
                            && let Some((ref drag_path, origin)) = state.drag_origin
                            && drag_path == &entry.full_path
                            && let Some(cur) = ui.input(|i| i.pointer.interact_pos())
                            && cur.distance(origin) >= 10.0
                        {
                            state.drag_origin = None;
                            if local_files_visible {
                                let items: Vec<(String, String, bool)> = visible_entries
                                    .iter()
                                    .filter(|e| state.selected_paths.contains(&e.full_path))
                                    .map(|e| {
                                        (
                                            e.full_path.clone(),
                                            e.name.clone(),
                                            e.navigates_as_dir(),
                                        )
                                    })
                                    .collect();
                                if !items.is_empty() {
                                    actions.push(SftpUiAction::StartInAppDrag(items));
                                }
                            } else {
                                let items: Vec<OutboundDragItem> = visible_entries
                                    .iter()
                                    .filter(|e| state.selected_paths.contains(&e.full_path))
                                    .map(|e| OutboundDragItem {
                                        remote_path: e.full_path.clone(),
                                        display_name: e.name.clone(),
                                        is_dir: e.navigates_as_dir(),
                                    })
                                    .collect();
                                if !items.is_empty() {
                                    actions.push(SftpUiAction::StartOutboundDrag(
                                        OutboundDragRequest { items },
                                    ));
                                }
                            }
                        }
                        if rresp.double_clicked() && connected {
                            if entry.navigates_as_dir() {
                                navigate_to = Some(entry.full_path.clone());
                            } else if let Some(mk) = media_meta::classify_media_kind(&entry.name) {
                                actions.push(SftpUiAction::OpenMediaPreview(entry.clone(), mk));
                            } else if editor_ui::is_likely_text_file(&entry.name, entry.size) {
                                edit_req = Some(vec![entry.full_path.clone()]);
                            } else {
                                download_req = Some((entry.full_path.clone(), entry.name.clone()));
                            }
                        }

                        let ctx_selected_count = state.selected_paths.len();
                        let ctx_multi =
                            ctx_selected_count > 1 && state.selected_paths.contains(&entry.full_path);

                        rresp.context_menu(|ui| {
                            if ctx_multi {
                                let multi_entries: Vec<RemoteEntry> = visible_entries
                                    .iter()
                                    .filter(|e| state.selected_paths.contains(&e.full_path))
                                    .cloned()
                                    .collect();
                                let multi_items: Vec<(String, bool)> = multi_entries
                                    .iter()
                                    .map(|e| (e.full_path.clone(), e.navigates_as_dir()))
                                    .collect();
                                let n = multi_entries.len();

                                if ui.button(format!("Скачать выбранные ({n}) в папку...")).clicked() {
                                    download_many_req = Some(multi_items.clone());
                                    ui.close();
                                }
                                let files_only: Vec<String> = multi_entries
                                    .iter()
                                    .filter(|e| !e.navigates_as_dir())
                                    .map(|e| e.full_path.clone())
                                    .collect();
                                if !files_only.is_empty()
                                    && ui
                                        .button(format!(
                                            "Открыть в редакторе ({} ф.)",
                                            files_only.len()
                                        ))
                                        .clicked()
                                {
                                    edit_req = Some(files_only.into_iter().take(8).collect());
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button(format!("Скачать выбранные ({n}) как .zip...")).clicked() {
                                    download_archive_req = Some((
                                        multi_items.clone(),
                                        format!("selected_{n}"),
                                        ArchiveFormat::Zip,
                                    ));
                                    ui.close();
                                }
                                if ui.button(format!("Скачать выбранные ({n}) как .tar.gz...")).clicked() {
                                    download_archive_req = Some((
                                        multi_items.clone(),
                                        format!("selected_{n}"),
                                        ArchiveFormat::TarGz,
                                    ));
                                    ui.close();
                                }
                                if ui
                                    .button(format!("Заархивировать на сервере (.tar.gz) ({n})"))
                                    .clicked()
                                {
                                    let archive_path = join_remote_path(
                                        &state.current_path,
                                        &format!("selected_{n}.tar.gz"),
                                    );
                                    let _ = sftp_tx.send(SftpCommand::ArchiveManyOnServer {
                                        items: multi_items.clone(),
                                        archive_path,
                                        format: ArchiveFormat::TarGz,
                                    });
                                    ui.close();
                                }
                                if ui
                                    .button(format!("Заархивировать на сервере (.zip) ({n})"))
                                    .clicked()
                                {
                                    let archive_path = join_remote_path(
                                        &state.current_path,
                                        &format!("selected_{n}.zip"),
                                    );
                                    let _ = sftp_tx.send(SftpCommand::ArchiveManyOnServer {
                                        items: multi_items,
                                        archive_path,
                                        format: ArchiveFormat::Zip,
                                    });
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button(format!("Удалить выбранные ({n})")).clicked() {
                                    delete_req = Some(
                                        multi_entries
                                            .iter()
                                            .map(|e| {
                                                (e.full_path.clone(), e.name.clone(), e.is_dir)
                                            })
                                            .collect(),
                                    );
                                    ui.close();
                                }
                                return;
                            }

                            if entry.navigates_as_dir() {
                                if ui.button("Открыть папку").clicked() {
                                    navigate_to = Some(entry.full_path.clone());
                                    ui.close();
                                }
                                if ui.button("Скачать папку на ПК...").clicked() {
                                    download_dir_req =
                                        Some((entry.full_path.clone(), entry.name.clone()));
                                    ui.close();
                                }
                                if ui.button("Перейти сюда в SSH консоли (cd)").clicked() {
                                    cd_req = Some(entry.full_path.clone());
                                    ui.close();
                                }
                            } else {
                                if let Some(mk) = media_meta::classify_media_kind(&entry.name)
                                    && ui.button(lang.t("Предпросмотр (Аудио/Видео/Фото)", "Preview (Audio/Video/Image)")).clicked()
                                {
                                    actions.push(SftpUiAction::OpenMediaPreview(entry.clone(), mk));
                                    ui.close();
                                }
                                if ui.button(lang.t("Открыть в редакторе кода", "Open in code editor")).clicked() {
                                    edit_req = Some(vec![entry.full_path.clone()]);
                                    ui.close();
                                }
                                if ui.button("Скачать файл...").clicked() {
                                    download_req =
                                        Some((entry.full_path.clone(), entry.name.clone()));
                                    ui.close();
                                }
                                if ui.button("Открыть папку файла в SSH (cd)").clicked() {
                                    cd_req = Some(parent_remote_path(&entry.full_path));
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if ui.button("Скачать как .zip на ПК...").clicked() {
                                download_archive_req = Some((
                                    vec![(entry.full_path.clone(), entry.navigates_as_dir())],
                                    entry.name.clone(),
                                    ArchiveFormat::Zip,
                                ));
                                ui.close();
                            }
                            if ui.button("Скачать как .tar.gz на ПК...").clicked() {
                                download_archive_req = Some((
                                    vec![(entry.full_path.clone(), entry.navigates_as_dir())],
                                    entry.name.clone(),
                                    ArchiveFormat::TarGz,
                                ));
                                ui.close();
                            }
                            if ui.button("Заархивировать на сервере (.tar.gz)").clicked() {
                                let archive_path =
                                    format!("{}.tar.gz", entry.full_path.trim_end_matches('/'));
                                let _ = sftp_tx.send(SftpCommand::ArchiveOnServer {
                                    remote_path: entry.full_path.clone(),
                                    is_dir: entry.navigates_as_dir(),
                                    archive_path,
                                    format: ArchiveFormat::TarGz,
                                });
                                ui.close();
                            }
                            if ui.button("Заархивировать на сервере (.zip)").clicked() {
                                let archive_path =
                                    format!("{}.zip", entry.full_path.trim_end_matches('/'));
                                let _ = sftp_tx.send(SftpCommand::ArchiveOnServer {
                                    remote_path: entry.full_path.clone(),
                                    is_dir: entry.navigates_as_dir(),
                                    archive_path,
                                    format: ArchiveFormat::Zip,
                                });
                                ui.close();
                            }
                            if is_archive_name(&entry.name)
                                && ui.button("Распаковать здесь на сервере").clicked()
                            {
                                let _ = sftp_tx.send(SftpCommand::ExtractOnServer {
                                    archive_path: entry.full_path.clone(),
                                    target_dir: state.current_path.clone(),
                                });
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Вставить путь в SSH консоль").clicked() {
                                insert_path_req = Some(entry.full_path.clone());
                                ui.close();
                            }
                            if ui.button("Скопировать полный путь").clicked() {
                                copy_path_req = Some(entry.full_path.clone());
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Переименовать (F2)").clicked() {
                                rename_req = Some((entry.full_path.clone(), entry.name.clone()));
                                ui.close();
                            }
                            if ui.button("Удалить (Del)").clicked() {
                                delete_req = Some(vec![(
                                    entry.full_path.clone(),
                                    entry.name.clone(),
                                    entry.is_dir,
                                )]);
                                ui.close();
                            }
                        });

                        visual_row += 1;
                    }

                    if visible_entries.is_empty() && !state.loading {
                        ui.add_space(28.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new("Папка пуста или ничего не найдено")
                                    .color(theme::text_muted()),
                            );
                        });
                    }

                    // Keep empty area below rows interactive for marquee drag & empty-click deselection
                    let rem_h = (table_viewport_rect.max.y - ui.cursor().min.y).max(0.0);
                    if rem_h > 0.0 {
                        ui.allocate_space(Vec2::new(row_w, rem_h));
                    }
                });

            // Rubber-band marquee box selection (disambiguated from drag-and-drop on selected rows)
            let (primary_pressed, primary_down, primary_released, press_origin, cur_pos) =
                ui.input(|i| {
                    (
                        i.pointer.primary_pressed(),
                        i.pointer.primary_down(),
                        i.pointer.primary_released(),
                        i.pointer.press_origin(),
                        i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()),
                    )
                });

            if !state.has_open_modal()
                && !in_app_drag_active
                && primary_pressed
                && let Some(press_pos) = press_origin
                && table_content_rect.contains(press_pos)
            {
                let hit_selected = row_rects.iter().any(|(path, r)| {
                    r.intersects(table_viewport_rect)
                        && r.intersect(table_viewport_rect).contains(press_pos)
                        && state.selected_paths.contains(path)
                });
                if !hit_selected {
                    state.drag_origin = None;
                    state.marquee_origin = Some(press_pos);
                    state.marquee_current = Some(press_pos);
                    state.marquee_active = false;
                    state.marquee_base = if click_mods.ctrl {
                        state.selected_paths.clone()
                    } else {
                        BTreeSet::new()
                    };
                }
            }

            if let Some(origin) = state.marquee_origin {
                if primary_down && !in_app_drag_active {
                    let cur = cur_pos.unwrap_or(origin);
                    let clamped_cur = table_viewport_rect.clamp(cur);
                    state.marquee_current = Some(clamped_cur);
                    if !state.marquee_active && cur.distance(origin) >= 5.0 {
                        state.marquee_active = true;
                        state.suppress_next_click = true;
                        request_table_focus = true;
                    }
                    if state.marquee_active {
                        let mrect = Rect::from_two_pos(
                            table_viewport_rect.clamp(origin),
                            clamped_cur,
                        );
                        state.selected_paths = compute_marquee_selection(
                            mrect,
                            table_viewport_rect,
                            &row_rects,
                            &state.marquee_base,
                        );
                        let mp = ui.painter_at(table_viewport_rect);
                        mp.rect_filled(
                            mrect,
                            CornerRadius::same(2),
                            Color32::from_rgba_unmultiplied(59, 130, 246, 46),
                        );
                        mp.rect_stroke(
                            mrect,
                            CornerRadius::same(2),
                            Stroke::new(1.2, theme::accent_blue_hover()),
                            egui::StrokeKind::Inside,
                        );
                    }
                } else if primary_released || !primary_down {
                    if !state.marquee_active {
                        let hit_any = row_rects.iter().any(|(_, r)| {
                            r.intersects(table_viewport_rect)
                                && r.intersect(table_viewport_rect).contains(origin)
                        });
                        if !hit_any && !click_mods.ctrl {
                            state.selected_paths.clear();
                            state.selection_anchor = None;
                            state.selection_cursor = None;
                        }
                    } else {
                        state.suppress_next_click = true;
                    }
                    state.marquee_origin = None;
                    state.marquee_current = None;
                    state.marquee_active = false;
                    state.marquee_base.clear();
                }
            }

            if let Some((entry_idx, _)) = row_clicked_on
                && !state.suppress_next_click
                && !state.marquee_active
            {
                state.apply_click_selection(
                    &visible_paths,
                    entry_idx,
                    click_mods.ctrl,
                    click_mods.shift,
                );
            }
            if !primary_down && !primary_released {
                state.suppress_next_click = false;
            }
        })
        .response;

    // Register `table_id` directly in used_ids so egui preserves SFTP keyboard focus across frames.
    let table_focus_resp = ui.interact(
        table_resp.rect,
        table_id,
        Sense::focusable_noninteractive(),
    );
    if request_table_focus {
        table_focus_resp.request_focus();
    }

    // Blurred folder-switching loading overlay (Circle or Bar animation)
    let folder_alpha = state.folder_loader_alpha();
    if folder_alpha > 0.01 {
        let sub = if state.loading_target.is_empty() {
            None
        } else {
            Some(state.loading_target.as_str())
        };
        loader_ui::paint_blurred_loader(
            ui,
            table_resp.rect,
            folder_alpha,
            settings.blur_backdrop,
            "Загрузка каталога...",
            sub,
            None,
        );
    }

    // Drag-and-drop upload from Windows Explorer
    if connected {
        let (is_hovering_files, dropped_files) = ui.ctx().input(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                i.raw.dropped_files.clone(),
            )
        });
        if is_hovering_files {
            let p = ui.painter_at(table_resp.rect);
            p.rect_filled(
                table_resp.rect.shrink(4.0),
                CornerRadius::same(8),
                Color32::from_rgba_unmultiplied(37, 99, 235, 42),
            );
            p.rect_stroke(
                table_resp.rect.shrink(4.0),
                CornerRadius::same(8),
                Stroke::new(2.0, theme::accent_blue_hover()),
                egui::StrokeKind::Inside,
            );
            p.text(
                table_resp.rect.center(),
                Align2::CENTER_CENTER,
                "Отпустите файлы для загрузки на сервер",
                FontId::proportional(15.0),
                theme::palette().text_strong,
            );
        }
        if !dropped_files.is_empty() {
            for f in dropped_files {
                let local_path = f.path();
                if local_path.is_file()
                    && let Some(name) =
                        local_path.file_name().map(|n| n.to_string_lossy().into_owned())
                {
                    let remote_path = join_remote_path(&state.current_path, &name);
                    let _ = sftp_tx.send(SftpCommand::Upload {
                        local_path: local_path.to_path_buf(),
                        remote_path,
                    });
                }
            }
        }
    }

    if let Some(dir) = navigate_to {
        state.begin_nav(dir.clone());
        let _ = sftp_tx.send(SftpCommand::ListDir(dir));
    }
    if let Some(paths) = edit_req {
        actions.push(SftpUiAction::OpenInEditor(paths));
    }
    if let Some((remote_path, file_name)) = download_req {
        state.spawn_download_picker(remote_path, file_name, ui.ctx().clone());
    }
    if let Some((remote_dir, folder_name)) = download_dir_req {
        state.spawn_download_dir_picker(remote_dir, folder_name, ui.ctx().clone());
    }
    if let Some(items) = download_many_req {
        state.spawn_download_many_picker(items, ui.ctx().clone());
    }
    if let Some((items, base, format)) = download_archive_req {
        state.spawn_download_archive_picker(items, base, format, ui.ctx().clone());
    }
    if ui.input(|i| !i.pointer.primary_down()) {
        state.drag_origin = None;
    }
    if let Some(dir) = cd_req {
        let cmd = format!("cd {}\r", shell_quote_single(&dir));
        let _ = pty_tx.send(PtyCommand::Write(cmd.into_bytes()));
    }
    if let Some(path) = insert_path_req {
        let cmd = format!("{} ", shell_quote_single(&path));
        let _ = pty_tx.send(PtyCommand::Write(cmd.into_bytes()));
    }
    if let Some(path) = copy_path_req {
        ui.ctx().copy_text(path);
        state.last_notice = Some("Путь скопирован в буфер обмена".to_owned());
    }
    if let Some(target) = rename_req {
        state.rename_target = Some(target);
        state.focus_modal_input = true;
    }
    if let Some(targets) = delete_req {
        state.delete_targets = Some(targets);
    }

    // ─── Section 4: Bottom Status / Progress Bar Matching Mockup ──────────────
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
            let inner_w = (pane_w - 26.0).max(180.0);
            ui.set_width(inner_w);
            ui.horizontal(|ui| {
                ui.set_min_height(18.0);
                if let Some(ref tr) = state.transfer {
                    let frac = if tr.total_bytes > 0 {
                        (tr.done_bytes as f32 / tr.total_bytes as f32).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let txt = if tr.total_bytes > 0 {
                        format!(
                            "{} ({} / {})",
                            tr.label,
                            format_size(tr.done_bytes),
                            format_size(tr.total_bytes)
                        )
                    } else {
                        format!("{} ({})", tr.label, format_size(tr.done_bytes))
                    };
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_width(inner_w)
                            .text(txt)
                            .animate(true),
                    );
                } else if let Some(ref err) = state.last_error {
                    ui.label(
                        egui::RichText::new(err)
                            .color(theme::accent_red())
                            .size(11.5),
                    );
                } else if let Some(ref note) = state.last_notice {
                    ui.label(
                        egui::RichText::new(note)
                            .color(theme::accent_emerald())
                            .size(11.5),
                    );
                } else {
                    let mut parts = vec![format!(
                        "Показано: {} из {}",
                        visible_entries.len(),
                        state.entries.len()
                    )];
                    if sel_count == 1 {
                        let e = &selected_entries[0];
                        if e.navigates_as_dir() {
                            parts.push("Выбрана 1 папка".to_owned());
                        } else {
                            parts.push(format!("Выбран 1 файл ({})", format_size(e.size)));
                        }
                    } else if sel_count > 1 {
                        let total_sz: u64 = selected_entries
                            .iter()
                            .filter(|e| !e.navigates_as_dir())
                            .map(|e| e.size)
                            .sum();
                        parts.push(format!(
                            "Выбрано: {sel_count} ({})",
                            format_size(total_sz)
                        ));
                    }
                    if let Some(free) = state.disk_free_bytes {
                        parts.push(format!("Свободно: {}", format_size(free)));
                    }
                    ui.label(
                        egui::RichText::new(parts.join("  •  "))
                            .color(theme::text_muted())
                            .size(11.5),
                    );
                }
            });
        });

    ui.spacing_mut().item_spacing.y = prev_spacing_y;

    // ─── Modals: mkfile / mkdir / rename / delete ─────────────────────────────
    if state.show_mkfile_modal {
        let modal = egui::Modal::new(id_salt.with("mkfile_modal")).show(ui.ctx(), |ui| {
            ui.set_min_width(320.0);
            ui.heading("Новый файл");
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(format!("Внутри: {}", state.current_path))
                    .color(theme::text_muted())
                    .size(12.0),
            );
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.mkfile_name)
                    .hint_text("Например: config.yaml или script.sh")
                    .min_size(Vec2::new(300.0, 26.0))
                    .desired_width(300.0)
                    .align(Align2::LEFT_CENTER),
            );
            if state.focus_modal_input {
                resp.request_focus();
                state.focus_modal_input = false;
            }
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add(theme::regular_button_sized("Отмена", Vec2::new(84.0, 28.0)))
                    .clicked()
                {
                    state.show_mkfile_modal = false;
                }
                if (ui
                    .add(theme::primary_button_sized("Создать и открыть", Vec2::new(0.0, 28.0)))
                    .clicked()
                    || enter)
                    && !state.mkfile_name.trim().is_empty()
                {
                    let new_path = join_remote_path(&state.current_path, state.mkfile_name.trim());
                    let _ = sftp_tx.send(SftpCommand::CreateEmptyFile {
                        remote_path: new_path,
                        open_in_editor: true,
                    });
                    state.show_mkfile_modal = false;
                }
            });
        });
        if modal.should_close() {
            state.show_mkfile_modal = false;
            state.focus_modal_input = false;
        }
    }

    if state.show_mkdir_modal {
        let modal = egui::Modal::new(id_salt.with("mkdir_modal")).show(ui.ctx(), |ui| {
            ui.set_min_width(320.0);
            ui.heading("Новая папка");
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(format!("Внутри: {}", state.current_path))
                    .color(theme::text_muted())
                    .size(12.0),
            );
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.mkdir_name)
                    .hint_text("Название папки")
                    .min_size(Vec2::new(300.0, 26.0))
                    .desired_width(300.0)
                    .align(Align2::LEFT_CENTER),
            );
            if state.focus_modal_input {
                resp.request_focus();
                state.focus_modal_input = false;
            }
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add(theme::regular_button_sized("Отмена", Vec2::new(84.0, 28.0)))
                    .clicked()
                {
                    state.show_mkdir_modal = false;
                }
                if (ui
                    .add(theme::primary_button_sized("Создать", Vec2::new(96.0, 28.0)))
                    .clicked()
                    || enter)
                    && !state.mkdir_name.trim().is_empty()
                {
                    let new_path = join_remote_path(&state.current_path, state.mkdir_name.trim());
                    let _ = sftp_tx.send(SftpCommand::CreateDir(new_path));
                    state.show_mkdir_modal = false;
                }
            });
        });
        if modal.should_close() {
            state.show_mkdir_modal = false;
            state.focus_modal_input = false;
        }
    }

    if let Some((old_path, mut new_name)) = state.rename_target.take() {
        let mut keep_open = true;
        let modal = egui::Modal::new(id_salt.with("rename_modal")).show(ui.ctx(), |ui| {
            ui.set_min_width(320.0);
            ui.heading("Переименовать");
            ui.add_space(6.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut new_name)
                    .min_size(Vec2::new(300.0, 26.0))
                    .desired_width(300.0)
                    .align(Align2::LEFT_CENTER),
            );
            if state.focus_modal_input {
                resp.request_focus();
                state.focus_modal_input = false;
            }
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add(theme::regular_button_sized("Отмена", Vec2::new(84.0, 28.0)))
                    .clicked()
                {
                    keep_open = false;
                }
                if (ui
                    .add(theme::primary_button_sized("Сохранить", Vec2::new(96.0, 28.0)))
                    .clicked()
                    || enter)
                    && !new_name.trim().is_empty()
                {
                    let parent = parent_remote_path(&old_path);
                    let new_path = join_remote_path(&parent, new_name.trim());
                    let _ = sftp_tx.send(SftpCommand::Rename {
                        old_path: old_path.clone(),
                        new_path,
                    });
                    keep_open = false;
                }
            });
        });
        if keep_open && !modal.should_close() {
            state.rename_target = Some((old_path, new_name));
        } else {
            state.focus_modal_input = false;
        }
    }

    if let Some(targets) = state.delete_targets.take() {
        let mut keep_open = true;
        let modal = egui::Modal::new(id_salt.with("delete_modal")).show(ui.ctx(), |ui| {
            ui.set_min_width(340.0);
            ui.heading("Подтверждение удаления");
            ui.add_space(6.0);
            if targets.len() == 1 {
                let (ref full_path, ref name, is_dir) = targets[0];
                let msg = if is_dir {
                    format!("Удалить папку «{name}» вместе со всем содержимым?")
                } else {
                    format!("Удалить файл «{name}»?")
                };
                ui.label(msg);
                ui.label(
                    egui::RichText::new(full_path)
                        .monospace()
                        .size(11.5)
                        .color(theme::text_muted()),
                );
            } else {
                ui.label(format!(
                    "Удалить выбранные элементы ({} шт.) безвозвратно?",
                    targets.len()
                ));
                for (_, name, is_dir) in targets.iter().take(6) {
                    let kind = if *is_dir { "[DIR]" } else { "[FILE]" };
                    ui.label(
                        egui::RichText::new(format!("  {kind} {name}"))
                            .monospace()
                            .size(11.5)
                            .color(theme::text_muted()),
                    );
                }
                if targets.len() > 6 {
                    ui.label(
                        egui::RichText::new(format!("  ...и ещё {}", targets.len() - 6))
                            .size(11.0)
                            .color(theme::text_muted()),
                    );
                }
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add(theme::regular_button_sized("Отмена", Vec2::new(84.0, 28.0)))
                    .clicked()
                {
                    keep_open = false;
                }
                if ui
                    .add(theme::danger_button_sized("Удалить", Vec2::new(96.0, 28.0)))
                    .clicked()
                {
                    let batch: Vec<(String, bool)> = targets
                        .iter()
                        .map(|(p, _, is_dir)| (p.clone(), *is_dir))
                        .collect();
                    let _ = sftp_tx.send(SftpCommand::DeleteMany(batch));
                    keep_open = false;
                }
            });
        });
        if keep_open && !modal.should_close() {
            state.delete_targets = Some(targets);
        }
    }

    actions
}

pub(crate) fn is_archive_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar")
        || lower.ends_with(".zip")
}

pub(crate) fn paint_folder_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let w = 14.0;
    let h = 11.0;
    let top = c.y - h * 0.5;
    let left = c.x - w * 0.5;

    painter.rect_filled(
        Rect::from_min_size(Pos2::new(left, top), Vec2::new(6.0, 3.0)),
        CornerRadius {
            nw: 1,
            ne: 1,
            sw: 0,
            se: 0,
        },
        color,
    );
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(left, top + 2.0), Vec2::new(w, h - 2.0)),
        CornerRadius::same(2),
        color,
    );
}

pub(crate) fn paint_file_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let w = 10.5;
    let h = 13.0;
    let body = Rect::from_center_size(c, Vec2::new(w, h));
    painter.rect_stroke(
        body,
        CornerRadius::same(1),
        Stroke::new(1.2, color),
        egui::StrokeKind::Inside,
    );
    for dy in [-2.5, 0.5, 3.5] {
        painter.line_segment(
            [
                Pos2::new(body.min.x + 2.2, c.y + dy),
                Pos2::new(body.max.x - 2.2, c.y + dy),
            ],
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 170),
            ),
        );
    }
}

pub(crate) fn paint_music_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = Stroke::new(1.3, color);
    painter.circle_filled(Pos2::new(c.x - 2.8, c.y + 3.5), 2.1, color);
    painter.circle_filled(Pos2::new(c.x + 3.0, c.y + 2.3), 2.1, color);
    painter.line_segment([Pos2::new(c.x - 1.0, c.y + 3.2), Pos2::new(c.x - 1.0, c.y - 4.0)], s);
    painter.line_segment([Pos2::new(c.x + 4.8, c.y + 2.0), Pos2::new(c.x + 4.8, c.y - 5.0)], s);
    painter.line_segment([Pos2::new(c.x - 1.0, c.y - 4.0), Pos2::new(c.x + 4.8, c.y - 5.0)], Stroke::new(1.8, color));
}

pub(crate) fn paint_video_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let frame = Rect::from_center_size(c, Vec2::new(13.0, 10.0));
    painter.rect_stroke(frame, CornerRadius::same(2), Stroke::new(1.2, color), egui::StrokeKind::Inside);
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(c.x - 1.8, c.y - 2.6),
            Pos2::new(c.x + 2.8, c.y),
            Pos2::new(c.x - 1.8, c.y + 2.6),
        ],
        color,
        Stroke::NONE,
    ));
}

pub(crate) fn paint_image_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let frame = Rect::from_center_size(c, Vec2::new(13.0, 10.5));
    painter.rect_stroke(frame, CornerRadius::same(2), Stroke::new(1.2, color), egui::StrokeKind::Inside);
    painter.circle_filled(Pos2::new(frame.min.x + 3.6, frame.min.y + 3.2), 1.3, color);
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(frame.min.x + 1.5, frame.max.y - 1.5),
            Pos2::new(frame.min.x + 5.0, frame.min.y + 5.0),
            Pos2::new(frame.min.x + 8.0, frame.max.y - 1.5),
        ],
        color,
        Stroke::NONE,
    ));
}

pub fn split_breadcrumbs(path: &str) -> Vec<(String, String)> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return vec![("/".to_owned(), "/".to_owned())];
    }
    let mut result = vec![("/".to_owned(), "/".to_owned())];
    let mut acc = String::new();
    for part in trimmed.split('/').filter(|s| !s.is_empty()) {
        acc.push('/');
        acc.push_str(part);
        result.push((part.to_owned(), acc.clone()));
    }
    result
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_mtime(mtime: Option<u32>) -> String {
    let Some(ts) = mtime else {
        return "—".to_owned();
    };
    let Some(dt_utc) = DateTime::<Utc>::from_timestamp(ts as i64, 0) else {
        return "—".to_owned();
    };
    let local: DateTime<Local> = dt_utc.into();
    local.format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_never_overflow_available_width() {
        for width in [260.0, 360.0, 460.0, 560.0, 800.0] {
            let cols = compute_columns(width);
            let total = cols.icon_w + cols.name_w + cols.size_w + cols.perms_w + cols.mtime_w;
            assert!(
                total <= width + 0.01,
                "columns sum {total} exceeded width {width}"
            );
            assert!(cols.name_w >= 80.0);
        }
    }

    #[test]
    fn breadcrumbs_parse_cleanly() {
        assert_eq!(split_breadcrumbs("/"), vec![("/".into(), "/".into())]);
        assert_eq!(
            split_breadcrumbs("/var/log/nginx"),
            vec![
                ("/".into(), "/".into()),
                ("var".into(), "/var".into()),
                ("log".into(), "/var/log".into()),
                ("nginx".into(), "/var/log/nginx".into()),
            ]
        );
    }

    #[test]
    fn multi_selection_ctrl_and_shift_ranges() {
        let mut st = SftpPaneState::default();
        let paths: Vec<String> = (0..5).map(|i| format!("/f{i}")).collect();

        // Plain click selects item 1
        st.apply_click_selection(&paths, 1, false, false);
        assert_eq!(st.selected_paths.len(), 1);
        assert!(st.selected_paths.contains("/f1"));

        // Shift+click on item 3 selects 1..=3
        st.apply_click_selection(&paths, 3, false, true);
        assert_eq!(st.selected_paths.len(), 3);
        assert!(st.selected_paths.contains("/f1"));
        assert!(st.selected_paths.contains("/f2"));
        assert!(st.selected_paths.contains("/f3"));

        // Ctrl+click toggles item 2 off and item 4 on
        st.apply_click_selection(&paths, 2, true, false);
        assert!(!st.selected_paths.contains("/f2"));
        st.apply_click_selection(&paths, 4, true, false);
        assert!(st.selected_paths.contains("/f4"));
        assert_eq!(st.selected_paths.len(), 3);
    }

    #[test]
    fn marquee_selection_intersects_and_respects_ctrl_base_and_viewport() {
        let viewport = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(400.0, 120.0));
        let rows = vec![
            ("/a".into(), Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(400.0, 27.0))),
            ("/b".into(), Rect::from_min_size(Pos2::new(0.0, 27.0), Vec2::new(400.0, 27.0))),
            ("/c".into(), Rect::from_min_size(Pos2::new(0.0, 54.0), Vec2::new(400.0, 27.0))),
            ("/offscreen".into(), Rect::from_min_size(Pos2::new(0.0, 200.0), Vec2::new(400.0, 27.0))),
        ];
        let marquee = Rect::from_two_pos(Pos2::new(10.0, 30.0), Pos2::new(200.0, 250.0));

        let empty_base = BTreeSet::new();
        let sel = compute_marquee_selection(marquee, viewport, &rows, &empty_base);
        assert!(!sel.contains("/a"));
        assert!(sel.contains("/b"));
        assert!(sel.contains("/c"));
        assert!(!sel.contains("/offscreen"));

        let mut base = BTreeSet::new();
        base.insert("/a".into());
        let sel_ctrl = compute_marquee_selection(marquee, viewport, &rows, &base);
        assert!(sel_ctrl.contains("/a"));
        assert!(sel_ctrl.contains("/b"));
        assert!(sel_ctrl.contains("/c"));
        assert!(!sel_ctrl.contains("/offscreen"));
    }
}
