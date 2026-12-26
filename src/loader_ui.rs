use crate::theme;
use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, FontId, Pos2, Rect, Sense, Stroke,
    TextureHandle, TextureOptions, Vec2,
};
use std::f32::consts::TAU;

fn frosted_noise_texture(ctx: &egui::Context) -> TextureHandle {
    let key = egui::Id::unique("rct_frosted_noise_tex");
    if let Some(tex) = ctx.data(|d| d.get_temp::<TextureHandle>(key)) {
        return tex;
    }
    let size = 64usize;
    let mut pixels = Vec::with_capacity(size * size);
    let mut state = 0x9E37_79B9u32;
    for y in 0..size {
        for x in 0..size {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let n = (state & 0xFF) as u8;
            // Soft cool blue-white frost micro-grain with diagonal subtle sheen
            let sheen = (((x + y) % 16) as u8).saturating_mul(2);
            let lum = 180u8.saturating_add(n / 4).saturating_add(sheen / 2);
            let a = 18u8.saturating_add(n / 10);
            pixels.push(Color32::from_rgba_unmultiplied(
                lum.saturating_sub(14),
                lum.saturating_sub(6),
                lum,
                a,
            ));
        }
    }
    let img = ColorImage::new([size, size], pixels);
    let tex = ctx.load_texture("rct_frosted_noise", img, TextureOptions::LINEAR_REPEAT);
    ctx.data_mut(|d| d.insert_temp(key, tex.clone()));
    tex
}

/// Paint a frosted/blurred loading overlay over `rect` with the circular spinner animation.
#[allow(clippy::too_many_arguments)]
pub fn paint_blurred_loader(
    ui: &mut egui::Ui,
    rect: Rect,
    alpha: f32,
    blur_backdrop: bool,
    title: &str,
    subtitle: Option<&str>,
    progress: Option<f32>,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.01 || rect.width() < 40.0 || rect.height() < 40.0 {
        return;
    }

    ui.ctx().request_repaint();
    let painter = ui.painter_at(rect);

    let is_light = theme::is_light();
    let p = theme::palette();

    if blur_backdrop {
        // Multi-layer frosted glass scrim simulating blurred backdrop depth
        let scrim_a = (if is_light { 195.0 } else { 178.0 } * alpha) as u8;
        let scrim_rgb = if is_light {
            Color32::from_rgba_unmultiplied(241, 245, 249, scrim_a)
        } else {
            Color32::from_rgba_unmultiplied(8, 12, 19, scrim_a)
        };
        painter.rect_filled(rect, 0.0, scrim_rgb);

        // Soft diffused horizontal frost bands to scatter underlying high-contrast lines
        let band_a = (if is_light { 42.0 } else { 36.0 } * alpha) as u8;
        let band_color = if is_light {
            Color32::from_rgba_unmultiplied(226, 232, 240, band_a)
        } else {
            Color32::from_rgba_unmultiplied(20, 28, 42, band_a)
        };
        let step = 12.0;
        let mut y = rect.min.y;
        while y < rect.max.y {
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(rect.min.x, y), Vec2::new(rect.width(), 6.0)),
                0.0,
                band_color,
            );
            y += step;
        }

        // Procedural frosted-glass micro-grain texture tiled seamlessly
        let tex = frosted_noise_texture(ui.ctx());
        let uv = Rect::from_min_max(
            Pos2::ZERO,
            Pos2::new(rect.width() / 64.0, rect.height() / 64.0),
        );
        let tint = if is_light {
            Color32::from_rgba_unmultiplied(148, 163, 184, (90.0 * alpha) as u8)
        } else {
            Color32::from_rgba_unmultiplied(220, 232, 255, (140.0 * alpha) as u8)
        };
        painter.image(tex.id(), rect, uv, tint);

        // Soft blue radial glow around the center card
        for (r, ga) in [(135.0, 14.0), (92.0, 22.0), (54.0, 26.0)] {
            painter.circle_filled(
                rect.center(),
                r,
                Color32::from_rgba_unmultiplied(37, 99, 235, (ga * alpha) as u8),
            );
        }
    } else {
        let scrim = if is_light {
            Color32::from_rgba_unmultiplied(241, 245, 249, (150.0 * alpha) as u8)
        } else {
            Color32::from_rgba_unmultiplied(8, 12, 19, (125.0 * alpha) as u8)
        };
        painter.rect_filled(rect, 0.0, scrim);
    }

    // Floating elevated glass card
    let card_w = (rect.width() - 32.0).clamp(210.0, 290.0);
    let card_h = if subtitle.is_some() { 114.0 } else { 96.0 };
    let card_rect = Rect::from_center_size(rect.center(), Vec2::new(card_w, card_h));

    // Soft outer shadow
    painter.rect_filled(
        card_rect.expand(4.0),
        CornerRadius::same(14),
        Color32::from_rgba_unmultiplied(0, 0, 0, (if is_light { 26.0 } else { 70.0 } * alpha) as u8),
    );
    let card_fill = if is_light {
        Color32::from_rgba_unmultiplied(255, 255, 255, (244.0 * alpha) as u8)
    } else {
        Color32::from_rgba_unmultiplied(18, 24, 36, (238.0 * alpha) as u8)
    };
    painter.rect_filled(card_rect, CornerRadius::same(12), card_fill);
    painter.rect_stroke(
        card_rect,
        CornerRadius::same(12),
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(59, 130, 246, (120.0 * alpha) as u8),
        ),
        egui::StrokeKind::Inside,
    );

    let t = ui.input(|i| i.time) as f32;
    let anim_center = Pos2::new(card_rect.center().x, card_rect.min.y + 36.0);
    paint_circle_spinner(&painter, anim_center, 18.0, t, alpha, progress);

    let text_y = card_rect.min.y + 72.0;
    painter.text(
        Pos2::new(card_rect.center().x, text_y),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(13.0),
        Color32::from_rgba_unmultiplied(
            p.text_primary.r(),
            p.text_primary.g(),
            p.text_primary.b(),
            (255.0 * alpha) as u8,
        ),
    );
    if let Some(sub) = subtitle {
        painter.text(
            Pos2::new(card_rect.center().x, text_y + 20.0),
            Align2::CENTER_CENTER,
            sub,
            FontId::monospace(11.0),
            Color32::from_rgba_unmultiplied(
                p.text_muted.r(),
                p.text_muted.g(),
                p.text_muted.b(),
                (235.0 * alpha) as u8,
            ),
        );
    }
}

