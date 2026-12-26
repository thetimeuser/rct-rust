use crate::i18n::Language;
use crate::loader_ui::{self, BtnStyle, IconKind};
use crate::media_meta::{self, MediaKind};
use crate::sftp_ui::{
    compute_marquee_selection, format_size, is_archive_name, paint_file_icon, paint_folder_icon,
    paint_image_icon, paint_music_icon, paint_video_icon, SortColumn,
};
use crate::theme;
use chrono::{DateTime, Local};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Key, Pos2, Rect, Sense, Stroke, Vec2,
};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeftPanelTab {
    #[default]
    Console,
    LocalFiles,
}

#[derive(Debug, Clone)]
pub struct LocalEntry {
    pub name: String,
    pub full_path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<SystemTime>,
}

#[derive(Debug)]
pub enum LocalFsUiAction {
    UploadToServer(Vec<(PathBuf, bool)>),
    StartInAppDrag(Vec<(PathBuf, String, bool)>),
}

pub struct LocalFsState {
    pub current_path: PathBuf,
    pub path_input: String,
    pub editing_path: bool,
    focus_path_input: bool,
    pub entries: Vec<LocalEntry>,
    pub selected_paths: BTreeSet<String>,
    selection_anchor: Option<String>,
    pub filter: String,
    pub show_hidden: bool,
    pub sort_col: SortColumn,
    pub sort_asc: bool,
    pub last_error: Option<String>,
    pub last_notice: Option<String>,
    pub drives: Vec<PathBuf>,

    // Dialog states
    pub show_mkdir_modal: bool,
    pub mkdir_name: String,
    pub rename_target: Option<(PathBuf, String)>,
    pub delete_targets: Option<Vec<(PathBuf, String, bool)>>,
    focus_modal_input: bool,

    // Drag & marquee states
    drag_origin: Option<(String, Pos2)>,
    marquee_origin: Option<Pos2>,
    marquee_current: Option<Pos2>,
    marquee_base: BTreeSet<String>,
    marquee_active: bool,
    suppress_next_click: bool,

    // Background directory/drive refresh channel (keeps UI thread responsive on slow/network drives)
    refresh_rx: Option<std::sync::mpsc::Receiver<RefreshResult>>,
    refresh_seq: u64,
    initialized: bool,
    last_ctx: Option<egui::Context>,
}

struct RefreshResult {
    seq: u64,
    path: PathBuf,
    entries: Result<Vec<LocalEntry>, String>,
    drives: Option<Vec<PathBuf>>,
}

impl Default for LocalFsState {
    fn default() -> Self {
        let start = default_start_dir();
        let path_input = start.to_string_lossy().into_owned();
        Self {
            current_path: start,
            path_input,
            editing_path: false,
            focus_path_input: false,
            entries: Vec::new(),
            selected_paths: BTreeSet::new(),
            selection_anchor: None,
            filter: String::new(),
            show_hidden: false,
            sort_col: SortColumn::Name,
            sort_asc: true,
            last_error: None,
            last_notice: None,
            drives: Vec::new(),
            show_mkdir_modal: false,
            mkdir_name: String::new(),
            rename_target: None,
            delete_targets: None,
            focus_modal_input: false,
            drag_origin: None,
            marquee_origin: None,
            marquee_current: None,
            marquee_base: BTreeSet::new(),
            marquee_active: false,
            suppress_next_click: false,
            refresh_rx: None,
            refresh_seq: 0,
            initialized: false,
            last_ctx: None,
        }
    }
}

pub fn default_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("USERPROFILE") {
            let pb = PathBuf::from(p);
            if pb.is_dir() {
                return Some(pb);
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(p) = std::env::var_os("HOME") {
            let pb = PathBuf::from(p);
            if pb.is_dir() {
                return Some(pb);
            }
        }
    }
    None
}

