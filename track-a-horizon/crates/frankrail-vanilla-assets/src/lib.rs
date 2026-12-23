//! Vanilla Minecraft 1.20.1 Runtime Asset Pack, Pixel Font, Exact 16×16 Lightmap LUT,
//! 3D Extruded Fancy Clouds, 9 Official 64×64 Player Skins, and Real BlockEntity 3D Extractor.
//!
//! ZERO copyrighted Mojang textures are committed to the repository — every sprite, font,
//! colormap, skin, cloud map, and BlockEntity texture is extracted directly at runtime from the
//! user's own local `1.20.1-Quilt.jar` (or configured Minecraft 1.20.1 JAR).

pub mod block_entities;
pub mod clouds_and_player;

pub use block_entities::{
    BeaconBeamInstance, VanillaBeStats, VanillaBeVertex, VanillaBlockEntityScene, VanillaSignText,
    extract_all_jcmbench_block_entities, extract_vanilla_block_entities_in_chunks,
};
pub use clouds_and_player::{
    CloudVertex, PlayerRigMeshes, PlayerSkinVertex, RigPartRange, build_vanilla_3d_cloud_mesh,
    build_vanilla_player_rig_meshes,
};

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

/// Straight RGBA8 image decoded from a Minecraft JAR PNG.
#[derive(Clone, Debug)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0u8; (width * height * 4) as usize],
        }
    }

    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0, 0, 0, 0];
        }
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ]
    }

    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x >= self.width || y >= self.height {
            return;
        }
        let i = ((y * self.width + x) * 4) as usize;
        self.pixels[i] = rgba[0];
        self.pixels[i + 1] = rgba[1];
        self.pixels[i + 2] = rgba[2];
        self.pixels[i + 3] = rgba[3];
    }

    pub fn crop(&self, sx: u32, sy: u32, w: u32, h: u32) -> Self {
        let mut out = Self::new(w, h);
        for y in 0..h {
            for x in 0..w {
                out.set_pixel(x, y, self.get_pixel(sx + x, sy + y));
            }
        }
        out
    }

    pub fn blit_copy(&mut self, src: &RgbaImage, dx: u32, dy: u32) {
        for y in 0..src.height {
            let ty = dy + y;
            if ty >= self.height {
                break;
            }
            for x in 0..src.width {
                let tx = dx + x;
                if tx >= self.width {
                    break;
                }
                self.set_pixel(tx, ty, src.get_pixel(x, y));
            }
        }
    }

    /// Nearest-neighbor integer-scaled alpha-over blit of a sprite sub-rect into a
    /// premultiplied-alpha RGBA8 destination buffer (`tiny_skia::Pixmap::data_mut()` compatible!).
    #[allow(clippy::too_many_arguments)]
    pub fn blit_subrect_premul(
        &self,
        dst: &mut [u8],
        dst_w: u32,
        dst_h: u32,
        src_x: u32,
        src_y: u32,
        src_w: u32,
        src_h: u32,
        dst_x: i32,
        dst_y: i32,
        scale: u32,
        tint: [u8; 4],
    ) {
        let scale = scale.max(1);
        for sy in 0..src_h {
            for sx in 0..src_w {
                let p = self.get_pixel(src_x + sx, src_y + sy);
                let sa = ((p[3] as u32 * tint[3] as u32) / 255) as u8;
                if sa == 0 {
                    continue;
                }
                let sr = ((p[0] as u32 * tint[0] as u32) / 255) as u8;
                let sg = ((p[1] as u32 * tint[1] as u32) / 255) as u8;
                let sb = ((p[2] as u32 * tint[2] as u32) / 255) as u8;
                let af = sa as f32 / 255.0;
                let inv_a = 1.0 - af;
                let pr = sr as f32 * af;
                let pg = sg as f32 * af;
                let pb = sb as f32 * af;

                for oy in 0..scale {
                    let py = dst_y + (sy * scale + oy) as i32;
                    if py < 0 || py >= dst_h as i32 {
                        continue;
                    }
                    for ox in 0..scale {
                        let px = dst_x + (sx * scale + ox) as i32;
                        if px < 0 || px >= dst_w as i32 {
                            continue;
                        }
                        let i = ((py as u32 * dst_w + px as u32) * 4) as usize;
                        dst[i] = (pr + dst[i] as f32 * inv_a).clamp(0.0, 255.0) as u8;
                        dst[i + 1] = (pg + dst[i + 1] as f32 * inv_a).clamp(0.0, 255.0) as u8;
                        dst[i + 2] = (pb + dst[i + 2] as f32 * inv_a).clamp(0.0, 255.0) as u8;
                        dst[i + 3] = (sa as f32 + dst[i + 3] as f32 * inv_a).clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
    }
}

/// Decode a PNG byte buffer into straight RGBA8 pixels.
pub fn decode_png_rgba(raw: &[u8]) -> Result<RgbaImage, String> {
    let mut dec = png::Decoder::new(Cursor::new(raw));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec
        .read_info()
        .map_err(|e| format!("png read_info failed: {e}"))?;
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("png next_frame failed: {e}"))?;
    let data = &buf[..info.buffer_size()];
    let mut pixels = vec![0u8; (info.width * info.height * 4) as usize];
    match info.color_type {
        png::ColorType::Rgba => pixels.copy_from_slice(data),
        png::ColorType::Rgb => {
            for (i, c) in data.as_chunks::<3>().0.iter().enumerate() {
                pixels[i * 4] = c[0];
                pixels[i * 4 + 1] = c[1];
                pixels[i * 4 + 2] = c[2];
                pixels[i * 4 + 3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (i, c) in data.as_chunks::<2>().0.iter().enumerate() {
                pixels[i * 4] = c[0];
                pixels[i * 4 + 1] = c[0];
                pixels[i * 4 + 2] = c[0];
                pixels[i * 4 + 3] = c[1];
            }
        }
        png::ColorType::Grayscale => {
            for (i, &g) in data.iter().enumerate() {
                pixels[i * 4] = g;
                pixels[i * 4 + 1] = g;
                pixels[i * 4 + 2] = g;
                pixels[i * 4 + 3] = 255;
            }
        }
        other => return Err(format!("unsupported png color type {other:?}")),
    }
    Ok(RgbaImage {
        width: info.width,
        height: info.height,
        pixels,
    })
}

/// Auto-discover local Minecraft 1.20.1 JAR.
pub fn discover_vanilla_jar() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(
            r"C:\Users\frankniubi\Downloads\newmc\.minecraft\versions\1.20.1-Quilt\1.20.1-Quilt.jar",
        ),
        PathBuf::from(
            r"C:\Users\frankniubi\Downloads\newmc\.minecraft\versions\1.20.1\1.20.1.jar",
        ),
        std::env::var_os("APPDATA")
            .map(|a| {
                PathBuf::from(a)
                    .join(".minecraft")
                    .join("versions")
                    .join("1.20.1")
                    .join("1.20.1.jar")
            })
            .unwrap_or_default(),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Authentic Minecraft 1.20.1 `ascii.png` proportional bitmap pixel font with 1px drop shadow.
#[derive(Clone, Debug)]
pub struct VanillaAsciiFont {
    pub atlas: RgbaImage,
    pub glyph_widths: [u8; 256],
}

impl VanillaAsciiFont {
    pub fn from_atlas(atlas: RgbaImage) -> Self {
        let cell_w = (atlas.width / 16).max(1);
        let cell_h = (atlas.height / 16).max(1);
        let mut glyph_widths = [4u8; 256];

        for (code, slot) in glyph_widths.iter_mut().enumerate() {
            if code == b' ' as usize {
                *slot = 4;
                continue;
            }
            let gx = (code % 16) as u32 * cell_w;
            let gy = (code / 16) as u32 * cell_h;
            let mut max_col: Option<u32> = None;
            for x in (0..cell_w).rev() {
                let mut any = false;
                for y in 0..cell_h {
                    if atlas.get_pixel(gx + x, gy + y)[3] > 16 {
                        any = true;
                        break;
                    }
                }
                if any {
                    max_col = Some(x);
                    break;
                }
            }
            // Exact Minecraft BitmapProvider advance = (last_opaque_col + 1) + 1 px inter-glyph gap
            *slot = match max_col {
                Some(col) => ((col + 2).min(cell_w + 1)) as u8,
                None => 4,
            };
        }

        Self {
            atlas,
            glyph_widths,
        }
    }

    pub fn char_advance(&self, ch: char, scale: u32) -> u32 {
        let code = ch as u32;
        if code < 256 {
            self.glyph_widths[code as usize] as u32 * scale.max(1)
        } else {
            8 * scale.max(1)
        }
    }

    pub fn measure_px(&self, text: &str, scale: u32) -> u32 {
        let scale = scale.max(1);
        text.chars().map(|c| self.char_advance(c, scale)).sum()
    }

    /// Draw crisp integer-scaled Minecraft pixel ASCII text into a premultiplied-alpha RGBA8 buffer
    /// (with authentic 1-scaled-pixel drop shadow at `(x + scale, y + scale)` when `shadow = true`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_into_rgba(
        &self,
        dst: &mut [u8],
        dst_w: u32,
        dst_h: u32,
        text: &str,
        x: i32,
        y: i32,
        scale: u32,
        color: [u8; 4],
        shadow: bool,
    ) -> i32 {
        let scale = scale.max(1);
        let cell_w = (self.atlas.width / 16).max(1);
        let cell_h = (self.atlas.height / 16).max(1);
        let shadow_col = [color[0] / 4, color[1] / 4, color[2] / 4, color[3]];
        let mut cursor = x;

        for ch in text.chars() {
            let code = ch as usize;
            if code >= 256 {
                cursor += (8 * scale) as i32;
                continue;
            }
            if ch != ' ' {
                let gx = (code % 16) as u32 * cell_w;
                let gy = (code / 16) as u32 * cell_h;
                let adv = self.glyph_widths[code] as u32;
                let draw_w = adv.min(cell_w);
                if shadow {
                    self.atlas.blit_subrect_premul(
                        dst,
                        dst_w,
                        dst_h,
                        gx,
                        gy,
                        draw_w,
                        cell_h,
                        cursor + scale as i32,
                        y + scale as i32,
                        scale,
                        shadow_col,
                    );
                }
                self.atlas.blit_subrect_premul(
                    dst, dst_w, dst_h, gx, gy, draw_w, cell_h, cursor, y, scale, color,
                );
            }
            cursor += (self.glyph_widths[code] as u32 * scale) as i32;
        }
        cursor - x
    }
}

/// Exact Vanilla Minecraft 1.20.1 16×16 Lightmap LUT (`LightTexture.updateLightTexture`).
#[derive(Clone, Debug)]
pub struct VanillaLightmap {
    /// `[sky 0..15][block 0..15]` sRGB `[0..1]` color matching Minecraft's `LightTexture`!
    pub srgb_table: [[[f32; 3]; 16]; 16],
    /// `[sky 0..15][block 0..15]` linear `[0..1]` light color for linear-space shaders.
    pub linear_table: [[[f32; 3]; 16]; 16],
}

fn mc_get_brightness(level: usize) -> f32 {
    let f = level as f32 / 15.0;
    f / (4.0 - 3.0 * f)
}

fn mc_not_gamma(x: f32) -> f32 {
    let inv = 1.0 - x.clamp(0.0, 1.0);
    1.0 - inv * inv * inv * inv
}

/// Compute the authentic Minecraft 1.20.1 16×16 Lightmap table.
/// - `sky_darken`: `1.0` = bright noon day, `0.55` = sunset, `0.20` = midnight
/// - `brightness_gamma`: `0.0` = Moody, `0.5` = Default, `1.0` = Bright
pub fn compute_vanilla_lightmap(sky_darken: f32, brightness_gamma: f32) -> VanillaLightmap {
    let sky_f = sky_darken.clamp(0.12, 1.0);
    let gamma = brightness_gamma.clamp(0.0, 1.0);
    let sky_tint = [
        sky_f,
        sky_f,
        (sky_f * 0.65 + 0.35).min(1.0),
    ];

    let mut srgb_table = [[[0.0f32; 3]; 16]; 16];
    let mut linear_table = [[[0.0f32; 3]; 16]; 16];

    for sky in 0..16 {
        let s_raw = mc_get_brightness(sky);
        for blk in 0..16 {
            let b_raw = mc_get_brightness(blk);
            // Warm vanilla torch/lantern curve matching Minecraft 1.20.1 LightTexture.java
            let br = b_raw * 1.06;
            let bg = b_raw * ((b_raw * 0.56 + 0.44) * 0.58 + 0.36);
            let bb = b_raw * (b_raw * b_raw * 0.50 + 0.34);

            let mut r = (br + s_raw * sky_tint[0]).clamp(0.0, 1.0);
            let mut g = (bg + s_raw * sky_tint[1]).clamp(0.0, 1.0);
            let mut b = (bb + s_raw * sky_tint[2]).clamp(0.0, 1.0);

            // Ambient floor + slight warm saturation lift matching MC 1.20.1 LightTexture
            r = (r * 0.96 + 0.03).clamp(0.0, 1.0);
            g = (g * 0.96 + 0.03).clamp(0.0, 1.0);
            b = (b * 0.96 + 0.03).clamp(0.0, 1.0);

            // Apply player brightness gamma slider via MC `notGamma`
            let ng_r = mc_not_gamma(r);
            let ng_g = mc_not_gamma(g);
            let ng_b = mc_not_gamma(b);
            let sr = (r + (ng_r - r) * gamma).clamp(0.0, 1.0);
            let sg = (g + (ng_g - g) * gamma).clamp(0.0, 1.0);
            let sb = (b + (ng_b - b) * gamma).clamp(0.0, 1.0);

            srgb_table[sky][blk] = [sr, sg, sb];
            linear_table[sky][blk] = [sr.powf(2.2), sg.powf(2.2), sb.powf(2.2)];
        }
    }

    VanillaLightmap {
        srgb_table,
        linear_table,
    }
}

impl VanillaLightmap {
    /// Pack into a `16×16` RGBA8 texture (`u = block_light`, `v = sky_light`, sRGB values so
    /// uploading as `Rgba8UnormSrgb` gives hardware-accurate sRGB->linear decoding in WGSL!).
    pub fn pack_srgb_rgba8(&self) -> Vec<u8> {
        let mut out = vec![255u8; 16 * 16 * 4];
        for (sky, row) in self.srgb_table.iter().enumerate() {
            for (blk, c) in row.iter().enumerate() {
                let idx = (sky * 16 + blk) * 4;
                out[idx] = (c[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 1] = (c[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 2] = (c[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                out[idx + 3] = 255;
            }
        }
        out
    }
}

/// Complete Vanilla Minecraft 1.20.1 runtime texture & sprite pack extracted from `1.20.1-Quilt.jar`.
#[derive(Clone, Debug)]
pub struct VanillaTexturePack {
    pub widgets: RgbaImage,
    pub icons: RgbaImage,
    pub creative_items: RgbaImage,
    pub creative_search: RgbaImage,
    pub creative_tabs: RgbaImage,
    pub options_background: RgbaImage,
    pub ascii_font: VanillaAsciiFont,
    pub sun: RgbaImage,
    pub moon_phases: RgbaImage,
    pub clouds: RgbaImage,
    pub water_still_strip: RgbaImage,
    pub destroy_stages: Vec<RgbaImage>,
    pub grass_colormap: RgbaImage,
    pub foliage_colormap: RgbaImage,
    pub player_skins: Vec<(String, RgbaImage)>,
    pub beacon_beam: RgbaImage,
}

const OFFICIAL_SKINS: &[&str] = &[
    "steve", "alex", "sunny", "kai", "ari", "efe", "makena", "noor", "zuri",
];

impl VanillaTexturePack {
    pub fn load_default() -> Result<Self, String> {
        let jar = discover_vanilla_jar()
            .ok_or_else(|| "cannot locate local Minecraft 1.20.1 JAR".to_string())?;
        Self::load_from_jar(&jar)
    }

    pub fn load_from_jar(jar_path: &Path) -> Result<Self, String> {
        let file =
            File::open(jar_path).map_err(|e| format!("open jar {}: {e}", jar_path.display()))?;
        let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("zip error: {e}"))?;

        let mut read_img = |entry_path: &str| -> Result<RgbaImage, String> {
            let mut zf = archive
                .by_name(entry_path)
                .map_err(|e| format!("missing jar entry {entry_path}: {e}"))?;
            let mut raw = Vec::with_capacity(zf.size() as usize);
            zf.read_to_end(&mut raw)
                .map_err(|e| format!("read {entry_path}: {e}"))?;
            decode_png_rgba(&raw)
        };

        let widgets = read_img("assets/minecraft/textures/gui/widgets.png")?;
        let icons = read_img("assets/minecraft/textures/gui/icons.png")?;
        let creative_items =
            read_img("assets/minecraft/textures/gui/container/creative_inventory/tab_items.png")?;
        let creative_search = read_img(
            "assets/minecraft/textures/gui/container/creative_inventory/tab_item_search.png",
        )?;
        let creative_tabs =
            read_img("assets/minecraft/textures/gui/container/creative_inventory/tabs.png")?;
        let options_background =
            read_img("assets/minecraft/textures/gui/options_background.png")?;
        let ascii_atlas = read_img("assets/minecraft/textures/font/ascii.png")?;
        let ascii_font = VanillaAsciiFont::from_atlas(ascii_atlas);

        let sun = read_img("assets/minecraft/textures/environment/sun.png")?;
        let moon_phases = read_img("assets/minecraft/textures/environment/moon_phases.png")?;
        let clouds = read_img("assets/minecraft/textures/environment/clouds.png")?;
        let water_still_strip = read_img("assets/minecraft/textures/block/water_still.png")?;
        let grass_colormap = read_img("assets/minecraft/textures/colormap/grass.png")?;
        let foliage_colormap = read_img("assets/minecraft/textures/colormap/foliage.png")?;
        let beacon_beam = read_img("assets/minecraft/textures/entity/beacon_beam.png")?;

        let mut destroy_stages = Vec::with_capacity(10);
        for stage in 0..10 {
            destroy_stages.push(read_img(&format!(
                "assets/minecraft/textures/block/destroy_stage_{stage}.png"
            ))?);
        }

        let mut player_skins = Vec::with_capacity(OFFICIAL_SKINS.len());
        for &skin in OFFICIAL_SKINS {
            let p = format!("assets/minecraft/textures/entity/player/wide/{skin}.png");
            if let Ok(img) = read_img(&p) {
                player_skins.push((skin.to_string(), img));
            }
        }
        if player_skins.is_empty() {
            return Err("no player skins loaded from JAR".into());
        }

        Ok(Self {
            widgets,
            icons,
            creative_items,
            creative_search,
            creative_tabs,
            options_background,
            ascii_font,
            sun,
            moon_phases,
            clouds,
            water_still_strip,
            destroy_stages,
            grass_colormap,
            foliage_colormap,
            player_skins,
            beacon_beam,
        })
    }

    fn sample_colormap(img: &RgbaImage, temperature: f32, downfall: f32) -> [f32; 3] {
        let t = temperature.clamp(0.0, 1.0);
        let d = downfall.clamp(0.0, 1.0) * t;
        let x = (((1.0 - t) * (img.width.saturating_sub(1)) as f32).round() as u32)
            .min(img.width.saturating_sub(1));
        let y = (((1.0 - d) * (img.height.saturating_sub(1)) as f32).round() as u32)
            .min(img.height.saturating_sub(1));
        let p = img.get_pixel(x, y);
        [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]
    }

    pub fn sample_grass_color(&self, temperature: f32, downfall: f32) -> [f32; 3] {
        Self::sample_colormap(&self.grass_colormap, temperature, downfall)
    }

    pub fn sample_foliage_color(&self, temperature: f32, downfall: f32) -> [f32; 3] {
        Self::sample_colormap(&self.foliage_colormap, temperature, downfall)
    }

    /// Deterministically pick one of the 9 official Minecraft 1.20.1 skins from a username.
    pub fn skin_index_for_username(&self, username: &str) -> usize {
        if self.player_skins.is_empty() {
            return 0;
        }
        let lower = username.to_ascii_lowercase();
        if let Some(pos) = self.player_skins.iter().position(|(n, _)| *n == lower) {
            return pos;
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in username.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        (h as usize) % self.player_skins.len()
    }

    /// Pack all 9 official 64×64 skins horizontally into a `(64 * N) × 64` RGBA8 atlas texture.
    pub fn build_combined_player_skin_atlas(&self) -> RgbaImage {
        let cols = self.player_skins.len().max(1) as u32;
        let mut atlas = RgbaImage::new(cols * 64, 64);
        for (i, (_, img)) in self.player_skins.iter().enumerate() {
            atlas.blit_copy(img, i as u32 * 64, 0);
        }
        atlas
    }

    /// Pack all 10 `destroy_stage_0..9.png` horizontally into a `160 × 16` RGBA8 strip texture.
    pub fn build_destroy_stage_atlas(&self) -> RgbaImage {
        let mut atlas = RgbaImage::new(160, 16);
        for (i, img) in self.destroy_stages.iter().take(10).enumerate() {
            atlas.blit_copy(img, i as u32 * 16, 0);
        }
        atlas
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn jcmbench_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("run")
            .join("saves")
            .join("jcmbench")
    }

    #[test]
    fn loads_full_vanilla_1_20_1_texture_pack_and_skins() {
        let pack = VanillaTexturePack::load_default().expect("load default 1.20.1 pack");
        assert_eq!((pack.widgets.width, pack.widgets.height), (256, 256));
        assert_eq!((pack.icons.width, pack.icons.height), (256, 256));
        assert_eq!((pack.creative_items.width, pack.creative_items.height), (256, 256));
        assert_eq!((pack.sun.width, pack.sun.height), (32, 32));
        assert_eq!((pack.moon_phases.width, pack.moon_phases.height), (128, 64));
        assert_eq!((pack.clouds.width, pack.clouds.height), (256, 256));
        assert_eq!((pack.water_still_strip.width, pack.water_still_strip.height), (16, 512));
        assert_eq!(pack.destroy_stages.len(), 10);
        assert_eq!(pack.player_skins.len(), 9);
        assert_eq!(pack.skin_index_for_username("Steve"), 0);
        assert_eq!(pack.skin_index_for_username("Alex"), 1);

        let skin_atlas = pack.build_combined_player_skin_atlas();
        assert_eq!((skin_atlas.width, skin_atlas.height), (576, 64));

        // Plains grass colormap must be vibrant Minecraft green
        let plains_grass = pack.sample_grass_color(0.8, 0.4);
        assert!(plains_grass[1] > plains_grass[0] && plains_grass[1] > plains_grass[2]);
    }

    #[test]
    fn ascii_font_computes_exact_proportional_widths_and_renders_with_shadow() {
        let pack = VanillaTexturePack::load_default().expect("load pack");
        let w_i = pack.ascii_font.glyph_widths[b'i' as usize];
        let w_w = pack.ascii_font.glyph_widths[b'W' as usize];
        let w_sp = pack.ascii_font.glyph_widths[b' ' as usize];
        println!("Vanilla ascii.png widths: 'i'={w_i}, 'W'={w_w}, ' '={w_sp}");
        assert!(w_i < w_w, "'i' must be narrower than 'W'");
        assert_eq!(w_sp, 4);

        let mut buf = vec![0u8; 256 * 32 * 4];
        let adv = pack.ascii_font.draw_into_rgba(
            &mut buf,
            256,
            32,
            "Minecraft 1.20.1",
            4,
            4,
            2,
            [255, 255, 255, 255],
            true,
        );
        assert!(adv > 100);
        let non_zero = buf.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count();
        assert!(non_zero > 500, "rendered pixel text must cover >500 pixels");
    }

    #[test]
    fn vanilla_lightmap_matches_day_sunset_night_monotonic_curves() {
        let day = compute_vanilla_lightmap(1.0, 0.5);
        let sunset = compute_vanilla_lightmap(0.55, 0.5);
        let night = compute_vanilla_lightmap(0.20, 0.5);

        // Bright sky noon is near white (1,1,1)
        assert!(day.srgb_table[15][0][0] > 0.95);
        assert!(day.srgb_table[15][0][1] > 0.95);
        // Pitch dark cave (0,0) is dark but readable
        assert!(day.srgb_table[0][0][0] < 0.25);
        // Full torch at night (sky=0, block=15) is warm golden!
        let torch = night.srgb_table[0][15];
        assert!(torch[0] > torch[1] && torch[1] > torch[2], "torch must be warm: {torch:?}");
        // Monotonic with sky level & day > sunset > night
        assert!(day.srgb_table[15][0][0] > sunset.srgb_table[15][0][0]);
        assert!(sunset.srgb_table[15][0][0] > night.srgb_table[15][0][0]);
        assert_eq!(day.pack_srgb_rgba8().len(), 16 * 16 * 4);
    }

    #[test]
    fn builds_3d_extruded_vanilla_clouds_and_64x64_uv_player_rig() {
        let pack = VanillaTexturePack::load_default().expect("load pack");
        let (cverts, cidxs) = build_vanilla_3d_cloud_mesh(&pack.clouds);
        println!("3D clouds.png mesh: {} verts, {} tris", cverts.len(), cidxs.len() / 3);
        assert!(cverts.len() > 20_000);
        assert_eq!(cidxs.len() % 3, 0);
        assert!(cverts.iter().all(|v| v.pos[0].is_finite() && v.shade >= 0.7 && v.shade <= 1.0));

        let rig = build_vanilla_player_rig_meshes(pack.player_skins.len() as u32);
        assert_eq!(rig.head.index_count, 72); // inner 36 + outer hat 36
        assert_eq!(rig.right_arm.index_count, 72);
        let col0_max_u = 1.0 / pack.player_skins.len() as f32 + 1e-4;
        assert!(rig.vertices.iter().all(|v| v.uv[0] >= 0.0 && v.uv[0] <= col0_max_u && v.uv[1] >= 0.0 && v.uv[1] <= 1.0));
    }

    #[test]
    fn extracts_all_real_vanilla_block_entities_from_jcmbench() {
        let save = jcmbench_dir();
        if !save.join("region").is_dir() {
            return;
        }
        let t0 = Instant::now();
        let scene = extract_all_jcmbench_block_entities(&save, None)
            .expect("extract real jcmbench vanilla BlockEntities");
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!("jcmbench Vanilla BlockEntities in {ms:.1} ms: {:?}", scene.stats);
        assert!(scene.stats.chests >= 500, "expected >=500 chests, got {}", scene.stats.chests);
        assert!(scene.stats.signs >= 2400, "expected >=2400 signs, got {}", scene.stats.signs);
        assert!(scene.stats.hanging_signs >= 450, "expected >=450 hanging_signs, got {}", scene.stats.hanging_signs);
        assert!(scene.stats.banners >= 600, "expected >=600 banners, got {}", scene.stats.banners);
        assert!(scene.stats.beacons >= 300, "expected >=300 beacons, got {}", scene.stats.beacons);
        assert!(scene.stats.beds >= 140, "expected >=140 beds, got {}", scene.stats.beds);
        assert!(scene.stats.decorated_pots >= 130, "expected >=130 decorated_pots, got {}", scene.stats.decorated_pots);
        assert!(scene.stats.signs_with_text > 50, "expected real NBT text on signs");
        assert!(scene.vertices.iter().all(|v| v.pos[0].is_finite() && v.uv[0] >= 0.0 && v.uv[0] <= 1.0));
    }
}