fn paint_circle_spinner(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    time: f32,
    alpha: f32,
    progress: Option<f32>,
) {
    let p = theme::palette();
    let track = Color32::from_rgba_unmultiplied(
        p.border_subtle.r(),
        p.border_subtle.g(),
        p.border_subtle.b(),
        (210.0 * alpha) as u8,
    );
    // Background track ring
    painter.circle_stroke(center, radius, Stroke::new(3.0, track));

    let segments = 28usize;
    if let Some(frac) = progress {
        let frac = frac.clamp(0.0, 1.0);
        let start_angle = -TAU * 0.25;
        let sweep = TAU * frac.max(0.04);
        let active_segs = ((segments as f32 * frac).ceil() as usize).max(2);
        for s in 0..active_segs {
            let t0 = s as f32 / active_segs as f32;
            let t1 = (s + 1) as f32 / active_segs as f32;
            let a0 = start_angle + sweep * t0;
            let a1 = start_angle + sweep * t1;
            let p0 = Pos2::new(center.x + radius * a0.cos(), center.y + radius * a0.sin());
            let p1 = Pos2::new(center.x + radius * a1.cos(), center.y + radius * a1.sin());
            let col = Color32::from_rgba_unmultiplied(
                (59.0 + 88.0 * t1) as u8,
                (130.0 + 67.0 * t1) as u8,
                250,
                (255.0 * alpha) as u8,
            );
            painter.line_segment([p0, p1], Stroke::new(3.2, col));
        }
        painter.text(
            center,
            Align2::CENTER_CENTER,
            format!("{}%", (frac * 100.0).round() as u32),
            FontId::monospace(10.0),
            Color32::from_rgba_unmultiplied(
                p.text_primary.r(),
                p.text_primary.g(),
                p.text_primary.b(),
                (255.0 * alpha) as u8,
            ),
        );
    } else {
        let head = time * 4.2;
        let arc_len = TAU * 0.68;
        for s in 0..segments {
            let frac = s as f32 / segments as f32;
            let frac_next = (s + 1) as f32 / segments as f32;
            let a0 = head - arc_len * (1.0 - frac);
            let a1 = head - arc_len * (1.0 - frac_next);
            let p0 = Pos2::new(center.x + radius * a0.cos(), center.y + radius * a0.sin());
            let p1 = Pos2::new(center.x + radius * a1.cos(), center.y + radius * a1.sin());
            let col = Color32::from_rgba_unmultiplied(
                (37.0 + 110.0 * frac_next) as u8,
                (99.0 + 100.0 * frac_next) as u8,
                253,
                (255.0 * frac_next * alpha) as u8,
            );
            painter.line_segment([p0, p1], Stroke::new(3.2, col));
        }
    }
}