pub fn default_start_dir() -> PathBuf {
    if let Some(home) = default_home_dir() {
        let desktop = home.join("Desktop");
        if desktop.is_dir() {
            return desktop;
        }
        return home;
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn detect_drives() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        for letter in b'A'..=b'Z' {
            let root = PathBuf::from(format!("{}:\\", letter as char));
            if root.exists() {
                out.push(root);
            }
        }
        if out.is_empty() {
            out.push(PathBuf::from(r"C:\"));
        }
        out
    }
    #[cfg(not(windows))]
    {
        vec![PathBuf::from("/")]
    }
}

fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.')
}

#[cfg(windows)]
fn is_hidden_entry(name: &str, meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    is_hidden_name(name) || (meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0
}

#[cfg(not(windows))]
fn is_hidden_entry(name: &str, _meta: &std::fs::Metadata) -> bool {
    is_hidden_name(name)
}

fn read_local_dir_entries(path: &Path, show_hidden: bool) -> Result<Vec<LocalEntry>, String> {
    let read = std::fs::read_dir(path)
        .map_err(|e| format!("Нет доступа к {}: {e}", path.display()))?;
    let mut list = Vec::new();
    for item in read.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if name == "." || name == ".." {
            continue;
        }
        let full_path = item.path();
        let Ok(meta) = std::fs::metadata(&full_path) else {
            continue;
        };
        if !show_hidden && is_hidden_entry(&name, &meta) {
            continue;
        }
        list.push(LocalEntry {
            name,
            full_path,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            mtime: meta.modified().ok(),
        });
    }
    Ok(list)
}

impl LocalFsState {
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn has_open_modal(&self) -> bool {
        self.show_mkdir_modal || self.rename_target.is_some() || self.delete_targets.is_some()
    }

    pub fn ensure_initialized(&mut self) {
        if !self.initialized {
            self.start_refresh(true, None);
        }
    }

    pub fn poll_refresh(&mut self) {
        let done = self.refresh_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(res) = done {
            self.refresh_rx = None;
            if res.seq != self.refresh_seq {
                return;
            }
            if let Some(drives) = res.drives {
                self.drives = drives;
            }
            match res.entries {
                Ok(list) => {
                    self.entries = list;
                    self.path_input = res.path.to_string_lossy().into_owned();
                    self.last_error = None;
                    self.selected_paths.retain(|p| {
                        self.entries
                            .iter()
                            .any(|e| e.full_path.to_string_lossy() == p.as_str())
                    });
                }
                Err(msg) => {
                    self.last_error = Some(msg);
                    self.entries.clear();
                }
            }
        }
    }

    pub fn navigate(&mut self, dir: PathBuf) {
        if !dir.is_dir() {
            self.last_error = Some(format!("Папка не найдена: {}", dir.display()));
            return;
        }
        let changed = self.current_path != dir;
        self.current_path = dir;
        self.path_input = self.current_path.to_string_lossy().into_owned();
        self.editing_path = false;
        self.focus_path_input = false;
        if changed {
            self.selected_paths.clear();
            self.selection_anchor = None;
        }
        let ctx = self.last_ctx.clone();
        self.start_refresh(false, ctx);
    }

    pub fn refresh(&mut self) {
        let ctx = self.last_ctx.clone();
        self.start_refresh(true, ctx);
    }

    pub fn start_refresh(&mut self, include_drives: bool, ctx: Option<egui::Context>) {
        self.initialized = true;
        self.refresh_seq = self.refresh_seq.wrapping_add(1);
        let seq = self.refresh_seq;
        let path = self.current_path.clone();
        let show_hidden = self.show_hidden;
        let (tx, rx) = std::sync::mpsc::channel();
        self.refresh_rx = Some(rx);
        std::thread::spawn(move || {
            let drives = if include_drives {
                Some(detect_drives())
            } else {
                None
            };
            let entries = read_local_dir_entries(&path, show_hidden);
            let _ = tx.send(RefreshResult {
                seq,
                path,
                entries,
                drives,
            });
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    #[cfg(test)]
    fn refresh_sync(&mut self) {
        self.initialized = true;
        self.drives = detect_drives();
        match read_local_dir_entries(&self.current_path, self.show_hidden) {
            Ok(list) => {
                self.entries = list;
                self.last_error = None;
            }
            Err(e) => {
                self.last_error = Some(e);
                self.entries.clear();
            }
        }
    }

    pub fn create_dir(&mut self, name: &str) -> Result<(), String> {
        let trimmed = name.trim();
        if trimmed.is_empty()
            || trimmed == "."
            || trimmed == ".."
            || trimmed.contains('/')
            || trimmed.contains('\\')
        {
            return Err("Некорректное имя папки".to_owned());
        }
        let target = self.current_path.join(trimmed);
        std::fs::create_dir(&target).map_err(|e| format!("Не удалось создать папку: {e}"))?;
        self.last_notice = Some(format!("Создана папка: {trimmed}"));
        self.refresh();
        Ok(())
    }

    pub fn rename_item(&mut self, old_path: &Path, new_name: &str) -> Result<(), String> {
        let trimmed = new_name.trim();
        if trimmed.is_empty()
            || trimmed == "."
            || trimmed == ".."
            || trimmed.contains('/')
            || trimmed.contains('\\')
        {
            return Err("Некорректное имя (не должно содержать / \\ или ..)".to_owned());
        }
        let parent = old_path.parent().unwrap_or(&self.current_path);
        let new_path = parent.join(trimmed);
        if new_path != old_path && new_path.exists() {
            return Err(format!("Файл или папка «{trimmed}» уже существует"));
        }
        std::fs::rename(old_path, &new_path)
            .map_err(|e| format!("Не удалось переименовать: {e}"))?;
        self.last_notice = Some(format!("Переименовано в: {trimmed}"));
        self.refresh();
        Ok(())
    }

    pub fn delete_items(&mut self, items: &[(PathBuf, String, bool)]) -> Result<(), String> {
        for (path, _name, is_dir) in items {
            let res = if *is_dir {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            };
            res.map_err(|e| format!("Ошибка удаления {}: {e}", path.display()))?;
        }
        self.last_notice = Some(format!("Удалено объектов: {}", items.len()));
        self.selected_paths.clear();
        self.selection_anchor = None;
        self.refresh();
        Ok(())
    }

    fn toggle_sort(&mut self, col: SortColumn) {
        if self.sort_col == col {
            self.sort_asc = !self.sort_asc;
        } else {
            self.sort_col = col;
            self.sort_asc = true;
        }
    }

    pub fn visible_entries(&self) -> Vec<LocalEntry> {
        let needle = self.filter.trim().to_lowercase();
        let mut out: Vec<LocalEntry> = self
            .entries
            .iter()
            .filter(|e| needle.is_empty() || e.name.to_lowercase().contains(&needle))
            .cloned()
            .collect();

        let sort_col = self.sort_col;
        let sort_asc = self.sort_asc;
        out.sort_by(|a, b| {
            let dir_ord = b.is_dir.cmp(&a.is_dir);
            if dir_ord != Ordering::Equal {
                return dir_ord;
            }
            let ord = match sort_col {
                SortColumn::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SortColumn::Size => a.size.cmp(&b.size),
                SortColumn::Modified => a.mtime.cmp(&b.mtime),
            };
            if sort_asc {
                ord
            } else {
                ord.reverse()
            }
        });
        out
    }

    fn apply_click_selection(
        &mut self,
        visible_keys: &[String],
        clicked_idx: usize,
        ctrl: bool,
        shift: bool,
    ) {
        let Some(clicked_key) = visible_keys.get(clicked_idx).cloned() else {
            return;
        };
        if shift
            && let Some(ref anchor) = self.selection_anchor
            && let Some(anchor_idx) = visible_keys.iter().position(|k| k == anchor)
        {
            if !ctrl {
                self.selected_paths.clear();
            }
            let (lo, hi) = if anchor_idx <= clicked_idx {
                (anchor_idx, clicked_idx)
            } else {
                (clicked_idx, anchor_idx)
            };
            for k in &visible_keys[lo..=hi] {
                self.selected_paths.insert(k.clone());
            }
            return;
        }
        if ctrl {
            if self.selected_paths.contains(&clicked_key) {
                self.selected_paths.remove(&clicked_key);
            } else {
                self.selected_paths.insert(clicked_key.clone());
            }
            self.selection_anchor = Some(clicked_key);
        } else {
            self.selected_paths.clear();
            self.selected_paths.insert(clicked_key.clone());
            self.selection_anchor = Some(clicked_key);
        }
    }
}

pub fn show_left_panel_tabs(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    active: &mut LeftPanelTab,
    local_count: Option<usize>,
    lang: Language,
) {
    let pane_w = ui.max_rect().width().max(240.0);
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
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                ui.spacing_mut().item_spacing.x = 6.0;

                let console_active = *active == LeftPanelTab::Console;
                let console_label = lang.t(">_ SSH Консоль", ">_ SSH Console");
                if draw_left_tab_pill(
                    ui,
                    id_salt.with("tab_console"),
                    console_label,
                    console_active,
                    theme::accent_blue_hover(),
                ) {
                    *active = LeftPanelTab::Console;
                }

                let local_active = *active == LeftPanelTab::LocalFiles;
                let local_label = match local_count {
                    Some(n) => format!("{}  {n}", lang.t("Это устройство", "This Device")),
                    None => lang.t("Это устройство", "This Device").to_owned(),
                };
                if draw_left_tab_pill(
                    ui,
                    id_salt.with("tab_local"),
                    &local_label,
                    local_active,
                    theme::accent_emerald(),
                ) {
                    *active = LeftPanelTab::LocalFiles;
                }
            });
        });
}

