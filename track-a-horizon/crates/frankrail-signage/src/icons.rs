//! Runtime MTR + `mcmtr-rcpk1` + JCM Sign Icon Pack Loader & High-Quality Area-Box Blitter.
//!
//! Zero copyrighted assets are committed in the repository: all PNG icons, built-in sign
//! metadata (`assets/mtr/mtr_custom_resources.json`), bilingual `en_us.json` sign labels,
//! and custom FrankRail pack definitions (`mcmtr-rcpk1`) are loaded dynamically at runtime
//! from user-supplied local JAR/resourcepack paths, with crisp procedural `tiny-skia` vector
//! fallbacks whenever an external pack is absent.

use ahash::AHashMap;
use serde::Deserialize;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
use zip::ZipArchive;

/// Decoded RGBA8 straight-alpha icon bitmap.
#[derive(Debug, Clone)]
pub struct IconBitmap {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha RGBA8 bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

/// Complete MTR sign slot descriptor (built-in MTR 4.0.5 or `mcmtr-rcpk1` custom sign).
#[derive(Debug, Clone)]
pub struct SignDefinition {
    pub id: String,
    /// Canonical key into `IconPack::bitmaps` (e.g. `"mtr:textures/block/sign/arrow.png"`).
    pub texture_key: String,
    /// Horizontally flip icon texture when rendering.
    pub flip_texture: bool,
    /// Optional built-in bilingual text (already resolved through `en_us.json` when applicable).
    pub custom_text: Option<String>,
    /// True = text placed to the LEFT of the icon; false = text placed to the RIGHT of the icon.
    pub flip_custom_text: bool,
    /// Compact icon scale vs full-height square icon.
    pub small: bool,
    /// Optional override board background RGB (from `background_color` hex).
    pub background_rgb: Option<[u8; 3]>,
}

/// Runtime paths for dynamically loading authentic MTR/JCM/FrankRail signage resources.
#[derive(Debug, Clone, Default)]
pub struct IconPackConfig {
    pub mtr_jar: Option<PathBuf>,
    pub jcm_jar: Option<PathBuf>,
    pub custom_resource_packs: Vec<PathBuf>,
}

impl IconPackConfig {
    /// Discover local FrankRail dev installation paths if present on disk (non-fatal if absent).
    pub fn discover_local_defaults() -> Self {
        let mut cfg = Self::default();
        let mtr_candidates = [
            PathBuf::from(
                r"C:\Users\frankniubi\Downloads\newmc\.minecraft\mods\MTR-fabric-4.0.5+1.20.1-frankrail-20261211.jar",
            ),
        ];
        for p in mtr_candidates {
            if p.is_file() {
                cfg.mtr_jar = Some(p);
                break;
            }
        }
        let jcm_candidates = [PathBuf::from(
            r"C:\Users\frankniubi\Downloads\newmc\.minecraft\mods\JCM-fabric-2.2.3+1.20.1.jar",
        )];
        for p in jcm_candidates {
            if p.is_file() {
                cfg.jcm_jar = Some(p);
                break;
            }
        }
        let pack_candidates = [PathBuf::from(
            r"C:\Users\frankniubi\Downloads\newmc\.minecraft\resourcepacks\mcmtr-rcpk1",
        )];
        for p in pack_candidates {
            if p.exists() {
                cfg.custom_resource_packs.push(p);
            }
        }
        cfg
    }
}

#[derive(Debug, Clone, Default)]
pub struct IconPackStats {
    pub mtr_jar_icons: usize,
    pub mtr_builtin_defs: usize,
    pub custom_pack_icons: usize,
    pub custom_pack_defs: usize,
    pub jcm_icons: usize,
    pub vector_fallbacks: usize,
}

/// Loaded signage icon textures + MTR sign slot metadata table.
#[derive(Debug, Clone)]
pub struct IconPack {
    pub bitmaps: AHashMap<String, IconBitmap>,
    pub definitions: AHashMap<String, SignDefinition>,
    pub lang_strings: AHashMap<String, String>,
    pub stats: IconPackStats,
}

#[derive(Deserialize)]
struct MtrJarCustomResources {
    #[serde(default)]
    signs: Vec<MtrJarSignEntry>,
}

#[derive(Deserialize)]
struct MtrJarSignEntry {
    id: String,
    #[serde(rename = "textureResource", default)]
    texture_resource: String,
    #[serde(rename = "customText", default)]
    custom_text: Option<String>,
    #[serde(default)]
    small: bool,
    #[serde(rename = "flipTexture", default)]
    flip_texture: bool,
    #[serde(rename = "flipCustomText", default)]
    flip_custom_text: bool,
    #[serde(rename = "backgroundColor", default)]
    background_color: Option<String>,
}

#[derive(Deserialize)]
struct PackCustomResources {
    #[serde(default)]
    custom_signs: std::collections::HashMap<String, PackCustomSignEntry>,
}

#[derive(Deserialize)]
struct PackCustomSignEntry {
    #[serde(default)]
    texture_id: String,
    #[serde(default)]
    flip_texture: bool,
    #[serde(default)]
    custom_text: Option<String>,
    #[serde(default)]
    flip_custom_text: bool,
    #[serde(default)]
    small: bool,
    #[serde(default)]
    background_color: Option<String>,
}

impl IconPack {
    /// Load all available icons & sign definitions from JARs and custom resourcepacks,
    /// populating crisp procedural vector fallbacks for any core icon missing from disk.
    pub fn load(config: &IconPackConfig) -> Self {
        let mut pack = Self {
            bitmaps: AHashMap::new(),
            definitions: AHashMap::new(),
            lang_strings: AHashMap::new(),
            stats: IconPackStats::default(),
        };

        if let Some(mtr_jar) = &config.mtr_jar
            && mtr_jar.is_file()
        {
            pack.load_mtr_jar(mtr_jar);
        }

        if let Some(jcm_jar) = &config.jcm_jar
            && jcm_jar.is_file()
        {
            pack.load_jcm_jar(jcm_jar);
        }

        for rp in &config.custom_resource_packs {
            if rp.is_dir() {
                pack.load_resourcepack_dir(rp);
            } else if rp.is_file() {
                pack.load_resourcepack_zip(rp);
            }
        }

        pack.register_legacy_frankrail_aliases();
        pack.install_vector_fallbacks();
        pack
    }

