use crate::settings::AppTheme;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Vec2, Visuals,
};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

static ACTIVE_THEME: AtomicU8 = AtomicU8::new(0); // 0 = Dark, 1 = Light

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_titlebar: Color32,
    pub bg_tabbar: Color32,
    pub bg_root: Color32,
    pub bg_surface: Color32,
    pub bg_surface_alt: Color32,
    pub bg_surface_hover: Color32,
    pub bg_input: Color32,
    pub bg_terminal: Color32,
    pub bg_statusbar: Color32,
    pub bg_table_header: Color32,
    pub bg_table_header_hover: Color32,
    pub bg_row_alt: Color32,
    pub bg_row_hover: Color32,
    pub bg_row_selected: Color32,
    pub bg_tab_active: Color32,
    pub bg_tab_hover: Color32,
    pub bg_avatar: Color32,
    pub bg_banner_error: Color32,
    pub bg_banner_ok: Color32,
    pub bg_banner_warn: Color32,
    pub modal_backdrop: Color32,

    pub border_subtle: Color32,
    pub border_strong: Color32,
    pub border_tab_active: Color32,

    pub text_primary: Color32,
    pub text_strong: Color32,
    pub text_muted: Color32,
    pub text_on_accent: Color32,
    pub text_danger: Color32,
    pub text_dir_remote: Color32,
    pub text_dir_local: Color32,
    pub text_selected_sub: Color32,

    pub accent_blue: Color32,
    pub accent_blue_hover: Color32,
    pub accent_emerald: Color32,
    pub accent_amber: Color32,
    pub accent_purple: Color32,
    pub accent_red: Color32,
    pub accent_red_bg: Color32,
    pub accent_red_border: Color32,
    pub close_hover_bg: Color32,
}

pub const DARK_PALETTE: Palette = Palette {
    bg_titlebar: Color32::from_rgb(13, 18, 27), // #0D121B
    bg_tabbar: Color32::from_rgb(17, 23, 34),   // #111722
    bg_root: Color32::from_rgb(11, 15, 22),     // #0B0F16
    bg_surface: Color32::from_rgb(17, 23, 34),  // #111722
    bg_surface_alt: Color32::from_rgb(24, 32, 46), // #18202E
    bg_surface_hover: Color32::from_rgb(32, 43, 60),
    bg_input: Color32::from_rgb(11, 15, 22),     // #0B0F16
    bg_terminal: Color32::from_rgb(7, 10, 15),   // #070A0F
    bg_statusbar: Color32::from_rgb(10, 14, 20), // #0A0E14
    bg_table_header: Color32::from_rgb(16, 22, 32),
    bg_table_header_hover: Color32::from_rgb(28, 36, 48),
    bg_row_alt: Color32::from_rgb(11, 15, 22),
    bg_row_hover: Color32::from_rgb(24, 33, 46),
    bg_row_selected: Color32::from_rgba_premultiplied(10, 28, 66, 72),
    bg_tab_active: Color32::from_rgb(24, 34, 52),
    bg_tab_hover: Color32::from_rgb(20, 27, 39),
    bg_avatar: Color32::from_rgb(26, 36, 54),
    bg_banner_error: Color32::from_rgb(56, 22, 26),
    bg_banner_ok: Color32::from_rgb(16, 46, 36),
    bg_banner_warn: Color32::from_rgb(48, 36, 16),
    modal_backdrop: Color32::from_rgba_premultiplied(0, 0, 0, 155),

    border_subtle: Color32::from_rgb(30, 40, 55), // #1E2837
    border_strong: Color32::from_rgb(47, 62, 84), // #2F3E54
    border_tab_active: Color32::from_rgb(56, 86, 138),

    text_primary: Color32::from_rgb(230, 237, 243), // #E6EDF3
    text_strong: Color32::WHITE,
    text_muted: Color32::from_rgb(138, 154, 176), // #8A9AB0
    text_on_accent: Color32::WHITE,
    text_danger: Color32::from_rgb(252, 165, 165),
    text_dir_remote: Color32::from_rgb(147, 197, 253),
    text_dir_local: Color32::from_rgb(134, 239, 172),
    text_selected_sub: Color32::from_rgb(191, 219, 254),

    accent_blue: Color32::from_rgb(37, 99, 235),       // #2563EB
    accent_blue_hover: Color32::from_rgb(96, 165, 250), // #60A5FA
    accent_emerald: Color32::from_rgb(34, 197, 94),    // #22C55E
    accent_amber: Color32::from_rgb(245, 158, 11),     // #F59E0B
    accent_purple: Color32::from_rgb(168, 85, 247),    // #A855F7
    accent_red: Color32::from_rgb(239, 68, 68),        // #EF4444
    accent_red_bg: Color32::from_rgb(66, 22, 28),
    accent_red_border: Color32::from_rgb(140, 44, 52),
    close_hover_bg: Color32::from_rgb(225, 29, 72), // #E11D48
};

