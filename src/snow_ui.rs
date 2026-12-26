use eframe::egui::{self, Color32, Mesh, Pos2, Rect, Stroke, Vec2};
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

struct SnowFlake {
    nx: f32,    // normalized x [0.0..1.0]
    ny: f32,    // normalized y [0.0..1.0]
    depth: f32, // 0.35 (far) .. 1.0 (near)
    phase: f32, // sine sway phase
    freq: f32,  // sine sway frequency
    angle: f32, // current rotation angle (rad)
    spin: f32,  // rotation speed (rad/s)
    kind: u8,   // 0 = tiny 6-point ice star, 1 = branched crystal, 2 = full dendrite
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CapCacheKey {
    seed: u64,
    x0: i32,
    y0: i32,
    w: i32,
    light: bool,
}

pub struct SnowOverlay {
    flakes: Vec<SnowFlake>,
    surfaces: Vec<(Rect, u64)>,
    cap_cache: HashMap<CapCacheKey, (Mesh, Vec<Vec<Pos2>>)>,
    elapsed: f32,
    last_frame: Option<Instant>,
}

impl Default for SnowOverlay {
    fn default() -> Self {
        Self::new()
    }
}

fn xorshift64(seed: &mut u64) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    ((*seed >> 40) as f32) / ((1u64 << 24) as f32)
}

impl SnowOverlay {
    pub fn new() -> Self {
        let mut seed: u64 = 0x2026_1231_CAFE_BABE;
        let count = 56usize;
        let mut flakes = Vec::with_capacity(count);
        for _ in 0..count {
            let depth = 0.35 + xorshift64(&mut seed) * 0.65;
            let kind = if depth < 0.56 {
                0
            } else if depth < 0.80 {
                1
            } else {
                2
            };
            flakes.push(SnowFlake {
                nx: xorshift64(&mut seed),
                ny: xorshift64(&mut seed),
                depth,
                phase: xorshift64(&mut seed) * TAU,
                freq: 0.42 + xorshift64(&mut seed) * 0.78,
                angle: xorshift64(&mut seed) * TAU,
                spin: (xorshift64(&mut seed) - 0.5) * 1.15,
                kind,
            });
        }
        Self {
            flakes,
            surfaces: Vec::with_capacity(8),
            cap_cache: HashMap::with_capacity(8),
            elapsed: 0.0,
            last_frame: None,
        }
    }

    pub fn begin_frame(&mut self) {
        self.surfaces.clear();
    }

    pub fn register_surface(&mut self, rect: Rect, seed: u64) {
        if rect.width() >= 120.0 && rect.height() >= 30.0 && rect.is_positive() {
            self.surfaces.push((rect, seed));
        }
    }

    pub fn paint(&mut self, ctx: &egui::Context, enabled: bool, paused: bool) {
        if !enabled || paused {
            self.last_frame = None;
            self.surfaces.clear();
            return;
        }

        let now = Instant::now();
        let dt = self
            .last_frame
            .map(|prev| now.duration_since(prev).as_secs_f32().clamp(0.0, 0.05))
            .unwrap_or(1.0 / 60.0);
        self.last_frame = Some(now);
        self.elapsed += dt;

        let rect = ctx.content_rect();
        let w = rect.width().max(100.0);
        let h = rect.height().max(100.0);

        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("rct_new_year_snow"),
        ));

        let is_light = crate::theme::is_light();

        // 1) Cached sculpted snow caps resting on top edges of main app panels
        if self.cap_cache.len() > 24 {
            self.cap_cache.clear();
        }
        let hi_color = if is_light {
            Color32::from_rgba_unmultiplied(96, 165, 250, 165)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 190)
        };
        let hi_stroke = Stroke::new(1.0, hi_color);
        for &(surface, seed) in &self.surfaces {
            let key = CapCacheKey {
                seed,
                x0: surface.min.x.round() as i32,
                y0: surface.min.y.round() as i32,
                w: surface.width().round() as i32,
                light: is_light,
            };
            let entry = self
                .cap_cache
                .entry(key)
                .or_insert_with(|| build_snow_cap_mesh(surface, seed));
            if !entry.0.is_empty() {
                painter.add(egui::Shape::mesh(entry.0.clone()));
            }
            for pts in &entry.1 {
                if pts.len() >= 2 {
                    painter.add(egui::Shape::line(pts.clone(), hi_stroke));
                }
            }
        }

        // 2) Single batched mesh for all 56 rotating crystalline 6-point snowflakes (1 GPU draw call!)
        let mut flake_mesh = Mesh::default();
        flake_mesh.vertices.reserve(2400);
        flake_mesh.indices.reserve(3600);

        for flake in &mut self.flakes {
            let speed_y = 16.0 + flake.depth * 36.0; // px/s
            let sway_x =
                (self.elapsed * flake.freq + flake.phase).sin() * (7.0 + flake.depth * 13.0);
            let wind_x = 3.5 * flake.depth;

            flake.ny += (speed_y * dt) / h;
            flake.nx += ((wind_x + sway_x) * dt) / w;
            flake.angle = (flake.angle + flake.spin * dt) % TAU;

            if flake.ny > 1.04 {
                flake.ny = -0.04;
            }
            if flake.nx > 1.03 {
                flake.nx -= 1.06;
            } else if flake.nx < -0.03 {
                flake.nx += 1.06;
            }

            let pos = Pos2::new(rect.min.x + flake.nx * w, rect.min.y + flake.ny * h);
            let radius = 2.6 + flake.depth * 4.4;
            let alpha = (46.0 + flake.depth * 105.0) as u8;
            let (core, halo) = if is_light {
                (
                    Color32::from_rgba_unmultiplied(72, 138, 224, (alpha as f32 * 0.92) as u8),
                    Color32::from_rgba_unmultiplied(147, 197, 253, (alpha / 4).max(8)),
                )
            } else {
                (
                    Color32::from_rgba_unmultiplied(236, 246, 255, alpha),
                    Color32::from_rgba_unmultiplied(195, 224, 255, (alpha / 6).max(4)),
                )
            };
            push_snowflake_mesh(&mut flake_mesh, pos, radius, flake.angle, flake.kind, core, halo);
        }

        if !flake_mesh.is_empty() {
            painter.add(egui::Shape::mesh(flake_mesh));
        }

        // Smooth 60 FPS pacing aligned with 60Hz VSync
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

