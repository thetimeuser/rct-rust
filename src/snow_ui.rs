use eframe::egui::{
    self, Color32, ColorImage, Mesh, Pos2, Rect, TextureHandle, TextureOptions, Vec2,
};
use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

const FLAKE_TILE: usize = 40;
const FLAKE_SSAA: usize = 4;
const FLAKE_HI: usize = FLAKE_TILE * FLAKE_SSAA; // 160x160 supersampled per crystal
const FLAKE_VARIANTS: usize = 4; // 0 = star, 1 = dendrite, 2 = ornate dendrite, 3 = soft bokeh
const ATLAS_W: usize = FLAKE_TILE * FLAKE_VARIANTS; // 160
const ATLAS_H: usize = FLAKE_TILE; // 40

const GARLAND_H: usize = 54;
const GARLAND_SSAA: usize = 2;

struct SnowFlake {
    nx: f32,    // normalized x [0.0..1.0]
    ny: f32,    // normalized y [0.0..1.0]
    depth: f32, // 0.35 (far) .. 1.0 (near)
    phase: f32, // sine sway phase
    freq: f32,  // sine sway frequency
    angle: f32, // current rotation angle (rad)
    spin: f32,  // rotation speed (rad/s)
    kind: u8,   // 0..=3 matching atlas tile
}

pub struct SnowOverlay {
    flakes: Vec<SnowFlake>,
    atlas_tex: Option<TextureHandle>,
    garland_key: Option<(usize, bool)>,
    garland_tex: Option<TextureHandle>,
    elapsed: f32,
    last_frame: Option<Instant>,
    reveal_opacity: f32,
    settle_frames: u8,
    last_viewport_size: Option<(u32, u32)>,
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

fn hash2d(x: i32, y: i32) -> f32 {
    let mut n = (x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263)) as u32;
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    n ^= n >> 16;
    (n as f32) / (u32::MAX as f32)
}

fn value_noise_2d(x: f32, y: f32) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let xf = x - xi as f32;
    let yf = y - yi as f32;
    let u = xf * xf * (3.0 - 2.0 * xf);
    let v = yf * yf * (3.0 - 2.0 * yf);
    let n00 = hash2d(xi, yi);
    let n10 = hash2d(xi + 1, yi);
    let n01 = hash2d(xi, yi + 1);
    let n11 = hash2d(xi + 1, yi + 1);
    let nx0 = n00 + (n10 - n00) * u;
    let nx1 = n01 + (n11 - n01) * u;
    nx0 + (nx1 - nx0) * v
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn dist_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq <= 1e-6 {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

fn gaussian_kernel(sigma: f32, radius: usize) -> Vec<f32> {
    let mut k = Vec::with_capacity(radius * 2 + 1);
    let denom = 2.0 * sigma * sigma;
    let mut sum = 0.0_f32;
    for i in -(radius as isize)..=(radius as isize) {
        let v = (-((i * i) as f32) / denom).exp();
        k.push(v);
        sum += v;
    }
    for v in &mut k {
        *v /= sum;
    }
    k
}

fn blur_separable(src: &[f32], w: usize, h: usize, sigma: f32, radius: usize) -> Vec<f32> {
    let kernel = gaussian_kernel(sigma, radius);
    let mut tmp = vec![0.0_f32; w * h];
    let mut dst = vec![0.0_f32; w * h];
    let r = radius as isize;

    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let mut acc = 0.0_f32;
            for (ki, &kw) in kernel.iter().enumerate() {
                let sx = (x as isize + ki as isize - r).clamp(0, w as isize - 1) as usize;
                acc += src[row + sx] * kw;
            }
            tmp[row + x] = acc;
        }
    }

    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let mut acc = 0.0_f32;
            for (ki, &kw) in kernel.iter().enumerate() {
                let sy = (y as isize + ki as isize - r).clamp(0, h as isize - 1) as usize;
                acc += tmp[sy * w + x] * kw;
            }
            dst[row + x] = acc;
        }
    }
    dst
}

