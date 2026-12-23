//! High-resolution bleeding-free RGBA8 Texture Atlas Builder, alpha-weighted mipmap generator,
//! Minecraft 1.20.1 biome grass/foliage/water tint tables, and per-block emissive classifier.

use crate::model_loader::{AssetRegistry, RawTextureEntry, split_ns};
use crate::types::TextureAlphaClass;
use ahash::{AHashMap, AHashSet};
use rayon::prelude::*;
use std::time::Instant;

/// Sentinel tile index returned for 100% transparent textures (e.g. `mtr:block/transparent`).
pub const TRANSPARENT_TILE_INDEX: u16 = u16::MAX;

/// Configuration for `AtlasData::build_from_registry`.
#[derive(Clone, Copy, Debug)]
pub struct AtlasConfig {
    /// Inner tile resolution in pixels (default `32` for crisp 2x vanilla + HD mod detail).
    pub inner_px: u32,
    /// Edge-clamped gutter border in pixels on each side of the inner tile (default `16` -> zero bleeding up to mip 4).
    pub gutter_px: u32,
    /// Maximum atlas width/height in pixels (power of two; default `4096` -> 4,096 slots at 64x64 cell).
    pub max_atlas_size: u32,
    /// Number of mip levels to generate (including mip 0).
    pub mip_levels: u32,
}

impl Default for AtlasConfig {
    fn default() -> Self {
        Self {
            inner_px: 32,
            gutter_px: 16,
            max_atlas_size: 4096,
            mip_levels: 5,
        }
    }
}

impl AtlasConfig {
    /// Compact 2048x2048 atlas fitting up to 4,096 tiles (`16px` inner + `8px` gutter = `32px` cell).
    pub const fn compact_2048() -> Self {
        Self {
            inner_px: 16,
            gutter_px: 8,
            max_atlas_size: 2048,
            mip_levels: 5,
        }
    }

    #[inline]
    pub const fn cell_px(&self) -> u32 {
        self.inner_px + self.gutter_px * 2
    }
}

#[derive(Clone, Debug, Default)]
pub struct AtlasBuildStats {
    pub atlas_size: u32,
    pub grid_dim: u32,
    pub cell_px: u32,
    pub inner_px: u32,
    pub gutter_px: u32,
    pub mip_levels: u32,
    pub total_tiles_packed: usize,
    pub vanilla_tiles_packed: usize,
    pub modded_tiles_packed: usize,
    pub animated_strips_cropped: usize,
    pub fully_transparent_textures: usize,
    pub skipped_capacity: usize,
    pub build_ms: f64,
}

/// Packed, guttered, mipmapped RGBA8 block texture atlas ready for `wgpu::Texture` upload.
pub struct AtlasData {
    pub atlas_size: u32,
    pub grid_dim: u32,
    pub cell_px: u32,
    pub inner_px: u32,
    pub gutter_px: u32,
    /// Mip chain: `mip_levels_rgba[0]` is `(atlas_size, RGBA8 bytes)`, down to `mip_levels - 1`.
    pub mip_levels_rgba: Vec<(u32, Vec<u8>)>,
    /// Canonical texture ID (e.g. `"minecraft:block/stone"`, `"mtr:block/apg_glass_bottom"`) -> packed tile index.
    pub tile_slots: AHashMap<String, u16>,
    /// Per-tile alpha classification indexed by `tile_index`.
    pub tile_alpha_classes: Vec<TextureAlphaClass>,
    /// Reverse lookup from `tile_index` -> canonical texture ID.
    pub tile_names: Vec<String>,
    /// Set of textures whose pixels are 100% alpha=0 (e.g. `mtr:block/transparent`).
    pub transparent_textures: AHashSet<String>,
    pub fallback_stone_tile: u16,
    pub fallback_white_tile: u16,
    pub fallback_glass_tile: u16,
    pub fallback_missing_tile: u16,
    pub stats: AtlasBuildStats,
}

struct DecodedTile {
    tex_id: String,
    alpha_class: TextureAlphaClass,
    was_animated: bool,
    pixels: Vec<u8>,
}

impl AtlasData {
    /// Automatically discover and pack ALL textures referenced by every blockstate & block model
    /// in `registry` (both vanilla 1.20.1 and MTR/JCM/LU/RU/mtrsignage/resourcepacks).
    pub fn build_from_registry(registry: &AssetRegistry, config: AtlasConfig) -> Self {
        let refs = registry.collect_referenced_textures();
        Self::build_for_textures(registry, &refs, config)
    }