// ─── Crisp Vector Icon Helpers Matching the Mockup ────────────────────────────

#[derive(Clone, Copy)]
pub enum IconKind {
    Grid,
    Terminal,
    Paste,
    Copy,
    Clear,
    Settings,
    Up,
    Home,
    Refresh,
    Upload,
    Download,
    Edit,
    NewFile,
    NewFolder,
    Archive,
    Rename,
    Trash,
    Search,
    Play,
    Pause,
    Volume,
    Info,
    Tag,
    Plug,
    Back,
    Close,
    Update,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnStyle {
    Default,
    Primary,
    Danger,
}

pub fn icon_button(
    ui: &mut egui::Ui,
    icon: IconKind,
    label: &str,
    height: f32,
    enabled: bool,
    style: BtnStyle,
) -> egui::Response {
    let font = FontId::proportional(12.0);
    let text_w = if label.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE).size().x)
    };
    let icon_space = 13.0;
    let gap = if label.is_empty() { 0.0 } else { 4.0 };
    let pad_x = 7.5;
    let total_w = (pad_x * 2.0 + icon_space + gap + text_w).ceil();

    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(total_w, height), sense);
    let painter = ui.painter_at(rect);

    let p = theme::palette();
    let (fill, stroke_col, fg) = match style {
        BtnStyle::Primary => {
            if !enabled {
                (p.bg_surface_alt, p.border_subtle, p.text_muted)
            } else if resp.is_pointer_button_down_on() {
                (Color32::from_rgb(29, 78, 216), Color32::from_rgb(96, 165, 250), Color32::WHITE)
            } else if resp.hovered() {
                (Color32::from_rgb(59, 130, 246), Color32::from_rgb(147, 197, 253), Color32::WHITE)
            } else {
                (p.accent_blue, Color32::from_rgb(70, 138, 248), Color32::WHITE)
            }
        }
        BtnStyle::Danger => {
            if !enabled {
                (p.bg_surface, p.border_subtle, p.text_muted)
            } else if resp.hovered() {
                (p.accent_red_bg, p.accent_red, p.text_danger)
            } else {
                (p.bg_surface_alt, p.border_subtle, p.text_primary)
            }
        }
        BtnStyle::Default => {
            if !enabled {
                (p.bg_surface, p.border_subtle, p.text_muted)
            } else if resp.is_pointer_button_down_on() {
                (p.bg_surface_hover, p.accent_blue_hover, p.text_strong)
            } else if resp.hovered() {
                (p.bg_surface_hover, p.border_strong, p.text_strong)
            } else {
                (p.bg_surface_alt, p.border_subtle, p.text_primary)
            }
        }
    };

    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(7), fill);
    }
    if stroke_col != Color32::TRANSPARENT {
        painter.rect_stroke(
            rect,
            CornerRadius::same(7),
            Stroke::new(1.0, stroke_col),
            egui::StrokeKind::Inside,
        );
    }

    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + pad_x + icon_space * 0.5, rect.center().y),
        Vec2::splat(13.0),
    );
    let icon_col = if style == BtnStyle::Default && enabled && !resp.hovered() {
        p.text_muted
    } else {
        fg
    };
    paint_icon(&painter, icon_rect, icon, icon_col);

    if !label.is_empty() {
        painter.text(
            Pos2::new(icon_rect.max.x + gap, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            fg,
        );
    }
    resp
}