fn hi_seg_mask(mask: &mut [f32], a: Vec2, b: Vec2, half_w: f32, feather: f32) {
    let min_x = ((a.x.min(b.x) - half_w - feather - 1.0).floor() as isize).max(0) as usize;
    let max_x = ((a.x.max(b.x) + half_w + feather + 1.0).ceil() as isize)
        .min(FLAKE_HI as isize - 1) as usize;
    let min_y = ((a.y.min(b.y) - half_w - feather - 1.0).floor() as isize).max(0) as usize;
    let max_y = ((a.y.max(b.y) + half_w + feather + 1.0).ceil() as isize)
        .min(FLAKE_HI as isize - 1) as usize;

    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let d = dist_to_segment(Vec2::new(px, py), a, b);
            let cov = 1.0 - smoothstep((half_w - feather).max(0.0), half_w + feather, d);
            let idx = y * FLAKE_HI + x;
            if cov > mask[idx] {
                mask[idx] = cov;
            }
        }
    }
}

fn hi_hex_ring(mask: &mut [f32], center: Vec2, radius: f32, half_w: f32, feather: f32) {
    let verts: [Vec2; 6] = std::array::from_fn(|i| {
        let a = (i as f32) * (PI / 3.0);
        center + Vec2::new(a.cos(), a.sin()) * radius
    });
    for i in 0..6 {
        hi_seg_mask(mask, verts[i], verts[(i + 1) % 6], half_w, feather);
    }
}

fn hi_disc_mask(mask: &mut [f32], center: Vec2, radius: f32, feather: f32) {
    let min_x = ((center.x - radius - feather - 1.0).floor() as isize).max(0) as usize;
    let max_x = ((center.x + radius + feather + 1.0).ceil() as isize)
        .min(FLAKE_HI as isize - 1) as usize;
    let min_y = ((center.y - radius - feather - 1.0).floor() as isize).max(0) as usize;
    let max_y = ((center.y + radius + feather + 1.0).ceil() as isize)
        .min(FLAKE_HI as isize - 1) as usize;

    for y in min_y..=max_y {
        let py = y as f32 + 0.5;
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let d = (Vec2::new(px, py) - center).length();
            let cov = 1.0 - smoothstep((radius - feather).max(0.0), radius + feather, d);
            let idx = y * FLAKE_HI + x;
            if cov > mask[idx] {
                mask[idx] = cov;
            }
        }
    }
}

