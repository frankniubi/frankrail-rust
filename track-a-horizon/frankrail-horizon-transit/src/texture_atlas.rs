//! Runtime Local Minecraft 1.20.1 + MTR/JCM/LU/RU/mtrsignage Block Texture Atlas Builder.
//!
//! Reads real 16x16 (and HD mod) block PNGs strictly at runtime from the user's local Minecraft
//! and mod JARs (ZERO copyrighted assets committed to git!), packs them into a mipmapped
//! 2048x2048 RGBA8 sRGB `wgpu::Texture` (32x32 grid = 1,024 slots, 64x64 cell with 32x32 inner
//! tile + 16px clamped gutter for zero mipmap tile bleeding across all 5 mip levels), and provides
//! graceful procedural fallback tiles whenever a local JAR is absent.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const BLOCK_ATLAS_SIZE: u32 = 2048;
pub const BLOCK_ATLAS_GRID: u32 = 32; // 32 x 32 = 1,024 tile slots
pub const BLOCK_CELL_PX: u32 = BLOCK_ATLAS_SIZE / BLOCK_ATLAS_GRID; // 64 px
pub const BLOCK_INNER_PX: u32 = 32; // 32x32 crisp pixel tile
pub const BLOCK_GUTTER_PX: u32 = (BLOCK_CELL_PX - BLOCK_INNER_PX) / 2; // 16 px border each side
pub const BLOCK_ATLAS_MIPS: u32 = 5; // 2048 -> 1024 -> 512 -> 256 -> 128

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoxelRenderPass {
    Air,
    Opaque,
    Cutout,
    Translucent,
    TransitProp,
}

#[derive(Clone, Copy, Debug)]
pub struct BlockVisualSpec {
    pub top_uv: [f32; 4],
    pub bottom_uv: [f32; 4],
    pub side_uv: [f32; 4],
    pub tint: [f32; 4],
    pub pass: VoxelRenderPass,
    pub emissive: f32,
    pub light_emission: u8,
}

#[derive(Clone, Debug, Default)]
pub struct AtlasLoadStats {
    pub jars_scanned: usize,
    pub vanilla_textures_loaded: usize,
    pub modded_textures_loaded: usize,
    pub total_tiles_packed: usize,
    pub mip_levels: u32,
    pub atlas_size: u32,
    pub jar_paths: Vec<String>,
}

pub struct BlockTextureAtlas {
    /// Mip chain: mip[0] = 2048x2048 RGBA8, mip[1] = 1024x1024, ..., mip[4] = 128x128.
    pub mip_levels_rgba: Vec<(u32, Vec<u8>)>,
    /// Keyed by `"namespace:rel_path_without_ext"` (e.g. `"minecraft:stone"`, `"mtr:platform_uk_1"`).
    pub tile_slots: HashMap<String, u32>,
    /// Raw 32x32 inner tiles kept for compact contact-sheet preview rendering.
    raw_tiles: Vec<Vec<u8>>,
    pub stats: AtlasLoadStats,
    fallback_stone_slot: u32,
    fallback_white_slot: u32,
    fallback_glass_slot: u32,
}

/// Auto-discover local Minecraft 1.20.1 and MTR/JCM/LU/RU/mtrsignage JARs (read-only).
pub fn discover_local_jars(assets_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut jars = Vec::new();
    let mut push_if_file = |p: PathBuf| {
        if p.is_file() && !jars.contains(&p) {
            jars.push(p);
        }
    };

    // 1. Optional user-specified assets directory (can contain vanilla + mod JARs)
    if let Some(dir) = assets_dir {
        if dir.is_file() && dir.extension().is_some_and(|e| e == "jar") {
            push_if_file(dir.to_path_buf());
        } else if dir.is_dir()
            && let Ok(rd) = std::fs::read_dir(dir)
        {
            let mut found: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "jar"))
                .collect();
            found.sort();
            for p in found {
                push_if_file(p);
            }
        }
    }

    // 2. Local vanilla 1.20.1 JAR candidates (read-only!)
    let vanilla_candidates = [
        PathBuf::from(r"C:\Users\frankniubi\Downloads\newmc\.minecraft\versions\1.20.1-Quilt\1.20.1-Quilt.jar"),
        PathBuf::from(r"C:\Users\frankniubi\Downloads\newmc\.minecraft\versions\1.20.1\1.20.1.jar"),
    ];
    for vc in vanilla_candidates {
        push_if_file(vc);
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let ver_dir = PathBuf::from(appdata).join(".minecraft").join("versions");
        if let Ok(rd) = std::fs::read_dir(ver_dir) {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with("1.20.1") {
                    push_if_file(ent.path().join(format!("{name}.jar")));
                }
            }
        }
    }

    // 3. Local MTR / JCM / LU / RU / mtrsignage mod JARs (read-only!)
    let mut mod_dirs = vec![
        PathBuf::from(r"C:\Users\frankniubi\Downloads\mtr-optimize\jcm-accel\prodtest\mods"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("prodtest")
            .join("mods"),
    ];
    if let Ok(exe) = std::env::current_exe()
        && let Some(p) = exe.parent()
    {
        mod_dirs.push(p.join("mods"));
    }
    for md in mod_dirs {
        if let Ok(rd) = std::fs::read_dir(&md) {
            let mut found: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension().is_some_and(|e| e == "jar")
                        && {
                            let fname = p
                                .file_name()
                                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                                .unwrap_or_default();
                            fname.contains("mtr")
                                || fname.contains("jcm")
                                || fname.contains("london")
                                || fname.contains("russian")
                                || fname.contains("signage")
                        }
                })
                .collect();
            found.sort();
            for p in found {
                push_if_file(p);
            }
        }
    }

    jars
}

/// Decode a PNG byte buffer into `(width, height, rgba8_bytes)`.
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

