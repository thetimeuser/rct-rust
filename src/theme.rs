use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Vec2, Visuals,
};
use std::sync::Arc;

pub const BG_TITLEBAR: Color32 = Color32::from_rgb(13, 18, 27); // #0D121B
pub const BG_TABBAR: Color32 = Color32::from_rgb(17, 23, 34); // #111722
pub const BG_ROOT: Color32 = Color32::from_rgb(11, 15, 22); // #0B0F16
pub const BG_SURFACE: Color32 = Color32::from_rgb(17, 23, 34); // #111722
pub const BG_SURFACE_ALT: Color32 = Color32::from_rgb(24, 32, 46); // #18202E
pub const BG_INPUT: Color32 = Color32::from_rgb(11, 15, 22); // #0B0F16
pub const BG_TERMINAL: Color32 = Color32::from_rgb(7, 10, 15); // #070A0F
pub const BG_STATUSBAR: Color32 = Color32::from_rgb(10, 14, 20); // #0A0E14
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(30, 40, 55); // #1E2837
pub const BORDER_STRONG: Color32 = Color32::from_rgb(47, 62, 84); // #2F3E54
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(230, 237, 243); // #E6EDF3
pub const TEXT_MUTED: Color32 = Color32::from_rgb(138, 154, 176); // #8A9AB0
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(37, 99, 235); // #2563EB
pub const ACCENT_BLUE_HOVER: Color32 = Color32::from_rgb(96, 165, 250); // #60A5FA
pub const ACCENT_EMERALD: Color32 = Color32::from_rgb(34, 197, 94); // #22C55E
pub const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 158, 11); // #F59E0B
pub const ACCENT_PURPLE: Color32 = Color32::from_rgb(168, 85, 247); // #A855F7
pub const ACCENT_RED: Color32 = Color32::from_rgb(239, 68, 68); // #EF4444
pub const ACCENT_RED_BG: Color32 = Color32::from_rgb(66, 22, 28);
pub const CLOSE_HOVER_BG: Color32 = Color32::from_rgb(225, 29, 72); // #E11D48

pub fn install_theme(ctx: &egui::Context) {
    install_windows_fonts(ctx);

    let mut visuals = Visuals::dark();
    visuals.dark_mode = true;
    visuals.panel_fill = BG_ROOT;
    visuals.window_fill = BG_SURFACE;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = BG_SURFACE_ALT;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);

    visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = BG_SURFACE_ALT;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(32, 43, 60);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(32, 43, 60);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_BLUE_HOVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);

    visuals.widgets.active.bg_fill = ACCENT_BLUE;
    visuals.widgets.active.weak_bg_fill = ACCENT_BLUE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BLUE_HOVER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(7);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(37, 99, 235, 115);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT_BLUE_HOVER);
    visuals.hyperlink_color = ACCENT_BLUE_HOVER;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.window_margin = egui::Margin::same(16);
    style.spacing.text_edit_width = 240.0;
    ctx.set_global_style(style);
}

fn install_windows_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let prop_candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ];
    for path in prop_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("win_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "win_ui".to_owned());
            break;
        }
    }

    let mono_candidates = [
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\lucon.ttf",
    ];
    for path in mono_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("win_mono".to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "win_mono".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(16, 14))
}

pub fn primary_button(text: &str) -> egui::Button<'_> {
    primary_button_sized(text, Vec2::new(0.0, 28.0))
}

pub fn primary_button_sized(text: &str, min_size: Vec2) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE).strong().size(12.5))
        .fill(ACCENT_BLUE)
        .stroke(Stroke::new(1.0, Color32::from_rgb(59, 130, 246)))
        .corner_radius(CornerRadius::same(7))
        .min_size(min_size)
}

pub fn regular_button(text: &str) -> egui::Button<'_> {
    regular_button_sized(text, Vec2::new(0.0, 28.0))
}

pub fn regular_button_sized(text: &str, min_size: Vec2) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(TEXT_PRIMARY).size(12.0))
        .fill(BG_SURFACE_ALT)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(7))
        .min_size(min_size)
}

pub fn danger_button(text: &str) -> egui::Button<'_> {
    danger_button_sized(text, Vec2::new(0.0, 28.0))
}

pub fn danger_button_sized(text: &str, min_size: Vec2) -> egui::Button<'_> {
    egui::Button::new(
        egui::RichText::new(text)
            .color(Color32::from_rgb(252, 165, 165))
            .strong()
            .size(12.0),
    )
    .fill(ACCENT_RED_BG)
    .stroke(Stroke::new(1.0, Color32::from_rgb(140, 44, 52)))
    .corner_radius(CornerRadius::same(7))
    .min_size(min_size)
}