/// Builds a 160×40 HD sprite atlas (4 tiles × 40×40), each rendered at 160×160 and 4×4 box-downsampled.
pub(crate) fn build_snowflake_atlas_image() -> ColorImage {
    let mut pixels = vec![Color32::TRANSPARENT; ATLAS_W * ATLAS_H];
    let center = Vec2::new(FLAKE_HI as f32 * 0.5, FLAKE_HI as f32 * 0.5);

    for kind in 0..FLAKE_VARIANTS {
        let mut hi = vec![0.0_f32; FLAKE_HI * FLAKE_HI];

        match kind {
            0 => {
                // Crisp 6-arm star crystal with hexagonal core plate and one tier of barbs
                let radius = 58.0;
                for i in 0..6 {
                    let a = (i as f32) * (PI / 3.0);
                    let dir = Vec2::new(a.cos(), a.sin());
                    hi_seg_mask(&mut hi, center, center + dir * radius, 3.6, 2.2);
                    let o = center + dir * (radius * 0.56);
                    let l = radius * 0.32;
                    for sign in [-1.0_f32, 1.0_f32] {
                        let ba = a + sign * 48.0_f32.to_radians();
                        hi_seg_mask(&mut hi, o, o + Vec2::new(ba.cos(), ba.sin()) * l, 2.8, 2.0);
                    }
                }
                hi_disc_mask(&mut hi, center, 9.5, 2.4);
            }
            1 => {
                // Classic 6-branch dendrite with hexagonal inner ring and 2 branch tiers
                let radius = 64.0;
                hi_hex_ring(&mut hi, center, 17.5, 2.6, 1.8);
                for i in 0..6 {
                    let a = (i as f32) * (PI / 3.0);
                    let dir = Vec2::new(a.cos(), a.sin());
                    hi_seg_mask(&mut hi, center, center + dir * radius, 3.4, 2.0);

                    let o1 = center + dir * (radius * 0.64);
                    let l1 = radius * 0.30;
                    let o2 = center + dir * (radius * 0.38);
                    let l2 = radius * 0.28;
                    for sign in [-1.0_f32, 1.0_f32] {
                        let ba = a + sign * 50.0_f32.to_radians();
                        let bdir = Vec2::new(ba.cos(), ba.sin());
                        hi_seg_mask(&mut hi, o1, o1 + bdir * l1, 2.5, 1.9);
                        hi_seg_mask(&mut hi, o2, o2 + bdir * l2, 2.7, 1.9);
                    }
                    // Tiny diamond tip cap
                    hi_disc_mask(&mut hi, center + dir * (radius - 2.0), 4.0, 1.8);
                }
                hi_disc_mask(&mut hi, center, 7.5, 2.2);
            }
            2 => {
                // Ornate dendrite with forked tips, 2 feathery tiers, and delicate diamond facets
                let radius = 66.0;
                hi_hex_ring(&mut hi, center, 14.0, 2.6, 1.8);
                hi_hex_ring(&mut hi, center, 28.0, 2.2, 1.8);
                for i in 0..6 {
                    let a = (i as f32) * (PI / 3.0);
                    let dir = Vec2::new(a.cos(), a.sin());
                    hi_seg_mask(&mut hi, center, center + dir * (radius - 5.0), 3.3, 2.0);

                    // Forked tip
                    let fork_o = center + dir * (radius - 13.0);
                    for sign in [-1.0_f32, 1.0_f32] {
                        let fa = a + sign * 38.0_f32.to_radians();
                        hi_seg_mask(&mut hi, fork_o, fork_o + Vec2::new(fa.cos(), fa.sin()) * 14.0, 2.3, 1.8);
                    }

                    // Two feathery tiers along each arm
                    let o1 = center + dir * (radius * 0.56);
                    let o2 = center + dir * (radius * 0.34);
                    for sign in [-1.0_f32, 1.0_f32] {
                        let ba = a + sign * 52.0_f32.to_radians();
                        let bdir = Vec2::new(ba.cos(), ba.sin());
                        hi_seg_mask(&mut hi, o1, o1 + bdir * 20.5, 2.5, 1.8);
                        hi_seg_mask(&mut hi, o2, o2 + bdir * 16.5, 2.4, 1.8);
                    }
                    // Diamond facet near mid-arm
                    hi_disc_mask(&mut hi, center + dir * (radius * 0.72), 4.6, 1.8);
                }
                hi_disc_mask(&mut hi, center, 6.8, 2.0);
            }
            _ => {
                // Soft distant out-of-focus snow particle (natural depth bokeh)
                for y in 0..FLAKE_HI {
                    let py = y as f32 + 0.5;
                    for x in 0..FLAKE_HI {
                        let px = x as f32 + 0.5;
                        let d = (Vec2::new(px, py) - center).length();
                        let disc = 1.0 - smoothstep(14.0, 52.0, d);
                        hi[y * FLAKE_HI + x] = disc * disc;
                    }
                }
            }
        }

        // 4×4 box downsample (true 4× SSAA) into 40×40 tile
        let mut core = vec![0.0_f32; FLAKE_TILE * FLAKE_TILE];
        for ty in 0..FLAKE_TILE {
            for tx in 0..FLAKE_TILE {
                let mut sum = 0.0_f32;
                for sy in 0..FLAKE_SSAA {
                    let row = (ty * FLAKE_SSAA + sy) * FLAKE_HI;
                    for sx in 0..FLAKE_SSAA {
                        sum += hi[row + tx * FLAKE_SSAA + sx];
                    }
                }
                core[ty * FLAKE_TILE + tx] = sum / (FLAKE_SSAA * FLAKE_SSAA) as f32;
            }
        }

        // Keep crystals crisp with a subtle frosty halo so edges never look harsh or muddy.
        let aura = blur_separable(&core, FLAKE_TILE, FLAKE_TILE, 1.2, 3);
        let x_off = kind * FLAKE_TILE;
        for y in 0..FLAKE_TILE {
            for x in 0..FLAKE_TILE {
                let idx = y * FLAKE_TILE + x;
                let a = if kind == 3 {
                    core[idx] * 0.85
                } else {
                    (core[idx] * 0.95 + aura[idx] * 0.26).clamp(0.0, 1.0)
                };
                let edge_guard =
                    if x == 0 || y == 0 || x + 1 == FLAKE_TILE || y + 1 == FLAKE_TILE {
                        0.0
                    } else {
                        a
                    };
                let a_u8 = (edge_guard * 255.0).round() as u8;
                pixels[y * ATLAS_W + x_off + x] =
                    Color32::from_rgba_unmultiplied(255, 255, 255, a_u8);
            }
        }
    }

    ColorImage::new([ATLAS_W, ATLAS_H], pixels)
}