    /// Pack an explicit list of canonical texture IDs from `registry` into a guttered mipmapped atlas.
    pub fn build_for_textures(
        registry: &AssetRegistry,
        texture_ids: &[String],
        config: AtlasConfig,
    ) -> Self {
        let t0 = Instant::now();
        let inner_px = config.inner_px.max(8);
        let gutter_px = config.gutter_px;
        let cell_px = inner_px + gutter_px * 2;

        // 1. Decode, crop animated strips, classify alpha, and resample in parallel via Rayon
        let decoded: Vec<DecodedTile> = texture_ids
            .par_iter()
            .filter_map(|tex_id| {
                let raw = registry.textures.get(tex_id)?;
                decode_and_normalize_entry(tex_id, raw, inner_px)
            })
            .collect();

        let mut transparent_textures: AHashSet<String> = AHashSet::new();
        let mut animated_strips_cropped = 0usize;
        let mut packable: Vec<DecodedTile> = Vec::with_capacity(decoded.len());

        for dt in decoded {
            if dt.was_animated {
                animated_strips_cropped += 1;
            }
            if dt.alpha_class == TextureAlphaClass::FullyTransparent {
                transparent_textures.insert(dt.tex_id);
            } else {
                packable.push(dt);
            }
        }

        // Deterministic ordering: vanilla first, then modded, alphabetical within each
        packable.sort_by(|a, b| {
            let av = a.tex_id.starts_with("minecraft:");
            let bv = b.tex_id.starts_with("minecraft:");
            bv.cmp(&av).then_with(|| a.tex_id.cmp(&b.tex_id))
        });

        // 4 reserved procedural fallback tiles + packable textures
        let needed_tiles = 4 + packable.len();
        let mut atlas_size = 512u32;
        while atlas_size < config.max_atlas_size {
            let g = atlas_size / cell_px;
            if (g * g) as usize >= needed_tiles {
                break;
            }
            atlas_size *= 2;
        }
        atlas_size = atlas_size.min(config.max_atlas_size).max(cell_px * 2);
        let grid_dim = (atlas_size / cell_px).max(1);
        let max_slots = ((grid_dim * grid_dim) as usize).min(u16::MAX as usize - 1);

        let mut base_atlas = vec![0u8; (atlas_size as usize) * (atlas_size as usize) * 4];
        let mut tile_slots: AHashMap<String, u16> = AHashMap::with_capacity(needed_tiles);
        let mut tile_alpha_classes: Vec<TextureAlphaClass> = Vec::with_capacity(needed_tiles);
        let mut tile_names: Vec<String> = Vec::with_capacity(needed_tiles);

        let mut push_tile =
            |name: String, pixels: &[u8], alpha_class: TextureAlphaClass| -> Option<u16> {
                if let Some(&existing) = tile_slots.get(&name) {
                    return Some(existing);
                }
                if tile_names.len() >= max_slots {
                    return None;
                }
                let slot = tile_names.len() as u16;
                blit_tile_with_gutter(
                    &mut base_atlas,
                    atlas_size,
                    grid_dim,
                    cell_px,
                    inner_px,
                    gutter_px,
                    slot as u32,
                    pixels,
                );
                tile_slots.insert(name.clone(), slot);
                tile_alpha_classes.push(alpha_class);
                tile_names.push(name);
                Some(slot)
            };

        // Procedural fallback slots 0..3 (always present even when running with zero JARs)
        let fallback_stone_tile = push_tile(
            "__fallback__:stone".to_string(),
            &make_procedural_tile(inner_px, [146, 150, 154], 255, false),
            TextureAlphaClass::Opaque,
        )
        .unwrap();
        let fallback_white_tile = push_tile(
            "__fallback__:white".to_string(),
            &make_procedural_tile(inner_px, [226, 228, 232], 255, false),
            TextureAlphaClass::Opaque,
        )
        .unwrap();
        let fallback_glass_tile = push_tile(
            "__fallback__:glass".to_string(),
            &make_procedural_tile(inner_px, [186, 222, 242], 128, true),
            TextureAlphaClass::Translucent,
        )
        .unwrap();
        let fallback_missing_tile = push_tile(
            "__fallback__:missing".to_string(),
            &make_checker_tile(inner_px),
            TextureAlphaClass::Opaque,
        )
        .unwrap();

        let mut vanilla_tiles_packed = 0usize;
        let mut modded_tiles_packed = 0usize;
        let mut skipped_capacity = 0usize;

        for dt in &packable {
            if push_tile(dt.tex_id.clone(), &dt.pixels, dt.alpha_class).is_some() {
                if dt.tex_id.starts_with("minecraft:") {
                    vanilla_tiles_packed += 1;
                } else {
                    modded_tiles_packed += 1;
                }
            } else {
                skipped_capacity += 1;
            }
        }

        // Generate alpha-weighted mip chain
        let max_safe_mips = (atlas_size.trailing_zeros()).min(config.mip_levels.max(1));
        let mut mip_levels_rgba = Vec::with_capacity(max_safe_mips as usize);
        mip_levels_rgba.push((atlas_size, base_atlas));
        for _ in 1..max_safe_mips {
            let (prev_sz, prev_buf) = mip_levels_rgba.last().unwrap();
            if *prev_sz <= 1 {
                break;
            }
            let next = downsample_mip_alpha_weighted(prev_buf, *prev_sz);
            mip_levels_rgba.push(next);
        }

        let stats = AtlasBuildStats {
            atlas_size,
            grid_dim,
            cell_px,
            inner_px,
            gutter_px,
            mip_levels: mip_levels_rgba.len() as u32,
            total_tiles_packed: tile_names.len(),
            vanilla_tiles_packed,
            modded_tiles_packed,
            animated_strips_cropped,
            fully_transparent_textures: transparent_textures.len(),
            skipped_capacity,
            build_ms: t0.elapsed().as_secs_f64() * 1000.0,
        };

        Self {
            atlas_size,
            grid_dim,
            cell_px,
            inner_px,
            gutter_px,
            mip_levels_rgba,
            tile_slots,
            tile_alpha_classes,
            tile_names,
            transparent_textures,
            fallback_stone_tile,
            fallback_white_tile,
            fallback_glass_tile,
            fallback_missing_tile,
            stats,
        }
    }