pub const LIGHT_PALETTE: Palette = Palette {
    bg_titlebar: Color32::from_rgb(238, 242, 247), // #EEF2F7
    bg_tabbar: Color32::from_rgb(229, 236, 244),   // #E5ECF4
    bg_root: Color32::from_rgb(241, 245, 249),     // #F1F5F9
    bg_surface: Color32::from_rgb(255, 255, 255),  // #FFFFFF
    bg_surface_alt: Color32::from_rgb(241, 245, 249), // #F1F5F9
    bg_surface_hover: Color32::from_rgb(226, 232, 240), // #E2E8F0
    bg_input: Color32::from_rgb(255, 255, 255),    // #FFFFFF
    bg_terminal: Color32::from_rgb(250, 251, 253), // #FAFBFD
    bg_statusbar: Color32::from_rgb(232, 238, 245), // #E8EEF5
    bg_table_header: Color32::from_rgb(241, 245, 249),
    bg_table_header_hover: Color32::from_rgb(226, 232, 240),
    bg_row_alt: Color32::from_rgb(248, 250, 252),
    bg_row_hover: Color32::from_rgb(235, 241, 248),
    bg_row_selected: Color32::from_rgba_premultiplied(5, 14, 33, 36),
    bg_tab_active: Color32::from_rgb(255, 255, 255),
    bg_tab_hover: Color32::from_rgb(220, 229, 240),
    bg_avatar: Color32::from_rgb(226, 232, 240),
    bg_banner_error: Color32::from_rgb(254, 226, 226),
    bg_banner_ok: Color32::from_rgb(220, 252, 231),
    bg_banner_warn: Color32::from_rgb(254, 243, 199),
    modal_backdrop: Color32::from_rgba_premultiplied(6, 9, 16, 95),

    border_subtle: Color32::from_rgb(203, 213, 225), // #CBD5E1
    border_strong: Color32::from_rgb(148, 163, 184), // #94A3B8
    border_tab_active: Color32::from_rgb(59, 130, 246), // #3B82F6

    text_primary: Color32::from_rgb(15, 23, 42),   // #0F172A
    text_strong: Color32::from_rgb(2, 6, 23),      // #020617
    text_muted: Color32::from_rgb(71, 85, 105),    // #475569
    text_on_accent: Color32::WHITE,
    text_danger: Color32::from_rgb(185, 28, 28),   // #B91C1C
    text_dir_remote: Color32::from_rgb(29, 78, 216), // #1D4ED8
    text_dir_local: Color32::from_rgb(21, 128, 61),  // #15803D
    text_selected_sub: Color32::from_rgb(30, 64, 175), // #1E40AF

    accent_blue: Color32::from_rgb(37, 99, 235),       // #2563EB
    accent_blue_hover: Color32::from_rgb(29, 78, 216), // #1D4ED8
    accent_emerald: Color32::from_rgb(22, 163, 74),    // #16A34A
    accent_amber: Color32::from_rgb(217, 119, 6),      // #D97706
    accent_purple: Color32::from_rgb(124, 58, 237),    // #7C3AED
    accent_red: Color32::from_rgb(220, 38, 38),        // #DC2626
    accent_red_bg: Color32::from_rgb(254, 226, 226),   // #FEE2E2
    accent_red_border: Color32::from_rgb(252, 165, 165), // #FCA5A5
    close_hover_bg: Color32::from_rgb(225, 29, 72),    // #E11D48
};

#[inline]
pub fn current() -> AppTheme {
    if ACTIVE_THEME.load(Ordering::Relaxed) == 1 {
        AppTheme::Light
    } else {
        AppTheme::Dark
    }
}

#[inline]
pub fn is_light() -> bool {
    ACTIVE_THEME.load(Ordering::Relaxed) == 1
}