/// Builds a native-resolution 2×-supersampled top snowbank with glossy hanging icicles and subtle drop shadow.
pub(crate) fn build_snow_garland_image(width_px: usize, is_light: bool) -> ColorImage {
    let w_out = width_px.clamp(320, 2560);
    let h_out = GARLAND_H;
    let w = w_out * GARLAND_SSAA;
    let h = h_out * GARLAND_SSAA;
    let ss = GARLAND_SSAA as f32;

    // Snowbank profile computed once per supersampled X column.
    let mut bank_bottom = vec![0.0_f32; w];
    for (x, slot) in bank_bottom.iter_mut().enumerate() {
        let u = x as f32 / (w - 1) as f32;
        let corner_l = (1.0 - smoothstep(0.0, 0.085, u)) * 5.6;
        let corner_r = smoothstep(0.905, 1.0, u) * 7.2;
        let wave = 1.65 * (u * TAU * 4.5 + 0.4).sin()
            + 0.95 * (u * TAU * 10.5 + 1.8).sin()
            + 0.55 * (u * TAU * 21.0 + 0.7).cos()
            + 0.40 * (value_noise_2d(u * 38.0, 1.3) - 0.5);
        *slot = (4.8 + corner_l + corner_r + wave).clamp(2.4, 14.5) * ss;
    }

    // Crisp glossy hanging icicles placed organically (prominent at left/right corners matching reference).
    // (u_pos, base_half_width_px, length_px)
    let icicle_specs: &[(f32, f32, f32)] = &[
        (0.008, 3.6, 22.0),
        (0.019, 2.4, 13.5),
        (0.032, 3.2, 24.5),
        (0.044, 2.2, 11.0),
        (0.118, 2.3, 8.5),
        (0.245, 2.1, 7.5),
        (0.392, 2.4, 9.0),
        (0.548, 2.2, 8.0),
        (0.712, 2.5, 9.5),
        (0.842, 2.2, 8.5),
        (0.946, 2.8, 17.0),
        (0.958, 3.6, 26.0),
        (0.969, 4.4, 38.5),
        (0.980, 3.0, 20.5),
        (0.990, 4.0, 34.0),
        (0.997, 2.4, 14.5),
    ];

    struct IciclePx {
        x0: f32,
        x_min: usize,
        x_max: usize,
        hw: f32,
        y_start: f32,
        y_end: f32,
    }
    let icicles: Vec<IciclePx> = icicle_specs
        .iter()
        .map(|&(u, hw_px, len_px)| {
            let x0 = u * (w as f32 - 1.0);
            let hw = hw_px * ss;
            let xi = (x0.round() as usize).min(w - 1);
            let y_start = (bank_bottom[xi] - 3.6 * ss).max(1.0);
            let y_end = (y_start + len_px * ss).min(h as f32 - 2.5 * ss);
            let pad = (hw + 3.0 * ss).ceil() as isize;
            let x_min = (x0 as isize - pad).max(0) as usize;
            let x_max = (x0 as isize + pad).min(w as isize - 1) as usize;
            IciclePx {
                x0,
                x_min,
                x_max,
                hw,
                y_start,
                y_end,
            }
        })
        .collect();

    let mut hi_r = vec![0.0_f32; w * h];
    let mut hi_g = vec![0.0_f32; w * h];
    let mut hi_b = vec![0.0_f32; w * h];
    let mut hi_a = vec![0.0_f32; w * h];

    // 1) Render soft drop shadow directly beneath snowbank contour
    let shadow_col = if is_light {
        (0.28_f32, 0.42_f32, 0.62_f32, 0.22_f32)
    } else {
        (0.02_f32, 0.04_f32, 0.09_f32, 0.48_f32)
    };
    for y in 0..h {
        let fy = y as f32 + 0.5;
        let row = y * w;
        for (x, &bh) in bank_bottom.iter().enumerate() {
            if fy > bh - 0.5 * ss && fy < bh + 4.8 * ss {
                let st = ((fy - (bh - 0.5 * ss)) / (5.3 * ss)).clamp(0.0, 1.0);
                let sa = (1.0 - st) * (1.0 - st) * shadow_col.3;
                hi_r[row + x] = shadow_col.0 * sa;
                hi_g[row + x] = shadow_col.1 * sa;
                hi_b[row + x] = shadow_col.2 * sa;
                hi_a[row + x] = sa;
            }
        }
    }

    // 2) Composite crisp glossy hanging icicles (behind the snow lip)
    for ic in &icicles {
        let span_y = (ic.y_end - ic.y_start).max(1.0);
        let y_min = (ic.y_start.floor() as usize).min(h - 1);
        let y_max = (ic.y_end.ceil() as usize).min(h - 1);
        for y in y_min..=y_max {
            let fy = y as f32 + 0.5;
            let t = ((fy - ic.y_start) / span_y).clamp(0.0, 1.0);
            // Smooth tapered frozen-drop silhouette with subtle organic bulge near top
            let cur_hw = ic.hw * (1.0 - t).powf(1.22) * (1.0 + 0.14 * (t * PI).sin());
            let tip_fade = 1.0 - smoothstep(ic.y_end - 2.6 * ss, ic.y_end + 0.4 * ss, fy);
            let row = y * w;

            for x in ic.x_min..=ic.x_max {
                let fx = x as f32 + 0.5;
                let dx = fx - ic.x0;
                let adx = dx.abs();
                if adx > cur_hw + 1.4 * ss {
                    continue;
                }
                let cov =
                    (1.0 - smoothstep((cur_hw - 0.65 * ss).max(0.0), cur_hw + 0.9 * ss, adx))
                        * tip_fade;
                if cov <= 0.002 {
                    continue;
                }

                // Glossy vertical specular highlight slightly left of center
                let rel_x = dx / cur_hw.max(0.5);
                let spec = (-((rel_x + 0.30) * (rel_x + 0.30)) / 0.095).exp()
                    * (1.0 - t * 0.45);
                let rim = smoothstep(0.60, 0.98, rel_x.abs()) * 0.35;
                let (cr, cg, cb, base_a) = if is_light {
                    (
                        (0.66 + 0.32 * spec + 0.16 * rim).min(1.0),
                        (0.80 + 0.19 * spec + 0.12 * rim).min(1.0),
                        (0.96 + 0.04 * spec).min(1.0),
                        0.76 - 0.18 * t,
                    )
                } else {
                    (
                        (0.64 + 0.35 * spec + 0.16 * rim).min(1.0),
                        (0.80 + 0.20 * spec + 0.12 * rim).min(1.0),
                        (0.98 + 0.02 * spec).min(1.0),
                        0.84 - 0.20 * t,
                    )
                };

                let src_a = (cov * base_a).clamp(0.0, 1.0);
                let idx = row + x;
                let inv = 1.0 - src_a;
                hi_r[idx] = cr * src_a + hi_r[idx] * inv;
                hi_g[idx] = cg * src_a + hi_g[idx] * inv;
                hi_b[idx] = cb * src_a + hi_b[idx] * inv;
                hi_a[idx] = src_a + hi_a[idx] * inv;
            }
        }
    }

    // 3) Composite sculpted powdery snowbank crest overlapping the top of the icicles
    for y in 0..h {
        let fy = y as f32 + 0.5;
        let top_fade = smoothstep(0.0, 1.2 * ss, fy);
        let row = y * w;
        for (x, &bh) in bank_bottom.iter().enumerate() {
            if fy > bh + 1.2 * ss {
                continue;
            }
            let cov = (1.0 - smoothstep(bh - 0.9 * ss, bh + 0.9 * ss, fy)) * top_fade;
            if cov <= 0.002 {
                continue;
            }
            let shade = (fy / bh.max(1.0)).clamp(0.0, 1.0);
            let grain = (value_noise_2d(x as f32 * 0.22, y as f32 * 0.22) - 0.5) * 0.06;
            let (cr, cg, cb) = if is_light {
                (
                    (0.96 - 0.14 * shade * shade + grain).clamp(0.0, 1.0),
                    (0.98 - 0.09 * shade * shade + grain).clamp(0.0, 1.0),
                    1.00,
                )
            } else {
                (
                    (0.98 - 0.24 * shade * shade + grain).clamp(0.0, 1.0),
                    (0.99 - 0.15 * shade * shade + grain).clamp(0.0, 1.0),
                    (1.00 - 0.04 * shade * shade).clamp(0.0, 1.0),
                )
            };
            let src_a = (cov * 0.97).clamp(0.0, 1.0);
            let idx = row + x;
            let inv = 1.0 - src_a;
            hi_r[idx] = cr * src_a + hi_r[idx] * inv;
            hi_g[idx] = cg * src_a + hi_g[idx] * inv;
            hi_b[idx] = cb * src_a + hi_b[idx] * inv;
            hi_a[idx] = src_a + hi_a[idx] * inv;
        }
    }

    // 2×2 box downsample (true 2× SSAA) to native screen width
    let mut pixels = vec![Color32::TRANSPARENT; w_out * h_out];
    for ty in 0..h_out {
        for tx in 0..w_out {
            let mut ar = 0.0_f32;
            let mut ag = 0.0_f32;
            let mut ab = 0.0_f32;
            let mut aa = 0.0_f32;
            for sy in 0..GARLAND_SSAA {
                let row = (ty * GARLAND_SSAA + sy) * w;
                for sx in 0..GARLAND_SSAA {
                    let i = row + tx * GARLAND_SSAA + sx;
                    ar += hi_r[i];
                    ag += hi_g[i];
                    ab += hi_b[i];
                    aa += hi_a[i];
                }
            }
            let a = (aa * 0.25).clamp(0.0, 1.0);
            if a > 0.002 {
                let inv = 0.25 / a;
                let rr = (ar * inv).clamp(0.0, 1.0);
                let gg = (ag * inv).clamp(0.0, 1.0);
                let bb = (ab * inv).clamp(0.0, 1.0);
                pixels[ty * w_out + tx] = Color32::from_rgba_unmultiplied(
                    (rr * 255.0).round() as u8,
                    (gg * 255.0).round() as u8,
                    (bb * 255.0).round() as u8,
                    (a * 255.0).round() as u8,
                );
            }
        }
    }

    ColorImage::new([w_out, h_out], pixels)
}