/// Crop vertical animation strip to its first square frame and resample cleanly into 32x32 RGBA8.
fn normalize_tile_32(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let frame_h = if h > w && h % w == 0 { w } else { h };
    let dst_sz = BLOCK_INNER_PX as usize;
    let mut out = vec![0u8; dst_sz * dst_sz * 4];

    if w <= BLOCK_INNER_PX && frame_h <= BLOCK_INNER_PX {
        // Crisp nearest-neighbor upscale (e.g. 16x16 -> 32x32 exact 2x Minecraft pixel blocks!)
        for dy in 0..dst_sz {
            let sy = ((dy as u32 * frame_h) / BLOCK_INNER_PX).min(frame_h - 1) as usize;
            for dx in 0..dst_sz {
                let sx = ((dx as u32 * w) / BLOCK_INNER_PX).min(w - 1) as usize;
                let si = (sy * w as usize + sx) * 4;
                let di = (dy * dst_sz + dx) * 4;
                out[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
            }
        }
    } else {
        // Clean box-filter downsample for HD 64x64 / 128x128 mod textures
        let scale_x = w as f32 / BLOCK_INNER_PX as f32;
        let scale_y = frame_h as f32 / BLOCK_INNER_PX as f32;
        for dy in 0..dst_sz {
            let y0 = (dy as f32 * scale_y).floor() as usize;
            let y1 = (((dy + 1) as f32 * scale_y).ceil() as usize)
                .max(y0 + 1)
                .min(frame_h as usize);
            for dx in 0..dst_sz {
                let x0 = (dx as f32 * scale_x).floor() as usize;
                let x1 = (((dx + 1) as f32 * scale_x).ceil() as usize)
                    .max(x0 + 1)
                    .min(w as usize);
                let mut r = 0u32;
                let mut g = 0u32;
                let mut b = 0u32;
                let mut a = 0u32;
                let mut cnt = 0u32;
                for sy in y0..y1 {
                    for sx in x0..x1 {
                        let si = (sy * w as usize + sx) * 4;
                        r += rgba[si] as u32;
                        g += rgba[si + 1] as u32;
                        b += rgba[si + 2] as u32;
                        a += rgba[si + 3] as u32;
                        cnt += 1;
                    }
                }
                let di = (dy * dst_sz + dx) * 4;
                if cnt > 0 {
                    out[di] = (r / cnt) as u8;
                    out[di + 1] = (g / cnt) as u8;
                    out[di + 2] = (b / cnt) as u8;
                    out[di + 3] = (a / cnt) as u8;
                }
            }
        }
    }
    out
}

fn tint_tile(tile: &[u8], rgb: [u8; 3], alpha_override: Option<u8>) -> Vec<u8> {
    let mut out = tile.to_vec();
    for px in out.chunks_exact_mut(4) {
        px[0] = ((px[0] as u32 * rgb[0] as u32) / 255) as u8;
        px[1] = ((px[1] as u32 * rgb[1] as u32) / 255) as u8;
        px[2] = ((px[2] as u32 * rgb[2] as u32) / 255) as u8;
        if let Some(a) = alpha_override {
            px[3] = a;
        }
    }
    out
}

fn composite_tinted_overlay(base: &[u8], overlay: &[u8], tint: [u8; 3]) -> Vec<u8> {
    let mut out = base.to_vec();
    for (dst, ov) in out.chunks_exact_mut(4).zip(overlay.chunks_exact(4)) {
        let a = ov[3] as f32 / 255.0;
        if a > 0.01 {
            let or = (ov[0] as f32 * tint[0] as f32) / 255.0;
            let og = (ov[1] as f32 * tint[1] as f32) / 255.0;
            let ob = (ov[2] as f32 * tint[2] as f32) / 255.0;
            dst[0] = (or * a + dst[0] as f32 * (1.0 - a)).clamp(0.0, 255.0) as u8;
            dst[1] = (og * a + dst[1] as f32 * (1.0 - a)).clamp(0.0, 255.0) as u8;
            dst[2] = (ob * a + dst[2] as f32 * (1.0 - a)).clamp(0.0, 255.0) as u8;
            dst[3] = dst[3].max(ov[3]);
        }
    }
    out
}

fn make_procedural_tile(base_rgb: [u8; 3], alpha: u8, grid_border: bool) -> Vec<u8> {
    let sz = BLOCK_INNER_PX as usize;
    let mut out = vec![0u8; sz * sz * 4];
    for y in 0..sz {
        for x in 0..sz {
            let gx = x / 2;
            let gy = y / 2;
            let hash = ((gx.wrapping_mul(374761393) ^ gy.wrapping_mul(668265263)) & 15) as i32 - 8;
            let border = grid_border && (gx == 0 || gy == 0 || gx == 15 || gy == 15);
            let delta = if border { 18 } else { hash };
            let i = (y * sz + x) * 4;
            out[i] = (base_rgb[0] as i32 + delta).clamp(0, 255) as u8;
            out[i + 1] = (base_rgb[1] as i32 + delta).clamp(0, 255) as u8;
            out[i + 2] = (base_rgb[2] as i32 + delta).clamp(0, 255) as u8;
            out[i + 3] = if border { alpha.max(210) } else { alpha };
        }
    }
    out
}

/// Write a 32x32 tile into cell `(col, row)` of the 2048x2048 base atlas with 16px edge-clamped
/// gutters on all four sides (eliminates mipmap tile bleeding up to mip level 4!).
fn blit_tile_with_gutter(atlas: &mut [u8], slot: u32, tile32: &[u8]) {
    let col = slot % BLOCK_ATLAS_GRID;
    let row = slot / BLOCK_ATLAS_GRID;
    let cx0 = (col * BLOCK_CELL_PX) as usize;
    let cy0 = (row * BLOCK_CELL_PX) as usize;
    let aw = BLOCK_ATLAS_SIZE as usize;
    let gutter = BLOCK_GUTTER_PX as isize;
    let inner = BLOCK_INNER_PX as isize;

    for cy in 0..BLOCK_CELL_PX as usize {
        let sy = (cy as isize - gutter).clamp(0, inner - 1) as usize;
        for cx in 0..BLOCK_CELL_PX as usize {
            let sx = (cx as isize - gutter).clamp(0, inner - 1) as usize;
            let si = (sy * BLOCK_INNER_PX as usize + sx) * 4;
            let di = ((cy0 + cy) * aw + (cx0 + cx)) * 4;
            atlas[di..di + 4].copy_from_slice(&tile32[si..si + 4]);
        }
    }
}

/// Alpha-weighted 2x2 box downsample for crisp cutout leaves/glass and smooth mipmaps.
fn downsample_mip_alpha_weighted(src: &[u8], src_size: u32) -> (u32, Vec<u8>) {
    let dst_size = (src_size / 2).max(1);
    let mut dst = vec![0u8; (dst_size * dst_size * 4) as usize];
    let sw = src_size as usize;
    let dw = dst_size as usize;

    for dy in 0..dw {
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
            let di = (dy * dw + dx) * 4;
            dst[di] = (wr / wsum).clamp(0.0, 255.0) as u8;
            dst[di + 1] = (wg / wsum).clamp(0.0, 255.0) as u8;
            dst[di + 2] = (wb / wsum).clamp(0.0, 255.0) as u8;
            // Slight coverage boost keeps cutout leaves dense at mip levels 1..4
            let a_avg = asum * 0.25;
            dst[di + 3] = if a_avg > 80.0 && a_avg < 240.0 {
                (a_avg * 1.15).min(255.0) as u8
            } else {
                a_avg.clamp(0.0, 255.0) as u8
            };
        }
    }
    (dst_size, dst)
}

