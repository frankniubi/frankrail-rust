//! Real Vanilla Minecraft 1.20.1 BlockEntity Extractor & 3D Textured Mesh Builder.
//!
//! Directly parses Anvil `.mca` chunks (both section blockstates for `facing`/`rotation`/`type`/`part`
//! and `SkyLight`/`BlockLight` nibbles, plus chunk `block_entities` NBT for wooden sign text and
//! banner colors) and emits UV-mapped 3D geometry backed by a packed `1024×1024` texture atlas
//! extracted at runtime from `1.20.1-Quilt.jar`:
//! - `minecraft:chest` / `trapped_chest` / `ender_chest` (single + left/right double chests)
//! - `minecraft:*_bed` (all 16 dye colors, head/foot + legs)
//! - `minecraft:*_sign` / `*_wall_sign` / `*_hanging_sign` / `*_wall_hanging_sign` (11 woods + NBT text)
//! - `minecraft:*_banner` / `*_wall_banner` (all 16 dye colors, standing & wall)
//! - `minecraft:beacon` (beam anchors + stained-glass beam color tinting)
//! - `minecraft:decorated_pot` (body + neck + lip)

use crate::{RgbaImage, decode_png_rgba, discover_vanilla_jar};
use ahash::AHashMap;
use bytemuck::{Pod, Zeroable};
use flate2::read::ZlibDecoder;
use glam::{Mat3, Vec3};
use rayon::prelude::*;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Vertex format for static/semi-static textured Vanilla BlockEntity 3D geometry.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct VanillaBeVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// `[sky_light 0..1, block_light 0..1]` sampled directly from chunk section nibbles.
    pub light: [f32; 2],
}

/// Active Beacon vertical light beam anchor (rendered with animated rotating `beacon_beam.png`).
#[derive(Clone, Debug)]
pub struct BeaconBeamInstance {
    pub pos: [i32; 3],
    pub color: [f32; 3],
    pub height: f32,
}

/// Extracted real NBT text from a `minecraft:sign` or `minecraft:hanging_sign`.
#[derive(Clone, Debug)]
pub struct VanillaSignText {
    pub pos: [i32; 3],
    pub yaw_rad: f32,
    pub is_wall: bool,
    pub is_hanging: bool,
    pub wood: String,
    pub lines: [String; 4],
    pub glowing: bool,
    pub text_rgb: [u8; 3],
}

#[derive(Clone, Debug, Default)]
pub struct VanillaBeStats {
    pub chests: usize,
    pub beds: usize,
    pub signs: usize,
    pub hanging_signs: usize,
    pub banners: usize,
    pub beacons: usize,
    pub decorated_pots: usize,
    pub signs_with_text: usize,
    pub vertices: usize,
    pub indices: usize,
}

/// Complete extracted Vanilla BlockEntity 3D scene + packed texture atlas.
#[derive(Clone, Debug)]
pub struct VanillaBlockEntityScene {
    pub atlas: RgbaImage,
    pub vertices: Vec<VanillaBeVertex>,
    pub indices: Vec<u32>,
    pub beacons: Vec<BeaconBeamInstance>,
    pub sign_texts: Vec<VanillaSignText>,
    pub stats: VanillaBeStats,
}

#[derive(Clone, Copy, Debug)]
struct AtlasRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

struct VanillaBeAtlas {
    image: RgbaImage,
    rects: AHashMap<String, AtlasRect>,
}

const WOODS: &[&str] = &[
    "oak",
    "spruce",
    "birch",
    "jungle",
    "acacia",
    "dark_oak",
    "mangrove",
    "cherry",
    "bamboo",
    "crimson",
    "warped",
];

const DYE_COLORS: &[(&str, [f32; 3])] = &[
    ("white", [0.97, 0.98, 0.98]),
    ("orange", [0.97, 0.50, 0.11]),
    ("magenta", [0.78, 0.30, 0.74]),
    ("light_blue", [0.23, 0.70, 0.85]),
    ("yellow", [0.99, 0.84, 0.24]),
    ("lime", [0.50, 0.78, 0.12]),
    ("pink", [0.95, 0.55, 0.67]),
    ("gray", [0.28, 0.31, 0.32]),
    ("light_gray", [0.61, 0.61, 0.59]),
    ("cyan", [0.09, 0.61, 0.61]),
    ("purple", [0.54, 0.20, 0.72]),
    ("blue", [0.24, 0.27, 0.67]),
    ("brown", [0.51, 0.33, 0.20]),
    ("green", [0.37, 0.49, 0.09]),
    ("red", [0.69, 0.18, 0.15]),
    ("black", [0.11, 0.11, 0.13]),
];

fn dye_rgb(color_name: &str) -> [f32; 3] {
    DYE_COLORS
        .iter()
        .find(|(k, _)| *k == color_name)
        .map(|(_, rgb)| *rgb)
        .unwrap_or([0.95, 0.95, 0.95])
}

fn dye_rgb_u8(color_name: &str) -> [u8; 3] {
    if color_name.is_empty() || color_name == "black" {
        return [16, 16, 16];
    }
    let c = dye_rgb(color_name);
    [
        (c[0] * 255.0) as u8,
        (c[1] * 255.0) as u8,
        (c[2] * 255.0) as u8,
    ]
}

impl VanillaBeAtlas {
    fn build_from_jar(jar_path: &Path) -> Result<Self, String> {
        let file = File::open(jar_path).map_err(|e| format!("open jar {}: {e}", jar_path.display()))?;
        let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("zip error: {e}"))?;