pub fn paint_icon(painter: &egui::Painter, rect: Rect, kind: IconKind, color: Color32) {
    let c = rect.center();
    let s = Stroke::new(1.25, color);
    match kind {
        IconKind::Grid => {
            for (dx, dy) in [(-3.0, -3.0), (3.0, -3.0), (-3.0, 3.0), (3.0, 3.0)] {
                painter.rect_stroke(
                    Rect::from_center_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(4.0)),
                    1.0,
                    s,
                    egui::StrokeKind::Inside,
                );
            }
        }
        IconKind::Terminal => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(12.0, 10.0)),
                2.0,
                s,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([Pos2::new(c.x - 3.5, c.y - 2.0), Pos2::new(c.x - 1.2, c.y)], s);
            painter.line_segment([Pos2::new(c.x - 1.2, c.y), Pos2::new(c.x - 3.5, c.y + 2.0)], s);
            painter.line_segment([Pos2::new(c.x + 0.5, c.y + 2.0), Pos2::new(c.x + 3.5, c.y + 2.0)], s);
        }
        IconKind::Paste => {
            painter.rect_stroke(
                Rect::from_center_size(Pos2::new(c.x, c.y + 1.0), Vec2::new(9.0, 10.0)),
                1.5,
                s,
                egui::StrokeKind::Inside,
            );
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(c.x, c.y - 4.0), Vec2::new(4.5, 2.2)),
                1.0,
                color,
            );
        }
        IconKind::Copy => {
            painter.rect_stroke(
                Rect::from_center_size(Pos2::new(c.x + 1.5, c.y - 1.5), Vec2::new(7.5, 8.5)),
                1.5,
                s,
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                Rect::from_center_size(Pos2::new(c.x - 1.5, c.y + 1.5), Vec2::new(7.5, 8.5)),
                1.5,
                s,
                egui::StrokeKind::Inside,
            );
        }
        IconKind::Clear => {
            // Sparkle / sweep diamond
            painter.line_segment([Pos2::new(c.x, c.y - 5.0), Pos2::new(c.x, c.y + 5.0)], s);
            painter.line_segment([Pos2::new(c.x - 5.0, c.y), Pos2::new(c.x + 5.0, c.y)], s);
            painter.line_segment([Pos2::new(c.x - 3.0, c.y - 3.0), Pos2::new(c.x + 3.0, c.y + 3.0)], Stroke::new(1.0, color));
            painter.line_segment([Pos2::new(c.x + 3.0, c.y - 3.0), Pos2::new(c.x - 3.0, c.y + 3.0)], Stroke::new(1.0, color));
        }
        IconKind::Settings => {
            painter.circle_stroke(c, 3.0, s);
            for k in 0..6 {
                let a = k as f32 * TAU / 6.0;
                painter.line_segment(
                    [
                        Pos2::new(c.x + 3.6 * a.cos(), c.y + 3.6 * a.sin()),
                        Pos2::new(c.x + 5.4 * a.cos(), c.y + 5.4 * a.sin()),
                    ],
                    s,
                );
            }
        }
        IconKind::Up => {
            painter.line_segment([Pos2::new(c.x, c.y + 4.5), Pos2::new(c.x, c.y - 4.0)], s);
            painter.line_segment([Pos2::new(c.x - 3.5, c.y - 0.8), Pos2::new(c.x, c.y - 4.3)], s);
            painter.line_segment([Pos2::new(c.x + 3.5, c.y - 0.8), Pos2::new(c.x, c.y - 4.3)], s);
        }
        IconKind::Home => {
            painter.line_segment([Pos2::new(c.x - 5.0, c.y - 0.5), Pos2::new(c.x, c.y - 5.0)], s);
            painter.line_segment([Pos2::new(c.x, c.y - 5.0), Pos2::new(c.x + 5.0, c.y - 0.5)], s);
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(c.x - 3.5, c.y - 0.5), Pos2::new(c.x + 3.5, c.y + 4.8)),
                1.0,
                s,
                egui::StrokeKind::Inside,
            );
        }
        IconKind::Refresh => {
            let r = 4.2;
            for k in 0..8 {
                let a0 = -0.5 + (k as f32) * (TAU * 0.72 / 8.0);
                let a1 = -0.5 + ((k + 1) as f32) * (TAU * 0.72 / 8.0);
                painter.line_segment(
                    [
                        Pos2::new(c.x + r * a0.cos(), c.y + r * a0.sin()),
                        Pos2::new(c.x + r * a1.cos(), c.y + r * a1.sin()),
                    ],
                    s,
                );
            }
            painter.line_segment([Pos2::new(c.x + 3.8, c.y - 4.0), Pos2::new(c.x + 4.2, c.y - 1.2)], s);
            painter.line_segment([Pos2::new(c.x + 1.4, c.y - 1.8), Pos2::new(c.x + 4.2, c.y - 1.2)], s);
        }
        IconKind::Upload => {
            painter.line_segment([Pos2::new(c.x, c.y + 2.5), Pos2::new(c.x, c.y - 4.2)], s);
            painter.line_segment([Pos2::new(c.x - 3.0, c.y - 1.4), Pos2::new(c.x, c.y - 4.4)], s);
            painter.line_segment([Pos2::new(c.x + 3.0, c.y - 1.4), Pos2::new(c.x, c.y - 4.4)], s);
            painter.line_segment([Pos2::new(c.x - 4.5, c.y + 4.5), Pos2::new(c.x + 4.5, c.y + 4.5)], s);
        }
        IconKind::Download => {
            painter.line_segment([Pos2::new(c.x, c.y - 4.5), Pos2::new(c.x, c.y + 2.2)], s);
            painter.line_segment([Pos2::new(c.x - 3.0, c.y - 0.6), Pos2::new(c.x, c.y + 2.4)], s);
            painter.line_segment([Pos2::new(c.x + 3.0, c.y - 0.6), Pos2::new(c.x, c.y + 2.4)], s);
            painter.line_segment([Pos2::new(c.x - 4.5, c.y + 4.5), Pos2::new(c.x + 4.5, c.y + 4.5)], s);
        }
        IconKind::Edit | IconKind::Rename => {
            painter.line_segment([Pos2::new(c.x - 4.2, c.y + 4.2), Pos2::new(c.x + 3.8, c.y - 3.8)], s);
            painter.line_segment([Pos2::new(c.x + 1.5, c.y - 4.2), Pos2::new(c.x + 4.4, c.y - 1.4)], s);
            painter.line_segment([Pos2::new(c.x - 4.5, c.y + 4.5), Pos2::new(c.x - 1.8, c.y + 4.5)], s);
        }
        IconKind::NewFile | IconKind::NewFolder => {
            painter.line_segment([Pos2::new(c.x - 4.2, c.y), Pos2::new(c.x + 4.2, c.y)], s);
            painter.line_segment([Pos2::new(c.x, c.y - 4.2), Pos2::new(c.x, c.y + 4.2)], s);
        }
        IconKind::Archive => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(10.0, 10.0)),
                1.5,
                s,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([Pos2::new(c.x - 4.5, c.y - 1.8), Pos2::new(c.x + 4.5, c.y - 1.8)], s);
            painter.line_segment([Pos2::new(c.x - 1.5, c.y + 1.5), Pos2::new(c.x + 1.5, c.y + 1.5)], s);
        }
        IconKind::Trash => {
            painter.line_segment([Pos2::new(c.x - 4.5, c.y - 3.0), Pos2::new(c.x + 4.5, c.y - 3.0)], s);
            painter.line_segment([Pos2::new(c.x - 2.0, c.y - 4.8), Pos2::new(c.x + 2.0, c.y - 4.8)], s);
            painter.rect_stroke(
                Rect::from_min_max(Pos2::new(c.x - 3.4, c.y - 3.0), Pos2::new(c.x + 3.4, c.y + 4.8)),
                1.0,
                s,
                egui::StrokeKind::Inside,
            );
        }
        IconKind::Search => {
            let sc = Pos2::new(c.x - 1.2, c.y - 1.2);
            painter.circle_stroke(sc, 3.6, s);
            painter.line_segment([Pos2::new(sc.x + 2.6, sc.y + 2.6), Pos2::new(c.x + 5.0, c.y + 5.0)], s);
        }
        IconKind::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(c.x - 3.2, c.y - 4.5),
                    Pos2::new(c.x + 4.5, c.y),
                    Pos2::new(c.x - 3.2, c.y + 4.5),
                ],
                color,
                Stroke::NONE,
            ));
        }
        IconKind::Pause => {
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(c.x - 2.4, c.y), Vec2::new(2.4, 8.6)),
                CornerRadius::same(1),
                color,
            );
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(c.x + 2.4, c.y), Vec2::new(2.4, 8.6)),
                CornerRadius::same(1),
                color,
            );
        }
        IconKind::Volume => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(c.x - 4.5, c.y - 1.8),
                    Pos2::new(c.x - 2.0, c.y - 1.8),
                    Pos2::new(c.x + 0.8, c.y - 4.2),
                    Pos2::new(c.x + 0.8, c.y + 4.2),
                    Pos2::new(c.x - 2.0, c.y + 1.8),
                    Pos2::new(c.x - 4.5, c.y + 1.8),
                ],
                color,
                Stroke::NONE,
            ));
            painter.line_segment([Pos2::new(c.x + 3.0, c.y - 2.2), Pos2::new(c.x + 3.0, c.y + 2.2)], s);
            painter.line_segment([Pos2::new(c.x + 5.0, c.y - 3.8), Pos2::new(c.x + 5.0, c.y + 3.8)], Stroke::new(1.0, color));
        }
        IconKind::Info => {
            painter.circle_stroke(c, 5.0, s);
            painter.circle_filled(Pos2::new(c.x, c.y - 2.4), 0.9, color);
            painter.line_segment([Pos2::new(c.x, c.y - 0.5), Pos2::new(c.x, c.y + 3.2)], s);
        }
        IconKind::Tag => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(c.x - 4.5, c.y - 1.0),
                    Pos2::new(c.x - 1.0, c.y - 4.5),
                    Pos2::new(c.x + 4.2, c.y - 4.2),
                    Pos2::new(c.x + 4.5, c.y + 1.0),
                    Pos2::new(c.x + 1.0, c.y + 4.5),
                ],
                Color32::TRANSPARENT,
                s,
            ));
            painter.circle_filled(Pos2::new(c.x + 1.8, c.y - 1.8), 1.0, color);
        }
        IconKind::Plug => {
            // Clean electric plug / connector node glyph
            painter.line_segment([Pos2::new(c.x - 2.0, c.y - 4.8), Pos2::new(c.x - 2.0, c.y - 1.6)], s);
            painter.line_segment([Pos2::new(c.x + 2.0, c.y - 4.8), Pos2::new(c.x + 2.0, c.y - 1.6)], s);
            let body = Rect::from_min_max(Pos2::new(c.x - 4.0, c.y - 1.6), Pos2::new(c.x + 4.0, c.y + 1.8));
            painter.rect_stroke(body, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            painter.line_segment([Pos2::new(c.x, c.y + 1.8), Pos2::new(c.x, c.y + 4.8)], s);
        }
        IconKind::Back => {
            painter.line_segment([Pos2::new(c.x + 4.0, c.y), Pos2::new(c.x - 3.6, c.y)], s);
            painter.line_segment([Pos2::new(c.x - 0.4, c.y - 3.5), Pos2::new(c.x - 3.9, c.y)], s);
            painter.line_segment([Pos2::new(c.x - 0.4, c.y + 3.5), Pos2::new(c.x - 3.9, c.y)], s);
        }
        IconKind::Close => {
            let d = 3.5;
            painter.line_segment([Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)], s);
            painter.line_segment([Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)], s);
        }
        IconKind::Update => {
            painter.line_segment([Pos2::new(c.x, c.y - 4.5), Pos2::new(c.x, c.y + 2.0)], s);
            painter.line_segment([Pos2::new(c.x - 3.2, c.y - 0.8), Pos2::new(c.x, c.y + 2.4)], s);
            painter.line_segment([Pos2::new(c.x + 3.2, c.y - 0.8), Pos2::new(c.x, c.y + 2.4)], s);
            painter.line_segment([Pos2::new(c.x - 4.5, c.y + 4.5), Pos2::new(c.x + 4.5, c.y + 4.5)], s);
        }
    }
}