pub(crate) fn push_segment_quad(
    mesh: &mut Mesh,
    a: Pos2,
    b: Pos2,
    half_w: f32,
    color: Color32,
) {
    let d = b - a;
    let len = d.length();
    if len <= 0.001 {
        return;
    }
    let n = Vec2::new(-d.y / len, d.x / len) * half_w;
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(a + n, color);
    mesh.colored_vertex(a - n, color);
    mesh.colored_vertex(b + n, color);
    mesh.colored_vertex(b - n, color);
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base + 1, base + 3, base + 2);
}

fn push_diamond_glow(mesh: &mut Mesh, center: Pos2, r: f32, color: Color32) {
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(Pos2::new(center.x, center.y - r), color);
    mesh.colored_vertex(Pos2::new(center.x + r, center.y), color);
    mesh.colored_vertex(Pos2::new(center.x, center.y + r), color);
    mesh.colored_vertex(Pos2::new(center.x - r, center.y), color);
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base, base + 2, base + 3);
}

fn push_snowflake_mesh(
    mesh: &mut Mesh,
    center: Pos2,
    radius: f32,
    angle: f32,
    kind: u8,
    color: Color32,
    halo: Color32,
) {
    if kind == 2 {
        push_diamond_glow(mesh, center, radius * 0.95, halo);
    }

    let half_w: f32 = if kind == 0 {
        0.42
    } else if kind == 1 {
        0.50
    } else {
        0.58
    };
    let barb_hw = (half_w * 0.80).max(0.36);

    for i in 0..3 {
        let a = angle + (i as f32) * (PI / 3.0);
        let dir = Vec2::new(a.cos(), a.sin());
        push_segment_quad(mesh, center - dir * radius, center + dir * radius, half_w, color);
    }

    if kind >= 1 {
        let barb_angle = 48.0_f32.to_radians();
        for i in 0..6 {
            let a = angle + (i as f32) * (PI / 3.0);
            let dir = Vec2::new(a.cos(), a.sin());

            let origin_outer = center + dir * (radius * 0.58);
            let len_outer = radius * 0.34;
            for sign in [-1.0_f32, 1.0_f32] {
                let ba = a + sign * barb_angle;
                let tip = origin_outer + Vec2::new(ba.cos(), ba.sin()) * len_outer;
                push_segment_quad(mesh, origin_outer, tip, barb_hw, color);
            }

            if kind == 2 {
                let origin_inner = center + dir * (radius * 0.34);
                let len_inner = radius * 0.24;
                for sign in [-1.0_f32, 1.0_f32] {
                    let ba = a + sign * barb_angle;
                    let tip = origin_inner + Vec2::new(ba.cos(), ba.sin()) * len_inner;
                    push_segment_quad(mesh, origin_inner, tip, barb_hw, color);
                }
            }
        }
        push_diamond_glow(mesh, center, if kind == 2 { 1.15 } else { 0.85 }, color);
    }
}