        let mut entries: Vec<(String, String)> = Vec::new();
        for c in [
            "normal",
            "normal_left",
            "normal_right",
            "trapped",
            "trapped_left",
            "trapped_right",
            "ender",
        ] {
            entries.push((
                format!("chest/{c}"),
                format!("assets/minecraft/textures/entity/chest/{c}.png"),
            ));
        }
        for (dye, _) in DYE_COLORS {
            entries.push((
                format!("bed/{dye}"),
                format!("assets/minecraft/textures/entity/bed/{dye}.png"),
            ));
        }
        for wood in WOODS {
            entries.push((
                format!("sign/{wood}"),
                format!("assets/minecraft/textures/entity/signs/{wood}.png"),
            ));
            entries.push((
                format!("hanging_sign/{wood}"),
                format!("assets/minecraft/textures/entity/signs/hanging/{wood}.png"),
            ));
        }
        entries.push((
            "banner/base".into(),
            "assets/minecraft/textures/entity/banner_base.png".into(),
        ));
        entries.push((
            "pot/base".into(),
            "assets/minecraft/textures/entity/decorated_pot/decorated_pot_base.png".into(),
        ));
        entries.push((
            "pot/side".into(),
            "assets/minecraft/textures/entity/decorated_pot/decorated_pot_side.png".into(),
        ));

        let atlas_w = 1024u32;
        let atlas_h = 1024u32;
        let mut image = RgbaImage::new(atlas_w, atlas_h);
        let mut rects = AHashMap::new();

        // Simple shelf packer (all textures are 64×64, 64×32, 32×32, or 16×16 — easily fits in 1024×1024!)
        let mut cursor_x = 0u32;
        let mut cursor_y = 0u32;
        let mut row_h = 0u32;

        for (key, zip_path) in entries {
            let Ok(mut zf) = archive.by_name(&zip_path) else {
                continue;
            };
            let mut raw = Vec::with_capacity(zf.size() as usize);
            if zf.read_to_end(&mut raw).is_err() {
                continue;
            }
            let Ok(img) = decode_png_rgba(&raw) else {
                continue;
            };
            if cursor_x + img.width > atlas_w {
                cursor_x = 0;
                cursor_y += row_h;
                row_h = 0;
            }
            if cursor_y + img.height > atlas_h {
                break;
            }
            image.blit_copy(&img, cursor_x, cursor_y);
            rects.insert(
                key,
                AtlasRect {
                    x: cursor_x,
                    y: cursor_y,
                    w: img.width,
                    h: img.height,
                },
            );
            cursor_x += img.width;
            row_h = row_h.max(img.height);
        }

        Ok(Self { image, rects })
    }

    fn rect(&self, key: &str) -> AtlasRect {
        self.rects
            .get(key)
            .copied()
            .or_else(|| self.rects.values().next().copied())
            .unwrap_or(AtlasRect {
                x: 0,
                y: 0,
                w: 64,
                h: 64,
            })
    }
}