impl SnowOverlay {
    pub fn new() -> Self {
        let mut seed: u64 = 0x2026_1231_CAFE_BABE;
        let count = 46usize;
        let mut flakes = Vec::with_capacity(count);
        for _ in 0..count {
            let depth = 0.35 + xorshift64(&mut seed) * 0.65;
            let r = xorshift64(&mut seed);
            let kind = if depth < 0.50 && r < 0.36 {
                3 // soft distant bokeh depth flake
            } else if depth < 0.60 {
                0
            } else if depth < 0.84 {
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
                spin: (xorshift64(&mut seed) - 0.5) * 0.90,
                kind,
            });
        }
        Self {
            flakes,
            atlas_tex: None,
            garland_key: None,
            garland_tex: None,
            elapsed: 0.0,
            last_frame: None,
            reveal_opacity: 0.0,
            settle_frames: 3,
            last_viewport_size: None,
        }
    }

    /// Defers snow rendering for a few frames and fades it in smoothly after open/restore/resize.
    pub fn reset_reveal_delay(&mut self) {
        self.reveal_opacity = 0.0;
        self.settle_frames = 3;
        self.last_frame = None;
    }

    fn step_reveal(&mut self, dt: f32) -> f32 {
        if self.settle_frames > 0 {
            self.settle_frames -= 1;
            return 0.0;
        }
        self.reveal_opacity = (self.reveal_opacity + dt / 0.28).min(1.0);
        self.reveal_opacity
    }

    fn ensure_textures(
        &mut self,
        ctx: &egui::Context,
        width_px: usize,
        is_light: bool,
    ) -> (egui::TextureId, egui::TextureId) {
        let atlas = self.atlas_tex.get_or_insert_with(|| {
            ctx.load_texture(
                "rct_snow_atlas_hd",
                build_snowflake_atlas_image(),
                TextureOptions::LINEAR,
            )
        });

        let w_key = width_px.clamp(320, 2560);
        let key = (w_key, is_light);
        if self.garland_key != Some(key) || self.garland_tex.is_none() {
            self.garland_tex = Some(ctx.load_texture(
                "rct_snow_garland_hd",
                build_snow_garland_image(w_key, is_light),
                TextureOptions::LINEAR,
            ));
            self.garland_key = Some(key);
        }
        (atlas.id(), self.garland_tex.as_ref().unwrap().id())
    }

    pub fn paint(&mut self, ctx: &egui::Context, enabled: bool, paused: bool) {
        if !enabled || paused {
            self.reset_reveal_delay();
            return;
        }

        let rect = ctx.content_rect();
        let w = rect.width().max(100.0);
        let h = rect.height().max(100.0);
        let cur_size = (w.round() as u32, h.round() as u32);
        if let Some((pw, ph)) = self.last_viewport_size
            && (pw.abs_diff(cur_size.0) > 80 || ph.abs_diff(cur_size.1) > 80)
        {
            self.last_viewport_size = Some(cur_size);
            self.reset_reveal_delay();
            ctx.request_repaint_after(Duration::from_millis(16));
            return;
        }
        self.last_viewport_size = Some(cur_size);

        let now = Instant::now();
        let dt = self
            .last_frame
            .map(|prev| now.duration_since(prev).as_secs_f32().clamp(0.0, 0.05))
            .unwrap_or(1.0 / 60.0);
        self.last_frame = Some(now);
        self.elapsed += dt;

        let reveal = self.step_reveal(dt);
        if reveal <= 0.0 {
            ctx.request_repaint_after(Duration::from_millis(16));
            return;
        }

        let is_light = crate::theme::is_light();

        let (atlas_id, garland_id) = self.ensure_textures(ctx, w.round() as usize, is_light);

        // Render on Order::Middle so snow sits above panels yet automatically dims behind all Order::Foreground modals.
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::unique("rct_new_year_snow"),
        ));

        // 1) Native-resolution HD sculpted snowbank + glossy hanging icicles right along the 34px titlebar seam
        let garland_rect = Rect::from_min_max(
            Pos2::new(rect.min.x, rect.min.y + 32.0),
            Pos2::new(rect.max.x, rect.min.y + 32.0 + GARLAND_H as f32),
        );
        let mut g_mesh = Mesh::with_texture(garland_id);
        let garland_tint =
            Color32::from_rgba_unmultiplied(255, 255, 255, (reveal * 255.0).round() as u8);
        g_mesh.add_rect_with_uv(
            garland_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            garland_tint,
        );
        painter.add(egui::Shape::mesh(g_mesh));

        // 2) Single batched textured mesh for all 46 HD 4×-SSAA rotating snowflakes (1 draw call)
        let mut flake_mesh = Mesh::with_texture(atlas_id);
        flake_mesh.vertices.reserve(self.flakes.len() * 4);
        flake_mesh.indices.reserve(self.flakes.len() * 6);

        let uv_step = 1.0 / (FLAKE_VARIANTS as f32);
        for flake in &mut self.flakes {
            let speed_y = 14.0 + flake.depth * 32.0; // px/s
            let sway_x =
                (self.elapsed * flake.freq + flake.phase).sin() * (6.0 + flake.depth * 11.0);
            let wind_x = 3.2 * flake.depth;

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

            let center = Pos2::new(rect.min.x + flake.nx * w, rect.min.y + flake.ny * h);
            let half_size = 5.5 + flake.depth * 6.5;
            let tint = if is_light {
                let a = ((44.0 + flake.depth * 101.0) * reveal).round() as u8;
                Color32::from_rgba_unmultiplied(78, 140, 222, a)
            } else {
                let a = ((52.0 + flake.depth * 113.0) * reveal).round() as u8;
                Color32::from_rgba_unmultiplied(234, 245, 255, a)
            };

            let (sin_a, cos_a) = flake.angle.sin_cos();
            let rx = Vec2::new(cos_a * half_size, sin_a * half_size);
            let ry = Vec2::new(-sin_a * half_size, cos_a * half_size);

            let u0 = (flake.kind as f32) * uv_step;
            let u1 = u0 + uv_step;
            let base = flake_mesh.vertices.len() as u32;
            flake_mesh.vertices.push(egui::epaint::Vertex {
                pos: center - rx - ry,
                uv: Pos2::new(u0, 0.0),
                color: tint,
            });
            flake_mesh.vertices.push(egui::epaint::Vertex {
                pos: center + rx - ry,
                uv: Pos2::new(u1, 0.0),
                color: tint,
            });
            flake_mesh.vertices.push(egui::epaint::Vertex {
                pos: center + rx + ry,
                uv: Pos2::new(u1, 1.0),
                color: tint,
            });
            flake_mesh.vertices.push(egui::epaint::Vertex {
                pos: center - rx + ry,
                uv: Pos2::new(u0, 1.0),
                color: tint,
            });
            flake_mesh.add_triangle(base, base + 1, base + 2);
            flake_mesh.add_triangle(base, base + 2, base + 3);
        }

        if !flake_mesh.is_empty() {
            painter.add(egui::Shape::mesh(flake_mesh));
        }

        // Smooth 60 FPS pacing aligned with 60Hz VSync
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snowflake_atlas_is_crisp_ssaa_with_clear_tile_borders() {
        let img = build_snowflake_atlas_image();
        assert_eq!(img.resolution(), [ATLAS_W, ATLAS_H]);
        let pixels = img.pixels();

        let mut crisp_core = 0usize;
        let mut soft_edge = 0usize;
        for px in pixels {
            if px.a() >= 200 {
                crisp_core += 1;
            } else if px.a() > 0 {
                soft_edge += 1;
            }
        }
        assert!(crisp_core > 80, "expected crisp high-density crystal core pixels");
        assert!(soft_edge > 200, "expected smooth supersampled AA edges");

        for kind in 0..FLAKE_VARIANTS {
            let x0 = kind * FLAKE_TILE;
            for x in 0..FLAKE_TILE {
                assert_eq!(pixels[x0 + x].a(), 0);
                assert_eq!(pixels[(ATLAS_H - 1) * ATLAS_W + x0 + x].a(), 0);
            }
        }
    }

    #[test]
    fn snow_garland_image_is_native_hd_with_icicles() {
        let img = build_snow_garland_image(1280, false);
        assert_eq!(img.resolution(), [1280, GARLAND_H]);
        let pixels = img.pixels();

        let mut crest_white = 0usize;
        let mut icicle_pixels = 0usize;
        let mut aa_pixels = 0usize;
        for y in 0..GARLAND_H {
            for x in 0..1280 {
                let p = pixels[y * 1280 + x];
                if p.a() > 0 && p.a() < 220 {
                    aa_pixels += 1;
                }
                if y <= 6 && p.a() > 210 {
                    crest_white += 1;
                }
                if y >= 24 && p.a() > 40 {
                    icicle_pixels += 1;
                }
            }
        }
        assert!(crest_white > 400, "expected crisp bright powdery snowbank crest");
        assert!(icicle_pixels > 40, "expected glossy hanging icicles near edges");
        assert!(aa_pixels > 300, "expected smooth 2x SSAA edge pixels");
    }

    #[test]
    fn snow_overlay_defers_and_fades_in_after_reset() {
        let mut snow = SnowOverlay::new();
        assert_eq!(snow.reveal_opacity, 0.0);
        assert_eq!(snow.settle_frames, 3);

        // First 3 frames must stay completely hidden so the window settles first.
        assert_eq!(snow.step_reveal(0.016), 0.0);
        assert_eq!(snow.step_reveal(0.016), 0.0);
        assert_eq!(snow.step_reveal(0.016), 0.0);
        assert_eq!(snow.settle_frames, 0);

        // Fade ramps monotonically to 1.0 over ~0.28s.
        let mut prev = 0.0;
        for _ in 0..25 {
            let cur = snow.step_reveal(0.016);
            assert!(cur >= prev, "reveal opacity must increase monotonically");
            prev = cur;
        }
        assert_eq!(prev, 1.0);

        // Reset restores settle delay and zero opacity.
        snow.reset_reveal_delay();
        assert_eq!(snow.reveal_opacity, 0.0);
        assert_eq!(snow.settle_frames, 3);
        assert_eq!(snow.step_reveal(0.05), 0.0);
    }
}
