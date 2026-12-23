//! Bleed-free RGBA8 texture downscaling & 2D shelf bin-packing for:
//! - Per-vehicle composite textures (packing hull + door overlays + bogies into 1 GPU texture),
//! - Global unified `PackedVehicleAtlas` (packing all active fleet liveries into 1 GPU texture
//!   so all trains render in minimal instanced draw calls!).

use crate::resources::RgbaImage;
use crate::types::AtlasUvRect;
use ahash::AHashMap;

/// Gutter padding in pixels extruded around every packed tile to prevent bilinear/mip bleeding.
pub const ATLAS_PADDING_PX: u32 = 2;

/// Downscales an `RgbaImage` smoothly with premultiplied-alpha box/bilinear filtering when either
/// dimension exceeds `max_dim` (if `max_dim == 0`, returns the image unchanged).
pub fn downscale_if_needed(img: &RgbaImage, max_dim: u32) -> RgbaImage {
    if max_dim == 0 || (img.width <= max_dim && img.height <= max_dim) {
        return img.clone();
    }
    let scale = (max_dim as f64) / (img.width.max(img.height) as f64);
    let new_w = ((img.width as f64 * scale).round() as u32).clamp(1, max_dim);
    let new_h = ((img.height as f64 * scale).round() as u32).clamp(1, max_dim);
    resize_rgba_box(img, new_w, new_h)
}