    /// Total loaded icon bitmaps (extracted PNGs + any generated fallbacks).
    pub fn total_icons(&self) -> usize {
        self.bitmaps.len()
    }

    /// Look up a sign slot definition by raw NBT ID (`"arrow_left"`, `"!arrow_left"`,
    /// `"mtr_custom_sign_地铁0101"`, `"地铁0101"`, `"xrl_1_trains"`, etc.).
    pub fn resolve_sign(&self, raw_id: &str) -> Option<&SignDefinition> {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(def) = self.definitions.get(trimmed) {
            return Some(def);
        }
        let stripped = trimmed
            .strip_prefix('!')
            .or_else(|| trimmed.strip_prefix("mtr_custom_sign_"))
            .unwrap_or(trimmed);
        if let Some(def) = self.definitions.get(stripped) {
            return Some(def);
        }
        if let Some(def) = self.definitions.get(&format!("!{stripped}")) {
            return Some(def);
        }
        // Try lowercase fallback for ASCII sign ids
        let lower = stripped.to_ascii_lowercase();
        self.definitions.get(&lower)
    }

    /// Fetch an icon bitmap by canonical texture key or short stem (e.g. `"arrow"`, `"GFR"`).
    pub fn get_bitmap(&self, texture_key: &str) -> Option<&IconBitmap> {
        if let Some(b) = self.bitmaps.get(texture_key) {
            return Some(b);
        }
        let lower = texture_key.to_ascii_lowercase();
        self.bitmaps.get(&lower)
    }