/// Emit a UV-mapped box rotated around block center `(bx+0.5, by, bz+0.5)` by `yaw_rad` around `+Y`.
#[allow(clippy::too_many_arguments)]
fn emit_be_box(
    verts: &mut Vec<VanillaBeVertex>,
    indices: &mut Vec<u32>,
    origin_world: Vec3,
    yaw_rad: f32,
    local_min: Vec3,
    local_max: Vec3,
    rect: AtlasRect,
    atlas_dims: [f32; 2],
    uv_px: [f32; 4], // [u0, v0, u1, v1] inside `rect` in source texture pixels
    color: [f32; 4],
    light: [f32; 2],
) {
    let rot = Mat3::from_rotation_y(yaw_rad);
    let x0 = local_min.x;
    let y0 = local_min.y;
    let z0 = local_min.z;
    let x1 = local_max.x;
    let y1 = local_max.y;
    let z1 = local_max.z;

    let eps = 0.08;
    let u0 = (rect.x as f32 + uv_px[0].clamp(0.0, rect.w as f32) + eps) / atlas_dims[0];
    let v0 = (rect.y as f32 + uv_px[1].clamp(0.0, rect.h as f32) + eps) / atlas_dims[1];
    let u1 = (rect.x as f32 + uv_px[2].clamp(0.0, rect.w as f32) - eps) / atlas_dims[0];
    let v1 = (rect.y as f32 + uv_px[3].clamp(0.0, rect.h as f32) - eps) / atlas_dims[1];

    let faces: [([Vec3; 4], Vec3); 6] = [
        // +Z Front
        ([Vec3::new(x0, y0, z1), Vec3::new(x1, y0, z1), Vec3::new(x1, y1, z1), Vec3::new(x0, y1, z1)], Vec3::Z),
        // -Z Back
        ([Vec3::new(x1, y0, z0), Vec3::new(x0, y0, z0), Vec3::new(x0, y1, z0), Vec3::new(x1, y1, z0)], Vec3::NEG_Z),
        // +X Right
        ([Vec3::new(x1, y0, z1), Vec3::new(x1, y0, z0), Vec3::new(x1, y1, z0), Vec3::new(x1, y1, z1)], Vec3::X),
        // -X Left
        ([Vec3::new(x0, y0, z0), Vec3::new(x0, y0, z1), Vec3::new(x0, y1, z1), Vec3::new(x0, y1, z0)], Vec3::NEG_X),
        // +Y Top
        ([Vec3::new(x0, y1, z1), Vec3::new(x1, y1, z1), Vec3::new(x1, y1, z0), Vec3::new(x0, y1, z0)], Vec3::Y),
        // -Y Bottom
        ([Vec3::new(x0, y0, z0), Vec3::new(x1, y0, z0), Vec3::new(x1, y0, z1), Vec3::new(x0, y0, z1)], Vec3::NEG_Y),
    ];

    let uvs = [[u0, v1], [u1, v1], [u1, v0], [u0, v0]];
    for (pts, n_local) in faces {
        let base = verts.len() as u32;
        let n_world = (rot * n_local).normalize_or_zero();
        for (i, lp) in pts.iter().enumerate() {
            let wp = origin_world + rot * (*lp);
            verts.push(VanillaBeVertex {
                pos: wp.to_array(),
                normal: n_world.to_array(),
                uv: uvs[i],
                color,
                light,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

fn facing_to_yaw(facing: &str) -> f32 {
    match facing {
        "south" => 0.0,
        "west" => -std::f32::consts::FRAC_PI_2,
        "north" => std::f32::consts::PI,
        "east" => std::f32::consts::FRAC_PI_2,
        _ => 0.0,
    }
}

// ============================================================================
// Minimal Fast Anvil 1.20.1 Chunk Reader (BlockStates + Light + BlockEntities)
// ============================================================================

struct NbtCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> NbtCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }
    fn i8(&mut self) -> Option<i8> {
        self.u8().map(|b| b as i8)
    }
    fn i16(&mut self) -> Option<i16> {
        let s = self.data.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(i16::from_be_bytes([s[0], s[1]]))
    }
    fn i32(&mut self) -> Option<i32> {
        let s = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn str(&mut self) -> Option<&'a str> {
        let len = self.i16()? as usize;
        let s = self.data.get(self.pos..self.pos + len)?;
        self.pos += len;
        std::str::from_utf8(s).ok()
    }
    fn byte_array(&mut self) -> Option<&'a [u8]> {
        let len = self.i32()?.max(0) as usize;
        let s = self.data.get(self.pos..self.pos + len)?;
        self.pos += len;
        Some(s)
    }
    fn long_array(&mut self) -> Option<Vec<u64>> {
        let len = self.i32()?.max(0) as usize;
        let bytes = self.data.get(self.pos..self.pos + len * 8)?;
        self.pos += len * 8;
        let mut out = Vec::with_capacity(len);
        for c in bytes.as_chunks::<8>().0 {
            out.push(u64::from_be_bytes(*c));
        }
        Some(out)
    }
    fn skip(&mut self, tag: u8) -> Option<()> {
        match tag {
            1 => self.pos = self.pos.checked_add(1)?,
            2 => self.pos = self.pos.checked_add(2)?,
            3 => self.pos = self.pos.checked_add(4)?,
            4 => self.pos = self.pos.checked_add(8)?,
            5 => self.pos = self.pos.checked_add(4)?,
            6 => self.pos = self.pos.checked_add(8)?,
            7 => {
                let n = self.i32()?.max(0) as usize;
                self.pos = self.pos.checked_add(n)?;
            }
            8 => {
                let n = self.i16()? as usize;
                self.pos = self.pos.checked_add(n)?;
            }
            9 => {
                let elem = self.u8()?;
                let n = self.i32()?.max(0) as usize;
                for _ in 0..n {
                    self.skip(elem)?;
                }
            }
            10 => loop {
                let t = self.u8()?;
                if t == 0 {
                    break;
                }
                let _ = self.str()?;
                self.skip(t)?;
            },
            11 => {
                let n = self.i32()?.max(0) as usize;
                self.pos = self.pos.checked_add(n * 4)?;
            }
            12 => {
                let n = self.i32()?.max(0) as usize;
                self.pos = self.pos.checked_add(n * 8)?;
            }
            _ => return None,
        }
        Some(())
    }
}

#[derive(Clone, Debug)]
struct PaletteEntry {
    name: String,
    facing: String,
    rotation: u8,
    chest_type: String,
    bed_part: String,
}

struct ParsedSection {
    sec_y: i32,
    palette: Vec<PaletteEntry>,
    data: Vec<u64>,
    sky_light: Vec<u8>,
    block_light: Vec<u8>,
}

impl ParsedSection {
    fn palette_idx_at(&self, lx: usize, ly: usize, lz: usize) -> usize {
        if self.palette.len() <= 1 || self.data.is_empty() {
            return 0;
        }
        let bits = (64 - (self.palette.len() - 1).leading_zeros()).max(4) as usize;
        let per_long = 64 / bits;
        let block_idx = (ly << 8) | (lz << 4) | lx;
        let long_idx = block_idx / per_long;
        let bit_off = (block_idx % per_long) * bits;
        if long_idx >= self.data.len() {
            return 0;
        }
        let mask = (1u64 << bits) - 1;
        ((self.data[long_idx] >> bit_off) & mask) as usize
    }

    fn light_at(&self, lx: usize, ly: usize, lz: usize) -> [f32; 2] {
        let idx = (ly << 8) | (lz << 4) | lx;
        let byte_idx = idx >> 1;
        let shift = (idx & 1) * 4;
        let sky = self
            .sky_light
            .get(byte_idx)
            .map(|b| ((b >> shift) & 0x0F) as f32 / 15.0)
            .unwrap_or(1.0);
        let blk = self
            .block_light
            .get(byte_idx)
            .map(|b| ((b >> shift) & 0x0F) as f32 / 15.0)
            .unwrap_or(0.0);
        [sky, blk]
    }
}

#[derive(Clone, Debug, Default)]
struct SignNbtMeta {
    lines: [String; 4],
    glowing: bool,
    color: String,
}

fn parse_mc_json_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "\"\"" {
        return String::new();
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(s) = v.as_str() {
            return s.to_string();
        }
        let mut acc = String::new();
        if let Some(t) = v.get("text").and_then(|x| x.as_str()) {
            acc.push_str(t);
        }
        if let Some(arr) = v.get("extra").and_then(|x| x.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    acc.push_str(s);
                } else if let Some(t) = item.get("text").and_then(|x| x.as_str()) {
                    acc.push_str(t);
                }
            }
        }
        return acc;
    }
    trimmed.trim_matches('"').to_string()
}