    /// Look up the packed tile index for a canonical texture ID (e.g. `"minecraft:block/stone"`).
    /// Returns `Some(TRANSPARENT_TILE_INDEX)` if the texture is 100% transparent (`alpha == 0`).
    #[inline]
    pub fn tile_index(&self, tex_id: &str) -> Option<u16> {
        if let Some(&slot) = self.tile_slots.get(tex_id) {
            return Some(slot);
        }
        if self.transparent_textures.contains(tex_id) {
            return Some(TRANSPARENT_TILE_INDEX);
        }
        None
    }

    /// Return the alpha class of a canonical texture ID.
    pub fn texture_alpha(&self, tex_id: &str) -> Option<TextureAlphaClass> {
        if self.transparent_textures.contains(tex_id) {
            return Some(TextureAlphaClass::FullyTransparent);
        }
        self.tile_slots
            .get(tex_id)
            .and_then(|&slot| self.tile_alpha_classes.get(slot as usize).copied())
    }

    /// Return the alpha class of a packed tile slot.
    #[inline]
    pub fn tile_alpha(&self, slot: u16) -> TextureAlphaClass {
        if slot == TRANSPARENT_TILE_INDEX {
            return TextureAlphaClass::FullyTransparent;
        }
        self.tile_alpha_classes
            .get(slot as usize)
            .copied()
            .unwrap_or(TextureAlphaClass::Opaque)
    }

    /// Return normalized `[u0, v0, u1, v1]` in `[0..1]` atlas coordinates for the inner region
    /// (excluding gutter padding) of `slot`.
    #[inline]
    pub fn tile_uv_rect(&self, slot: u16) -> [f32; 4] {
        let s = (slot as u32).min((self.grid_dim * self.grid_dim).saturating_sub(1));
        let col = s % self.grid_dim;
        let row = s / self.grid_dim;
        let inv = 1.0 / (self.atlas_size as f32);
        let u0 = (col * self.cell_px + self.gutter_px) as f32 * inv;
        let v0 = (row * self.cell_px + self.gutter_px) as f32 * inv;
        let u1 = (col * self.cell_px + self.gutter_px + self.inner_px) as f32 * inv;
        let v1 = (row * self.cell_px + self.gutter_px + self.inner_px) as f32 * inv;
        [u0, v0, u1, v1]
    }

    /// Map a tile-local UV `(u_local, v_local)` in `[0..1]` into normalized atlas UV coordinates.
    #[inline]
    pub fn map_uv(&self, slot: u16, u_local: f32, v_local: f32) -> [f32; 2] {
        let [u0, v0, u1, v1] = self.tile_uv_rect(slot);
        [u0 + u_local * (u1 - u0), v0 + v_local * (v1 - v0)]
    }

    /// Base mip-0 RGBA8 pixel buffer (`atlas_size x atlas_size x 4`).
    #[inline]
    pub fn base_rgba(&self) -> &[u8] {
        &self.mip_levels_rgba[0].1
    }
}

// ---------------------------------------------------------------------------
// PNG Decoding, Animation Frame-0 Extraction & Resampling
// ---------------------------------------------------------------------------

fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let w = info.width;
    let h = info.height;
    if w == 0 || h == 0 {
        return None;
    }
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for px in raw.chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for px in raw.chunks_exact(2) {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        _ => return None,
    };
    Some((w, h, rgba))
}