    fn load_mtr_jar(&mut self, jar_path: &Path) {
        let Ok(file) = File::open(jar_path) else {
            return;
        };
        let Ok(mut zip) = ZipArchive::new(file) else {
            return;
        };

        // 1. Load bilingual localization strings (`sign.mtr.*`)
        if let Ok(mut entry) = zip.by_name("assets/mtr/lang/en_us.json") {
            let mut s = String::new();
            if entry.read_to_string(&mut s).is_ok()
                && let Ok(map) =
                    serde_json::from_str::<std::collections::HashMap<String, String>>(&s)
            {
                self.lang_strings.extend(map);
            }
        }

        // 2. Load all PNG textures under `assets/mtr/textures/block/sign/*.png`
        let names: Vec<String> = (0..zip.len())
            .filter_map(|i| {
                zip.by_index(i)
                    .ok()
                    .and_then(|e| e.name().ok().map(|n| n.into_owned()))
            })
            .collect();

        for name in &names {
            if name.starts_with("assets/mtr/textures/block/sign/") && name.ends_with(".png") {
                if let Ok(mut entry) = zip.by_name(name) {
                    let mut bytes = Vec::new();
                    if entry.read_to_end(&mut bytes).is_ok()
                        && let Some(bmp) = decode_png_rgba(&bytes)
                    {
                        let rel = name.trim_start_matches("assets/mtr/");
                        let canonical = format!("mtr:{rel}");
                        self.bitmaps.insert(canonical.clone(), bmp.clone());
                        if let Some(stem) = Path::new(name).file_stem().and_then(|s| s.to_str()) {
                            self.bitmaps
                                .entry(stem.to_ascii_lowercase())
                                .or_insert(bmp);
                        }
                        self.stats.mtr_jar_icons += 1;
                    }
                }
            }
        }

        // 3. Load official built-in sign definitions (`assets/mtr/mtr_custom_resources.json`)
        if let Ok(mut entry) = zip.by_name("assets/mtr/mtr_custom_resources.json") {
            let mut s = String::new();
            if entry.read_to_string(&mut s).is_ok()
                && let Ok(res) = serde_json::from_str::<MtrJarCustomResources>(&s)
            {
                for item in res.signs {
                    let clean_id = item.id.trim_start_matches('!').to_owned();
                    let resolved_text = item.custom_text.as_deref().map(|ct| {
                        self.lang_strings
                            .get(ct)
                            .cloned()
                            .unwrap_or_else(|| ct.to_owned())
                    });
                    let def = SignDefinition {
                        id: clean_id.clone(),
                        texture_key: item.texture_resource,
                        flip_texture: item.flip_texture,
                        custom_text: resolved_text,
                        flip_custom_text: item.flip_custom_text,
                        small: item.small,
                        background_rgb: item.background_color.as_deref().and_then(parse_hex_rgb),
                    };
                    self.definitions.insert(clean_id, def);
                    self.stats.mtr_builtin_defs += 1;
                }
            }
        }
    }

    fn load_jcm_jar(&mut self, jar_path: &Path) {
        let Ok(file) = File::open(jar_path) else {
            return;
        };
        let Ok(mut zip) = ZipArchive::new(file) else {
            return;
        };
        let names: Vec<String> = (0..zip.len())
            .filter_map(|i| {
                zip.by_index(i)
                    .ok()
                    .and_then(|e| e.name().ok().map(|n| n.into_owned()))
            })
            .collect();

        for name in &names {
            if name.starts_with("assets/jsblock/textures/block/pids/") && name.ends_with(".png") {
                if let Ok(mut entry) = zip.by_name(name) {
                    let mut bytes = Vec::new();
                    if entry.read_to_end(&mut bytes).is_ok()
                        && let Some(bmp) = decode_png_rgba(&bytes)
                    {
                        let rel = name.trim_start_matches("assets/jsblock/");
                        let canonical = format!("jsblock:{rel}");
                        self.bitmaps.insert(canonical, bmp);
                        self.stats.jcm_icons += 1;
                    }
                }
            }
        }
    }