/// High-quality area/box downsampler preserving sharp cutout alpha edges without dark-fringe bleeding.
pub fn resize_rgba_box(src: &RgbaImage, dst_w: u32, dst_h: u32) -> RgbaImage {
    if src.width == dst_w && src.height == dst_h {
        return src.clone();
    }
    let sw = src.width as f32;
    let sh = src.height as f32;
    let sx_ratio = sw / (dst_w as f32);
    let sy_ratio = sh / (dst_h as f32);

    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    for dy in 0..dst_h {
        let y0 = ((dy as f32) * sy_ratio).floor() as u32;
        let y1 = (((dy + 1) as f32) * sy_ratio).ceil().min(sh) as u32;
        let y1 = y1.max(y0 + 1).min(src.height);

        for dx in 0..dst_w {
            let x0 = ((dx as f32) * sx_ratio).floor() as u32;
            let x1 = (((dx + 1) as f32) * sx_ratio).ceil().min(sw) as u32;
            let x1 = x1.max(x0 + 1).min(src.width);

            let mut sum_r = 0.0f32;
            let mut sum_g = 0.0f32;
            let mut sum_b = 0.0f32;
            let mut sum_a = 0.0f32;
            let mut weight_rgb = 0.0f32;
            let mut count = 0.0f32;

            for sy in y0..y1 {
                let row = (sy as usize) * (src.width as usize);
                for sx in x0..x1 {
                    let idx = (row + (sx as usize)) * 4;
                    let a = (src.data[idx + 3] as f32) / 255.0;
                    sum_a += a;
                    // Alpha-weighted RGB averaging avoids black halos around transparent window cutouts!
                    if a > 0.0 {
                        sum_r += (src.data[idx] as f32) * a;
                        sum_g += (src.data[idx + 1] as f32) * a;
                        sum_b += (src.data[idx + 2] as f32) * a;
                        weight_rgb += a;
                    }
                    count += 1.0;
                }
            }

            let dst_idx = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
            let avg_a = if count > 0.0 { sum_a / count } else { 0.0 };
            if weight_rgb > 1e-6 {
                out[dst_idx] = (sum_r / weight_rgb).round().clamp(0.0, 255.0) as u8;
                out[dst_idx + 1] = (sum_g / weight_rgb).round().clamp(0.0, 255.0) as u8;
                out[dst_idx + 2] = (sum_b / weight_rgb).round().clamp(0.0, 255.0) as u8;
            }
            out[dst_idx + 3] = (avg_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    RgbaImage {
        width: dst_w,
        height: dst_h,
        data: out,
    }
}

/// Unified GPU-ready packed RGBA8 vehicle texture atlas with per-resource UV remap table.
#[derive(Clone, Debug)]
pub struct PackedVehicleAtlas {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Map from normalized texture resource ID -> normalized UV sub-rect in this atlas.
    pub uv_rects: AHashMap<String, AtlasUvRect>,
}

/// Packs a set of `(key, RgbaImage)` tiles into a single tight power-of-two (or compact) RGBA8
/// texture atlas with `ATLAS_PADDING_PX` clamped edge extrusion around each tile.
///
/// If a single tile is passed, returns it directly with identity `[0..1, 0..1]` UV rect (zero copy overhead!).
pub fn pack_textures_into_atlas(
    tiles: &[(String, RgbaImage)],
    force_power_of_two: bool,
) -> PackedVehicleAtlas {
    if tiles.is_empty() {
        let img = RgbaImage::white_16x16();
        return PackedVehicleAtlas {
            rgba: img.data,
            width: img.width,
            height: img.height,
            uv_rects: AHashMap::new(),
        };
    }

    if tiles.len() == 1 && !force_power_of_two {
        let (key, img) = &tiles[0];
        let mut uv_rects = AHashMap::with_capacity(1);
        uv_rects.insert(
            key.clone(),
            AtlasUvRect {
                u_min: 0.0,
                v_min: 0.0,
                u_max: 1.0,
                v_max: 1.0,
                px_x: 0,
                px_y: 0,
                px_w: img.width,
                px_h: img.height,
            },
        );
        return PackedVehicleAtlas {
            rgba: img.data.clone(),
            width: img.width,
            height: img.height,
            uv_rects,
        };
    }

    let pad = ATLAS_PADDING_PX;

    // Sort tiles by height descending (then width descending) for optimal shelf packing density
    let mut order: Vec<usize> = (0..tiles.len()).collect();
    order.sort_by(|&a, &b| {
        tiles[b]
            .1
            .height
            .cmp(&tiles[a].1.height)
            .then_with(|| tiles[b].1.width.cmp(&tiles[a].1.width))
    });

    let total_area: u64 = tiles
        .iter()
        .map(|(_, img)| ((img.width + 2 * pad) as u64) * ((img.height + 2 * pad) as u64))
        .sum();
    let max_tile_w = tiles
        .iter()
        .map(|(_, img)| img.width + 2 * pad)
        .max()
        .unwrap_or(16);

    let target_w_raw = ((total_area as f64).sqrt() * 1.15).ceil() as u32;
    let atlas_w = target_w_raw
        .max(max_tile_w)
        .next_power_of_two()
        .clamp(64, 16384);

    // Shelf packing placement
    struct Placement {
        tile_idx: usize,
        x: u32,
        y: u32,
    }
    let mut placements = Vec::with_capacity(tiles.len());
    let mut cursor_x = 0u32;
    let mut cursor_y = 0u32;
    let mut shelf_h = 0u32;
    let mut max_used_w = 0u32;

    for idx in order {
        let img = &tiles[idx].1;
        let pw = img.width + 2 * pad;
        let ph = img.height + 2 * pad;
        if cursor_x > 0 && cursor_x + pw > atlas_w {
            cursor_x = 0;
            cursor_y += shelf_h;
            shelf_h = 0;
        }
        placements.push(Placement {
            tile_idx: idx,
            x: cursor_x + pad,
            y: cursor_y + pad,
        });
        cursor_x += pw;
        shelf_h = shelf_h.max(ph);
        max_used_w = max_used_w.max(cursor_x);
    }

    let used_h = (cursor_y + shelf_h).max(16);
    let final_w = if force_power_of_two {
        max_used_w.max(16).next_power_of_two()
    } else {
        max_used_w.max(16)
    };
    let final_h = if force_power_of_two {
        used_h.next_power_of_two()
    } else {
        used_h
    };

    let mut rgba = vec![0u8; (final_w as usize) * (final_h as usize) * 4];
    let mut uv_rects = AHashMap::with_capacity(tiles.len());

    let fw = final_w as f32;
    let fh = final_h as f32;

    for p in placements {
        let (key, img) = &tiles[p.tile_idx];
        blit_with_clamped_gutter(&mut rgba, final_w, final_h, img, p.x, p.y, pad);

        // Inset UV bounds by 0.5 texel so linear filtering never samples outside the tile
        let half_u = 0.5 / fw;
        let half_v = 0.5 / fh;
        let u_min = ((p.x as f32) / fw + half_u).min((p.x + img.width) as f32 / fw);
        let v_min = ((p.y as f32) / fh + half_v).min((p.y + img.height) as f32 / fh);
        let u_max = (((p.x + img.width) as f32) / fw - half_u).max(u_min);
        let v_max = (((p.y + img.height) as f32) / fh - half_v).max(v_min);

        uv_rects.insert(
            key.clone(),
            AtlasUvRect {
                u_min,
                v_min,
                u_max,
                v_max,
                px_x: p.x,
                px_y: p.y,
                px_w: img.width,
                px_h: img.height,
            },
        );
    }

    PackedVehicleAtlas {
        rgba,
        width: final_w,
        height: final_h,
        uv_rects,
    }
}

/// Copies `src` into `dst` at `(dst_x, dst_y)` and extrudes border pixels into a `pad`-pixel gutter.
fn blit_with_clamped_gutter(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src: &RgbaImage,
    dst_x: u32,
    dst_y: u32,
    pad: u32,
) {
    if src.width == 0 || src.height == 0 {
        return;
    }
    let x_start = dst_x.saturating_sub(pad);
    let y_start = dst_y.saturating_sub(pad);
    let x_end = (dst_x + src.width + pad).min(dst_w);
    let y_end = (dst_y + src.height + pad).min(dst_h);

    for ay in y_start..y_end {
        let sy = ay
            .saturating_sub(dst_y)
            .min(src.height.saturating_sub(1));
        let src_row = (sy as usize) * (src.width as usize);
        let dst_row = (ay as usize) * (dst_w as usize);
        for ax in x_start..x_end {
            let sx = ax
                .saturating_sub(dst_x)
                .min(src.width.saturating_sub(1));
            let si = (src_row + (sx as usize)) * 4;
            let di = (dst_row + (ax as usize)) * 4;
            dst[di..di + 4].copy_from_slice(&src.data[si..si + 4]);
        }
    }
}

/// Computes the largest tile dimension allowed so `tile_count` square tiles fit comfortably within
/// `max_atlas_dim × max_atlas_dim`.
pub fn recommended_tile_cap(tile_count: usize, max_atlas_dim: u32) -> u32 {
    if tile_count == 0 {
        return max_atlas_dim;
    }
    let grid = (tile_count as f64).sqrt().ceil().max(1.0) as u32;
    let raw = max_atlas_dim / grid;
    raw.saturating_sub(ATLAS_PADDING_PX * 2).clamp(64, max_atlas_dim)
}