#[inline]
pub fn palette() -> &'static Palette {
    if is_light() {
        &LIGHT_PALETTE
    } else {
        &DARK_PALETTE
    }
}

#[inline]
pub fn bg_titlebar() -> Color32 { palette().bg_titlebar }
#[inline]
pub fn bg_tabbar() -> Color32 { palette().bg_tabbar }
#[inline]
pub fn bg_root() -> Color32 { palette().bg_root }
#[inline]
pub fn bg_surface() -> Color32 { palette().bg_surface }
#[inline]
pub fn bg_surface_alt() -> Color32 { palette().bg_surface_alt }
#[inline]
pub fn bg_input() -> Color32 { palette().bg_input }
#[inline]
pub fn bg_terminal() -> Color32 { palette().bg_terminal }
#[inline]
pub fn bg_statusbar() -> Color32 { palette().bg_statusbar }
#[inline]
pub fn border_subtle() -> Color32 { palette().border_subtle }
#[inline]
pub fn border_strong() -> Color32 { palette().border_strong }
#[inline]
pub fn text_primary() -> Color32 { palette().text_primary }
#[inline]
pub fn text_muted() -> Color32 { palette().text_muted }
#[inline]
pub fn accent_blue() -> Color32 { palette().accent_blue }
#[inline]
pub fn accent_blue_hover() -> Color32 { palette().accent_blue_hover }
#[inline]
pub fn accent_emerald() -> Color32 { palette().accent_emerald }
#[inline]
pub fn accent_amber() -> Color32 { palette().accent_amber }
#[inline]
pub fn accent_purple() -> Color32 { palette().accent_purple }
#[inline]
pub fn accent_red() -> Color32 { palette().accent_red }
#[inline]
pub fn accent_red_bg() -> Color32 { palette().accent_red_bg }
#[inline]
pub fn close_hover_bg() -> Color32 { palette().close_hover_bg }

fn build_visuals(mode: AppTheme) -> Visuals {
    let p = match mode {
        AppTheme::Dark => &DARK_PALETTE,
        AppTheme::Light => &LIGHT_PALETTE,
    };
    let mut visuals = match mode {
        AppTheme::Dark => Visuals::dark(),
        AppTheme::Light => Visuals::light(),
    };
    visuals.dark_mode = mode == AppTheme::Dark;
    visuals.panel_fill = p.bg_root;
    visuals.window_fill = p.bg_surface;
    visuals.extreme_bg_color = p.bg_input;
    visuals.faint_bg_color = p.bg_surface_alt;
    visuals.override_text_color = Some(p.text_primary);
    visuals.window_stroke = Stroke::new(1.0, p.border_strong);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);

    visuals.widgets.noninteractive.bg_fill = p.bg_surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.bg_surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = p.bg_surface_alt;
    visuals.widgets.inactive.weak_bg_fill = p.bg_surface_alt;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border_subtle);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);

    visuals.widgets.hovered.bg_fill = p.bg_surface_hover;
    visuals.widgets.hovered.weak_bg_fill = p.bg_surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent_blue_hover);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text_strong);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);

    visuals.widgets.active.bg_fill = p.accent_blue;
    visuals.widgets.active.weak_bg_fill = p.accent_blue;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent_blue_hover);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.text_on_accent);
    visuals.widgets.active.corner_radius = CornerRadius::same(7);

    visuals.widgets.open.bg_fill = p.bg_surface_alt;
    visuals.widgets.open.weak_bg_fill = p.bg_surface_alt;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.accent_blue_hover);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.text_strong);
    visuals.widgets.open.corner_radius = CornerRadius::same(7);

    let sel_alpha = if mode == AppTheme::Dark { 115 } else { 70 };
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(37, 99, 235, sel_alpha);
    visuals.selection.stroke = Stroke::new(1.0, p.accent_blue_hover);
    visuals.hyperlink_color = p.accent_blue_hover;
    visuals
}

fn apply_style(style: &mut egui::Style, mode: AppTheme) {
    style.visuals = build_visuals(mode);
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.window_margin = egui::Margin::same(16);
    style.spacing.text_edit_width = 240.0;
}