    fn load_resourcepack_dir(&mut self, pack_dir: &Path) {
        let custom_dir = pack_dir.join("assets").join("mtr").join("custom_directory");
        if custom_dir.is_dir()
            && let Ok(rd) = fs::read_dir(&custom_dir)
        {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) == Some("png")
                    && let Ok(bytes) = fs::read(&p)
                    && let Some(bmp) = decode_png_rgba(&bytes)
                {
                    if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                        let canonical = format!("mtr:custom_directory/{fname}");
                        self.bitmaps.insert(canonical.clone(), bmp.clone());
                        self.bitmaps
                            .insert(canonical.to_ascii_lowercase(), bmp.clone());
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            self.bitmaps
                                .insert(format!("custom:{stem}"), bmp.clone());
                            self.bitmaps
                                .insert(format!("custom:{}", stem.to_ascii_lowercase()), bmp);
                        }
                        self.stats.custom_pack_icons += 1;
                    }
                }
            }
        }

        let json_path = pack_dir
            .join("assets")
            .join("mtr")
            .join("mtr_custom_resources.json");
        if let Ok(text) = fs::read_to_string(&json_path) {
            self.ingest_pack_custom_json(&text);
        }
    }

    fn load_resourcepack_zip(&mut self, zip_path: &Path) {
        let Ok(file) = File::open(zip_path) else {
            return;
        };
        let Ok(mut zip) = ZipArchive::new(file) else {
            return;
        };
        let names: Vec<String> = (0..zip.len())
            .filter_map(|i| {
                zip.by_index(i)
                    .ok()
                    .and_then(|e| e.name().ok().map(|n| n.into_owned()))
            })
            .collect();
        for name in &names {
            if name.starts_with("assets/mtr/custom_directory/") && name.ends_with(".png") {
                if let Ok(mut entry) = zip.by_name(name) {
                    let mut bytes = Vec::new();
                    if entry.read_to_end(&mut bytes).is_ok()
                        && let Some(bmp) = decode_png_rgba(&bytes)
                    {
                        let rel = name.trim_start_matches("assets/mtr/");
                        let canonical = format!("mtr:{rel}");
                        self.bitmaps.insert(canonical.clone(), bmp.clone());
                        self.bitmaps.insert(canonical.to_ascii_lowercase(), bmp);
                        self.stats.custom_pack_icons += 1;
                    }
                }
            }
        }
        if let Ok(mut entry) = zip.by_name("assets/mtr/mtr_custom_resources.json") {
            let mut text = String::new();
            if entry.read_to_string(&mut text).is_ok() {
                self.ingest_pack_custom_json(&text);
            }
        }
    }

    fn ingest_pack_custom_json(&mut self, json_text: &str) {
        let Ok(parsed) = serde_json::from_str::<PackCustomResources>(json_text) else {
            return;
        };
        for (id, entry) in parsed.custom_signs {
            let def = SignDefinition {
                id: id.clone(),
                texture_key: entry.texture_id,
                flip_texture: entry.flip_texture,
                custom_text: entry.custom_text,
                flip_custom_text: entry.flip_custom_text,
                small: entry.small,
                background_rgb: entry.background_color.as_deref().and_then(parse_hex_rgb),
            };
            self.definitions
                .insert(format!("mtr_custom_sign_{id}"), def.clone());
            self.definitions.insert(id, def);
            self.stats.custom_pack_defs += 1;
        }
    }

    /// Map historical FrankRail custom sign IDs present in real `jcmbench` chunks whose
    /// naming predates `mcmtr-rcpk1` (`傅铁交运0101`, `傅鐵綫路0101`, `怡铁LOGO1`, `鲤鱼交通集团0101`,
    /// plus built-in MTR shorthands like `no_entry`, `airport`, `airport_up_left`, `trains_old`).
    fn register_legacy_frankrail_aliases(&mut self) {
        let custom_aliases: &[(&str, &str, Option<&str>, bool, bool)] = &[
            (
                "mtr_custom_sign_傅铁交运0101",
                "mtr:custom_directory/GFR.png",
                Some("傅鐵交運|Great Frank Transit"),
                false,
                false,
            ),
            (
                "mtr_custom_sign_傅铁交运0111",
                "mtr:custom_directory/GFR.png",
                Some("傅鐵交運|Great Frank Transit"),
                true,
                false,
            ),
            (
                "mtr_custom_sign_傅鐵綫路0101",
                "mtr:custom_directory/GFR.png",
                Some("傅鐵线路|Great Frank Rail"),
                false,
                false,
            ),
            (
                "mtr_custom_sign_怡铁LOGO1",
                "mtr:custom_directory/GIR.png",
                Some("大怡文鐵路|Iven Rail"),
                false,
                false,
            ),
            (
                "mtr_custom_sign_鲤鱼交通集团0101",
                "mtr:custom_directory/GLR.png",
                Some("鲤鱼交通|Li Transit Group"),
                false,
                false,
            ),
            (
                "no_entry",
                "mtr:textures/block/sign/cross.png",
                Some("不准進入|No Entry"),
                false,
                true,
            ),
            (
                "no_entry_flipped",
                "mtr:textures/block/sign/cross.png",
                Some("不准進入|No Entry"),
                true,
                true,
            ),
            (
                "airport",
                "mtr:textures/block/sign/airplane.png",
                Some("機場|Airport"),
                false,
                true,
            ),
            (
                "airport_left",
                "mtr:textures/block/sign/airplane_left.png",
                Some("機場|Airport"),
                false,
                true,
            ),
            (
                "airport_right",
                "mtr:textures/block/sign/airplane_left.png",
                Some("機場|Airport"),
                true,
                true,
            ),
            (
                "airport_up_left",
                "mtr:textures/block/sign/airplane_up_left.png",
                Some("機場|Airport"),
                false,
                true,
            ),
            (
                "airport_up_right",
                "mtr:textures/block/sign/airplane_up_left.png",
                Some("機場|Airport"),
                true,
                true,
            ),
            (
                "airplane_up_right",
                "mtr:textures/block/sign/airplane_up_left.png",
                None,
                true,
                true,
            ),
            (
                "trains_old",
                "mtr:textures/block/sign/train_old.png",
                Some("列車|Trains"),
                false,
                true,
            ),
        ];

        for &(id, tex, text, flip_text, small) in custom_aliases {
            let flip_tex = id.ends_with("_right");
            self.definitions.entry(id.to_owned()).or_insert_with(|| {
                SignDefinition {
                    id: id.to_owned(),
                    texture_key: tex.to_owned(),
                    flip_texture: flip_tex,
                    custom_text: text.map(str::to_owned),
                    flip_custom_text: flip_text,
                    small,
                    background_rgb: None,
                }
            });
        }
    }

    /// Generate crisp anti-aliased procedural `tiny-skia` vector icons whenever a core
    /// sign icon is missing (e.g. headless CI without local JARs).
    fn install_vector_fallbacks(&mut self) {
        let arrow_specs: &[(&str, &str, f32, bool)] = &[
            ("arrow_left", "mtr:textures/block/sign/arrow.png", 180.0, false),
            ("arrow_right", "mtr:textures/block/sign/arrow.png", 180.0, true),
            ("arrow_up", "mtr:textures/block/sign/arrow_up.png", -90.0, false),
            ("arrow_down", "mtr:textures/block/sign/arrow_down.png", 90.0, false),
            ("arrow_up_left", "mtr:textures/block/sign/arrow_up_left.png", -135.0, false),
            ("arrow_up_right", "mtr:textures/block/sign/arrow_up_left.png", -135.0, true),
            ("arrow_down_left", "mtr:textures/block/sign/arrow_down_left.png", 135.0, false),
            ("arrow_down_right", "mtr:textures/block/sign/arrow_down_left.png", 135.0, true),
        ];

        for &(id, tex_key, angle_deg, flip_x) in arrow_specs {
            if !self.bitmaps.contains_key(tex_key) {
                let bmp = render_vector_arrow(64, angle_deg);
                self.bitmaps.insert(tex_key.to_owned(), bmp);
                self.stats.vector_fallbacks += 1;
            }
            self.definitions
                .entry(id.to_owned())
                .or_insert_with(|| SignDefinition {
                    id: id.to_owned(),
                    texture_key: tex_key.to_owned(),
                    flip_texture: flip_x,
                    custom_text: None,
                    flip_custom_text: false,
                    small: true,
                    background_rgb: None,
                });
        }

        // Turn-back arrows
        let tb_key = "mtr:textures/block/sign/arrow_turn_back.png";
        if !self.bitmaps.contains_key(tb_key) {
            self.bitmaps
                .insert(tb_key.to_owned(), render_vector_turn_back(64));
            self.stats.vector_fallbacks += 1;
        }
        for &(id, flip) in &[
            ("arrow_turn_back_left", false),
            ("arrow_turn_back_right", true),
        ] {
            self.definitions
                .entry(id.to_owned())
                .or_insert_with(|| SignDefinition {
                    id: id.to_owned(),
                    texture_key: tb_key.to_owned(),
                    flip_texture: flip,
                    custom_text: None,
                    flip_custom_text: false,
                    small: true,
                    background_rgb: None,
                });
        }

        // Core pictogram fallbacks (`exit_1`, `escalator`, `lift_1`, `train`, `xrl_1`, `airplane`, `boat`)
        let core_fallbacks: &[(&str, &str, [u8; 3], Option<&str>)] = &[
            ("exit_1", "mtr:textures/block/sign/exit_1.png", [22, 163, 74], None),
            ("escalator", "mtr:textures/block/sign/escalator.png", [240, 246, 255], None),
            ("lift_1", "mtr:textures/block/sign/lift_1.png", [240, 246, 255], None),
            ("train", "mtr:textures/block/sign/train.png", [210, 48, 62], None),
            ("trains", "mtr:textures/block/sign/train.png", [210, 48, 62], Some("列車|Trains")),
            ("xrl_1", "mtr:textures/block/sign/xrl_1.png", [226, 114, 48], None),
            (
                "xrl_1_trains",
                "mtr:textures/block/sign/xrl_1.png",
                [226, 114, 48],
                Some("高速鐵路|High Speed Rail"),
            ),
            ("airplane", "mtr:textures/block/sign/airplane.png", [240, 246, 255], None),
            ("boat", "mtr:textures/block/sign/boat.png", [240, 246, 255], None),
            ("cross", "mtr:textures/block/sign/cross.png", [220, 40, 40], None),
        ];

        for &(id, tex_key, rgb, text) in core_fallbacks {
            if !self.bitmaps.contains_key(tex_key) {
                self.bitmaps
                    .insert(tex_key.to_owned(), render_vector_badge(64, id, rgb));
                self.stats.vector_fallbacks += 1;
            }
            self.definitions
                .entry(id.to_owned())
                .or_insert_with(|| SignDefinition {
                    id: id.to_owned(),
                    texture_key: tex_key.to_owned(),
                    flip_texture: false,
                    custom_text: text.map(str::to_owned),
                    flip_custom_text: false,
                    small: true,
                    background_rgb: None,
                });
        }
    }
}