fn read_sign_front_text(cur: &mut NbtCursor<'_>, out: &mut SignNbtMeta) -> Option<()> {
    loop {
        let t = cur.u8()?;
        if t == 0 {
            break;
        }
        let key = cur.str()?;
        match (key, t) {
            ("has_glowing_text", 1) => out.glowing = cur.i8()? != 0,
            ("color", 8) => out.color = cur.str()?.to_string(),
            ("messages", 9) => {
                let elem = cur.u8()?;
                let n = cur.i32()?.max(0) as usize;
                for i in 0..n {
                    if elem == 8 {
                        let s = cur.str()?;
                        if let Some(slot) = out.lines.get_mut(i) {
                            *slot = parse_mc_json_text(s);
                        }
                    } else {
                        cur.skip(elem)?;
                    }
                }
            }
            _ => cur.skip(t)?,
        }
    }
    Some(())
}

fn is_vanilla_be_block(name: &str) -> bool {
    name == "minecraft:chest"
        || name == "minecraft:trapped_chest"
        || name == "minecraft:ender_chest"
        || name == "minecraft:beacon"
        || name == "minecraft:decorated_pot"
        || name.ends_with("_bed")
        || name.ends_with("_sign")
        || name.ends_with("_banner")
}

struct ChunkBeOutput {
    vertices: Vec<VanillaBeVertex>,
    indices: Vec<u32>,
    beacons: Vec<BeaconBeamInstance>,
    sign_texts: Vec<VanillaSignText>,
    stats: VanillaBeStats,
}