fn draw_left_tab_pill(
    ui: &mut egui::Ui,
    id: egui::Id,
    label: &str,
    active: bool,
    dot_color: Color32,
) -> bool {
    let font = FontId::proportional(12.0);
    let text_w = ui.fonts_mut(|f| {
        f.layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    });
    let size = Vec2::new(text_w + 30.0, 26.0);
    let (rect, _resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = ui.interact(rect, id, Sense::click());
    let fill = if active {
        theme::palette().bg_tab_active
    } else if resp.hovered() {
        theme::palette().bg_tab_hover
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if active {
        Stroke::new(1.0, theme::accent_blue())
    } else {
        Stroke::new(1.0, theme::border_subtle())
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), fill);
    p.rect_stroke(rect, CornerRadius::same(7), stroke, egui::StrokeKind::Inside);
    p.circle_filled(
        Pos2::new(rect.min.x + 11.0, rect.center().y),
        3.0,
        if active { dot_color } else { theme::text_muted() },
    );
    p.text(
        Pos2::new(rect.min.x + 20.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        if active {
            theme::palette().text_strong
        } else {
            theme::text_muted()
        },
    );
    resp.clicked()
}

struct LocalCols {
    icon_x: f32,
    icon_w: f32,
    name_x: f32,
    name_w: f32,
    size_x: f32,
    size_w: f32,
    mtime_x: f32,
    mtime_w: f32,
}

fn compute_local_cols(total_w: f32) -> LocalCols {
    let icon_w = 28.0;
    let size_w = 76.0;
    let mtime_w = if total_w >= 430.0 { 116.0 } else { 0.0 };
    let name_w = (total_w - icon_w - size_w - mtime_w).max(80.0);
    LocalCols {
        icon_x: 0.0,
        icon_w,
        name_x: icon_w,
        name_w,
        size_x: icon_w + name_w,
        size_w,
        mtime_x: icon_w + name_w + size_w,
        mtime_w,
    }
}

fn split_local_breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut parts = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        acc.push(comp);
        let label = match comp {
            std::path::Component::Prefix(p) => p.as_os_str().to_string_lossy().into_owned(),
            std::path::Component::RootDir => {
                #[cfg(windows)]
                {
                    "\\".to_owned()
                }
                #[cfg(not(windows))]
                {
                    "/".to_owned()
                }
            }
            std::path::Component::Normal(n) => n.to_string_lossy().into_owned(),
            _ => continue,
        };
        if label == "\\" && !parts.is_empty() {
            continue;
        }
        parts.push((label, acc.clone()));
    }
    if parts.is_empty() {
        parts.push((path.to_string_lossy().into_owned(), path.to_path_buf()));
    }
    parts
}

fn format_local_mtime(mtime: Option<SystemTime>) -> String {
    let Some(t) = mtime else {
        return "—".to_owned();
    };
    let dt: DateTime<Local> = t.into();
    dt.format("%Y-%m-%d %H:%M").to_string()
}