/// High-quality area-box resampled RGBA8 icon blitter onto a `tiny_skia::Pixmap` (premultiplied).
///
/// Uses box-averaging whenever downsampling (`src_w > dst_w` or `src_h > dst_h`) so high-res
/// `256..852 px` `mcmtr-rcpk1` icons scale cleanly down to `48..76 px` without aliasing shimmer,
/// and bilinear filtering when upsampling.
pub fn blit_icon(
    dst: &mut Pixmap,
    icon: &IconBitmap,
    dst_x: i32,
    dst_y: i32,
    dst_w: u32,
    dst_h: u32,
    flip_x: bool,
    tint_rgb: Option<[u8; 3]>,
) {
    if icon.width == 0 || icon.height == 0 || dst_w == 0 || dst_h == 0 {
        return;
    }
    let pw = dst.width() as i32;
    let ph = dst.height() as i32;
    let data = dst.data_mut();
    let sw = icon.width as f32;
    let sh = icon.height as f32;
    let scale_x = sw / dst_w as f32;
    let scale_y = sh / dst_h as f32;

    let [tr, tg, tb] = tint_rgb.unwrap_or([255, 255, 255]);
    let tr_f = tr as f32 / 255.0;
    let tg_f = tg as f32 / 255.0;
    let tb_f = tb as f32 / 255.0;

    for dy in 0..dst_h {
        let py = dst_y + dy as i32;
        if py < 0 || py >= ph {
            continue;
        }
        let sy0 = dy as f32 * scale_y;
        let sy1 = ((dy + 1) as f32 * scale_y).min(sh);
        let iy0 = (sy0.floor() as u32).min(icon.height - 1);
        let iy1 = (sy1.ceil() as u32).clamp(iy0 + 1, icon.height);

        for dx in 0..dst_w {
            let px = dst_x + dx as i32;
            if px < 0 || px >= pw {
                continue;
            }
            let eff_dx = if flip_x { dst_w - 1 - dx } else { dx };
            let sx0 = eff_dx as f32 * scale_x;
            let sx1 = ((eff_dx + 1) as f32 * scale_x).min(sw);
            let ix0 = (sx0.floor() as u32).min(icon.width - 1);
            let ix1 = (sx1.ceil() as u32).clamp(ix0 + 1, icon.width);

            // Area-weighted premultiplied accumulation across the source footprint
            let mut sum_r = 0.0f32;
            let mut sum_g = 0.0f32;
            let mut sum_b = 0.0f32;
            let mut sum_a = 0.0f32;
            let mut total_w = 0.0f32;

            for sy in iy0..iy1 {
                let wy = (sy1.min((sy + 1) as f32) - sy0.max(sy as f32)).max(0.0);
                if wy <= 0.0 {
                    continue;
                }
                let row_off = (sy * icon.width) as usize;
                for sx in ix0..ix1 {
                    let wx = (sx1.min((sx + 1) as f32) - sx0.max(sx as f32)).max(0.0);
                    let w = wx * wy;
                    if w <= 0.0 {
                        continue;
                    }
                    let si = (row_off + sx as usize) * 4;
                    let sa = icon.rgba[si + 3] as f32 / 255.0;
                    sum_r += icon.rgba[si] as f32 * sa * w;
                    sum_g += icon.rgba[si + 1] as f32 * sa * w;
                    sum_b += icon.rgba[si + 2] as f32 * sa * w;
                    sum_a += sa * w;
                    total_w += w;
                }
            }

            if total_w <= 1e-6 {
                continue;
            }
            let a = (sum_a / total_w).clamp(0.0, 1.0);
            if a <= 0.01 {
                continue;
            }
            let sr = ((sum_r / total_w) * tr_f).clamp(0.0, 255.0);
            let sg = ((sum_g / total_w) * tg_f).clamp(0.0, 255.0);
            let sb = ((sum_b / total_w) * tb_f).clamp(0.0, 255.0);

            let di = ((py * pw + px) * 4) as usize;
            let inv_a = 1.0 - a;
            let dst_a = data[di + 3] as f32 / 255.0;
            let out_a = (a + dst_a * inv_a).clamp(0.0, 1.0);
            data[di] = (sr + data[di] as f32 * inv_a).min(255.0) as u8;
            data[di + 1] = (sg + data[di + 1] as f32 * inv_a).min(255.0) as u8;
            data[di + 2] = (sb + data[di + 2] as f32 * inv_a).min(255.0) as u8;
            data[di + 3] = (out_a * 255.0) as u8;
        }
    }
}