fn process_chunk_nbt(nbt_bytes: &[u8], atlas: &VanillaBeAtlas) -> Option<ChunkBeOutput> {
    let mut cur = NbtCursor::new(nbt_bytes);
    if cur.u8()? != 10 {
        return None;
    }
    let _root_name = cur.str()?;

    let mut chunk_x = 0i32;
    let mut chunk_z = 0i32;
    let mut sections: Vec<ParsedSection> = Vec::new();
    let mut sign_nbt: AHashMap<[i32; 3], SignNbtMeta> = AHashMap::new();
    let mut active_beacon_levels: AHashMap<[i32; 3], i32> = AHashMap::new();

    loop {
        let t = cur.u8()?;
        if t == 0 {
            break;
        }
        let name = cur.str()?;
        match (name, t) {
            ("xPos", 3) => chunk_x = cur.i32()?,
            ("zPos", 3) => chunk_z = cur.i32()?,
            ("sections", 9) => {
                let elem = cur.u8()?;
                let n = cur.i32()?.max(0) as usize;
                for _ in 0..n {
                    if elem != 10 {
                        cur.skip(elem)?;
                        continue;
                    }
                    let mut sec_y = 0i32;
                    let mut palette = Vec::new();
                    let mut data = Vec::new();
                    let mut sky_light = Vec::new();
                    let mut block_light = Vec::new();
                    loop {
                        let st = cur.u8()?;
                        if st == 0 {
                            break;
                        }
                        let sk = cur.str()?;
                        match (sk, st) {
                            ("Y", 1) => sec_y = cur.i8()? as i32,
                            ("SkyLight", 7) => sky_light = cur.byte_array()?.to_vec(),
                            ("BlockLight", 7) => block_light = cur.byte_array()?.to_vec(),
                            ("block_states", 10) => loop {
                                let bt = cur.u8()?;
                                if bt == 0 {
                                    break;
                                }
                                let bk = cur.str()?;
                                match (bk, bt) {
                                    ("data", 12) => data = cur.long_array()?,
                                    ("palette", 9) => {
                                        let pe = cur.u8()?;
                                        let pn = cur.i32()?.max(0) as usize;
                                        for _ in 0..pn {
                                            if pe != 10 {
                                                cur.skip(pe)?;
                                                continue;
                                            }
                                            let mut entry = PaletteEntry {
                                                name: String::new(),
                                                facing: String::new(),
                                                rotation: 0,
                                                chest_type: "single".into(),
                                                bed_part: "foot".into(),
                                            };
                                            loop {
                                                let pt = cur.u8()?;
                                                if pt == 0 {
                                                    break;
                                                }
                                                let pk = cur.str()?;
                                                match (pk, pt) {
                                                    ("Name", 8) => entry.name = cur.str()?.to_string(),
                                                    ("Properties", 10) => loop {
                                                        let prt = cur.u8()?;
                                                        if prt == 0 {
                                                            break;
                                                        }
                                                        let prk = cur.str()?;
                                                        if prt == 8 {
                                                            let prv = cur.str()?;
                                                            match prk {
                                                                "facing" => entry.facing = prv.to_string(),
                                                                "rotation" => entry.rotation = prv.parse().unwrap_or(0),
                                                                "type" => entry.chest_type = prv.to_string(),
                                                                "part" => entry.bed_part = prv.to_string(),
                                                                _ => {}
                                                            }
                                                        } else {
                                                            cur.skip(prt)?;
                                                        }
                                                    },
                                                    _ => cur.skip(pt)?,
                                                }
                                            }
                                            palette.push(entry);
                                        }
                                    }
                                    _ => cur.skip(bt)?,
                                }
                            },
                            _ => cur.skip(st)?,
                        }
                    }
                    sections.push(ParsedSection {
                        sec_y,
                        palette,
                        data,
                        sky_light,
                        block_light,
                    });
                }
            }
            ("block_entities", 9) => {
                let elem = cur.u8()?;
                let n = cur.i32()?.max(0) as usize;
                for _ in 0..n {
                    if elem != 10 {
                        cur.skip(elem)?;
                        continue;
                    }
                    let mut id = String::new();
                    let mut bx = 0i32;
                    let mut by = 0i32;
                    let mut bz = 0i32;
                    let mut meta = SignNbtMeta::default();
                    let mut beacon_levels = 0i32;
                    loop {
                        let bt = cur.u8()?;
                        if bt == 0 {
                            break;
                        }
                        let bk = cur.str()?;
                        match (bk, bt) {
                            ("id", 8) => id = cur.str()?.to_string(),
                            ("x", 3) => bx = cur.i32()?,
                            ("y", 3) => by = cur.i32()?,
                            ("z", 3) => bz = cur.i32()?,
                            ("Levels", 3) => beacon_levels = cur.i32()?,
                            ("front_text", 10) => read_sign_front_text(&mut cur, &mut meta)?,
                            ("Text1", 8) => meta.lines[0] = parse_mc_json_text(cur.str()?),
                            ("Text2", 8) => meta.lines[1] = parse_mc_json_text(cur.str()?),
                            ("Text3", 8) => meta.lines[2] = parse_mc_json_text(cur.str()?),
                            ("Text4", 8) => meta.lines[3] = parse_mc_json_text(cur.str()?),
                            ("Color", 8) => meta.color = cur.str()?.to_string(),
                            ("GlowingText", 1) => meta.glowing = cur.i8()? != 0,
                            _ => cur.skip(bt)?,
                        }
                    }
                    if id == "minecraft:sign" || id == "minecraft:hanging_sign" {
                        sign_nbt.insert([bx, by, bz], meta);
                    } else if id == "minecraft:beacon" && beacon_levels > 0 {
                        active_beacon_levels.insert([bx, by, bz], beacon_levels);
                    }
                }
            }
            _ => cur.skip(t)?,
        }
    }

    let mut out = ChunkBeOutput {
        vertices: Vec::new(),
        indices: Vec::new(),
        beacons: Vec::new(),
        sign_texts: Vec::new(),
        stats: VanillaBeStats::default(),
    };
    let atlas_dims = [atlas.image.width as f32, atlas.image.height as f32];
    let base_wx = chunk_x * 16;
    let base_wz = chunk_z * 16;

    // Quick lookup map for stained glass above beacons
    type StainedGlassColumns = AHashMap<(usize, usize), Vec<(i32, [f32; 3])>>;
    let mut stained_glass_by_xz: StainedGlassColumns = AHashMap::new();
    for sec in &sections {
        let has_be = sec.palette.iter().any(|p| is_vanilla_be_block(&p.name));
        let has_stained = sec.palette.iter().any(|p| p.name.ends_with("_stained_glass"));
        if !has_be && !has_stained {
            continue;
        }
        if has_stained {
            for ly in 0..16 {
                for lz in 0..16 {
                    for lx in 0..16 {
                        let p = &sec.palette[sec.palette_idx_at(lx, ly, lz).min(sec.palette.len().saturating_sub(1))];
                        if let Some(col_name) = p.name.strip_prefix("minecraft:").and_then(|s| s.strip_suffix("_stained_glass")) {
                            stained_glass_by_xz
                                .entry((lx, lz))
                                .or_default()
                                .push((sec.sec_y * 16 + ly as i32, dye_rgb(col_name)));
                        }
                    }
                }
            }
        }
    }

    for sec in &sections {
        if !sec.palette.iter().any(|p| is_vanilla_be_block(&p.name)) {
            continue;
        }
        let base_wy = sec.sec_y * 16;
        for ly in 0..16 {
            for lz in 0..16 {
                for lx in 0..16 {
                    let pi = sec.palette_idx_at(lx, ly, lz);
                    let Some(entry) = sec.palette.get(pi) else {
                        continue;
                    };
                    if !is_vanilla_be_block(&entry.name) {
                        continue;
                    }
                    let wx = base_wx + lx as i32;
                    let wy = base_wy + ly as i32;
                    let wz = base_wz + lz as i32;
                    let origin = Vec3::new(wx as f32 + 0.5, wy as f32, wz as f32 + 0.5);
                    let light = sec.light_at(lx, ly, lz);
                    let bname = entry.name.as_str();

                    if bname == "minecraft:chest"
                        || bname == "minecraft:trapped_chest"
                        || bname == "minecraft:ender_chest"
                    {
                        out.stats.chests += 1;
                        let yaw = facing_to_yaw(&entry.facing);
                        let tex_key = if bname == "minecraft:ender_chest" {
                            "chest/ender"
                        } else if bname == "minecraft:trapped_chest" {
                            match entry.chest_type.as_str() {
                                "left" => "chest/trapped_left",
                                "right" => "chest/trapped_right",
                                _ => "chest/trapped",
                            }
                        } else {
                            match entry.chest_type.as_str() {
                                "left" => "chest/normal_left",
                                "right" => "chest/normal_right",
                                _ => "chest/normal",
                            }
                        };
                        let rect = atlas.rect(tex_key);
                        let (x_min, x_max) = match entry.chest_type.as_str() {
                            "left" => (-0.50, 0.4375),
                            "right" => (-0.4375, 0.50),
                            _ => (-0.4375, 0.4375),
                        };
                        // Base box (14×10×14 px)
                        emit_be_box(
                            &mut out.vertices,
                            &mut out.indices,
                            origin,
                            yaw,
                            Vec3::new(x_min, 0.0, -0.4375),
                            Vec3::new(x_max, 0.625, 0.4375),
                            rect,
                            atlas_dims,
                            [14.0, 33.0, 28.0, 43.0],
                            [1.0; 4],
                            light,
                        );
                        // Lid box (14×5×14 px)
                        emit_be_box(
                            &mut out.vertices,
                            &mut out.indices,
                            origin,
                            yaw,
                            Vec3::new(x_min, 0.5625, -0.4375),
                            Vec3::new(x_max, 0.875, 0.4375),
                            rect,
                            atlas_dims,
                            [14.0, 14.0, 28.0, 19.0],
                            [1.0; 4],
                            light,
                        );
                        // Golden/obsidian latch (2×4×1 px)
                        emit_be_box(
                            &mut out.vertices,
                            &mut out.indices,
                            origin,
                            yaw,
                            Vec3::new(-0.0625, 0.4375, 0.4375),
                            Vec3::new(0.0625, 0.6875, 0.50),
                            rect,
                            atlas_dims,
                            [1.0, 1.0, 3.0, 5.0],
                            [1.0; 4],
                            light,
                        );
                    } else if let Some(color_name) = bname
                        .strip_prefix("minecraft:")
                        .and_then(|s| s.strip_suffix("_bed"))
                    {
                        out.stats.beds += 1;
                        let yaw = facing_to_yaw(&entry.facing);
                        let rect = atlas.rect(&format!("bed/{color_name}"));
                        // Mattress (16×6×16 px, y = 3..9 px)
                        let uv_mattress = if entry.bed_part == "head" {
                            [6.0, 6.0, 22.0, 22.0]
                        } else {
                            [6.0, 28.0, 22.0, 44.0]
                        };
                        emit_be_box(
                            &mut out.vertices,
                            &mut out.indices,
                            origin,
                            yaw,
                            Vec3::new(-0.5, 0.1875, -0.5),
                            Vec3::new(0.5, 0.5625, 0.5),
                            rect,
                            atlas_dims,
                            uv_mattress,
                            [1.0; 4],
                            light,
                        );
                        // 2 wooden legs on outer end of head/foot half (3×3×3 px)
                        let leg_z0 = if entry.bed_part == "head" { 0.3125 } else { -0.5 };
                        let leg_z1 = leg_z0 + 0.1875;
                        for lx_off in [-0.5f32, 0.3125] {
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(lx_off, 0.0, leg_z0),
                                Vec3::new(lx_off + 0.1875, 0.1875, leg_z1),
                                rect,
                                atlas_dims,
                                [50.0, 3.0, 56.0, 9.0],
                                [1.0; 4],
                                light,
                            );
                        }
                    } else if bname.ends_with("_hanging_sign") {
                        out.stats.hanging_signs += 1;
                        let is_wall = bname.ends_with("_wall_hanging_sign");
                        let wood = bname
                            .strip_prefix("minecraft:")
                            .and_then(|s| {
                                s.strip_suffix("_wall_hanging_sign")
                                    .or_else(|| s.strip_suffix("_hanging_sign"))
                            })
                            .unwrap_or("oak");
                        let yaw = if is_wall {
                            facing_to_yaw(&entry.facing)
                        } else {
                            -(entry.rotation as f32) * (std::f32::consts::TAU / 16.0)
                        };
                        let rect = atlas.rect(&format!("hanging_sign/{wood}"));
                        // Hanging plank (14×10×2 px)
                        emit_be_box(
                            &mut out.vertices,
                            &mut out.indices,
                            origin,
                            yaw,
                            Vec3::new(-0.4375, 0.0, -0.0625),
                            Vec3::new(0.4375, 0.625, 0.0625),
                            rect,
                            atlas_dims,
                            [2.0, 14.0, 16.0, 24.0],
                            [1.0; 4],
                            light,
                        );
                        // Two hanging chains (y = 0.625..1.0)
                        for cx in [-0.3125f32, 0.3125] {
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(cx - 0.03, 0.625, -0.03),
                                Vec3::new(cx + 0.03, 1.0, 0.03),
                                rect,
                                atlas_dims,
                                [0.0, 6.0, 3.0, 12.0],
                                [0.75, 0.78, 0.82, 1.0],
                                light,
                            );
                        }
                        if is_wall {
                            // Top wall mounting crossbar
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(-0.5, 0.875, -0.125),
                                Vec3::new(0.5, 1.0, 0.125),
                                rect,
                                atlas_dims,
                                [2.0, 2.0, 16.0, 6.0],
                                [1.0; 4],
                                light,
                            );
                        }
                        if let Some(meta) = sign_nbt.get(&[wx, wy, wz]) {
                            if meta.lines.iter().any(|l| !l.trim().is_empty()) {
                                out.stats.signs_with_text += 1;
                            }
                            out.sign_texts.push(VanillaSignText {
                                pos: [wx, wy, wz],
                                yaw_rad: yaw,
                                is_wall,
                                is_hanging: true,
                                wood: wood.to_string(),
                                lines: meta.lines.clone(),
                                glowing: meta.glowing,
                                text_rgb: dye_rgb_u8(&meta.color),
                            });
                        }
                    } else if bname.ends_with("_sign") {
                        out.stats.signs += 1;
                        let is_wall = bname.ends_with("_wall_sign");
                        let wood = bname
                            .strip_prefix("minecraft:")
                            .and_then(|s| {
                                s.strip_suffix("_wall_sign")
                                    .or_else(|| s.strip_suffix("_sign"))
                            })
                            .unwrap_or("oak");
                        let yaw = if is_wall {
                            facing_to_yaw(&entry.facing)
                        } else {
                            -(entry.rotation as f32) * (std::f32::consts::TAU / 16.0)
                        };
                        let rect = atlas.rect(&format!("sign/{wood}"));
                        if is_wall {
                            // Wall sign flush against back wall (-Z in local space)
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(-0.5, 0.28125, -0.5),
                                Vec3::new(0.5, 0.78125, -0.4167),
                                rect,
                                atlas_dims,
                                [2.0, 2.0, 26.0, 14.0],
                                [1.0; 4],
                                light,
                            );
                        } else {
                            // Standing sign post + board
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(-0.0417, 0.0, -0.0417),
                                Vec3::new(0.0417, 0.5833, 0.0417),
                                rect,
                                atlas_dims,
                                [2.0, 16.0, 6.0, 30.0],
                                [1.0; 4],
                                light,
                            );
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(-0.5, 0.5833, -0.0417),
                                Vec3::new(0.5, 1.0833, 0.0417),
                                rect,
                                atlas_dims,
                                [2.0, 2.0, 26.0, 14.0],
                                [1.0; 4],
                                light,
                            );
                        }
                        if let Some(meta) = sign_nbt.get(&[wx, wy, wz]) {
                            if meta.lines.iter().any(|l| !l.trim().is_empty()) {
                                out.stats.signs_with_text += 1;
                            }
                            out.sign_texts.push(VanillaSignText {
                                pos: [wx, wy, wz],
                                yaw_rad: yaw,
                                is_wall,
                                is_hanging: false,
                                wood: wood.to_string(),
                                lines: meta.lines.clone(),
                                glowing: meta.glowing,
                                text_rgb: dye_rgb_u8(&meta.color),
                            });
                        }
                    } else if bname.ends_with("_banner") {
                        out.stats.banners += 1;
                        let is_wall = bname.ends_with("_wall_banner");
                        let color_name = bname
                            .strip_prefix("minecraft:")
                            .and_then(|s| {
                                s.strip_suffix("_wall_banner")
                                    .or_else(|| s.strip_suffix("_banner"))
                            })
                            .unwrap_or("white");
                        let col = dye_rgb(color_name);
                        let yaw = if is_wall {
                            facing_to_yaw(&entry.facing)
                        } else {
                            -(entry.rotation as f32) * (std::f32::consts::TAU / 16.0)
                        };
                        let rect = atlas.rect("banner/base");
                        if is_wall {
                            // Crossbar + hanging cloth against -Z wall
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(-0.4375, 0.78, -0.5),
                                Vec3::new(0.4375, 0.88, -0.40),
                                rect,
                                atlas_dims,
                                [0.0, 42.0, 44.0, 46.0],
                                [0.76, 0.62, 0.44, 1.0],
                                light,
                            );
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(-0.4375, -0.82, -0.46),
                                Vec3::new(0.4375, 0.80, -0.42),
                                rect,
                                atlas_dims,
                                [1.0, 1.0, 21.0, 41.0],
                                [col[0], col[1], col[2], 1.0],
                                light,
                            );
                        } else {
                            // Standing pole + crossbar + hanging cloth
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(-0.045, 0.0, -0.045),
                                Vec3::new(0.045, 1.92, 0.045),
                                rect,
                                atlas_dims,
                                [44.0, 0.0, 48.0, 42.0],
                                [0.76, 0.62, 0.44, 1.0],
                                light,
                            );
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(-0.4375, 1.84, -0.05),
                                Vec3::new(0.4375, 1.94, 0.05),
                                rect,
                                atlas_dims,
                                [0.0, 42.0, 44.0, 46.0],
                                [0.76, 0.62, 0.44, 1.0],
                                light,
                            );
                            emit_be_box(
                                &mut out.vertices,
                                &mut out.indices,
                                origin,
                                yaw,
                                Vec3::new(-0.4375, 0.24, 0.045),
                                Vec3::new(0.4375, 1.86, 0.085),
                                rect,
                                atlas_dims,
                                [1.0, 1.0, 21.0, 41.0],
                                [col[0], col[1], col[2], 1.0],
                                light,
                            );
                        }
                    } else if bname == "minecraft:beacon" {
                        out.stats.beacons += 1;
                        // In Vanilla Minecraft 1.20.1, ONLY beacons on a valid mineral pyramid
                        // (`Levels > 0` in NBT) emit a vertical beam — decorative beacons stay unlit!
                        if !active_beacon_levels.contains_key(&[wx, wy, wz]) {
                            continue;
                        }
                        let mut beam_col = [1.0f32, 1.0, 1.0];
                        if let Some(glasses) = stained_glass_by_xz.get(&(lx, lz)) {
                            let mut above: Vec<(i32, [f32; 3])> = glasses
                                .iter()
                                .copied()
                                .filter(|(gy, _)| *gy > wy)
                                .collect();
                            above.sort_by_key(|(gy, _)| *gy);
                            for (i, (_, gc)) in above.into_iter().enumerate() {
                                if i == 0 {
                                    beam_col = gc;
                                } else {
                                    beam_col = [
                                        0.5 * (beam_col[0] + gc[0]),
                                        0.5 * (beam_col[1] + gc[1]),
                                        0.5 * (beam_col[2] + gc[2]),
                                    ];
                                }
                            }
                        }
                        out.beacons.push(BeaconBeamInstance {
                            pos: [wx, wy, wz],
                            color: beam_col,
                            height: (320 - wy).max(32) as f32,
                        });
                    } else if bname == "minecraft:decorated_pot" {
                        out.stats.decorated_pots += 1;
                        let yaw = facing_to_yaw(&entry.facing);
                        let side_rect = atlas.rect("pot/side");
                        let base_rect = atlas.rect("pot/base");
                        // Pot body (14×16×14 px)
                        emit_be_box(
                            &mut out.vertices,
                            &mut out.indices,
                            origin,
                            yaw,
                            Vec3::new(-0.4375, 0.0, -0.4375),
                            Vec3::new(0.4375, 1.0, 0.4375),
                            side_rect,
                            atlas_dims,
                            [1.0, 0.0, 15.0, 16.0],
                            [1.0; 4],
                            light,
                        );
                        // Pot neck + rim (8×4×8 px above y=1.0)
                        emit_be_box(
                            &mut out.vertices,
                            &mut out.indices,
                            origin,
                            yaw,
                            Vec3::new(-0.25, 1.0, -0.25),
                            Vec3::new(0.25, 1.1875, 0.25),
                            base_rect,
                            atlas_dims,
                            [0.0, 0.0, 16.0, 16.0],
                            [0.86, 0.56, 0.44, 1.0],
                            light,
                        );
                    }
                }
            }
        }
    }

    Some(out)
}