#[allow(clippy::too_many_arguments)]
pub fn show_local_fs_pane(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    state: &mut LocalFsState,
    connected: bool,
    in_app_drag_active: bool,
    lang: Language,
) -> Vec<LocalFsUiAction> {
    state.last_ctx = Some(ui.ctx().clone());
    if !state.initialized {
        state.start_refresh(true, Some(ui.ctx().clone()));
    }
    state.poll_refresh();
    let mut actions = Vec::new();

    let pane_w = ui.max_rect().width().max(240.0);
    ui.set_max_width(pane_w);
    let prev_spacing_y = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;

    // Ctrl+L focuses path bar
    if !state.has_open_modal()
        && ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::L))
    {
        state.editing_path = true;
        state.focus_path_input = true;
        state.path_input = state.current_path.to_string_lossy().into_owned();
    }

    let mut navigate_to: Option<PathBuf> = None;
    let visible_entries = state.visible_entries();
    let visible_keys: Vec<String> = visible_entries
        .iter()
        .map(|e| e.full_path.to_string_lossy().into_owned())
        .collect();
    let selected_entries: Vec<LocalEntry> = visible_entries
        .iter()
        .filter(|e| state.selected_paths.contains(e.full_path.to_string_lossy().as_ref()))
        .cloned()
        .collect();
    let sel_count = selected_entries.len();

    // ── Header + Quick shortcuts + Drives ──
    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let inner_w = (pane_w - 26.0).max(180.0);
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);

            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(26.0);
                if ui
                    .add_enabled(
                        state.current_path.parent().is_some(),
                        theme::regular_button_sized(lang.t("↑ Вверх", "↑ Up"), Vec2::new(0.0, 26.0)),
                    )
                    .clicked()
                    && let Some(parent) = state.current_path.parent()
                {
                    navigate_to = Some(parent.to_path_buf());
                }
                if let Some(home) = default_home_dir() {
                    if ui
                        .add(theme::regular_button_sized(
                            lang.t("Домой", "Home"),
                            Vec2::new(0.0, 26.0),
                        ))
                        .clicked()
                    {
                        navigate_to = Some(home.clone());
                    }
                    let desktop = home.join("Desktop");
                    if desktop.is_dir()
                        && ui
                            .add(theme::regular_button_sized(
                                lang.t("Рабочий стол", "Desktop"),
                                Vec2::new(0.0, 26.0),
                            ))
                            .clicked()
                    {
                        navigate_to = Some(desktop);
                    }
                    let downloads = home.join("Downloads");
                    if downloads.is_dir()
                        && ui
                            .add(theme::regular_button_sized(
                                lang.t("Загрузки", "Downloads"),
                                Vec2::new(0.0, 26.0),
                            ))
                            .clicked()
                    {
                        navigate_to = Some(downloads);
                    }
                }
                if ui
                    .add(theme::regular_button_sized(
                        lang.t("Обновить", "Refresh"),
                        Vec2::new(0.0, 26.0),
                    ))
                    .clicked()
                {
                    state.refresh();
                }

                if state.drives.len() > 1 {
                    ui.separator();
                    let cur_str = state.current_path.to_string_lossy().to_uppercase();
                    for drive in state.drives.clone() {
                        let dlabel = drive.to_string_lossy().trim_end_matches('\\').to_owned();
                        let active = cur_str.starts_with(&dlabel.to_uppercase());
                        let btn = if active {
                            theme::primary_button_sized(&dlabel, Vec2::new(0.0, 24.0))
                        } else {
                            theme::regular_button_sized(&dlabel, Vec2::new(0.0, 24.0))
                        };
                        if ui.add(btn).clicked() {
                            navigate_to = Some(drive);
                        }
                    }
                }
            });

            ui.add_space(2.0);

            // Unified breadcrumbs / editable path bar
            let bar_frame = egui::Frame::new()
                .fill(theme::bg_input())
                .stroke(Stroke::new(
                    1.0,
                    if state.editing_path {
                        theme::accent_blue()
                    } else {
                        theme::border_subtle()
                    },
                ))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(egui::Margin::symmetric(8, 4));
            bar_frame.show(ui, |ui| {
                ui.set_width((inner_w - 18.0).max(120.0));
                if state.editing_path {
                    ui.horizontal(|ui| {
                        let te_w = (ui.available_width() - 36.0).max(80.0);
                        let resp = ui.add_sized(
                            Vec2::new(te_w, 22.0),
                            egui::TextEdit::singleline(&mut state.path_input)
                                .frame(egui::Frame::NONE)
                                .font(FontId::monospace(12.0)),
                        );
                        if state.focus_path_input {
                            resp.request_focus();
                            state.focus_path_input = false;
                        }
                        if ui.input(|i| i.key_pressed(Key::Escape)) {
                            state.editing_path = false;
                            state.path_input = state.current_path.to_string_lossy().into_owned();
                        } else if (resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
                            || ui
                                .add(theme::regular_button_sized("→", Vec2::new(26.0, 22.0)))
                                .clicked()
                        {
                            let pb = PathBuf::from(state.path_input.trim());
                            navigate_to = Some(pb);
                        }
                    });
                } else {
                    let crumbs = split_local_breadcrumbs(&state.current_path);
                    let resp = ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (i, (label, path)) in crumbs.iter().enumerate() {
                            if i > 0 {
                                ui.label(
                                    egui::RichText::new("›")
                                        .color(theme::text_muted())
                                        .size(12.0),
                                );
                            }
                            let is_last = i + 1 == crumbs.len();
                            let color = if is_last {
                                theme::palette().text_strong
                            } else {
                                theme::text_muted()
                            };
                            let lresp = ui.add(
                                egui::Button::new(
                                    egui::RichText::new(label)
                                        .color(color)
                                        .size(12.0)
                                        .monospace(),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(4))
                                .min_size(Vec2::new(0.0, 20.0)),
                            );
                            if lresp.clicked() {
                                navigate_to = Some(path.clone());
                            }
                        }
                        let rem = ui.available_width().max(24.0);
                        let (er, eresp) =
                            ui.allocate_exact_size(Vec2::new(rem, 20.0), Sense::click());
                        let _ = er;
                        if eresp.clicked() {
                            state.editing_path = true;
                            state.focus_path_input = true;
                            state.path_input = state.current_path.to_string_lossy().into_owned();
                        }
                    });
                    let _ = resp;
                }
            });
        });

    // ── Toolbar ──
    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .inner_margin(egui::Margin::symmetric(12, 7))
        .show(ui, |ui| {
            let inner_w = (pane_w - 26.0).max(180.0);
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);

            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(28.0);
                let up_label = if lang == Language::En {
                    if sel_count > 1 {
                        format!("→ Upload ({sel_count})")
                    } else {
                        "→ Upload".to_owned()
                    }
                } else if sel_count > 1 {
                    format!("→ На сервер ({sel_count})")
                } else {
                    "→ На сервер".to_owned()
                };
                if ui
                    .add_enabled(
                        connected && sel_count > 0,
                        theme::primary_button_sized(&up_label, Vec2::new(0.0, 28.0)),
                    )
                    .on_hover_text(lang.t(
                        "Отправить выбранные файлы и папки в открытую папку SFTP",
                        "Upload selected files and folders into the open SFTP folder",
                    ))
                    .clicked()
                {
                    let items = selected_entries
                        .iter()
                        .map(|e| (e.full_path.clone(), e.is_dir))
                        .collect();
                    actions.push(LocalFsUiAction::UploadToServer(items));
                }

                if loader_ui::icon_button(
                    ui,
                    IconKind::NewFolder,
                    lang.t("Папка", "Folder"),
                    28.0,
                    true,
                    BtnStyle::Default,
                )
                .clicked()
                {
                    state.show_mkdir_modal = true;
                    state.mkdir_name.clear();
                    state.focus_modal_input = true;
                }

                if loader_ui::icon_button(
                    ui,
                    IconKind::Rename,
                    lang.t("Имя", "Rename"),
                    28.0,
                    sel_count == 1,
                    BtnStyle::Default,
                )
                .clicked()
                    && let Some(entry) = selected_entries.first()
                {
                    state.rename_target = Some((entry.full_path.clone(), entry.name.clone()));
                    state.focus_modal_input = true;
                }

                if loader_ui::icon_button(
                    ui,
                    IconKind::Trash,
                    lang.t("Удалить", "Delete"),
                    28.0,
                    sel_count > 0,
                    BtnStyle::Danger,
                )
                .clicked()
                {
                    state.delete_targets = Some(
                        selected_entries
                            .iter()
                            .map(|e| (e.full_path.clone(), e.name.clone(), e.is_dir))
                            .collect(),
                    );
                }
            });

            ui.horizontal(|ui| {
                let filt_w = (inner_w - 110.0).max(90.0);
                ui.add_sized(
                    Vec2::new(filt_w, 24.0),
                    egui::TextEdit::singleline(&mut state.filter)
                        .hint_text(lang.t("Фильтр по имени...", "Filter by name...")),
                );
                let prev_hidden = state.show_hidden;
                ui.checkbox(&mut state.show_hidden, lang.t("Скрытые", "Hidden"));
                if state.show_hidden != prev_hidden {
                    state.refresh();
                }
            });
        });

    // Optional notice/error strip
    if let Some(err) = state.last_error.clone() {
        egui::Frame::new()
            .fill(theme::accent_red_bg())
            .stroke(Stroke::new(1.0, theme::accent_red()))
            .inner_margin(egui::Margin::symmetric(12, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(err).color(theme::palette().text_danger).size(12.0));
                    if ui.small_button("×").clicked() {
                        state.last_error = None;
                    }
                });
            });
    }

    // Ctrl+A select all when no modal/input focused
    if !state.has_open_modal()
        && !state.editing_path
        && !ui.ctx().egui_wants_keyboard_input()
        && ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::A))
    {
        state.selected_paths = visible_keys.iter().cloned().collect();
    }

    // ── Table ──
    let status_bar_h = 30.0;
    let table_frame_h = (ui.available_height() - status_bar_h).max(120.0);
    let mut upload_req: Option<Vec<(PathBuf, bool)>> = None;

    egui::Frame::new()
        .fill(theme::bg_terminal())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            let table_w = (pane_w - 14.0).max(180.0);
            let row_w = (table_w - 12.0).max(180.0);
            let cols = compute_local_cols(row_w);

            // Header row
            let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(row_w, 26.0), Sense::hover());
            let hp = ui.painter_at(hdr_rect);
            hp.rect_filled(hdr_rect, 0.0, theme::palette().bg_table_header);
            let sort_arrow = |c: SortColumn| {
                if state.sort_col == c {
                    if state.sort_asc {
                        " ▲"
                    } else {
                        " ▼"
                    }
                } else {
                    ""
                }
            };
            let hdr_font = FontId::proportional(11.5);
            let name_hr = Rect::from_min_size(
                Pos2::new(hdr_rect.min.x + cols.name_x, hdr_rect.min.y),
                Vec2::new(cols.name_w, 26.0),
            );
            let size_hr = Rect::from_min_size(
                Pos2::new(hdr_rect.min.x + cols.size_x, hdr_rect.min.y),
                Vec2::new(cols.size_w, 26.0),
            );
            let name_hresp = ui.interact(name_hr, id_salt.with("lhdr_name"), Sense::click());
            let size_hresp = ui.interact(size_hr, id_salt.with("lhdr_size"), Sense::click());
            if name_hresp.hovered() {
                hp.rect_filled(name_hr, 0.0, theme::palette().bg_table_header_hover);
            }
            if size_hresp.hovered() {
                hp.rect_filled(size_hr, 0.0, theme::palette().bg_table_header_hover);
            }
            hp.text(
                Pos2::new(name_hr.min.x + 6.0, name_hr.center().y),
                Align2::LEFT_CENTER,
                format!("{}{}", lang.t("Имя", "Name"), sort_arrow(SortColumn::Name)),
                hdr_font.clone(),
                if state.sort_col == SortColumn::Name {
                    theme::text_primary()
                } else {
                    theme::text_muted()
                },
            );
            hp.text(
                Pos2::new(size_hr.max.x - 8.0, size_hr.center().y),
                Align2::RIGHT_CENTER,
                format!("{}{}", lang.t("Размер", "Size"), sort_arrow(SortColumn::Size)),
                hdr_font.clone(),
                if state.sort_col == SortColumn::Size {
                    theme::text_primary()
                } else {
                    theme::text_muted()
                },
            );
            if cols.mtime_w > 0.0 {
                let mt_hr = Rect::from_min_size(
                    Pos2::new(hdr_rect.min.x + cols.mtime_x, hdr_rect.min.y),
                    Vec2::new(cols.mtime_w, 26.0),
                );
                let mt_hresp = ui.interact(mt_hr, id_salt.with("lhdr_mtime"), Sense::click());
                if mt_hresp.hovered() {
                    hp.rect_filled(mt_hr, 0.0, theme::palette().bg_table_header_hover);
                }
                hp.text(
                    Pos2::new(mt_hr.min.x + 6.0, mt_hr.center().y),
                    Align2::LEFT_CENTER,
                    format!("{}{}", lang.t("Изменён", "Modified"), sort_arrow(SortColumn::Modified)),
                    hdr_font,
                    if state.sort_col == SortColumn::Modified {
                        theme::text_primary()
                    } else {
                        theme::text_muted()
                    },
                );
                if mt_hresp.clicked() {
                    state.toggle_sort(SortColumn::Modified);
                }
            }
            if name_hresp.clicked() {
                state.toggle_sort(SortColumn::Name);
            }
            if size_hresp.clicked() {
                state.toggle_sort(SortColumn::Size);
            }

            let scroll_h = (table_frame_h - 28.0).max(80.0);
            let row_h = 27.0;
            let name_font = FontId::proportional(13.0);
            let mono_font = FontId::monospace(11.5);
            let click_mods = ui.input(|i| i.modifiers);
            let vp = ui.available_rect_before_wrap();
            let table_viewport_rect =
                Rect::from_min_size(vp.min, Vec2::new(vp.width().max(1.0), scroll_h));
            let table_content_rect = Rect::from_min_max(
                table_viewport_rect.min,
                Pos2::new(
                    (table_viewport_rect.max.x - 14.0).max(table_viewport_rect.min.x),
                    table_viewport_rect.max.y,
                ),
            );
            let mut row_rects: Vec<(String, Rect)> = Vec::with_capacity(visible_entries.len());
            let mut row_clicked_on: Option<usize> = None;
            if !state.marquee_active && !ui.input(|i| i.pointer.primary_down()) {
                state.suppress_next_click = false;
            }

            egui::ScrollArea::vertical()
                .id_salt(id_salt.with("local_fs_scroll"))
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

                    if let Some(parent) = state.current_path.parent().map(Path::to_path_buf) {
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
                        if rresp.double_clicked() {
                            navigate_to = Some(parent);
                        }
                        visual_row += 1;
                    }

                    for (idx, entry) in visible_entries.iter().enumerate() {
                        let key = entry.full_path.to_string_lossy().into_owned();
                        let (rrect, rresp) = ui
                            .allocate_exact_size(Vec2::new(row_w, row_h), Sense::click_and_drag());
                        row_rects.push((key.clone(), rrect));
                        let is_selected = state.selected_paths.contains(&key);
                        let p = ui.painter_at(rrect);

                        if is_selected {
                            p.rect_filled(
                                rrect,
                                0.0,
                                theme::palette().bg_row_selected,
                            );
                            p.rect_filled(
                                Rect::from_min_size(rrect.min, Vec2::new(3.0, row_h)),
                                0.0,
                                theme::accent_emerald(),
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
                        if entry.is_dir {
                            paint_folder_icon(&p, icon_rect, theme::accent_emerald());
                        } else if let Some(mk) = media_meta::classify_media_kind(&entry.name) {
                            match mk {
                                MediaKind::Audio => {
                                    paint_music_icon(&p, icon_rect, theme::accent_purple())
                                }
                                MediaKind::Video => paint_video_icon(
                                    &p,
                                    icon_rect,
                                    Color32::from_rgb(56, 189, 248),
                                ),
                                MediaKind::Image => {
                                    paint_image_icon(&p, icon_rect, theme::accent_emerald())
                                }
                            }
                        } else {
                            let color = if is_archive_name(&entry.name) {
                                theme::accent_amber()
                            } else {
                                theme::text_muted()
                            };
                            paint_file_icon(&p, icon_rect, color);
                        }

                        let name_rect = Rect::from_min_size(
                            Pos2::new(rrect.min.x + cols.name_x, rrect.min.y),
                            Vec2::new(cols.name_w, row_h),
                        );
                        let name_clip = p.with_clip_rect(name_rect.shrink2(Vec2::new(4.0, 0.0)));
                        name_clip.text(
                            Pos2::new(name_rect.min.x + 6.0, name_rect.center().y),
                            Align2::LEFT_CENTER,
                            &entry.name,
                            name_font.clone(),
                            if is_selected {
                                theme::palette().text_strong
                            } else if entry.is_dir {
                                theme::palette().text_dir_local
                            } else {
                                theme::text_primary()
                            },
                        );

                        let size_rect = Rect::from_min_size(
                            Pos2::new(rrect.min.x + cols.size_x, rrect.min.y),
                            Vec2::new(cols.size_w, row_h),
                        );
                        p.text(
                            Pos2::new(size_rect.max.x - 8.0, size_rect.center().y),
                            Align2::RIGHT_CENTER,
                            if entry.is_dir {
                                "—".to_owned()
                            } else {
                                format_size(entry.size)
                            },
                            mono_font.clone(),
                            theme::text_muted(),
                        );

                        if cols.mtime_w > 0.0 {
                            let mt_rect = Rect::from_min_size(
                                Pos2::new(rrect.min.x + cols.mtime_x, rrect.min.y),
                                Vec2::new(cols.mtime_w, row_h),
                            );
                            p.text(
                                Pos2::new(mt_rect.min.x + 6.0, mt_rect.center().y),
                                Align2::LEFT_CENTER,
                                format_local_mtime(entry.mtime),
                                mono_font.clone(),
                                theme::text_muted(),
                            );
                        }

                        if rresp.clicked() && !state.suppress_next_click && !state.marquee_active {
                            row_clicked_on = Some(idx);
                        }
                        if rresp.secondary_clicked() && !state.selected_paths.contains(&key) {
                            state.apply_click_selection(&visible_keys, idx, false, false);
                        }
                        if rresp.double_clicked() && entry.is_dir {
                            navigate_to = Some(entry.full_path.clone());
                        }
                        if !in_app_drag_active
                            && !state.marquee_active
                            && state.marquee_origin.is_none()
                            && rresp.drag_started_by(egui::PointerButton::Primary)
                            && state.selected_paths.contains(&key)
                            && let Some(pos) = ui.input(|i| i.pointer.press_origin())
                        {
                            state.drag_origin = Some((key.clone(), pos));
                        }
                        if connected
                            && !in_app_drag_active
                            && !state.marquee_active
                            && rresp.dragged_by(egui::PointerButton::Primary)
                            && let Some((ref drag_key, origin)) = state.drag_origin
                            && drag_key == &key
                            && let Some(cur) = ui.input(|i| i.pointer.interact_pos())
                            && cur.distance(origin) >= 10.0
                        {
                            state.drag_origin = None;
                            let items: Vec<(PathBuf, String, bool)> = visible_entries
                                .iter()
                                .filter(|e| {
                                    state
                                        .selected_paths
                                        .contains(e.full_path.to_string_lossy().as_ref())
                                })
                                .map(|e| (e.full_path.clone(), e.name.clone(), e.is_dir))
                                .collect();
                            if !items.is_empty() {
                                actions.push(LocalFsUiAction::StartInAppDrag(items));
                            }
                        }

                        rresp.context_menu(|ui| {
                            if connected
                                && ui
                                    .button(lang.t("→ Отправить на сервер", "→ Upload to server"))
                                    .clicked()
                            {
                                let items: Vec<(PathBuf, bool)> = visible_entries
                                    .iter()
                                    .filter(|e| {
                                        state
                                            .selected_paths
                                            .contains(e.full_path.to_string_lossy().as_ref())
                                    })
                                    .map(|e| (e.full_path.clone(), e.is_dir))
                                    .collect();
                                if !items.is_empty() {
                                    upload_req = Some(items);
                                }
                                ui.close();
                            }
                            if ui.button(lang.t("Новая папка...", "New folder...")).clicked() {
                                state.show_mkdir_modal = true;
                                state.mkdir_name.clear();
                                state.focus_modal_input = true;
                                ui.close();
                            }
                            if state.selected_paths.len() == 1
                                && ui.button(lang.t("Переименовать...", "Rename...")).clicked()
                            {
                                state.rename_target =
                                    Some((entry.full_path.clone(), entry.name.clone()));
                                state.focus_modal_input = true;
                                ui.close();
                            }
                            if !state.selected_paths.is_empty()
                                && ui.button(lang.t("Удалить...", "Delete...")).clicked()
                            {
                                let items = visible_entries
                                    .iter()
                                    .filter(|e| {
                                        state
                                            .selected_paths
                                            .contains(e.full_path.to_string_lossy().as_ref())
                                    })
                                    .map(|e| (e.full_path.clone(), e.name.clone(), e.is_dir))
                                    .collect();
                                state.delete_targets = Some(items);
                                ui.close();
                            }
                        });

                        visual_row += 1;
                    }

                    if visible_entries.is_empty() {
                        ui.add_space(28.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new(lang.t(
                                    "Папка пуста или ничего не найдено",
                                    "Folder is empty or no matches",
                                ))
                                .color(theme::text_muted()),
                            );
                        });
                    }

                    let rem_h = (table_viewport_rect.max.y - ui.cursor().min.y).max(0.0);
                    if rem_h > 0.0 {
                        ui.allocate_space(Vec2::new(row_w, rem_h));
                    }
                });

            // Rubber-band marquee box selection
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
                let hit_selected = row_rects.iter().any(|(key, r)| {
                    r.intersects(table_viewport_rect)
                        && r.intersect(table_viewport_rect).contains(press_pos)
                        && state.selected_paths.contains(key)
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
                    }
                    if state.marquee_active {
                        let mrect =
                            Rect::from_two_pos(table_viewport_rect.clamp(origin), clamped_cur);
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
                            Color32::from_rgba_unmultiplied(34, 197, 94, 42),
                        );
                        mp.rect_stroke(
                            mrect,
                            CornerRadius::same(2),
                            Stroke::new(1.2, theme::accent_emerald()),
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

            if let Some(idx) = row_clicked_on
                && !state.suppress_next_click
                && !state.marquee_active
            {
                state.apply_click_selection(&visible_keys, idx, click_mods.ctrl, click_mods.shift);
            }
            if !primary_down && !primary_released {
                state.suppress_next_click = false;
            }
        });

    // ── Footer ──
    let selected_bytes: u64 = selected_entries
        .iter()
        .filter(|e| !e.is_dir)
        .map(|e| e.size)
        .sum();
    egui::Frame::new()
        .fill(theme::bg_titlebar())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .corner_radius(CornerRadius {
            nw: 0,
            ne: 0,
            sw: 10,
            se: 10,
        })
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            let inner_w = (pane_w - 26.0).max(180.0);
            ui.set_width(inner_w);
            ui.horizontal(|ui| {
                let txt = if sel_count > 0 {
                    format!(
                        "{}: {} · {}: {} ({})",
                        lang.t("Элементов", "Items"),
                        visible_entries.len(),
                        lang.t("Выбрано", "Selected"),
                        sel_count,
                        format_size(selected_bytes),
                    )
                } else {
                    format!(
                        "{}: {} · {}",
                        lang.t("Элементов", "Items"),
                        visible_entries.len(),
                        lang.t(
                            "Перетащите на панель SFTP для отправки",
                            "Drag to SFTP pane to upload"
                        ),
                    )
                };
                ui.label(egui::RichText::new(txt).color(theme::text_muted()).size(11.5));
            });
        });

    ui.spacing_mut().item_spacing.y = prev_spacing_y;

    if let Some(items) = upload_req {
        actions.push(LocalFsUiAction::UploadToServer(items));
    }
    if let Some(dir) = navigate_to {
        state.navigate(dir);
    }

    // ── Modals ──
    if state.show_mkdir_modal {
        let mut open = true;
        let mut confirm = false;
        egui::Window::new(lang.t("Новая папка (локально)", "New Folder (Local)"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.mkdir_name)
                        .hint_text(lang.t("Имя папки", "Folder name")),
                );
                if state.focus_modal_input {
                    resp.request_focus();
                    state.focus_modal_input = false;
                }
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    confirm = true;
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(theme::primary_button(lang.t("Создать", "Create")))
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui.button(lang.t("Отмена", "Cancel")).clicked() {
                        state.show_mkdir_modal = false;
                    }
                });
            });
        if !open {
            state.show_mkdir_modal = false;
        }
        if confirm {
            let name = state.mkdir_name.clone();
            if let Err(e) = state.create_dir(&name) {
                state.last_error = Some(e);
            }
            state.show_mkdir_modal = false;
        }
    }

    if let Some((old_path, mut new_name)) = state.rename_target.clone() {
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;
        egui::Window::new(lang.t("Переименовать (локально)", "Rename (Local)"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                let resp = ui.add(egui::TextEdit::singleline(&mut new_name));
                if state.focus_modal_input {
                    resp.request_focus();
                    state.focus_modal_input = false;
                }
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    confirm = true;
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(theme::primary_button(lang.t("Сохранить", "Save")))
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui.button(lang.t("Отмена", "Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        if !open || cancel {
            state.rename_target = None;
        } else if confirm {
            if let Err(e) = state.rename_item(&old_path, &new_name) {
                state.last_error = Some(e);
            }
            state.rename_target = None;
        } else {
            state.rename_target = Some((old_path, new_name));
        }
    }

    if let Some(targets) = state.delete_targets.clone() {
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;
        let count = targets.len();
        egui::Window::new(lang.t("Удалить локально?", "Delete locally?"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} ({count}):",
                        lang.t(
                            "Будет удалено навсегда (мимо Корзины)",
                            "Will be permanently deleted (bypasses Recycle Bin)"
                        )
                    ))
                    .color(theme::accent_amber()),
                );
                ui.add_space(4.0);
                for (_, name, is_dir) in targets.iter().take(8) {
                    let prefix = if *is_dir { "[dir] " } else { "" };
                    ui.label(
                        egui::RichText::new(format!("• {prefix}{name}"))
                            .monospace()
                            .size(11.5)
                            .color(theme::text_primary()),
                    );
                }
                if count > 8 {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {}",
                            lang.t("...и ещё", "...and"),
                            count - 8
                        ))
                        .size(11.5)
                        .color(theme::text_muted()),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(theme::danger_button(lang.t("Удалить", "Delete")))
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui.button(lang.t("Отмена", "Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        if !open || cancel {
            state.delete_targets = None;
        } else if confirm {
            if let Err(e) = state.delete_items(&targets) {
                state.last_error = Some(e);
            }
            state.delete_targets = None;
        }
    }

    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_fs_list_sort_hidden_and_crud() {
        let root = std::env::temp_dir().join(format!("rct_localfs_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("beta.txt"), b"12345").unwrap();
        std::fs::write(root.join("alpha.txt"), b"12").unwrap();
        std::fs::write(root.join(".hidden"), b"x").unwrap();
        std::fs::create_dir(root.join("zdir")).unwrap();

        let mut st = LocalFsState {
            show_hidden: false,
            current_path: root.clone(),
            ..Default::default()
        };
        st.refresh_sync();

        let vis = st.visible_entries();
        assert_eq!(vis.len(), 3);
        assert!(vis[0].is_dir && vis[0].name == "zdir");
        assert_eq!(vis[1].name, "alpha.txt");
        assert_eq!(vis[2].name, "beta.txt");

        st.show_hidden = true;
        st.refresh_sync();
        assert_eq!(st.visible_entries().len(), 4);

        st.sort_col = SortColumn::Size;
        st.sort_asc = false;
        let by_size = st.visible_entries();
        assert!(by_size[0].is_dir);
        assert_eq!(by_size[1].name, "beta.txt");

        st.create_dir("new_sub").unwrap();
        assert!(root.join("new_sub").is_dir());

        // Rename rejects path traversal and existing destinations
        assert!(st.rename_item(&root.join("alpha.txt"), "../escape").is_err());
        assert!(st.rename_item(&root.join("alpha.txt"), "beta.txt").is_err());
        st.rename_item(&root.join("alpha.txt"), "gamma.txt").unwrap();
        assert!(root.join("gamma.txt").exists());

        st.delete_items(&[(root.join("new_sub"), "new_sub".into(), true)])
            .unwrap();
        assert!(!root.join("new_sub").exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