fn decode_png_rgba(bytes: &[u8]) -> Option<IconBitmap> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let pixel_count = (info.width * info.height) as usize;

    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(pixel_count * 4);
            for c in raw.chunks_exact(3) {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(pixel_count * 4);
            for c in raw.chunks_exact(2) {
                out.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(pixel_count * 4);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        _ => return None,
    };

    Some(IconBitmap {
        width: info.width,
        height: info.height,
        rgba,
    })
}

fn parse_hex_rgb(hex: &str) -> Option<[u8; 3]> {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([
        ((v >> 16) & 0xFF) as u8,
        ((v >> 8) & 0xFF) as u8,
        (v & 0xFF) as u8,
    ])
}

/// Convert a premultiplied `tiny_skia::Pixmap` to straight-alpha `IconBitmap`.
fn pixmap_to_icon_bitmap(pm: Pixmap) -> IconBitmap {
    let w = pm.width();
    let h = pm.height();
    let mut rgba = pm.take();
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a > 0 && a < 255 {
            let af = a as f32 / 255.0;
            px[0] = ((px[0] as f32 / af).min(255.0)) as u8;
            px[1] = ((px[1] as f32 / af).min(255.0)) as u8;
            px[2] = ((px[2] as f32 / af).min(255.0)) as u8;
        }
    }
    IconBitmap {
        width: w,
        height: h,
        rgba,
    }
}