fn read_chunk_nbt_from_mca(mca_path: &Path, local_cx: usize, local_cz: usize) -> Option<Vec<u8>> {
    let mut f = File::open(mca_path).ok()?;
    let mut hdr = [0u8; 4096];
    f.read_exact(&mut hdr).ok()?;
    let idx = (local_cx & 31) + ((local_cz & 31) << 5);
    let off = (((hdr[idx * 4] as u64) << 16)
        | ((hdr[idx * 4 + 1] as u64) << 8)
        | (hdr[idx * 4 + 2] as u64))
        * 4096;
    let sz = hdr[idx * 4 + 3];
    if off == 0 || sz == 0 {
        return None;
    }
    use std::io::Seek;
    f.seek(std::io::SeekFrom::Start(off)).ok()?;
    let mut meta = [0u8; 5];
    f.read_exact(&mut meta).ok()?;
    let len = u32::from_be_bytes([meta[0], meta[1], meta[2], meta[3]]) as usize;
    let comp = meta[4];
    if len <= 1 || comp != 2 {
        return None;
    }
    let mut raw = vec![0u8; len - 1];
    f.read_exact(&mut raw).ok()?;
    let mut dec = ZlibDecoder::new(&raw[..]);
    let mut out = Vec::with_capacity(raw.len() * 4);
    dec.read_to_end(&mut out).ok()?;
    Some(out)
}

