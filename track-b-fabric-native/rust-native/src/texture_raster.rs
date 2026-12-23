//! Native Route-Map / Sign / PIDS 2D Texture Rasterizer using `tiny-skia` + `png`.
//!
//! Offloads Java AWT / `BufferedImage` / pixel-loop dynamic texture generation to pure Rust:
//! 1. `rasterize_color_strip_abgr`: exact pixel-for-pixel match to MTR `RouteMapGenerator.generateColorStrip`
//!    (little-endian ABGR `0xFF_BB_GG_RR` ready for Minecraft `NativeImage`!).
//! 2. `rasterize_route_map_rgba`: anti-aliased vector route-diagram / sign / PIDS renderer via `tiny-skia`
//!    (trunk & branch lines, station interchange pills, current-station ring, direction chevrons, PIDS bars).
//! 3. `encode_rgba_to_png`: fast pure-Rust PNG encoding for MTR server route-texture HTTP/CDN offload.
//! 4. `rasterize_route_maps_batch`: Rayon-parallel batch rasterization across all CPU cores!

use rayon::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform,
};

pub static STAT_TEXTURES_RASTERIZED: AtomicU64 = AtomicU64::new(0);
pub static STAT_COLOR_STRIPS_RASTERIZED: AtomicU64 = AtomicU64::new(0);
pub static STAT_PNG_ENCODED: AtomicU64 = AtomicU64::new(0);

/// Converts MTR 24-bit RGB (`0x00RRGGBB`) to Minecraft `NativeImage` little-endian ABGR (`0xFFBBGGRR`).
#[inline(always)]
pub fn rgb_to_abgr_opaque(rgb: i32) -> i32 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    (0xFF_u32 << 24) as i32 | (b << 16) | (g << 8) | r
}

#[inline(always)]
fn color_from_rgb(rgb: u32, alpha: u8) -> Color {
    let r = ((rgb >> 16) & 0xFF) as u8;
    let g = ((rgb >> 8) & 0xFF) as u8;
    let b = (rgb & 0xFF) as u8;
    Color::from_rgba8(r, g, b, alpha)
}

/// Exact match to `RouteMapGenerator.generateColorStrip`:
/// Given route RGB colors, writes 1 x N ABGR pixels (`i32` per row) into `out_abgr`.
/// If `route_colors_rgb` is empty, writes 1 transparent pixel (`0`) and returns 1.
pub fn rasterize_color_strip_abgr(route_colors_rgb: &[i32], out_abgr: &mut [i32]) -> usize {
    STAT_COLOR_STRIPS_RASTERIZED.fetch_add(1, Ordering::Relaxed);
    if route_colors_rgb.is_empty() {
        if !out_abgr.is_empty() {
            out_abgr[0] = 0;
            return 1;
        }
        return 0;
    }
    let n = route_colors_rgb.len().min(out_abgr.len());
    for i in 0..n {
        out_abgr[i] = rgb_to_abgr_opaque(route_colors_rgb[i]);
    }
    n
}

/// Descriptor for one route map / sign / PIDS diagram to rasterize via `tiny-skia`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RouteMapSpec {
    pub width: u32,
    pub height: u32,
    pub route_color_rgb: u32,
    pub bg_color_rgba: u32, // 0xRRGGBBAA
    pub station_count: u32,
    pub current_station_idx: u32,
    pub interchange_mask: u64, // bit i set if station i is an interchange
    pub flags: u32,            // bit 0: vertical, bit 1: flip/reverse, bit 2: draw_arrow, bit 3: pids_mode
    pub secondary_color_rgb: u32,
}