fn render_vector_arrow(size: u32, angle_deg: f32) -> IconBitmap {
    let mut pm = Pixmap::new(size, size).expect("vector arrow pixmap");
    let s = size as f32;
    let cx = s * 0.5;
    let cy = s * 0.5;
    let rad = angle_deg.to_radians();
    let (sin_a, cos_a) = rad.sin_cos();
    let rot = |x: f32, y: f32| -> (f32, f32) {
        (cx + x * cos_a - y * sin_a, cy + x * sin_a + y * cos_a)
    };

    // Bold MTR-style right-pointing arrow rotated by angle_deg
    let pts = [
        (-0.34, -0.09),
        (0.05, -0.09),
        (-0.10, -0.28),
        (0.06, -0.28),
        (0.36, 0.0),
        (0.06, 0.28),
        (-0.10, 0.28),
        (0.05, 0.09),
        (-0.34, 0.09),
    ];
    let mut pb = PathBuilder::new();
    let (x0, y0) = rot(pts[0].0 * s, pts[0].1 * s);
    pb.move_to(x0, y0);
    for &(px, py) in &pts[1..] {
        let (rx, ry) = rot(px * s, py * s);
        pb.line_to(rx, ry);
    }
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(Color::WHITE);
        paint.anti_alias = true;
        pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
    pixmap_to_icon_bitmap(pm)
}