fn decode_and_normalize_entry(
    tex_id: &str,
    raw: &RawTextureEntry,
    inner_px: u32,
) -> Option<DecodedTile> {
    let (w, h, rgba) = decode_png_rgba(&raw.bytes)?;

    // Detect animated vertical strips accurately via `.png.mcmeta` (or tall integer multiples >= 3x)
    let (frame_w, frame_h, was_animated) = if raw.has_animation_mcmeta {
        if let Some((fw, fh)) = raw.animation_frame_size {
            (fw.min(w).max(1), fh.min(h).max(1), h > fh || w > fw)
        } else if h > w && h.is_multiple_of(w) {
            (w, w, true)
        } else if h > w {
            (w, w, true)
        } else {
            (w, h, false)
        }
    } else if h >= w * 3 && h.is_multiple_of(w) {
        (w, w, true)
    } else {
        (w, h, false)
    };

    // Classify alpha strictly on the un-resampled frame 0 pixels
    let alpha_class = classify_frame_alpha(&rgba, w, frame_w, frame_h);
    if alpha_class == TextureAlphaClass::FullyTransparent {
        return Some(DecodedTile {
            tex_id: tex_id.to_string(),
            alpha_class,
            was_animated,
            pixels: Vec::new(),
        });
    }

    let pixels = resample_frame(&rgba, w, frame_w, frame_h, inner_px);
    Some(DecodedTile {
        tex_id: tex_id.to_string(),
        alpha_class,
        was_animated,
        pixels,
    })
}

fn classify_frame_alpha(rgba: &[u8], stride_w: u32, frame_w: u32, frame_h: u32) -> TextureAlphaClass {
    let mut zero_count = 0usize;
    let mut opaque_count = 0usize;
    let mut semi_count = 0usize;
    let total = (frame_w as usize) * (frame_h as usize);
    if total == 0 {
        return TextureAlphaClass::FullyTransparent;
    }
    let sw = stride_w as usize;
    for y in 0..frame_h as usize {
        for x in 0..frame_w as usize {
            let a = rgba[(y * sw + x) * 4 + 3];
            if a == 0 {
                zero_count += 1;
            } else if a == 255 {
                opaque_count += 1;
            } else {
                semi_count += 1;
            }
        }
    }
    if zero_count == total {
        TextureAlphaClass::FullyTransparent
    } else if opaque_count == total {
        TextureAlphaClass::Opaque
    } else if semi_count == 0 {
        TextureAlphaClass::Cutout
    } else {
        TextureAlphaClass::Translucent
    }
}