/// Rasterizes a vector MTR route diagram / direction sign / PIDS card into `Pixmap` (RGBA8 premul).
pub fn rasterize_route_map_pixmap(spec: &RouteMapSpec) -> Option<Pixmap> {
    let w = spec.width.clamp(16, 4096);
    let h = spec.height.clamp(16, 4096);
    let mut pixmap = Pixmap::new(w, h)?;

    // Background fill
    let bg_r = ((spec.bg_color_rgba >> 24) & 0xFF) as u8;
    let bg_g = ((spec.bg_color_rgba >> 16) & 0xFF) as u8;
    let bg_b = ((spec.bg_color_rgba >> 8) & 0xFF) as u8;
    let bg_a = (spec.bg_color_rgba & 0xFF) as u8;
    pixmap.fill(Color::from_rgba8(bg_r, bg_g, bg_b, bg_a));

    let wf = w as f32;
    let hf = h as f32;
    let vertical = (spec.flags & 1) != 0;
    let flip = (spec.flags & 2) != 0;
    let draw_arrow = (spec.flags & 4) != 0;
    let pids_mode = (spec.flags & 8) != 0;
    let n_stations = spec.station_count.clamp(2, 64) as usize;
    let cur_idx = (spec.current_station_idx as usize).min(n_stations - 1);

    let mut line_paint = Paint::default();
    line_paint.set_color(color_from_rgb(spec.route_color_rgb, 255));
    line_paint.anti_alias = true;

    let mut past_paint = Paint::default();
    past_paint.set_color(Color::from_rgba8(156, 163, 175, 255));
    past_paint.anti_alias = true;

    let mut white_paint = Paint::default();
    white_paint.set_color(Color::WHITE);
    white_paint.anti_alias = true;

    let mut dark_paint = Paint::default();
    dark_paint.set_color(Color::from_rgba8(30, 41, 59, 255));
    dark_paint.anti_alias = true;

    let mut accent_paint = Paint::default();
    let sec_rgb = if spec.secondary_color_rgb != 0 {
        spec.secondary_color_rgb
    } else {
        0xF59E0B
    };
    accent_paint.set_color(color_from_rgb(sec_rgb, 255));
    accent_paint.anti_alias = true;

    if pids_mode {
        // PIDS header bar + 4 arrival progress rows
        let header_h = (hf * 0.22).max(12.0);
        if let Some(rect) = Rect::from_xywh(0.0, 0.0, wf, header_h) {
            pixmap.fill_rect(rect, &line_paint, Transform::identity(), None);
        }
        let row_area = hf - header_h;
        let row_h = row_area / 4.0;
        for row in 0..4 {
            let y = header_h + (row as f32) * row_h;
            let bar_w = wf * (0.28 + 0.14 * ((row + cur_idx) % 4) as f32);
            let pad = row_h * 0.22;
            if let Some(badge) = Rect::from_xywh(wf * 0.04, y + pad, wf * 0.08, row_h - 2.0 * pad) {
                pixmap.fill_rect(
                    badge,
                    if row == 0 { &accent_paint } else { &line_paint },
                    Transform::identity(),
                    None,
                );
            }
            if let Some(bar) = Rect::from_xywh(wf * 0.16, y + pad * 1.15, bar_w, row_h - 2.3 * pad) {
                pixmap.fill_rect(bar, &dark_paint, Transform::identity(), None);
            }
            // Divider line
            if row > 0 {
                if let Some(div) = Rect::from_xywh(wf * 0.03, y, wf * 0.94, 1.5) {
                    pixmap.fill_rect(div, &past_paint, Transform::identity(), None);
                }
            }
        }
    } else {
        // Route map trunk line + stations + interchange pills + optional direction chevron
        let margin = if vertical { hf * 0.10 } else { wf * 0.08 };
        let axis_x = wf * 0.35;
        let axis_y = hf * 0.52;
        let span = if vertical {
            (hf - 2.0 * margin).max(4.0)
        } else {
            (wf - 2.0 * margin).max(4.0)
        };
        let step = span / ((n_stations - 1) as f32);
        let stroke_w = (wf.min(hf) * 0.065).clamp(2.5, 18.0);
        let radius = stroke_w * 0.85;

        let pos_of = |i: usize| -> (f32, f32) {
            let idx = if flip { n_stations - 1 - i } else { i };
            let d = margin + (idx as f32) * step;
            if vertical { (axis_x, d) } else { (d, axis_y) }
        };

        let mut stroke = Stroke::default();
        stroke.width = stroke_w;
        stroke.line_cap = LineCap::Round;
        stroke.line_join = LineJoin::Round;

        // Past portion (grey) + active remaining portion (route color)
        let (sx, sy) = pos_of(0);
        let (cx, cy) = pos_of(cur_idx);
        let (ex, ey) = pos_of(n_stations - 1);

        if cur_idx > 0 {
            let mut pb = PathBuilder::new();
            pb.move_to(sx, sy);
            pb.line_to(cx, cy);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &past_paint, &stroke, Transform::identity(), None);
            }
        }
        {
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy);
            pb.line_to(ex, ey);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &line_paint, &stroke, Transform::identity(), None);
            }
        }

        // Station dots & interchange badges
        for i in 0..n_stations {
            let (px, py) = pos_of(i);
            let is_interchange = ((spec.interchange_mask >> (i as u32)) & 1) != 0;
            let is_current = i == cur_idx;

            if is_interchange {
                // Secondary interchange stub + pill
                let stub = radius * 2.1;
                let mut pb = PathBuilder::new();
                if vertical {
                    pb.move_to(px, py);
                    pb.line_to(px + stub, py);
                } else {
                    pb.move_to(px, py);
                    pb.line_to(px, py + stub);
                }
                if let Some(path) = pb.finish() {
                    let mut stub_stroke = stroke.clone();
                    stub_stroke.width = stroke_w * 0.7;
                    pixmap.stroke_path(&path, &accent_paint, &stub_stroke, Transform::identity(), None);
                }
            }

            let outer_r = if is_current { radius * 1.45 } else { radius };
            if let Some(outer) = PathBuilder::from_circle(px, py, outer_r) {
                pixmap.fill_path(
                    &outer,
                    if is_current {
                        &accent_paint
                    } else if i < cur_idx {
                        &past_paint
                    } else {
                        &dark_paint
                    },
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
            if let Some(inner) = PathBuilder::from_circle(px, py, outer_r * 0.58) {
                pixmap.fill_path(&inner, &white_paint, FillRule::Winding, Transform::identity(), None);
            }
        }

        if draw_arrow {
            // Direction chevron at top-right / top-left
            let aw = wf.min(hf) * 0.16;
            let ax = if flip { wf * 0.10 } else { wf * 0.88 };
            let ay = hf * 0.22;
            let dir = if flip { -1.0_f32 } else { 1.0_f32 };
            let mut pb = PathBuilder::new();
            pb.move_to(ax - dir * aw * 0.6, ay - aw * 0.45);
            pb.line_to(ax + dir * aw * 0.4, ay);
            pb.line_to(ax - dir * aw * 0.6, ay + aw * 0.45);
            if let Some(path) = pb.finish() {
                let mut ast = Stroke::default();
                ast.width = (aw * 0.22).max(2.0);
                ast.line_cap = LineCap::Round;
                ast.line_join = LineJoin::Round;
                pixmap.stroke_path(&path, &line_paint, &ast, Transform::identity(), None);
            }
        }
    }

    STAT_TEXTURES_RASTERIZED.fetch_add(1, Ordering::Relaxed);
    Some(pixmap)
}