fn merge_chunk_outputs(atlas: VanillaBeAtlas, outputs: Vec<ChunkBeOutput>) -> VanillaBlockEntityScene {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut beacons = Vec::new();
    let mut sign_texts = Vec::new();
    let mut stats = VanillaBeStats::default();

    for o in outputs {
        let base = vertices.len() as u32;
        vertices.extend(o.vertices);
        indices.extend(o.indices.into_iter().map(|i| i + base));
        beacons.extend(o.beacons);
        sign_texts.extend(o.sign_texts);
        stats.chests += o.stats.chests;
        stats.beds += o.stats.beds;
        stats.signs += o.stats.signs;
        stats.hanging_signs += o.stats.hanging_signs;
        stats.banners += o.stats.banners;
        stats.beacons += o.stats.beacons;
        stats.decorated_pots += o.stats.decorated_pots;
        stats.signs_with_text += o.stats.signs_with_text;
    }
    stats.vertices = vertices.len();
    stats.indices = indices.len();

    VanillaBlockEntityScene {
        atlas: atlas.image,
        vertices,
        indices,
        beacons,
        sign_texts,
        stats,
    }
}

/// Extract all real Vanilla BlockEntities inside a specific chunk set (e.g. loaded RD around player).
pub fn extract_vanilla_block_entities_in_chunks(
    save_dir: &Path,
    chunks: &[(i32, i32)],
    jar_path: Option<&Path>,
) -> Result<VanillaBlockEntityScene, String> {
    let jar = jar_path
        .map(Path::to_path_buf)
        .or_else(discover_vanilla_jar)
        .ok_or_else(|| "cannot locate local 1.20.1 Minecraft JAR".to_string())?;
    let atlas = VanillaBeAtlas::build_from_jar(&jar)?;
    let region_dir = save_dir.join("region");

    let outputs: Vec<ChunkBeOutput> = chunks
        .par_iter()
        .filter_map(|&(cx, cz)| {
            let rx = cx.div_euclid(32);
            let rz = cz.div_euclid(32);
            let mca = region_dir.join(format!("r.{rx}.{rz}.mca"));
            let nbt = read_chunk_nbt_from_mca(&mca, cx.rem_euclid(32) as usize, cz.rem_euclid(32) as usize)?;
            process_chunk_nbt(&nbt, &atlas)
        })
        .collect();

    Ok(merge_chunk_outputs(atlas, outputs))
}