/// Builds a restrained, organic snow-drift mesh sitting along `rect`'s top edge.
/// Covers ~55-65% of the edge in 1-3 gentle mounds so panels look festive without clutter.
pub(crate) fn build_snow_cap_mesh(rect: Rect, seed: u64) -> (Mesh, Vec<Vec<Pos2>>) {
    let mut mesh = Mesh::default();
    let mut highlights = Vec::new();
    let usable_start = rect.min.x + 16.0;
    let usable_end = rect.max.x - 16.0;
    let usable_w = usable_end - usable_start;
    if usable_w < 80.0 {
        return (mesh, highlights);
    }

    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x517C_C1B7_2722_0A95;
    let drift_count: usize = if usable_w >= 500.0 {
        3
    } else if usable_w >= 260.0 {
        2
    } else {
        1
    };

    let slot_w = usable_w / (drift_count as f32);
    let (top_color, bottom_color, edge_color) = if crate::theme::is_light() {
        (
            Color32::from_rgba_unmultiplied(255, 255, 255, 215),
            Color32::from_rgba_unmultiplied(147, 197, 253, 125),
            Color32::from_rgba_unmultiplied(191, 219, 254, 0),
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(240, 247, 255, 165),
            Color32::from_rgba_unmultiplied(200, 222, 248, 88),
            Color32::from_rgba_unmultiplied(220, 236, 255, 0),
        )
    };

    for d in 0..drift_count {
        let coverage = 0.56 + xorshift64(&mut s) * 0.24;
        let seg_w = (slot_w * coverage).clamp(52.0, 220.0);
        let max_offset = (slot_w - seg_w).max(0.0);
        let x0 = usable_start + (d as f32) * slot_w + xorshift64(&mut s) * max_offset;
        let x1 = (x0 + seg_w).min(usable_end);
        let actual_w = x1 - x0;
        if actual_w < 40.0 {
            continue;
        }

        let peak_up = 2.6 + xorshift64(&mut s) * 2.2;
        let drape_down = 1.4 + xorshift64(&mut s) * 1.4;
        let wobble_phase = xorshift64(&mut s) * TAU;
        let wobble_freq = 2.0 + xorshift64(&mut s) * 1.5;

        let samples = 22usize;
        let base_idx = mesh.vertices.len() as u32;
        let mut hi_line = Vec::with_capacity(samples + 1);

        for i in 0..=samples {
            let t = (i as f32) / (samples as f32);
            let x = x0 + actual_w * t;
            let env = (t * PI).sin().max(0.0).powf(0.85);
            let ripple = 0.80 + 0.20 * (t * wobble_freq * PI + wobble_phase).sin();
            let h_up = peak_up * env * ripple;
            let h_down = drape_down * env * (0.85 + 0.15 * (t * 3.0 * PI + wobble_phase).cos());

            let y_top = rect.min.y - h_up;
            let y_bot = rect.min.y + h_down;

            let tc = if i == 0 || i == samples {
                edge_color
            } else {
                top_color
            };
            let bc = if i == 0 || i == samples {
                edge_color
            } else {
                bottom_color
            };

            mesh.colored_vertex(Pos2::new(x, y_top), tc);
            mesh.colored_vertex(Pos2::new(x, y_bot), bc);
            hi_line.push(Pos2::new(x, y_top + 0.4));
        }

        for i in 0..samples as u32 {
            let a = base_idx + i * 2;
            let b = a + 1;
            let c = a + 2;
            let d = a + 3;
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(b, d, c);
        }

        highlights.push(hi_line);
    }

    (mesh, highlights)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snow_cap_mesh_is_valid_and_low_profile() {
        let panel = Rect::from_min_max(Pos2::new(20.0, 100.0), Pos2::new(620.0, 500.0));
        let (mesh, hi) = build_snow_cap_mesh(panel, 101);

        assert!(!mesh.is_empty());
        assert_eq!(mesh.indices.len() % 3, 0);
        for &idx in &mesh.indices {
            assert!((idx as usize) < mesh.vertices.len());
        }
        assert!(!hi.is_empty());

        for v in &mesh.vertices {
            assert!(v.pos.x >= panel.min.x + 15.0 && v.pos.x <= panel.max.x - 15.0);
            assert!(
                v.pos.y >= panel.min.y - 6.0 && v.pos.y <= panel.min.y + 4.0,
                "snow vertex y={} outside subtle band around {}",
                v.pos.y,
                panel.min.y
            );
        }
    }

    #[test]
    fn tiny_panel_skips_snow_cap() {
        let tiny = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(80.0, 40.0));
        let (mesh, hi) = build_snow_cap_mesh(tiny, 7);
        assert!(mesh.is_empty());
        assert!(hi.is_empty());
    }

    #[test]
    fn segment_quad_builds_valid_triangles() {
        let mut mesh = Mesh::default();
        push_segment_quad(
            &mut mesh,
            Pos2::new(0.0, 0.0),
            Pos2::new(10.0, 0.0),
            0.5,
            Color32::WHITE,
        );
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.indices.len(), 6);
        for &idx in &mesh.indices {
            assert!((idx as usize) < mesh.vertices.len());
        }
    }
}