/// Curated priority list of vanilla 1.20.1 textures to guarantee all architectural, nature,
/// lighting, and glass blocks in `jcmbench` get packed first.
const PRIORITY_VANILLA_TEXTURES: &[&str] = &[
    "grass_block_top",
    "grass_block_side",
    "grass_block_side_overlay",
    "dirt",
    "coarse_dirt",
    "rooted_dirt",
    "podzol_top",
    "podzol_side",
    "mycelium_top",
    "mycelium_side",
    "stone",
    "smooth_stone",
    "smooth_stone_slab_side",
    "cobblestone",
    "mossy_cobblestone",
    "stone_bricks",
    "chiseled_stone_bricks",
    "cracked_stone_bricks",
    "mossy_stone_bricks",
    "calcite",
    "diorite",
    "polished_diorite",
    "andesite",
    "polished_andesite",
    "granite",
    "polished_granite",
    "deepslate",
    "deepslate_top",
    "polished_deepslate",
    "deepslate_tiles",
    "cracked_deepslate_tiles",
    "deepslate_bricks",
    "cracked_deepslate_bricks",
    "chiseled_deepslate",
    "cobbled_deepslate",
    "tuff",
    "smooth_basalt",
    "basalt_side",
    "basalt_top",
    "polished_basalt_side",
    "polished_basalt_top",
    "blackstone",
    "blackstone_top",
    "polished_blackstone",
    "polished_blackstone_bricks",
    "obsidian",
    "crying_obsidian",
    "bedrock",
    "mud",
    "packed_mud",
    "mud_bricks",
    "bricks",
    "clay",
    "sand",
    "red_sand",
    "sandstone",
    "sandstone_top",
    "smooth_sandstone",
    "gravel",
    "moss_block",
    "dripstone_block",
    "amethyst_block",
    "budding_amethyst",
    "snow",
    "ice",
    "packed_ice",
    "blue_ice",
    "quartz_block_top",
    "quartz_block_side",
    "quartz_block_bottom",
    "quartz_pillar",
    "quartz_pillar_top",
    "quartz_bricks",
    "chiseled_quartz_block",
    "prismarine",
    "prismarine_bricks",
    "dark_prismarine",
    "end_stone",
    "end_stone_bricks",
    "purpur_block",
    "purpur_pillar",
    "purpur_pillar_top",
    "oak_log",
    "oak_log_top",
    "stripped_oak_log",
    "stripped_oak_log_top",
    "oak_planks",
    "oak_leaves",
    "birch_log",
    "birch_log_top",
    "stripped_birch_log",
    "stripped_birch_log_top",
    "birch_planks",
    "birch_leaves",
    "spruce_log",
    "spruce_log_top",
    "stripped_spruce_log",
    "stripped_spruce_log_top",
    "spruce_planks",
    "spruce_leaves",
    "dark_oak_log",
    "dark_oak_log_top",
    "stripped_dark_oak_log",
    "stripped_dark_oak_log_top",
    "dark_oak_planks",
    "dark_oak_leaves",
    "jungle_log",
    "jungle_log_top",
    "jungle_planks",
    "jungle_leaves",
    "acacia_log",
    "acacia_log_top",
    "acacia_planks",
    "acacia_leaves",
    "cherry_log",
    "cherry_log_top",
    "cherry_planks",
    "cherry_leaves",
    "mangrove_log",
    "mangrove_log_top",
    "mangrove_planks",
    "mangrove_leaves",
    "bamboo_planks",
    "bamboo_block",
    "azalea_leaves",
    "flowering_azalea_leaves",
    "water_still",
    "lava_still",
    "glass",
    "tinted_glass",
    "white_stained_glass",
    "light_gray_stained_glass",
    "gray_stained_glass",
    "black_stained_glass",
    "blue_stained_glass",
    "light_blue_stained_glass",
    "cyan_stained_glass",
    "green_stained_glass",
    "lime_stained_glass",
    "yellow_stained_glass",
    "orange_stained_glass",
    "red_stained_glass",
    "pink_stained_glass",
    "magenta_stained_glass",
    "purple_stained_glass",
    "brown_stained_glass",
    "sea_lantern",
    "glowstone",
    "shroomlight",
    "lantern",
    "soul_lantern",
    "beacon",
    "magma",
    "redstone_lamp",
    "redstone_lamp_on",
    "pearlescent_froglight_top",
    "pearlescent_froglight_side",
    "ochre_froglight_top",
    "ochre_froglight_side",
    "verdant_froglight_top",
    "verdant_froglight_side",
    "iron_bars",
    "iron_block",
    "gold_block",
    "diamond_block",
    "emerald_block",
    "lapis_block",
    "redstone_block",
    "coal_block",
    "netherite_block",
    "raw_iron_block",
    "raw_copper_block",
    "raw_gold_block",
    "copper_block",
    "exposed_copper",
    "weathered_copper",
    "oxidized_copper",
    "cut_copper",
    "exposed_cut_copper",
    "weathered_cut_copper",
    "oxidized_cut_copper",
    "white_concrete",
    "light_gray_concrete",
    "gray_concrete",
    "black_concrete",
    "blue_concrete",
    "light_blue_concrete",
    "cyan_concrete",
    "green_concrete",
    "lime_concrete",
    "yellow_concrete",
    "orange_concrete",
    "red_concrete",
    "pink_concrete",
    "magenta_concrete",
    "purple_concrete",
    "brown_concrete",
    "terracotta",
    "white_terracotta",
    "light_gray_terracotta",
    "gray_terracotta",
    "black_terracotta",
    "blue_terracotta",
    "light_blue_terracotta",
    "cyan_terracotta",
    "green_terracotta",
    "lime_terracotta",
    "yellow_terracotta",
    "orange_terracotta",
    "red_terracotta",
    "pink_terracotta",
    "brown_terracotta",
    "purple_terracotta",
    "white_wool",
    "light_gray_wool",
    "gray_wool",
    "black_wool",
    "blue_wool",
    "light_blue_wool",
    "cyan_wool",
    "green_wool",
    "lime_wool",
    "yellow_wool",
    "orange_wool",
    "red_wool",
    "pink_wool",
    "purple_wool",
    "brown_wool",
    "coal_ore",
    "iron_ore",
    "copper_ore",
    "gold_ore",
    "lapis_ore",
    "redstone_ore",
    "diamond_ore",
    "emerald_ore",
    "deepslate_coal_ore",
    "deepslate_iron_ore",
    "deepslate_copper_ore",
    "deepslate_gold_ore",
    "deepslate_lapis_ore",
    "deepslate_redstone_ore",
    "deepslate_diamond_ore",
    "bookshelf",
    "oak_door_top",
    "oak_door_bottom",
    "iron_door_top",
    "iron_door_bottom",
    "red_mushroom_block",
    "brown_mushroom_block",
    "mushroom_stem",
    "sponge",
    "hay_block_top",
    "hay_block_side",
    "melon_side",
    "melon_top",
    "pumpkin_side",
    "pumpkin_top",
    "bone_block_side",
    "bone_block_top",
    "netherrack",
    "nether_bricks",
    "soul_sand",
    "soul_soil",
    "anvil",
    "furnace_front",
    "furnace_side",
    "furnace_top",
    "crafting_table_top",
    "crafting_table_side",
    "barrel_side",
    "barrel_top",
    "lectern_top",
    "cauldron_side",
    "chain",
];