/// Encodes RGBA8 pixel buffer into standard PNG bytes (fast compression level).
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((width * height / 4) as usize + 1024);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    STAT_PNG_ENCODED.fetch_add(1, Ordering::Relaxed);
    Some(out)
}

/// Rayon-parallel batch rasterizer (+ optional PNG encoding).
/// Returns `(rasterized_count, total_bytes, checksum_xor)`.
pub fn rasterize_route_maps_batch(specs: &[RouteMapSpec], encode_png: bool) -> (usize, usize, u64) {
    let results: Vec<(usize, u64)> = specs
        .par_iter()
        .filter_map(|spec| {
            let pm = rasterize_route_map_pixmap(spec)?;
            if encode_png {
                let bytes = encode_rgba_to_png(pm.width(), pm.height(), pm.data())?;
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for &b in bytes.iter().step_by(7) {
                    h ^= b as u64;
                    h = h.wrapping_mul(0x100_0000_01b3);
                }
                Some((bytes.len(), h))
            } else {
                let data = pm.data();
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for &b in data.iter().step_by(16) {
                    h ^= b as u64;
                    h = h.wrapping_mul(0x100_0000_01b3);
                }
                Some((data.len(), h))
            }
        })
        .collect();

    let count = results.len();
    let total_bytes: usize = results.iter().map(|r| r.0).sum();
    let checksum: u64 = results.iter().fold(0u64, |acc, r| acc ^ r.1);
    (count, total_bytes, checksum)
}