/// Extract all real Vanilla BlockEntities across EVERY `.mca` region in `save_dir` in parallel!
pub fn extract_all_jcmbench_block_entities(
    save_dir: &Path,
    jar_path: Option<&Path>,
) -> Result<VanillaBlockEntityScene, String> {
    let jar = jar_path
        .map(Path::to_path_buf)
        .or_else(discover_vanilla_jar)
        .ok_or_else(|| "cannot locate local 1.20.1 Minecraft JAR".to_string())?;
    let atlas = VanillaBeAtlas::build_from_jar(&jar)?;
    let region_dir = save_dir.join("region");
    let mca_files: Vec<_> = std::fs::read_dir(&region_dir)
        .map_err(|e| format!("read region dir {}: {e}", region_dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "mca"))
        .collect();

    let per_region: Vec<Vec<ChunkBeOutput>> = mca_files
        .par_iter()
        .map(|mca_path| {
            let Ok(bytes) = std::fs::read(mca_path) else {
                return Vec::new();
            };
            if bytes.len() < 4096 {
                return Vec::new();
            }
            let mut local_out = Vec::new();
            for i in 0..1024 {
                let off = (((bytes[i * 4] as usize) << 16)
                    | ((bytes[i * 4 + 1] as usize) << 8)
                    | (bytes[i * 4 + 2] as usize))
                    * 4096;
                let sz = bytes[i * 4 + 3];
                if off == 0 || sz == 0 || off + 5 > bytes.len() {
                    continue;
                }
                let len = u32::from_be_bytes([
                    bytes[off],
                    bytes[off + 1],
                    bytes[off + 2],
                    bytes[off + 3],
                ]) as usize;
                let comp = bytes[off + 4];
                if comp != 2 || len <= 1 || off + 4 + len > bytes.len() {
                    continue;
                }
                let mut dec = ZlibDecoder::new(&bytes[off + 5..off + 4 + len]);
                let mut raw = Vec::new();
                if dec.read_to_end(&mut raw).is_ok()
                    && let Some(co) = process_chunk_nbt(&raw, &atlas)
                    && (!co.vertices.is_empty() || !co.beacons.is_empty() || !co.sign_texts.is_empty())
                {
                    local_out.push(co);
                }
            }
            local_out
        })
        .collect();

    let flat: Vec<ChunkBeOutput> = per_region.into_iter().flatten().collect();
    Ok(merge_chunk_outputs(atlas, flat))
}