impl BlockTextureAtlas {
    /// Load real block textures directly from local Minecraft + Mod JARs into a 2048x2048 mipmapped
    /// atlas, with graceful procedural fallbacks when JARs are unavailable.
    pub fn load(assets_dir: Option<&Path>) -> Self {
        let jars = discover_local_jars(assets_dir);
        let max_slots = (BLOCK_ATLAS_GRID * BLOCK_ATLAS_GRID) as usize;
        let mut base_atlas = vec![0u8; (BLOCK_ATLAS_SIZE * BLOCK_ATLAS_SIZE * 4) as usize];
        let mut tile_slots: HashMap<String, u32> = HashMap::new();
        let mut raw_tiles: Vec<Vec<u8>> = Vec::new();
        let mut stats = AtlasLoadStats {
            mip_levels: BLOCK_ATLAS_MIPS,
            atlas_size: BLOCK_ATLAS_SIZE,
            ..Default::default()
        };

        let push_tile = |base_atlas: &mut [u8],
                         tile_slots: &mut HashMap<String, u32>,
                         raw_tiles: &mut Vec<Vec<u8>>,
                         key: String,
                         tile32: Vec<u8>|
         -> Option<u32> {
            if let Some(&existing) = tile_slots.get(&key) {
                return Some(existing);
            }
            if raw_tiles.len() >= max_slots {
                return None;
            }
            let slot = raw_tiles.len() as u32;
            blit_tile_with_gutter(base_atlas, slot, &tile32);
            raw_tiles.push(tile32);
            tile_slots.insert(key, slot);
            Some(slot)
        };

        // Procedural fallback slots 0, 1, 2 (always present even with zero JARs!)
        let fallback_stone_slot = push_tile(
            &mut base_atlas,
            &mut tile_slots,
            &mut raw_tiles,
            "__fallback__:stone".into(),
            make_procedural_tile([148, 152, 156], 255, false),
        )
        .unwrap();
        let fallback_white_slot = push_tile(
            &mut base_atlas,
            &mut tile_slots,
            &mut raw_tiles,
            "__fallback__:white".into(),
            make_procedural_tile([224, 226, 230], 255, false),
        )
        .unwrap();
        let fallback_glass_slot = push_tile(
            &mut base_atlas,
            &mut tile_slots,
            &mut raw_tiles,
            "__fallback__:glass".into(),
            make_procedural_tile([180, 218, 240], 110, true),
        )
        .unwrap();

        let mut raw_named: HashMap<String, Vec<u8>> = HashMap::new();

        for jar_path in &jars {
            let Ok(file) = std::fs::File::open(jar_path) else {
                continue;
            };
            let Ok(mut archive) = zip::ZipArchive::new(file) else {
                continue;
            };
            stats.jars_scanned += 1;
            stats.jar_paths.push(jar_path.display().to_string());

            // Collect block texture entry indices first
            let mut entries: Vec<(usize, String, String)> = Vec::new();
            for i in 0..archive.len() {
                let Ok(entry) = archive.by_index(i) else {
                    continue;
                };
                let Ok(name_cow) = entry.name() else {
                    continue;
                };
                let name = name_cow.into_owned();
                if !name.starts_with("assets/") || !name.ends_with(".png") {
                    continue;
                }
                let Some(rest) = name.strip_prefix("assets/") else {
                    continue;
                };
                let Some((ns, tail)) = rest.split_once("/textures/block/") else {
                    continue;
                };
                if tail.starts_with("flowers/")
                    || tail.starts_with("door_tile_entity_migration/")
                    || tail.starts_with("sounds/")
                {
                    continue;
                }
                let rel = tail.trim_end_matches(".png").to_string();
                entries.push((i, ns.to_string(), rel));
            }

            // For vanilla JAR, load priority textures first so we never run out of slots on rare blocks
            entries.sort_by(|a, b| {
                let pa = if a.1 == "minecraft" {
                    PRIORITY_VANILLA_TEXTURES
                        .iter()
                        .position(|&k| k == a.2)
                        .unwrap_or(10_000)
                } else {
                    0
                };
                let pb = if b.1 == "minecraft" {
                    PRIORITY_VANILLA_TEXTURES
                        .iter()
                        .position(|&k| k == b.2)
                        .unwrap_or(10_000)
                } else {
                    0
                };
                pa.cmp(&pb).then_with(|| a.2.cmp(&b.2))
            });

            for (idx, ns, rel) in entries {
                // Keep headroom so all priority vanilla + ALL mod textures + composited grass fit cleanly
                if ns == "minecraft"
                    && !PRIORITY_VANILLA_TEXTURES.contains(&rel.as_str())
                    && raw_tiles.len() >= 520
                {
                    continue;
                }
                if raw_tiles.len() >= max_slots.saturating_sub(4) {
                    break;
                }
                let key = format!("{ns}:{rel}");
                if tile_slots.contains_key(&key) {
                    continue;
                }
                let Ok(mut entry) = archive.by_index(idx) else {
                    continue;
                };
                let mut bytes = Vec::with_capacity(entry.size() as usize);
                if entry.read_to_end(&mut bytes).is_err() {
                    continue;
                }
                let Some((w, h, rgba)) = decode_png_rgba(&bytes) else {
                    continue;
                };
                let mut tile32 = normalize_tile_32(w, h, &rgba);

                // Keep raw copy of grass_block_side & overlay for authentic Minecraft grass compositing
                if key == "minecraft:grass_block_side" || key == "minecraft:grass_block_side_overlay"
                {
                    raw_named.insert(key.clone(), tile32.clone());
                }

                // Authentic Minecraft Overworld biome tinting for grayscale foliage/grass/water
                tile32 = match key.as_str() {
                    "minecraft:grass_block_top" => tint_tile(&tile32, [124, 189, 107], None),
                    "minecraft:oak_leaves"
                    | "minecraft:jungle_leaves"
                    | "minecraft:acacia_leaves"
                    | "minecraft:mangrove_leaves" => tint_tile(&tile32, [96, 166, 70], None),
                    "minecraft:dark_oak_leaves" => tint_tile(&tile32, [78, 140, 56], None),
                    "minecraft:birch_leaves" => tint_tile(&tile32, [128, 170, 86], None),
                    "minecraft:spruce_leaves" => tint_tile(&tile32, [92, 148, 92], None),
                    "minecraft:water_still" => tint_tile(&tile32, [63, 128, 232], Some(182)),
                    _ => tile32,
                };

                if push_tile(&mut base_atlas, &mut tile_slots, &mut raw_tiles, key, tile32).is_some()
                {
                    if ns == "minecraft" {
                        stats.vanilla_textures_loaded += 1;
                    } else {
                        stats.modded_textures_loaded += 1;
                    }
                }
            }
        }

        // Composite authentic green-tinted Minecraft grass side overlay onto dirt grass side!
        if let (Some(base), Some(ov)) = (
            raw_named.get("minecraft:grass_block_side"),
            raw_named.get("minecraft:grass_block_side_overlay"),
        ) {
            let composited = composite_tinted_overlay(base, ov, [124, 189, 107]);
            let _ = push_tile(
                &mut base_atlas,
                &mut tile_slots,
                &mut raw_tiles,
                "minecraft:grass_block_side_composited".into(),
                composited,
            );
        }

        stats.total_tiles_packed = raw_tiles.len();

        // Generate 5 alpha-weighted mip levels (2048 -> 1024 -> 512 -> 256 -> 128)
        let mut mip_levels_rgba = Vec::with_capacity(BLOCK_ATLAS_MIPS as usize);
        mip_levels_rgba.push((BLOCK_ATLAS_SIZE, base_atlas));
        for _ in 1..BLOCK_ATLAS_MIPS {
            let (prev_sz, prev_buf) = mip_levels_rgba.last().unwrap();
            let next = downsample_mip_alpha_weighted(prev_buf, *prev_sz);
            mip_levels_rgba.push(next);
        }

        Self {
            mip_levels_rgba,
            tile_slots,
            raw_tiles,
            stats,
            fallback_stone_slot,
            fallback_white_slot,
            fallback_glass_slot,
        }
    }