fn resample_frame(
    rgba: &[u8],
    stride_w: u32,
    frame_w: u32,
    frame_h: u32,
    dst_px: u32,
) -> Vec<u8> {
    let dst = dst_px as usize;
    let sw = stride_w as usize;
    let mut out = vec![0u8; dst * dst * 4];

    if frame_w <= dst_px && frame_h <= dst_px {
        // Crisp nearest-neighbor upscale (e.g. 16x16 -> 32x32 exact 2x Minecraft texels!)
        for dy in 0..dst {
            let sy = ((dy as u32 * frame_h) / dst_px).min(frame_h - 1) as usize;
            for dx in 0..dst {
                let sx = ((dx as u32 * frame_w) / dst_px).min(frame_w - 1) as usize;
                let si = (sy * sw + sx) * 4;
                let di = (dy * dst + dx) * 4;
                out[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
            }
        }
    } else {
        // Alpha-weighted box downsample for HD 64x64 / 128x128 / 272x216 mod textures
        let scale_x = frame_w as f32 / dst_px as f32;
        let scale_y = frame_h as f32 / dst_px as f32;
        for dy in 0..dst {
            let y0 = (dy as f32 * scale_y).floor() as usize;
            let y1 = (((dy + 1) as f32 * scale_y).ceil() as usize)
                .max(y0 + 1)
                .min(frame_h as usize);
            for dx in 0..dst {
                let x0 = (dx as f32 * scale_x).floor() as usize;
                let x1 = (((dx + 1) as f32 * scale_x).ceil() as usize)
                    .max(x0 + 1)
                    .min(frame_w as usize);
                let mut wr = 0.0f32;
                let mut wg = 0.0f32;
                let mut wb = 0.0f32;
                let mut wsum = 0.0f32;
                let mut asum = 0.0f32;
                let mut cnt = 0.0f32;
                for sy in y0..y1 {
                    for sx in x0..x1 {
                        let si = (sy * sw + sx) * 4;
                        let a = rgba[si + 3] as f32;
                        asum += a;
                        cnt += 1.0;
                        let w = a.max(1.0);
                        wr += rgba[si] as f32 * w;
                        wg += rgba[si + 1] as f32 * w;
                        wb += rgba[si + 2] as f32 * w;
                        wsum += w;
                    }
                }
                let di = (dy * dst + dx) * 4;
                if wsum > 0.0 && cnt > 0.0 {
                    out[di] = (wr / wsum).clamp(0.0, 255.0) as u8;
                    out[di + 1] = (wg / wsum).clamp(0.0, 255.0) as u8;
                    out[di + 2] = (wb / wsum).clamp(0.0, 255.0) as u8;
                    out[di + 3] = (asum / cnt).clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn blit_tile_with_gutter(
    atlas: &mut [u8],
    atlas_size: u32,
    grid_dim: u32,
    cell_px: u32,
    inner_px: u32,
    gutter_px: u32,
    slot: u32,
    tile: &[u8],
) {
    let col = slot % grid_dim;
    let row = slot / grid_dim;
    let cx0 = (col * cell_px) as usize;
    let cy0 = (row * cell_px) as usize;
    let aw = atlas_size as usize;
    let gutter = gutter_px as isize;
    let inner = inner_px as isize;

    for cy in 0..cell_px as usize {
        let sy = (cy as isize - gutter).clamp(0, inner - 1) as usize;
        for cx in 0..cell_px as usize {
            let sx = (cx as isize - gutter).clamp(0, inner - 1) as usize;
            let si = (sy * inner_px as usize + sx) * 4;
            let di = ((cy0 + cy) * aw + (cx0 + cx)) * 4;
            atlas[di..di + 4].copy_from_slice(&tile[si..si + 4]);
        }
    }
}

/// Parallel alpha-weighted 2x2 mipmap downsample preserving cutout leaf/glass coverage.
fn downsample_mip_alpha_weighted(src: &[u8], src_size: u32) -> (u32, Vec<u8>) {
    let dst_size = (src_size / 2).max(1);
    let sw = src_size as usize;
    let dw = dst_size as usize;
    let mut dst = vec![0u8; dw * dw * 4];

    dst.par_chunks_exact_mut(dw * 4)
        .enumerate()
        .for_each(|(dy, dst_row)| {
            let sy = dy * 2;
            for dx in 0..dw {
                let sx = dx * 2;
                let coords = [
                    (sy * sw + sx) * 4,
                    (sy * sw + sx + 1) * 4,
                    ((sy + 1) * sw + sx) * 4,
                    ((sy + 1) * sw + sx + 1) * 4,
                ];
                let mut wr = 0.0f32;
                let mut wg = 0.0f32;
                let mut wb = 0.0f32;
                let mut wsum = 0.0f32;
                let mut asum = 0.0f32;
                for &ci in &coords {
                    let a = src[ci + 3] as f32;
                    asum += a;
                    let w = a.max(1.0);
                    wr += src[ci] as f32 * w;
                    wg += src[ci + 1] as f32 * w;
                    wb += src[ci + 2] as f32 * w;
                    wsum += w;
                }
                let di = dx * 4;
                dst_row[di] = (wr / wsum).clamp(0.0, 255.0) as u8;
                dst_row[di + 1] = (wg / wsum).clamp(0.0, 255.0) as u8;
                dst_row[di + 2] = (wb / wsum).clamp(0.0, 255.0) as u8;
                let a_avg = asum * 0.25;
                dst_row[di + 3] = if a_avg > 80.0 && a_avg < 240.0 {
                    (a_avg * 1.15).min(255.0) as u8
                } else {
                    a_avg.clamp(0.0, 255.0) as u8
                };
            }
        });

    (dst_size, dst)
}

fn make_procedural_tile(sz: u32, base_rgb: [u8; 3], alpha: u8, grid_border: bool) -> Vec<u8> {
    let s = sz as usize;
    let mut out = vec![0u8; s * s * 4];
    let step = (sz / 16).max(1) as usize;
    for y in 0..s {
        for x in 0..s {
            let gx = x / step;
            let gy = y / step;
            let hash = ((gx.wrapping_mul(374761393) ^ gy.wrapping_mul(668265263)) & 15) as i32 - 8;
            let border = grid_border && (gx == 0 || gy == 0 || gx >= 15 || gy >= 15);
            let delta = if border { 18 } else { hash };
            let i = (y * s + x) * 4;
            out[i] = (base_rgb[0] as i32 + delta).clamp(0, 255) as u8;
            out[i + 1] = (base_rgb[1] as i32 + delta).clamp(0, 255) as u8;
            out[i + 2] = (base_rgb[2] as i32 + delta).clamp(0, 255) as u8;
            out[i + 3] = if border { alpha.max(210) } else { alpha };
        }
    }
    out
}

fn make_checker_tile(sz: u32) -> Vec<u8> {
    let s = sz as usize;
    let half = (s / 2).max(1);
    let mut out = vec![0u8; s * s * 4];
    for y in 0..s {
        for x in 0..s {
            let mag = ((x / half) ^ (y / half)) & 1 == 0;
            let i = (y * s + x) * 4;
            if mag {
                out[i..i + 4].copy_from_slice(&[248, 0, 248, 255]);
            } else {
                out[i..i + 4].copy_from_slice(&[16, 16, 16, 255]);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Minecraft 1.20.1 Biome Grass, Foliage & Water Color Lookup
// ---------------------------------------------------------------------------

#[inline]
fn hex_rgb(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xFF) as f32 / 255.0,
        ((hex >> 8) & 0xFF) as f32 / 255.0,
        (hex & 0xFF) as f32 / 255.0,
    ]
}

/// Exact Minecraft 1.20.1 biome grass color (`tint_index == 0`) or foliage color (`tint_index == 1`),
/// returning linear-ready normalized RGB `[r, g, b]` in `[0.0..1.0]`.
/// Pass `tint_index < 0` for untinted `[1.0, 1.0, 1.0]`.
pub fn biome_tint(biome_id: &str, tint_index: i8) -> [f32; 3] {
    if tint_index < 0 {
        return [1.0, 1.0, 1.0];
    }
    if tint_index == 1 {
        return biome_foliage_tint(biome_id);
    }
    if tint_index == 2 {
        return biome_water_tint(biome_id);
    }
    let name = split_ns(biome_id).1;
    let hex = match name {
        "plains" | "sunflower_plains" | "beach" | "river" | "ocean" | "deep_ocean"
        | "lukewarm_ocean" | "deep_lukewarm_ocean" | "warm_ocean" | "cold_ocean"
        | "deep_cold_ocean" | "stony_shore" | "dripstone_caves" => 0x91BD59,
        "forest" | "flower_forest" => 0x79C05A,
        "birch_forest" | "old_growth_birch_forest" => 0x88BB67,
        "dark_forest" => 0x507A32,
        "cherry_grove" => 0xB6DB61,
        "meadow" => 0x83BB6D,
        "jungle" | "bamboo_jungle" => 0x59C93C,
        "sparse_jungle" => 0x64C73F,
        "taiga" | "old_growth_spruce_taiga" => 0x86B783,
        "old_growth_pine_taiga" => 0x86B87F,
        "snowy_taiga" | "snowy_plains" | "snowy_slopes" | "snowy_beach" | "ice_spikes"
        | "grove" | "frozen_river" | "frozen_ocean" | "deep_frozen_ocean" | "frozen_peaks"
        | "jagged_peaks" => 0x80B497,
        "windswept_hills" | "windswept_gravelly_hills" | "windswept_forest" => 0x8AB689,
        "stony_peaks" => 0x9ABE4B,
        "desert" | "savanna" | "savanna_plateau" | "windswept_savanna" => 0xBFB755,
        "badlands" | "eroded_badlands" | "wooded_badlands" => 0x90814D,
        "swamp" => 0x6A7039,
        "mangrove_swamp" => 0x4C763C,
        "mushroom_fields" => 0x55C93F,
        "lush_caves" => 0xB9B75B,
        "deep_dark" => 0x91BD59,
        _ => 0x91BD59, // Plains default
    };
    hex_rgb(hex)
}

/// Exact Minecraft 1.20.1 biome foliage color (oak/jungle/acacia/dark_oak/mangrove leaves, vines).
pub fn biome_foliage_tint(biome_id: &str) -> [f32; 3] {
    let name = split_ns(biome_id).1;
    let hex = match name {
        "plains" | "sunflower_plains" | "beach" | "river" | "ocean" | "deep_ocean"
        | "lukewarm_ocean" | "deep_lukewarm_ocean" | "warm_ocean" | "cold_ocean"
        | "deep_cold_ocean" | "stony_shore" => 0x77AB2F,
        "forest" | "flower_forest" => 0x59AE30,
        "birch_forest" | "old_growth_birch_forest" => 0x6BA941,
        "dark_forest" => 0x59AE30,
        "cherry_grove" => 0xB6DB61,
        "meadow" => 0x63A948,
        "jungle" | "bamboo_jungle" => 0x30BB0B,
        "sparse_jungle" => 0x3EB80F,
        "taiga" | "old_growth_spruce_taiga" => 0x68A464,
        "old_growth_pine_taiga" => 0x68A55F,
        "snowy_taiga" | "snowy_plains" | "snowy_slopes" | "snowy_beach" | "ice_spikes"
        | "grove" | "frozen_river" | "frozen_ocean" | "deep_frozen_ocean" | "frozen_peaks"
        | "jagged_peaks" => 0x60A17B,
        "windswept_hills" | "windswept_gravelly_hills" | "windswept_forest" => 0x6DA36B,
        "stony_peaks" => 0x82AC1E,
        "desert" | "savanna" | "savanna_plateau" | "windswept_savanna" => 0xAEA42A,
        "badlands" | "eroded_badlands" | "wooded_badlands" => 0x9E814D,
        "swamp" => 0x6A7039,
        "mangrove_swamp" => 0x8DB127,
        "mushroom_fields" => 0x2BBB0F,
        "lush_caves" => 0xAEA42A,
        _ => 0x77AB2F,
    };
    hex_rgb(hex)
}

/// Exact Minecraft 1.20.1 biome water tint color.
pub fn biome_water_tint(biome_id: &str) -> [f32; 3] {
    let name = split_ns(biome_id).1;
    let hex = match name {
        "warm_ocean" => 0x43D5EE,
        "lukewarm_ocean" | "deep_lukewarm_ocean" => 0x45ADF2,
        "cold_ocean" | "deep_cold_ocean" => 0x3D57D6,
        "frozen_ocean" | "deep_frozen_ocean" | "frozen_river" => 0x3938C9,
        "swamp" => 0x617B64,
        "mangrove_swamp" => 0x3A7A6A,
        "meadow" => 0x0E4ECF,
        "cherry_grove" => 0x5DB7EF,
        _ => 0x3F76E4,
    };
    hex_rgb(hex)
}

/// Resolve the exact RGB tint multiplier for a specific `(block_id, biome_id, tint_index, properties)`.
/// Honors Minecraft's fixed-color leaves (`spruce_leaves`, `birch_leaves`), untinted `cherry_leaves`,
/// `water`, `lily_pad`, `redstone_wire` power level, and biome grass/foliage colors.
pub fn block_tint_rgb(
    block_id: &str,
    biome_id: &str,
    tint_index: i8,
    properties: &[(String, String)],
) -> [f32; 3] {
    if tint_index < 0 {
        return [1.0, 1.0, 1.0];
    }
    let (ns, name) = split_ns(block_id);
    if ns != "minecraft" {
        return [1.0, 1.0, 1.0];
    }
    match name {
        "spruce_leaves" => hex_rgb(0x619961),
        "birch_leaves" => hex_rgb(0x80A755),
        "cherry_leaves" | "azalea_leaves" | "flowering_azalea_leaves" => [1.0, 1.0, 1.0],
        "oak_leaves" | "jungle_leaves" | "acacia_leaves" | "dark_oak_leaves"
        | "mangrove_leaves" | "vine" => biome_foliage_tint(biome_id),
        "water" | "water_cauldron" | "bubble_column" => biome_water_tint(biome_id),
        "lily_pad" => hex_rgb(0x208030),
        "redstone_wire" => {
            let p: f32 = properties
                .iter()
                .find(|(k, _)| k == "power")
                .and_then(|(_, v)| v.parse::<u8>().ok())
                .unwrap_or(0) as f32
                / 15.0;
            let r = p * 0.6 + if p > 0.0 { 0.4 } else { 0.3 };
            let g = (p * p * 0.7 - 0.5).clamp(0.0, 1.0);
            let b = (p * p * 0.6 - 0.7).clamp(0.0, 1.0);
            [r.clamp(0.0, 1.0), g, b]
        }
        "attached_melon_stem" | "attached_pumpkin_stem" => hex_rgb(0xE0C71C),
        "melon_stem" | "pumpkin_stem" => {
            let age: u32 = properties
                .iter()
                .find(|(k, _)| k == "age")
                .and_then(|(_, v)| v.parse().ok())
                .unwrap_or(7);
            let r = (age * 32).min(255) as f32 / 255.0;
            let g = 255u32.saturating_sub(age * 8) as f32 / 255.0;
            let b = (age * 4).min(255) as f32 / 255.0;
            [r, g, b]
        }
        "grass_block" | "grass" | "short_grass" | "tall_grass" | "fern" | "large_fern"
        | "potted_fern" | "sugar_cane" | "pink_petals" => biome_tint(biome_id, 0),
        _ => biome_tint(biome_id, tint_index),
    }
}

// ---------------------------------------------------------------------------
// Per-Block & Per-Texture Emissive Classifier
// ---------------------------------------------------------------------------

/// Determine `(is_emissive, light_level_0_to_15)` for a Minecraft or MTR/JCM/LU/RU blockstate.
pub fn block_emissive_info(block_id: &str, properties: &[(String, String)]) -> (bool, u8) {
    let (ns, name) = split_ns(block_id);
    let is_lit = properties
        .iter()
        .find(|(k, _)| k == "lit")
        .is_some_and(|(_, v)| v == "true");

    if ns == "minecraft" {
        return match name {
            "pearlescent_froglight"
            | "ochre_froglight"
            | "verdant_froglight"
            | "sea_lantern"
            | "glowstone"
            | "shroomlight"
            | "beacon"
            | "jack_o_lantern"
            | "lava"
            | "conduit"
            | "end_portal"
            | "end_gateway"
            | "lantern"
            | "fire" => (true, 15),
            "torch" | "wall_torch" | "end_rod" => (true, 14),
            "redstone_lamp" => {
                if is_lit {
                    (true, 15)
                } else {
                    (false, 0)
                }
            }
            "campfire" => {
                if is_lit || !properties.iter().any(|(k, _)| k == "lit") {
                    (true, 15)
                } else {
                    (false, 0)
                }
            }
            "soul_campfire" => {
                if is_lit || !properties.iter().any(|(k, _)| k == "lit") {
                    (true, 10)
                } else {
                    (false, 0)
                }
            }
            "furnace" | "blast_furnace" | "smoker" => {
                if is_lit {
                    (true, 13)
                } else {
                    (false, 0)
                }
            }
            "soul_lantern" | "soul_torch" | "soul_wall_torch" | "soul_fire"
            | "crying_obsidian" => (true, 10),
            "redstone_torch" | "redstone_wall_torch" => {
                if is_lit || !properties.iter().any(|(k, _)| k == "lit") {
                    (true, 7)
                } else {
                    (false, 0)
                }
            }
            "enchanting_table" | "glow_lichen" => (true, 7),
            "amethyst_cluster" => (true, 5),
            "magma_block" => (true, 3),
            "brewing_stand" | "brown_mushroom" | "dragon_egg" => (true, 1),
            n if n.ends_with("candle") || n.ends_with("candle_cake") => {
                if is_lit {
                    (true, 12)
                } else {
                    (false, 0)
                }
            }
            "respawn_anchor" => {
                let charges: u8 = properties
                    .iter()
                    .find(|(k, _)| k == "charges")
                    .and_then(|(_, v)| v.parse().ok())
                    .unwrap_or(0);
                if charges > 0 {
                    (true, (charges * 4 - 1).min(15))
                } else {
                    (false, 0)
                }
            }
            "sea_pickle" => {
                let waterlogged = properties
                    .iter()
                    .find(|(k, _)| k == "waterlogged")
                    .is_some_and(|(_, v)| v == "true");
                if waterlogged {
                    (true, 12)
                } else {
                    (false, 0)
                }
            }
            _ => (false, 0),
        };
    }

    // Transit mod illuminated ceiling panels, PIDS, signs, lift indicators, ticket machines
    match (ns, name) {
        ("mtr", "ceiling_light") => (true, 15),
        ("mtr", "ceiling") => {
            let light = properties
                .iter()
                .find(|(k, _)| k == "light")
                .map(|(_, v)| v == "true")
                .unwrap_or(true);
            if light { (true, 15) } else { (false, 0) }
        }
        ("mtr", n)
            if n.starts_with("pids_")
                || n.starts_with("railway_sign_")
                || n.starts_with("route_sign_")
                || n.starts_with("station_name_")
                || n.starts_with("lift_panel_")
                || n.starts_with("signal_light_")
                || n == "clock"
                || n == "destination_station_sign" =>
        {
            (true, 12)
        }
        ("jsblock", n)
            if n.contains("pids")
                || n.contains("lamp")
                || n.contains("departure_timer")
                || n.contains("name_sign")
                || n == "station_name_standing"
                || n == "fare_saver"
                || n == "subsidy_machine" =>
        {
            (true, 12)
        }
        ("londonunderground", n)
            if n.contains("sign") || n.contains("pid") || n == "station_a2b" =>
        {
            (true, 12)
        }
        ("mtrsignage", _) => (true, 12),
        ("russianmetro", n) if n.contains("ticket_machine") || n.contains("lamp") => (true, 10),
        _ => (false, 0),
    }
}

/// True if an individual texture ID is inherently self-lit (allows partial-emissive faces on
/// multi-material blocks like `mtr:ceiling`, `apg_door_light_on`, or `redstone_lamp_on`).
pub fn is_emissive_texture(tex_id: &str) -> bool {
    let (_, path) = split_ns(tex_id);
    path.contains("froglight")
        || path.contains("sea_lantern")
        || path.contains("glowstone")
        || path.contains("shroomlight")
        || path.contains("redstone_lamp_on")
        || path.contains("lava_")
        || path.contains("magma")
        || path.contains("ceiling_light")
        || path.contains("light_on")
        || path.contains("psd_side_light")
        || path.contains("lantern")
        || path.contains("torch")
        || path.ends_with("/beacon")
        || path.ends_with("/end_rod")
}