pub fn apply_theme(ctx: &egui::Context, mode: AppTheme) {
    let raw = match mode {
        AppTheme::Dark => 0u8,
        AppTheme::Light => 1u8,
    };
    ACTIVE_THEME.store(raw, Ordering::Relaxed);
    let egui_theme = match mode {
        AppTheme::Dark => egui::Theme::Dark,
        AppTheme::Light => egui::Theme::Light,
    };
    // Mirror the chosen palette into BOTH theme slots so OS Light/Dark switches
    // never alter font or widget colors away from the user's explicit selection.
    ctx.set_theme(egui_theme);
    ctx.style_mut_of(egui::Theme::Dark, |s| apply_style(s, mode));
    ctx.style_mut_of(egui::Theme::Light, |s| apply_style(s, mode));
}

pub fn install_theme(ctx: &egui::Context, mode: AppTheme) {
    install_windows_fonts(ctx);
    apply_theme(ctx, mode);
}

pub fn enforce_theme(ctx: &egui::Context, mode: AppTheme) {
    let target = match mode {
        AppTheme::Dark => egui::Theme::Dark,
        AppTheme::Light => egui::Theme::Light,
    };
    if current() != mode || ctx.theme() != target {
        apply_theme(ctx, mode);
    }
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
    let p = palette();
    egui::Frame::new()
        .fill(p.bg_surface)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(16, 14))
}

pub fn primary_button(text: &str) -> egui::Button<'_> {
    primary_button_sized(text, Vec2::new(0.0, 28.0))
}

pub fn primary_button_sized(text: &str, min_size: Vec2) -> egui::Button<'_> {
    let p = palette();
    egui::Button::new(
        egui::RichText::new(text)
            .color(p.text_on_accent)
            .strong()
            .size(12.5),
    )
    .fill(p.accent_blue)
    .stroke(Stroke::new(1.0, Color32::from_rgb(59, 130, 246)))
    .corner_radius(CornerRadius::same(7))
    .min_size(min_size)
}

pub fn regular_button(text: &str) -> egui::Button<'_> {
    regular_button_sized(text, Vec2::new(0.0, 28.0))
}

pub fn regular_button_sized(text: &str, min_size: Vec2) -> egui::Button<'_> {
    let p = palette();
    egui::Button::new(egui::RichText::new(text).color(p.text_primary).size(12.0))
        .fill(p.bg_surface_alt)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(7))
        .min_size(min_size)
}

pub fn danger_button(text: &str) -> egui::Button<'_> {
    danger_button_sized(text, Vec2::new(0.0, 28.0))
}

pub fn danger_button_sized(text: &str, min_size: Vec2) -> egui::Button<'_> {
    let p = palette();
    egui::Button::new(
        egui::RichText::new(text)
            .color(p.text_danger)
            .strong()
            .size(12.0),
    )
    .fill(p.accent_red_bg)
    .stroke(Stroke::new(1.0, p.accent_red_border))
    .corner_radius(CornerRadius::same(7))
    .min_size(min_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_and_light_themes_lock_text_color_across_both_slots() {
        let ctx = egui::Context::default();

        install_theme(&ctx, AppTheme::Dark);
        assert_eq!(current(), AppTheme::Dark);
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert!(ctx.style_of(egui::Theme::Dark).visuals.dark_mode);
        assert!(ctx.style_of(egui::Theme::Light).visuals.dark_mode);
        assert_eq!(
            ctx.style_of(egui::Theme::Light).visuals.override_text_color,
            Some(DARK_PALETTE.text_primary)
        );

        apply_theme(&ctx, AppTheme::Light);
        assert_eq!(current(), AppTheme::Light);
        assert!(is_light());
        assert_eq!(ctx.theme(), egui::Theme::Light);
        assert!(!ctx.style_of(egui::Theme::Dark).visuals.dark_mode);
        assert!(!ctx.style_of(egui::Theme::Light).visuals.dark_mode);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.override_text_color,
            Some(LIGHT_PALETTE.text_primary)
        );
        assert_eq!(
            ctx.style_of(egui::Theme::Light).visuals.override_text_color,
            Some(LIGHT_PALETTE.text_primary)
        );

        // If OS flips theme slot, enforce_theme restores user choice
        ctx.set_theme(egui::Theme::Dark);
        enforce_theme(&ctx, AppTheme::Light);
        assert_eq!(ctx.theme(), egui::Theme::Light);

        // Restore default Dark for any parallel tests
        apply_theme(&ctx, AppTheme::Dark);
    }
}