    /// Return inset normalized UV rect `[u0, v0, u1, v1]` for `slot` inside the 2048x2048 atlas.
    pub fn slot_uv(&self, slot: u32) -> [f32; 4] {
        let col = slot % BLOCK_ATLAS_GRID;
        let row = slot / BLOCK_ATLAS_GRID;
        let inv = 1.0 / (BLOCK_ATLAS_SIZE as f32);
        let x0 = (col * BLOCK_CELL_PX + BLOCK_GUTTER_PX) as f32 + 0.5;
        let y0 = (row * BLOCK_CELL_PX + BLOCK_GUTTER_PX) as f32 + 0.5;
        let x1 = (col * BLOCK_CELL_PX + BLOCK_GUTTER_PX + BLOCK_INNER_PX) as f32 - 0.5;
        let y1 = (row * BLOCK_CELL_PX + BLOCK_GUTTER_PX + BLOCK_INNER_PX) as f32 - 0.5;
        [x0 * inv, y0 * inv, x1 * inv, y1 * inv]
    }

    fn find_slot(&self, candidates: &[&str], fallback: u32) -> u32 {
        for c in candidates {
            if let Some(&slot) = self.tile_slots.get(*c) {
                return slot;
            }
        }
        fallback
    }

    /// Upload all 5 mip levels into a crisp `wgpu::Texture` (Rgba8UnormSrgb).
    pub fn upload_wgpu(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::Texture {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frankrail-block-texture-atlas"),
            size: wgpu::Extent3d {
                width: BLOCK_ATLAS_SIZE,
                height: BLOCK_ATLAS_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: self.mip_levels_rgba.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        for (mip_idx, (sz, rgba)) in self.mip_levels_rgba.iter().enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: mip_idx as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(sz * 4),
                    rows_per_image: Some(*sz),
                },
                wgpu::Extent3d {
                    width: *sz,
                    height: *sz,
                    depth_or_array_layers: 1,
                },
            );
        }
        tex
    }

    /// Save a clean tightly-packed contact sheet of the loaded real vanilla + MTR/JCM/LU/RU tiles
    /// for visual inspection (`render_block_atlas.png`).
    pub fn save_preview_png(&self, out_path: &Path) -> std::io::Result<()> {
        let tiles = &self.raw_tiles;
        let count = tiles.len().max(1);
        let cols = (count as f64).sqrt().ceil() as u32;
        let rows = (count as u32).div_ceil(cols);
        let cell = BLOCK_INNER_PX + 2; // 1px subtle dark grid separator
        let w = cols * cell;
        let h = rows * cell;
        let mut rgba = vec![18u8; (w * h * 4) as usize];
        for px in rgba.chunks_exact_mut(4) {
            px[0] = 18;
            px[1] = 22;
            px[2] = 28;
            px[3] = 255;
        }
        for (idx, tile) in tiles.iter().enumerate() {
            let c = (idx as u32) % cols;
            let r = (idx as u32) / cols;
            let ox = (c * cell + 1) as usize;
            let oy = (r * cell + 1) as usize;
            for ty in 0..BLOCK_INNER_PX as usize {
                for tx in 0..BLOCK_INNER_PX as usize {
                    let si = (ty * BLOCK_INNER_PX as usize + tx) * 4;
                    let di = ((oy + ty) * w as usize + (ox + tx)) * 4;
                    let a = tile[si + 3] as f32 / 255.0;
                    rgba[di] = (tile[si] as f32 * a + 24.0 * (1.0 - a)) as u8;
                    rgba[di + 1] = (tile[si + 1] as f32 * a + 28.0 * (1.0 - a)) as u8;
                    rgba[di + 2] = (tile[si + 2] as f32 * a + 36.0 * (1.0 - a)) as u8;
                    rgba[di + 3] = 255;
                }
            }
        }
        let file = std::fs::File::create(out_path)?;
        let bw = std::io::BufWriter::new(file);
        let mut enc = png::Encoder::new(bw, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header()?;
        writer.write_image_data(&rgba)?;
        Ok(())
    }

    /// Resolve per-face texture UVs, render pass, tint, and emissive/light level for ANY vanilla
    /// or FrankRail modded block ID (including all 133 registered modded blocks!).
    pub fn resolve_block(&self, name: &str) -> BlockVisualSpec {
        let short = name.strip_prefix("minecraft:").unwrap_or(name);

        // 1. Air & non-rendered invisible / non-solid flora clutter
        if matches!(
            short,
            "air"
                | "cave_air"
                | "void_air"
                | "barrier"
                | "structure_void"
                | "short_grass"
                | "tall_grass"
                | "grass"
                | "fern"
                | "large_fern"
                | "seagrass"
                | "tall_seagrass"
                | "kelp"
                | "kelp_plant"
                | "vine"
                | "cave_vines"
                | "cave_vines_plant"
                | "glow_lichen"
                | "cobweb"
                | "dead_bush"
                | "dandelion"
                | "poppy"
                | "blue_orchid"
                | "allium"
                | "azure_bluet"
                | "red_tulip"
                | "orange_tulip"
                | "white_tulip"
                | "pink_tulip"
                | "oxeye_daisy"
                | "cornflower"
                | "lily_of_the_valley"
                | "sunflower"
                | "lilac"
                | "rose_bush"
                | "peony"
                | "big_dripleaf"
                | "big_dripleaf_stem"
                | "small_dripleaf"
                | "pointed_dripstone"
                | "amethyst_cluster"
                | "large_amethyst_bud"
                | "medium_amethyst_bud"
                | "small_amethyst_bud"
                | "redstone_wire"
                | "comparator"
                | "repeater"
                | "lever"
                | "rail"
                | "powered_rail"
                | "detector_rail"
                | "activator_rail"
                | "torch"
                | "wall_torch"
                | "soul_torch"
                | "soul_wall_torch"
                | "redstone_torch"
                | "redstone_wall_torch"
        ) || short.ends_with("_button")
            || short.ends_with("_pressure_plate")
            || short.ends_with("_sign")
            || short.ends_with("_hanging_sign")
            || short.ends_with("_sapling")
        {
            let light = match short {
                "torch" | "wall_torch" => 14,
                "soul_torch" | "soul_wall_torch" => 10,
                "glow_lichen" => 7,
                _ => 0,
            };
            return BlockVisualSpec {
                top_uv: [0.0; 4],
                bottom_uv: [0.0; 4],
                side_uv: [0.0; 4],
                tint: [1.0; 4],
                pass: VoxelRenderPass::Air,
                emissive: 0.0,
                light_emission: light,
            };
        }
        if short == "light" {
            return BlockVisualSpec {
                top_uv: [0.0; 4],
                bottom_uv: [0.0; 4],
                side_uv: [0.0; 4],
                tint: [1.0; 4],
                pass: VoxelRenderPass::Air,
                emissive: 0.0,
                light_emission: 15,
            };
        }

        // 2. Modded blocks across ALL 8 namespaces (using real JAR textures + FrankRail metadata!)
        if !name.starts_with("minecraft:") {
            let meta_light = horizon_world::frankrail_blocks::lookup(name)
                .map(|m| m.light_emission)
                .unwrap_or(0);
            let mod_short = name.split(':').nth(1).unwrap_or(name);

            if matches!(
                name,
                "mtr:rail" | "mtr:boat_node" | "mtr:airplane_node" | "jsblock:light_block"
            ) {
                return BlockVisualSpec {
                    top_uv: [0.0; 4],
                    bottom_uv: [0.0; 4],
                    side_uv: [0.0; 4],
                    tint: [1.0; 4],
                    pass: VoxelRenderPass::Air,
                    emissive: 0.0,
                    light_emission: meta_light,
                };
            }

            // Dynamic/slim transit props rendered via dedicated GPU instanced / PIDS passes
            if mod_short.contains("glass_fence")
                || mod_short.contains("apg_")
                || mod_short.contains("psd_glass")
                || mod_short.contains("psd_door")
                || mod_short.contains("escalator")
                || mod_short.contains("pids")
                || mod_short.contains("departure_timer")
                || mod_short.contains("railway_sign")
                || mod_short.contains("route_sign")
                || mod_short.contains("ticket_barrier")
                || mod_short.contains("ticket_machine")
                || mod_short.contains("ticket_processor")
                || mod_short.contains("lift_door")
                || mod_short.contains("station_name_wall")
                || mod_short.contains("station_name_entrance")
                || mod_short.contains("station_name_tall_wall")
                || mod_short.contains("station_name_tall_standing")
                || mod_short.contains("destination_station_sign")
                || mod_short == "exit_board"
                || mod_short == "exit_sign"
                || mod_short == "road_sign"
            {
                return BlockVisualSpec {
                    top_uv: [0.0; 4],
                    bottom_uv: [0.0; 4],
                    side_uv: [0.0; 4],
                    tint: [1.0; 4],
                    pass: VoxelRenderPass::TransitProp,
                    emissive: 0.0,
                    light_emission: meta_light,
                };
            }

            // Solid architectural modded blocks meshed directly into the textured voxel world!
            let (top_s, bot_s, side_s, em) = match name {
                "mtr:platform" | "mtr:platform_slab" => (
                    self.find_slot(&["mtr:platform_hk_1", "mtr:platform_hk_2"], self.fallback_white_slot),
                    self.find_slot(&["minecraft:smooth_stone", "mtr:metal"], self.fallback_stone_slot),
                    self.find_slot(&["minecraft:smooth_stone", "mtr:metal"], self.fallback_stone_slot),
                    0.0,
                ),
                "mtr:platform_uk_1" | "mtr:platform_uk_1_slab" => (
                    self.find_slot(&["mtr:platform_uk_1"], self.fallback_white_slot),
                    self.find_slot(&["minecraft:coal_block", "minecraft:polished_deepslate"], self.fallback_stone_slot),
                    self.find_slot(&["minecraft:coal_block", "minecraft:polished_deepslate"], self.fallback_stone_slot),
                    0.0,
                ),
                "mtr:platform_na_1" | "mtr:platform_na_1_indented" | "mtr:platform_na_1_slab" => (
                    self.find_slot(&["mtr:platform_na_1"], self.fallback_white_slot),
                    self.find_slot(&["minecraft:smooth_stone"], self.fallback_stone_slot),
                    self.find_slot(&["minecraft:smooth_stone"], self.fallback_stone_slot),
                    0.0,
                ),
                "mtr:platform_na_2" => (
                    self.find_slot(&["mtr:platform_na_2"], self.fallback_white_slot),
                    self.find_slot(&["minecraft:smooth_stone"], self.fallback_stone_slot),
                    self.find_slot(&["minecraft:smooth_stone"], self.fallback_stone_slot),
                    0.0,
                ),
                "londonunderground:platform_tfl_1" => (
                    self.find_slot(&["londonunderground:tube_platforms/platform", "mtr:platform_uk_1"], self.fallback_white_slot),
                    self.find_slot(&["londonunderground:tube_platforms/platform_edge", "minecraft:smooth_stone"], self.fallback_stone_slot),
                    self.find_slot(&["londonunderground:tube_platforms/platform_edge", "minecraft:smooth_stone"], self.fallback_stone_slot),
                    0.0,
                ),
                "mtr:marble_sandy" => {
                    let s = self.find_slot(&["mtr:rock_2", "minecraft:calcite"], self.fallback_white_slot);
                    (s, s, s, 0.0)
                }
                "mtr:marble_blue" => {
                    let s = self.find_slot(&["mtr:rock_1", "minecraft:polished_andesite"], self.fallback_stone_slot);
                    (s, s, s, 0.0)
                }
                "mtr:metal" | "mtr:metal_slab" | "mtr:station_color_metal" => {
                    let s = self.find_slot(&["mtr:metal", "minecraft:iron_block"], self.fallback_white_slot);
                    (s, s, s, 0.0)
                }
                "mtr:ceiling_light" | "mtr:ceiling" | "jsblock:spot_lamp" => {
                    let s = self.find_slot(&["mtr:white", "minecraft:sea_lantern"], self.fallback_white_slot);
                    (s, s, s, 1.0)
                }
                "mtr:ceiling_no_light" => {
                    let s = self.find_slot(&["mtr:metal", "minecraft:smooth_stone"], self.fallback_white_slot);
                    (s, s, s, 0.0)
                }
                "mtr:station_color_dark_prismarine" => {
                    let s = self.find_slot(&["mtr:station_color_dark_prismarine", "minecraft:dark_prismarine"], self.fallback_stone_slot);
                    (s, s, s, 0.0)
                }
                "mtr:station_color_smooth_quartz" => {
                    let s = self.find_slot(&["minecraft:quartz_block_bottom", "minecraft:calcite"], self.fallback_white_slot);
                    (s, s, s, 0.0)
                }
                "mtr:station_color_concrete" => {
                    let s = self.find_slot(&["minecraft:white_concrete"], self.fallback_white_slot);
                    (s, s, s, 0.0)
                }
                "mtr:station_color_cracked_stone_bricks" => {
                    let s = self.find_slot(&["minecraft:cracked_stone_bricks"], self.fallback_stone_slot);
                    (s, s, s, 0.0)
                }
                "mtr:psd_top" => {
                    let s = self.find_slot(&["mtr:psd_top", "mtr:metal"], self.fallback_white_slot);
                    (s, s, s, 0.25)
                }
                "mtr:tactile_map" => {
                    let s = self.find_slot(&["mtr:tactile_map", "mtr:metal"], self.fallback_white_slot);
                    (s, s, s, 0.15)
                }
                "mtr:rubbish_bin_1" => {
                    let s = self.find_slot(&["mtr:rubbish", "mtr:metal"], self.fallback_stone_slot);
                    (s, s, s, 0.0)
                }
                "mtr:clock" => {
                    let s = self.find_slot(&["mtr:clock_face", "mtr:metal"], self.fallback_white_slot);
                    (s, s, s, 0.4)
                }
                "mtr:logo" => {
                    let s = self.find_slot(&["mtr:sign/logo", "mtr:metal"], self.fallback_white_slot);
                    (s, s, s, 0.3)
                }
                "mtr:station_name_tall_block" | "mtr:station_name_tall_block_double_sided" => {
                    let s = self.find_slot(&["mtr:station_name_tall", "mtr:metal"], self.fallback_white_slot);
                    (s, s, s, 0.35)
                }
                "jsblock:mtr_stairs" => {
                    let s = self.find_slot(&["jsblock:mtr_stairs_1", "minecraft:polished_andesite"], self.fallback_stone_slot);
                    (s, s, s, 0.0)
                }
                "mtr:lift_buttons_1" => {
                    let s = self.find_slot(&["mtr:lift_button", "mtr:metal"], self.fallback_white_slot);
                    (s, s, s, 0.25)
                }
                "mtr:train_sensor" | "mtr:train_schedule_sensor" | "mtr:train_announcer" => {
                    let s = self.find_slot(&["mtr:train_sensor_on", "mtr:train_announcer", "mtr:metal"], self.fallback_stone_slot);
                    (s, s, s, 0.2)
                }
                _ => {
                    let direct = self.tile_slots.get(name).copied();
                    let s = direct.unwrap_or_else(|| {
                        if mod_short.contains("lift") || mod_short.contains("metal") || mod_short.contains("pole") {
                            self.find_slot(&["mtr:metal", "minecraft:iron_block"], self.fallback_white_slot)
                        } else {
                            self.find_slot(&["minecraft:polished_andesite", "mtr:metal"], self.fallback_stone_slot)
                        }
                    });
                    (s, s, s, if meta_light >= 10 { 0.8 } else { 0.0 })
                }
            };
            return BlockVisualSpec {
                top_uv: self.slot_uv(top_s),
                bottom_uv: self.slot_uv(bot_s),
                side_uv: self.slot_uv(side_s),
                tint: [1.0, 1.0, 1.0, 1.0],
                pass: VoxelRenderPass::Opaque,
                emissive: em,
                light_emission: meta_light,
            };
        }

        // 3. Translucent vanilla blocks (water, stained glass, ice)
        if short == "water" || short == "bubble_column" {
            let s = self.find_slot(&["minecraft:water_still"], self.fallback_glass_slot);
            return BlockVisualSpec {
                top_uv: self.slot_uv(s),
                bottom_uv: self.slot_uv(s),
                side_uv: self.slot_uv(s),
                tint: [1.0, 1.0, 1.0, 0.72],
                pass: VoxelRenderPass::Translucent,
                emissive: 0.0,
                light_emission: 0,
            };
        }
        if short == "ice" {
            let s = self.find_slot(&["minecraft:ice"], self.fallback_glass_slot);
            return BlockVisualSpec {
                top_uv: self.slot_uv(s),
                bottom_uv: self.slot_uv(s),
                side_uv: self.slot_uv(s),
                tint: [1.0, 1.0, 1.0, 0.72],
                pass: VoxelRenderPass::Translucent,
                emissive: 0.0,
                light_emission: 0,
            };
        }
        if short.contains("stained_glass") || short == "tinted_glass" {
            let base_key = format!("minecraft:{}", short.trim_end_matches("_pane"));
            let s = self.find_slot(&[&base_key, "minecraft:glass"], self.fallback_glass_slot);
            return BlockVisualSpec {
                top_uv: self.slot_uv(s),
                bottom_uv: self.slot_uv(s),
                side_uv: self.slot_uv(s),
                tint: [1.0, 1.0, 1.0, 0.56],
                pass: VoxelRenderPass::Translucent,
                emissive: 0.0,
                light_emission: 0,
            };
        }

        // 4. Cutout vanilla blocks (leaves, clear glass, iron bars, lantern, beacon)
        if short.ends_with("_leaves") {
            let k = format!("minecraft:{short}");
            let s = self.find_slot(&[&k, "minecraft:oak_leaves"], self.fallback_stone_slot);
            return BlockVisualSpec {
                top_uv: self.slot_uv(s),
                bottom_uv: self.slot_uv(s),
                side_uv: self.slot_uv(s),
                tint: [1.0, 1.0, 1.0, 1.0],
                pass: VoxelRenderPass::Cutout,
                emissive: 0.0,
                light_emission: 0,
            };
        }
        if short == "glass" || short == "glass_pane" {
            let s = self.find_slot(&["minecraft:glass"], self.fallback_glass_slot);
            return BlockVisualSpec {
                top_uv: self.slot_uv(s),
                bottom_uv: self.slot_uv(s),
                side_uv: self.slot_uv(s),
                tint: [1.0, 1.0, 1.0, 1.0],
                pass: VoxelRenderPass::Cutout,
                emissive: 0.0,
                light_emission: 0,
            };
        }
        if short == "iron_bars" || short == "chain" || short == "iron_chain" {
            let k = if short == "iron_bars" {
                "minecraft:iron_bars"
            } else {
                "minecraft:chain"
            };
            let s = self.find_slot(&[k, "minecraft:iron_block"], self.fallback_stone_slot);
            return BlockVisualSpec {
                top_uv: self.slot_uv(s),
                bottom_uv: self.slot_uv(s),
                side_uv: self.slot_uv(s),
                tint: [1.0, 1.0, 1.0, 1.0],
                pass: VoxelRenderPass::Cutout,
                emissive: 0.0,
                light_emission: 0,
            };
        }
        if short == "lantern" || short == "soul_lantern" || short == "beacon" {
            let k = format!("minecraft:{short}");
            let s = self.find_slot(&[&k, "minecraft:sea_lantern"], self.fallback_white_slot);
            return BlockVisualSpec {
                top_uv: self.slot_uv(s),
                bottom_uv: self.slot_uv(s),
                side_uv: self.slot_uv(s),
                tint: [1.0, 1.0, 1.0, 1.0],
                pass: VoxelRenderPass::Cutout,
                emissive: 1.0,
                light_emission: 15,
            };
        }

        // 5. Multi-face vanilla blocks (grass, logs, froglights, quartz, basalt, slabs, etc.)
        let (top_s, bot_s, side_s, em, light) = match short {
            "grass_block" => (
                self.find_slot(&["minecraft:grass_block_top"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:dirt"], self.fallback_stone_slot),
                self.find_slot(
                    &["minecraft:grass_block_side_composited", "minecraft:grass_block_side"],
                    self.fallback_stone_slot,
                ),
                0.0,
                0,
            ),
            "podzol" => (
                self.find_slot(&["minecraft:podzol_top"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:dirt"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:podzol_side"], self.fallback_stone_slot),
                0.0,
                0,
            ),
            "mycelium" => (
                self.find_slot(&["minecraft:mycelium_top"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:dirt"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:mycelium_side"], self.fallback_stone_slot),
                0.0,
                0,
            ),
            "smooth_stone_slab" => (
                self.find_slot(&["minecraft:smooth_stone"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:smooth_stone"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:smooth_stone_slab_side", "minecraft:smooth_stone"], self.fallback_stone_slot),
                0.0,
                0,
            ),
            "quartz_block" | "quartz_slab" | "quartz_stairs" => (
                self.find_slot(&["minecraft:quartz_block_top"], self.fallback_white_slot),
                self.find_slot(&["minecraft:quartz_block_bottom"], self.fallback_white_slot),
                self.find_slot(&["minecraft:quartz_block_side"], self.fallback_white_slot),
                0.0,
                0,
            ),
            "smooth_quartz" | "smooth_quartz_slab" | "smooth_quartz_stairs" => {
                let s = self.find_slot(&["minecraft:quartz_block_bottom"], self.fallback_white_slot);
                (s, s, s, 0.0, 0)
            }
            "quartz_pillar" => (
                self.find_slot(&["minecraft:quartz_pillar_top"], self.fallback_white_slot),
                self.find_slot(&["minecraft:quartz_pillar_top"], self.fallback_white_slot),
                self.find_slot(&["minecraft:quartz_pillar"], self.fallback_white_slot),
                0.0,
                0,
            ),
            "basalt" => (
                self.find_slot(&["minecraft:basalt_top"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:basalt_top"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:basalt_side"], self.fallback_stone_slot),
                0.0,
                0,
            ),
            "polished_basalt" => (
                self.find_slot(&["minecraft:polished_basalt_top"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:polished_basalt_top"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:polished_basalt_side"], self.fallback_stone_slot),
                0.0,
                0,
            ),
            "deepslate" | "infested_deepslate" => (
                self.find_slot(&["minecraft:deepslate_top"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:deepslate_top"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:deepslate"], self.fallback_stone_slot),
                0.0,
                0,
            ),
            "pearlescent_froglight" => (
                self.find_slot(&["minecraft:pearlescent_froglight_top"], self.fallback_white_slot),
                self.find_slot(&["minecraft:pearlescent_froglight_top"], self.fallback_white_slot),
                self.find_slot(&["minecraft:pearlescent_froglight_side"], self.fallback_white_slot),
                1.0,
                15,
            ),
            "ochre_froglight" => (
                self.find_slot(&["minecraft:ochre_froglight_top"], self.fallback_white_slot),
                self.find_slot(&["minecraft:ochre_froglight_top"], self.fallback_white_slot),
                self.find_slot(&["minecraft:ochre_froglight_side"], self.fallback_white_slot),
                1.0,
                15,
            ),
            "verdant_froglight" => (
                self.find_slot(&["minecraft:verdant_froglight_top"], self.fallback_white_slot),
                self.find_slot(&["minecraft:verdant_froglight_top"], self.fallback_white_slot),
                self.find_slot(&["minecraft:verdant_froglight_side"], self.fallback_white_slot),
                1.0,
                15,
            ),
            "sea_lantern" | "glowstone" | "shroomlight" => {
                let k = format!("minecraft:{short}");
                let s = self.find_slot(&[&k], self.fallback_white_slot);
                (s, s, s, 1.0, 15)
            }
            "lava" => {
                let s = self.find_slot(&["minecraft:lava_still"], self.fallback_white_slot);
                (s, s, s, 1.0, 15)
            }
            "magma_block" => {
                let s = self.find_slot(&["minecraft:magma"], self.fallback_stone_slot);
                (s, s, s, 0.55, 6)
            }
            "bookshelf" => (
                self.find_slot(&["minecraft:oak_planks"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:oak_planks"], self.fallback_stone_slot),
                self.find_slot(&["minecraft:bookshelf"], self.fallback_stone_slot),
                0.0,
                0,
            ),
            _ if short.ends_with("_log") || short.ends_with("_wood") => {
                let log_base = short.replace("_wood", "_log");
                let top_k = format!("minecraft:{log_base}_top");
                let side_k = format!("minecraft:{log_base}");
                let top = self.find_slot(&[&top_k, &side_k], self.fallback_stone_slot);
                let side = self.find_slot(&[&side_k], self.fallback_stone_slot);
                (top, top, side, 0.0, 0)
            }
            _ => {
                // Direct texture match or intelligent suffix-stripped base texture (stairs/slab/wall/fence/carpet/waxed)
                let cleaned = short.strip_prefix("waxed_").unwrap_or(short);
                let direct_k = format!("minecraft:{cleaned}");
                let s = if let Some(&slot) = self.tile_slots.get(&direct_k) {
                    slot
                } else {
                    let base = derive_vanilla_base_texture(cleaned);
                    let base_k = format!("minecraft:{base}");
                    self.find_slot(&[&base_k], self.fallback_stone_slot)
                };
                let (em, light) = if short.contains("froglight")
                    || short.contains("sea_lantern")
                    || short.contains("glowstone")
                    || short.contains("redstone_lamp")
                {
                    (0.95, 15)
                } else {
                    (0.0, 0)
                };
                (s, s, s, em, light)
            }
        };

        BlockVisualSpec {
            top_uv: self.slot_uv(top_s),
            bottom_uv: self.slot_uv(bot_s),
            side_uv: self.slot_uv(side_s),
            tint: [1.0, 1.0, 1.0, 1.0],
            pass: VoxelRenderPass::Opaque,
            emissive: em,
            light_emission: light,
        }
    }
}

fn derive_vanilla_base_texture(cleaned: &str) -> String {
    if let Some(stem) = cleaned.strip_suffix("_carpet") {
        return format!("{stem}_wool");
    }
    for suffix in ["_stairs", "_slab", "_wall", "_fence", "_fence_gate", "_trapdoor", "_door"] {
        if let Some(stem) = cleaned.strip_suffix(suffix) {
            if matches!(
                stem,
                "oak" | "birch" | "spruce" | "dark_oak" | "jungle" | "acacia" | "cherry" | "mangrove" | "bamboo"
            ) {
                return format!("{stem}_planks");
            }
            if stem.ends_with("_brick") {
                return format!("{stem}s");
            }
            if stem.ends_with("_tile") {
                return format!("{stem}s");
            }
            if stem == "brick" {
                return "bricks".to_string();
            }
            return stem.to_string();
        }
    }
    if cleaned.starts_with("infested_") {
        return cleaned.trim_start_matches("infested_").to_string();
    }
    cleaned.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_jar_texture_atlas_extracts_real_vanilla_and_mod_textures() {
        let atlas = BlockTextureAtlas::load(None);
        assert_eq!(atlas.mip_levels_rgba.len(), BLOCK_ATLAS_MIPS as usize);
        assert_eq!(atlas.mip_levels_rgba[0].0, BLOCK_ATLAS_SIZE);
        assert_eq!(atlas.mip_levels_rgba[4].0, 128);

        if atlas.stats.jars_scanned > 0 {
            assert!(
                atlas.stats.vanilla_textures_loaded >= 100,
                "expected >=100 vanilla textures from 1.20.1-Quilt.jar, got {}",
                atlas.stats.vanilla_textures_loaded
            );
            assert!(
                atlas.stats.modded_textures_loaded >= 50,
                "expected >=50 MTR/JCM/LU/RU textures from mod JARs, got {}",
                atlas.stats.modded_textures_loaded
            );
            assert!(atlas.tile_slots.contains_key("minecraft:grass_block_side_composited"));
            assert!(atlas.tile_slots.contains_key("mtr:platform_uk_1"));

            // Verify per-face grass mapping (top != side != bottom)
            let grass = atlas.resolve_block("minecraft:grass_block");
            assert_eq!(grass.pass, VoxelRenderPass::Opaque);
            assert_ne!(grass.top_uv, grass.side_uv);
            assert_ne!(grass.side_uv, grass.bottom_uv);

            // Verify cutout & translucent classifications
            assert_eq!(
                atlas.resolve_block("minecraft:oak_leaves").pass,
                VoxelRenderPass::Cutout
            );
            assert_eq!(
                atlas.resolve_block("minecraft:water").pass,
                VoxelRenderPass::Translucent
            );
            assert_eq!(
                atlas.resolve_block("minecraft:pearlescent_froglight").light_emission,
                15
            );
            assert_eq!(
                atlas.resolve_block("mtr:platform_uk_1").pass,
                VoxelRenderPass::Opaque
            );
            assert_eq!(
                atlas.resolve_block("mtr:apg_glass").pass,
                VoxelRenderPass::TransitProp
            );
        }
    }
}