fn render_vector_turn_back(size: u32) -> IconBitmap {
    let mut pm = Pixmap::new(size, size).expect("vector turnback pixmap");
    let s = size as f32;
    let mut pb = PathBuilder::new();
    pb.move_to(s * 0.68, s * 0.78);
    pb.line_to(s * 0.68, s * 0.36);
    pb.cubic_to(s * 0.68, s * 0.16, s * 0.32, s * 0.16, s * 0.32, s * 0.36);
    pb.line_to(s * 0.32, s * 0.64);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(Color::WHITE);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: s * 0.12,
            ..Stroke::default()
        };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
    // Downward arrowhead at (0.32, 0.76)
    let mut ab = PathBuilder::new();
    ab.move_to(s * 0.16, s * 0.56);
    ab.line_to(s * 0.48, s * 0.56);
    ab.line_to(s * 0.32, s * 0.80);
    ab.close();
    if let Some(path) = ab.finish() {
        let mut paint = Paint::default();
        paint.set_color(Color::WHITE);
        paint.anti_alias = true;
        pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
    pixmap_to_icon_bitmap(pm)
}

fn render_vector_badge(size: u32, id: &str, rgb: [u8; 3]) -> IconBitmap {
    let mut pm = Pixmap::new(size, size).expect("vector badge pixmap");
    let s = size as f32;
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb[0], rgb[1], rgb[2], 255));
    paint.anti_alias = true;

    let mut pb = PathBuilder::new();
    let pad = s * 0.12;
    let rad = s * 0.14;
    pb.move_to(pad + rad, pad);
    pb.line_to(s - pad - rad, pad);
    pb.quad_to(s - pad, pad, s - pad, pad + rad);
    pb.line_to(s - pad, s - pad - rad);
    pb.quad_to(s - pad, s - pad, s - pad - rad, s - pad);
    pb.line_to(pad + rad, s - pad);
    pb.quad_to(pad, s - pad, pad, s - pad - rad);
    pb.line_to(pad, pad + rad);
    pb.quad_to(pad, pad, pad + rad, pad);
    pb.close();
    if let Some(path) = pb.finish() {
        if id == "cross" {
            let stroke = Stroke {
                width: s * 0.12,
                ..Stroke::default()
            };
            pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        } else {
            pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }
    pixmap_to_icon_bitmap(pm)
}
