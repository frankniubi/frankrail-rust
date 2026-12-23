//! Runtime Minecraft 1.20.1 + MTR/JCM/LU/RU/mtrsignage/ResourcePack blockstate, JSON model,
//! and texture asset loader (strictly read-only extraction from local JARs & directories).

use ahash::{AHashMap, AHashSet};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// A read-only runtime asset source (either a Minecraft/Mod `.jar`/`.zip` archive or an unpacked resource pack directory).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetSource {
    Jar(PathBuf),
    Directory(PathBuf),
}

impl AssetSource {
    pub fn path(&self) -> &Path {
        match self {
            Self::Jar(p) | Self::Directory(p) => p,
        }
    }

    /// Auto-discover local Minecraft 1.20.1, MTR/JCM/LU/RU/mtrsignage/mod JARs, and local resource packs
    /// in Minecraft's canonical stacking order: Vanilla -> Mod JARs -> Resource Packs.
    pub fn discover_default() -> Vec<Self> {
        Self::discover_with_extra(&[])
    }

    /// Auto-discover default local sources plus any caller-provided extra JARs or resource pack directories.
    pub fn discover_with_extra(extra_paths: &[PathBuf]) -> Vec<Self> {
        let mut sources: Vec<Self> = Vec::new();
        let mut seen_paths: AHashSet<PathBuf> = AHashSet::new();
        let mut seen_jar_names: AHashSet<String> = AHashSet::new();

        fn push_jar(
            p: PathBuf,
            sources: &mut Vec<AssetSource>,
            seen_paths: &mut AHashSet<PathBuf>,
            seen_jar_names: &mut AHashSet<String>,
        ) {
            if !p.is_file() {
                return;
            }
            let canon = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            let fname = p
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if seen_paths.insert(canon) && seen_jar_names.insert(fname) {
                sources.push(AssetSource::Jar(p));
            }
        }

        fn push_dir(
            p: PathBuf,
            sources: &mut Vec<AssetSource>,
            seen_paths: &mut AHashSet<PathBuf>,
        ) {
            if !p.is_dir() {
                return;
            }
            let canon = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if seen_paths.insert(canon) {
                sources.push(AssetSource::Directory(p));
            }
        }

        // 1. Vanilla Minecraft 1.20.1 client JAR (base layer)
        let vanilla_candidates = [
            PathBuf::from(
                r"C:\Users\frankniubi\Downloads\newmc\.minecraft\versions\1.20.1-Quilt\1.20.1-Quilt.jar",
            ),
            PathBuf::from(
                r"C:\Users\frankniubi\Downloads\newmc\.minecraft\versions\1.20.1\1.20.1.jar",
            ),
        ];
        let mut found_vanilla = false;
        for vc in vanilla_candidates {
            if vc.is_file() {
                push_jar(vc, &mut sources, &mut seen_paths, &mut seen_jar_names);
                found_vanilla = true;
                break;
            }
        }
        if !found_vanilla && let Ok(appdata) = std::env::var("APPDATA") {
            let ver_dir = PathBuf::from(appdata).join(".minecraft").join("versions");
            if let Ok(rd) = std::fs::read_dir(ver_dir) {
                let mut candidates: Vec<PathBuf> = rd
                    .flatten()
                    .filter_map(|ent| {
                        let name = ent.file_name().to_string_lossy().to_string();
                        if name.starts_with("1.20.1") {
                            let jp = ent.path().join(format!("{name}.jar"));
                            if jp.is_file() {
                                return Some(jp);
                            }
                        }
                        None
                    })
                    .collect();
                candidates.sort();
                if let Some(first) = candidates.into_iter().next() {
                    push_jar(first, &mut sources, &mut seen_paths, &mut seen_jar_names);
                }
            }
        }

        // 2. Local mod JARs (MTR, JCM, London Underground, Russian Metro, mtrsignage, plus content mods)
        let mod_dirs = [
            PathBuf::from(r"C:\Users\frankniubi\Downloads\newmc\.minecraft\mods"),
            PathBuf::from(r"C:\Users\frankniubi\Downloads\mtr-optimize\jcm-accel\prodtest\mods"),
        ];
        let mut mod_jars: Vec<PathBuf> = Vec::new();
        for md in &mod_dirs {
            if let Ok(rd) = std::fs::read_dir(md) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jar")) {
                        let fname = p
                            .file_name()
                            .map(|s| s.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default();
                        if is_asset_bearing_mod_jar(&fname) {
                            mod_jars.push(p);
                        }
                    }
                }
            }
        }
        // Deterministic load priority: MTR core first, then JCM, LU, RU, mtrsignage, then other content mods.
        mod_jars.sort_by_key(|p| {
            let fname = p
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let prio = if fname.starts_with("mtr-fabric-") {
                0
            } else if fname.starts_with("jcm-") {
                1
            } else if fname.contains("london") {
                2
            } else if fname.contains("russian") {
                3
            } else if fname.contains("mtrsignage") {
                4
            } else {
                10
            };
            (prio, fname)
        });
        for jp in mod_jars {
            push_jar(jp, &mut sources, &mut seen_paths, &mut seen_jar_names);
        }

        // 3. Local resource packs (highest default priority — overrides vanilla/mod textures)
        let rcpk_candidates = [PathBuf::from(
            r"C:\Users\frankniubi\Downloads\newmc\.minecraft\resourcepacks\mcmtr-rcpk1",
        )];
        for rp in rcpk_candidates {
            if rp.is_dir() {
                push_dir(rp, &mut sources, &mut seen_paths);
            } else if rp.is_file() {
                push_jar(rp, &mut sources, &mut seen_paths, &mut seen_jar_names);
            }
        }

        // 4. Caller-provided extra paths (highest override priority)
        for ep in extra_paths {
            if ep.is_file() {
                push_jar(ep.clone(), &mut sources, &mut seen_paths, &mut seen_jar_names);
            } else if ep.is_dir() {
                if ep.join("assets").is_dir() {
                    push_dir(ep.clone(), &mut sources, &mut seen_paths);
                } else if let Ok(rd) = std::fs::read_dir(ep) {
                    let mut found: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                    found.sort();
                    for child in found {
                        if child.is_file()
                            && child
                                .extension()
                                .is_some_and(|e| e.eq_ignore_ascii_case("jar") || e.eq_ignore_ascii_case("zip"))
                        {
                            push_jar(child, &mut sources, &mut seen_paths, &mut seen_jar_names);
                        } else if child.is_dir() && child.join("assets").is_dir() {
                            push_dir(child, &mut sources, &mut seen_paths);
                        }
                    }
                }
            }
        }

        sources
    }
}

fn is_asset_bearing_mod_jar(fname_lower: &str) -> bool {
    // Include all transit & block-defining mods; skip pure perf/UI/library mods that have no block models.
    const SKIP: &[&str] = &[
        "sodium",
        "indium",
        "c2me",
        "entityculling",
        "immediatelyfast",
        "memoryleakfix",
        "modernfix",
        "modmenu",
        "fabric-api",
        "voxelmap",
        "axiom",
        "edifice",
        "frankrail-rust-bridge",
        "reeses_sodium",
    ];
    if SKIP.iter().any(|s| fname_lower.contains(s)) {
        return false;
    }
    true
}

/// Normalize a Minecraft resource identifier (adds `"minecraft:"` if no namespace is present).
pub fn canonicalize_id(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('/');
    if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("minecraft:{trimmed}")
    }
}

/// Normalize a texture identifier (strips optional `.png` and adds `"minecraft:"` if no namespace).
pub fn canonicalize_texture_id(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches('/')
        .strip_suffix(".png")
        .unwrap_or(raw.trim().trim_start_matches('/'));
    canonicalize_id(trimmed)
}

/// Split `"namespace:path"` into `("namespace", "path")`, defaulting namespace to `"minecraft"`.
pub fn split_ns(id: &str) -> (&str, &str) {
    id.split_once(':').unwrap_or(("minecraft", id))
}

// ---------------------------------------------------------------------------
// Minecraft Blockstate JSON Schema
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    fn into_vec(self) -> Vec<T> {
        match self {
            Self::One(v) => vec![v],
            Self::Many(v) => v,
        }
    }
}

/// Single variant application inside `variants` or `multipart.apply`.
#[derive(Clone, Debug, Deserialize)]
pub struct VariantSpec {
    pub model: String,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub uvlock: bool,
    #[serde(default = "default_weight")]
    pub weight: u32,
}

fn default_weight() -> u32 {
    1
}

/// Parsed multipart `when` predicate supporting recursive `OR`, `AND`, and pipe-separated property values.
#[derive(Clone, Debug)]
pub enum MultipartWhen {
    Or(Vec<MultipartWhen>),
    And(Vec<MultipartWhen>),
    /// All `(property_name, allowed_values)` entries must match simultaneously.
    Properties(Vec<(String, Vec<String>)>),
}

impl MultipartWhen {
    fn from_json(val: &serde_json::Value) -> Option<Self> {
        let obj = val.as_object()?;
        if let Some(or_val) = obj.get("OR") {
            let arr = or_val.as_array()?;
            let sub: Vec<Self> = arr.iter().filter_map(Self::from_json).collect();
            return Some(Self::Or(sub));
        }
        if let Some(and_val) = obj.get("AND") {
            let arr = and_val.as_array()?;
            let sub: Vec<Self> = arr.iter().filter_map(Self::from_json).collect();
            return Some(Self::And(sub));
        }
        let mut props = Vec::with_capacity(obj.len());
        for (k, v) in obj {
            let val_str = match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Bool(b) => b.to_string(),
                serde_json::Value::Number(n) => n.to_string(),
                _ => continue,
            };
            let allowed: Vec<String> = val_str.split('|').map(|s| s.to_string()).collect();
            props.push((k.clone(), allowed));
        }
        Some(Self::Properties(props))
    }

    /// Evaluate predicate against a blockstate property lookup.
    /// If a property key referenced by `when` is omitted from `props` (partial caller query),
    /// treat it as matching `"false"` / `"none"` only when `default_missing` is enabled.
    pub fn matches(&self, props: &[(String, String)], default_missing: bool) -> bool {
        match self {
            Self::Or(cases) => cases.iter().any(|c| c.matches(props, default_missing)),
            Self::And(cases) => cases.iter().all(|c| c.matches(props, default_missing)),
            Self::Properties(conds) => conds.iter().all(|(key, allowed)| {
                if let Some((_, actual)) = props.iter().find(|(k, _)| k == key) {
                    allowed.iter().any(|a| a == actual)
                } else if default_missing {
                    allowed.iter().any(|a| a == "false" || a == "none")
                } else {
                    false
                }
            }),
        }
    }
}

/// Single entry in a blockstate `multipart` array.
#[derive(Clone, Debug)]
pub struct MultipartCase {
    pub when: Option<MultipartWhen>,
    pub apply: Vec<VariantSpec>,
}

/// Parsed Minecraft blockstate JSON (`variants` and/or `multipart`).
#[derive(Clone, Debug)]
pub struct BlockStateDef {
    /// Each variant key parsed into sorted `(prop_name, prop_val)` pairs alongside its weighted `VariantSpec` list.
    pub variants: Vec<(Vec<(String, String)>, Vec<VariantSpec>)>,
    pub multipart: Vec<MultipartCase>,
}

#[derive(Deserialize)]
struct RawBlockStateJson {
    variants: Option<HashMap<String, OneOrMany<VariantSpec>>>,
    multipart: Option<Vec<RawMultipartCaseJson>>,
}

#[derive(Deserialize)]
struct RawMultipartCaseJson {
    when: Option<serde_json::Value>,
    apply: OneOrMany<VariantSpec>,
}

impl BlockStateDef {
    fn from_json_str(s: &str) -> Result<Self, serde_json::Error> {
        let cleaned = s.strip_prefix('\u{feff}').unwrap_or(s);
        let raw: RawBlockStateJson = serde_json::from_str(cleaned)?;
        let mut variants = Vec::new();
        if let Some(vmap) = raw.variants {
            let mut entries: Vec<(String, OneOrMany<VariantSpec>)> = vmap.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (k, v) in entries {
                let mut pairs = Vec::new();
                if !k.trim().is_empty() {
                    for part in k.split(',') {
                        if let Some((pk, pv)) = part.split_once('=') {
                            pairs.push((pk.trim().to_string(), pv.trim().to_string()));
                        }
                    }
                    pairs.sort_by(|a, b| a.0.cmp(&b.0));
                }
                variants.push((pairs, v.into_vec()));
            }
        }
        let mut multipart = Vec::new();
        if let Some(mps) = raw.multipart {
            for mp in mps {
                let when = mp.when.as_ref().and_then(MultipartWhen::from_json);
                multipart.push(MultipartCase {
                    when,
                    apply: mp.apply.into_vec(),
                });
            }
        }
        Ok(Self {
            variants,
            multipart,
        })
    }
}

// ---------------------------------------------------------------------------
// Minecraft Block Model JSON Schema
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
pub struct RawElementRotation {
    pub origin: [f32; 3],
    pub axis: String,
    pub angle: f32,
    #[serde(default)]
    pub rescale: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RawFace {
    pub uv: Option<[f32; 4]>,
    pub texture: String,
    pub cullface: Option<String>,
    #[serde(default)]
    pub rotation: i32,
    #[serde(default = "default_tintindex")]
    pub tintindex: i32,
}

fn default_tintindex() -> i32 {
    -1
}

#[derive(Clone, Debug, Deserialize)]
pub struct RawElement {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub rotation: Option<RawElementRotation>,
    #[serde(default = "default_shade")]
    pub shade: bool,
    #[serde(default)]
    pub faces: HashMap<String, RawFace>,
}

fn default_shade() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
pub struct RawBlockModel {
    pub parent: Option<String>,
    #[serde(default)]
    pub ambientocclusion: Option<bool>,
    #[serde(default)]
    pub render_type: Option<String>,
    #[serde(default)]
    pub textures: HashMap<String, String>,
    #[serde(default)]
    pub elements: Option<Vec<RawElement>>,
}

impl RawBlockModel {
    fn from_json_str(s: &str) -> Result<Self, serde_json::Error> {
        let cleaned = s.strip_prefix('\u{feff}').unwrap_or(s);
        serde_json::from_str(cleaned)
    }
}

/// Fully inherited model after walking the entire `parent` chain.
#[derive(Clone, Debug)]
pub struct ResolvedModel {
    pub model_id: String,
    pub source_namespace: String,
    pub ambient_occlusion: bool,
    pub render_type: Option<String>,
    pub textures: AHashMap<String, String>,
    pub elements: Vec<RawElement>,
    pub is_builtin_entity: bool,
}

/// Raw texture bytes + optional Minecraft `.png.mcmeta` animation metadata.
#[derive(Clone, Debug)]
pub struct RawTextureEntry {
    pub bytes: Vec<u8>,
    pub has_animation_mcmeta: bool,
    pub animation_frame_size: Option<(u32, u32)>,
}

#[derive(Clone, Debug, Default)]
pub struct AssetRegistryStats {
    pub sources_scanned: usize,
    pub source_paths: Vec<String>,
    pub blockstates_loaded: usize,
    pub vanilla_blockstates: usize,
    pub modded_blockstates: usize,
    pub models_loaded: usize,
    pub block_models_loaded: usize,
    pub textures_discovered: usize,
    pub animated_mcmeta_count: usize,
    pub json_parse_errors: usize,
}

/// Complete runtime registry of Minecraft 1.20.1 + Mod blockstates, JSON models, and raw PNG textures.
pub struct AssetRegistry {
    pub blockstates: AHashMap<String, BlockStateDef>,
    pub models: AHashMap<String, RawBlockModel>,
    pub textures: AHashMap<String, RawTextureEntry>,
    pub stats: AssetRegistryStats,
}

impl AssetRegistry {
    /// Auto-discover local Minecraft 1.20.1 + MTR/JCM/LU/RU/mtrsignage JARs & resource packs and load all assets.
    pub fn load_default() -> Self {
        let sources = AssetSource::discover_default();
        Self::load_from_sources(&sources)
    }

    /// Load assets from an explicit list of JAR archives and/or unpacked resource pack directories
    /// (later sources override earlier ones).
    pub fn load_from_sources(sources: &[AssetSource]) -> Self {
        let mut blockstates: AHashMap<String, BlockStateDef> = AHashMap::new();
        let mut models: AHashMap<String, RawBlockModel> = AHashMap::new();
        let mut textures: AHashMap<String, RawTextureEntry> = AHashMap::new();
        let mut mcmeta_flags: AHashMap<String, Option<(u32, u32)>> = AHashMap::new();
        let mut stats = AssetRegistryStats::default();

        for source in sources {
            match source {
                AssetSource::Jar(path) => {
                    if Self::load_jar(
                        path,
                        &mut blockstates,
                        &mut models,
                        &mut textures,
                        &mut mcmeta_flags,
                        &mut stats,
                    ) {
                        stats.sources_scanned += 1;
                        stats.source_paths.push(path.display().to_string());
                    }
                }
                AssetSource::Directory(dir) => {
                    if Self::load_dir(
                        dir,
                        &mut blockstates,
                        &mut models,
                        &mut textures,
                        &mut mcmeta_flags,
                        &mut stats,
                    ) {
                        stats.sources_scanned += 1;
                        stats.source_paths.push(dir.display().to_string());
                    }
                }
            }
        }

        // Apply collected .png.mcmeta animation metadata onto matching texture entries
        for (tex_id, frame_size) in &mcmeta_flags {
            if let Some(entry) = textures.get_mut(tex_id) {
                entry.has_animation_mcmeta = true;
                entry.animation_frame_size = *frame_size;
            }
        }

        stats.blockstates_loaded = blockstates.len();
        stats.vanilla_blockstates = blockstates
            .keys()
            .filter(|k| k.starts_with("minecraft:"))
            .count();
        stats.modded_blockstates = stats.blockstates_loaded - stats.vanilla_blockstates;
        stats.models_loaded = models.len();
        stats.block_models_loaded = models
            .keys()
            .filter(|k| split_ns(k).1.starts_with("block/"))
            .count();
        stats.textures_discovered = textures.len();
        stats.animated_mcmeta_count = textures
            .values()
            .filter(|t| t.has_animation_mcmeta)
            .count();

        Self {
            blockstates,
            models,
            textures,
            stats,
        }
    }

    fn load_jar(
        path: &Path,
        blockstates: &mut AHashMap<String, BlockStateDef>,
        models: &mut AHashMap<String, RawBlockModel>,
        textures: &mut AHashMap<String, RawTextureEntry>,
        mcmeta_flags: &mut AHashMap<String, Option<(u32, u32)>>,
        stats: &mut AssetRegistryStats,
    ) -> bool {
        let Ok(file) = std::fs::File::open(path) else {
            return false;
        };
        let Ok(mut archive) = zip::ZipArchive::new(file) else {
            return false;
        };

        for i in 0..archive.len() {
            let Ok(mut entry) = archive.by_index(i) else {
                continue;
            };
            if entry.is_dir() {
                continue;
            }
            let Ok(name_cow) = entry.name() else {
                continue;
            };
            let name = name_cow.into_owned();
            if !name.starts_with("assets/") {
                continue;
            }
            Self::ingest_asset_entry(
                &name,
                &mut entry,
                blockstates,
                models,
                textures,
                mcmeta_flags,
                stats,
            );
        }
        true
    }

    fn load_dir(
        dir: &Path,
        blockstates: &mut AHashMap<String, BlockStateDef>,
        models: &mut AHashMap<String, RawBlockModel>,
        textures: &mut AHashMap<String, RawTextureEntry>,
        mcmeta_flags: &mut AHashMap<String, Option<(u32, u32)>>,
        stats: &mut AssetRegistryStats,
    ) -> bool {
        let assets_root = dir.join("assets");
        if !assets_root.is_dir() {
            return false;
        }
        let mut stack = vec![assets_root];
        while let Some(cur) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&cur) else {
                continue;
            };
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.is_file()
                    && let Ok(rel) = p.strip_prefix(dir)
                {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    if let Ok(mut f) = std::fs::File::open(&p) {
                        Self::ingest_asset_entry(
                            &rel_str,
                            &mut f,
                            blockstates,
                            models,
                            textures,
                            mcmeta_flags,
                            stats,
                        );
                    }
                }
            }
        }
        true
    }

    fn ingest_asset_entry<R: Read>(
        rel_path: &str,
        reader: &mut R,
        blockstates: &mut AHashMap<String, BlockStateDef>,
        models: &mut AHashMap<String, RawBlockModel>,
        textures: &mut AHashMap<String, RawTextureEntry>,
        mcmeta_flags: &mut AHashMap<String, Option<(u32, u32)>>,
        stats: &mut AssetRegistryStats,
    ) {
        let Some(after_assets) = rel_path.strip_prefix("assets/") else {
            return;
        };
        let Some((ns, rest)) = after_assets.split_once('/') else {
            return;
        };

        if let Some(bs_rel) = rest.strip_prefix("blockstates/") {
            if let Some(stem) = bs_rel.strip_suffix(".json") {
                let mut txt = String::new();
                if reader.read_to_string(&mut txt).is_ok() {
                    match BlockStateDef::from_json_str(&txt) {
                        Ok(def) => {
                            blockstates.insert(format!("{ns}:{stem}"), def);
                        }
                        Err(_) => {
                            stats.json_parse_errors += 1;
                        }
                    }
                }
            }
        } else if let Some(md_rel) = rest.strip_prefix("models/") {
            if let Some(stem) = md_rel.strip_suffix(".json") {
                let mut txt = String::new();
                if reader.read_to_string(&mut txt).is_ok() {
                    match RawBlockModel::from_json_str(&txt) {
                        Ok(model) => {
                            models.insert(format!("{ns}:{stem}"), model);
                        }
                        Err(_) => {
                            stats.json_parse_errors += 1;
                        }
                    }
                }
            }
        } else if let Some(tx_rel) = rest.strip_prefix("textures/") {
            if let Some(stem) = tx_rel.strip_suffix(".png") {
                let mut bytes = Vec::new();
                if reader.read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                    textures.insert(
                        format!("{ns}:{stem}"),
                        RawTextureEntry {
                            bytes,
                            has_animation_mcmeta: false,
                            animation_frame_size: None,
                        },
                    );
                }
            } else if let Some(stem) = tx_rel.strip_suffix(".png.mcmeta") {
                let mut txt = String::new();
                if reader.read_to_string(&mut txt).is_ok()
                    && let Ok(val) =
                        serde_json::from_str::<serde_json::Value>(txt.strip_prefix('\u{feff}').unwrap_or(&txt))
                    && let Some(anim) = val.get("animation")
                {
                    let w = anim.get("width").and_then(|v| v.as_u64()).map(|v| v as u32);
                    let h = anim.get("height").and_then(|v| v.as_u64()).map(|v| v as u32);
                    let frame_sz = match (w, h) {
                        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
                        _ => None,
                    };
                    mcmeta_flags.insert(format!("{ns}:{stem}"), frame_sz);
                }
            }
        } else if let Some(cd_rel) = rest.strip_prefix("custom_directory/")
            && let Some(stem) = cd_rel.strip_suffix(".png")
        {
            // Support resourcepack custom signage textures (e.g. mcmtr-rcpk1 assets/mtr/custom_directory/*.png)
            let mut bytes = Vec::new();
            if reader.read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                textures.insert(
                    format!("{ns}:custom_directory/{stem}"),
                    RawTextureEntry {
                        bytes,
                        has_animation_mcmeta: false,
                        animation_frame_size: None,
                    },
                );
            }
        }
    }

    /// Resolve a block model ID by walking its full `parent` chain, merging `textures`,
    /// inheriting `elements`, `ambientocclusion`, and `render_type`.
    pub fn resolve_model(&self, model_id: &str) -> Option<ResolvedModel> {
        let root_id = canonicalize_id(model_id);
        let root_ns = split_ns(&root_id).0.to_string();

        // Collect inheritance chain [root, parent, grandparent, ...]
        let mut chain: Vec<(&str, &RawBlockModel)> = Vec::new();
        let mut visited: AHashSet<String> = AHashSet::new();
        let mut cur_id = root_id.clone();
        let mut is_builtin_entity = false;

        for _ in 0..32 {
            if cur_id == "minecraft:builtin/entity" || cur_id == "builtin/entity" {
                is_builtin_entity = true;
                break;
            }
            if cur_id == "minecraft:builtin/generated" || cur_id == "builtin/generated" {
                break;
            }
            if !visited.insert(cur_id.clone()) {
                break;
            }
            let Some((key, model)) = self.models.get_key_value(&cur_id) else {
                // Fallback: try inside root_ns if model omitted its mod namespace
                let (ns, path) = split_ns(&cur_id);
                if ns == "minecraft" && root_ns != "minecraft" {
                    let alt = format!("{root_ns}:{path}");
                    if let Some((akey, amodel)) = self.models.get_key_value(&alt) {
                        chain.push((akey.as_str(), amodel));
                        if let Some(ref p) = amodel.parent {
                            cur_id = canonicalize_id(p);
                            continue;
                        }
                    }
                }
                break;
            };
            chain.push((key.as_str(), model));
            if let Some(ref p) = model.parent {
                cur_id = canonicalize_id(p);
            } else {
                break;
            }
        }

        if chain.is_empty() && !is_builtin_entity {
            return None;
        }

        // Merge textures from root-most parent down to child (child overrides parent)
        let mut textures: AHashMap<String, String> = AHashMap::new();
        let mut ambient_occlusion = true;
        let mut render_type: Option<String> = None;
        let mut elements: Vec<RawElement> = Vec::new();

        for &(_, m) in chain.iter().rev() {
            for (k, v) in &m.textures {
                textures.insert(k.clone(), v.clone());
            }
            if let Some(ao) = m.ambientocclusion {
                ambient_occlusion = ao;
            }
            if let Some(ref rt) = m.render_type {
                render_type = Some(rt.clone());
            }
            if let Some(ref elems) = m.elements
                && !elems.is_empty()
            {
                elements = elems.clone();
            }
        }

        Some(ResolvedModel {
            model_id: root_id,
            source_namespace: root_ns,
            ambient_occlusion,
            render_type,
            textures,
            elements,
            is_builtin_entity,
        })
    }

    /// Resolve a `#variable` indirection chain or concrete texture ID against this registry,
    /// handling mod namespace fallbacks cleanly (e.g. `block/...` -> `{model_ns}:block/...`, `jsblock:` -> `mtr:`).
    pub fn resolve_texture_id(
        &self,
        textures: &AHashMap<String, String>,
        raw_ref: &str,
        model_ns: &str,
    ) -> Option<String> {
        let mut cur = raw_ref.trim();
        for _ in 0..16 {
            if let Some(var_name) = cur.strip_prefix('#') {
                match textures.get(var_name) {
                    Some(next) => cur = next.trim(),
                    None => return None,
                }
            } else {
                break;
            }
        }
        if cur.starts_with('#') || cur.is_empty() {
            return None;
        }

        let canon = canonicalize_texture_id(cur);
        if self.textures.contains_key(&canon) {
            return Some(canon);
        }

        // Mod fallback 1: model wrote `"block/foo"` expecting its own namespace
        let (ns, path) = split_ns(&canon);
        if ns == "minecraft" && model_ns != "minecraft" {
            let alt = format!("{model_ns}:{path}");
            if self.textures.contains_key(&alt) {
                return Some(alt);
            }
        }
        // Mod fallback 2: JCM / LU / RU referencing shared MTR textures under their own namespace
        if ns != "mtr" && ns != "minecraft" {
            let mtr_alt = format!("mtr:{path}");
            if self.textures.contains_key(&mtr_alt) {
                return Some(mtr_alt);
            }
        }

        // Return canonical ID even if missing (atlas will gracefully fall back)
        Some(canon)
    }

    /// Collect EVERY texture ID actually referenced by ALL loaded blockstates & block models,
    /// plus essential builtin fluid / BER door / resourcepack textures.
    pub fn collect_referenced_textures(&self) -> Vec<String> {
        let mut refs: AHashSet<String> = AHashSet::new();

        // 1. Walk every model referenced by every loaded blockstate
        let mut referenced_models: AHashSet<String> = AHashSet::new();
        for bs in self.blockstates.values() {
            for (_, vlist) in &bs.variants {
                for v in vlist {
                    referenced_models.insert(canonicalize_id(&v.model));
                }
            }
            for mp in &bs.multipart {
                for v in &mp.apply {
                    referenced_models.insert(canonicalize_id(&v.model));
                }
            }
        }

        // Also include all loaded `*:block/*` models in case callers bake a model directly
        for k in self.models.keys() {
            if split_ns(k).1.starts_with("block/") {
                referenced_models.insert(k.clone());
            }
        }

        for mid in &referenced_models {
            if let Some(resolved) = self.resolve_model(mid) {
                for el in &resolved.elements {
                    for face in el.faces.values() {
                        if let Some(tid) = self.resolve_texture_id(
                            &resolved.textures,
                            &face.texture,
                            &resolved.source_namespace,
                        ) && self.textures.contains_key(&tid)
                        {
                            refs.insert(tid);
                        }
                    }
                }
                // Also include particle / declared textures (useful for BER fallback blocks like apg_door / psd_door / beds)
                for tv in resolved.textures.values() {
                    if !tv.starts_with('#')
                        && let Some(tid) = self.resolve_texture_id(
                            &resolved.textures,
                            tv,
                            &resolved.source_namespace,
                        )
                        && self.textures.contains_key(&tid)
                    {
                        refs.insert(tid);
                    }
                }
            }
        }

        // 2. Include essential builtin fluids, BER fallbacks, MTR/JCM/LU/RU block textures & custom resourcepack textures
        const ESSENTIAL_TEXTURES: &[&str] = &[
            "minecraft:block/water_still",
            "minecraft:block/water_flow",
            "minecraft:block/lava_still",
            "minecraft:block/lava_flow",
            "minecraft:block/oak_planks",
            "minecraft:block/spruce_planks",
            "minecraft:block/birch_planks",
            "minecraft:block/jungle_planks",
            "minecraft:block/acacia_planks",
            "minecraft:block/dark_oak_planks",
            "minecraft:block/mangrove_planks",
            "minecraft:block/cherry_planks",
            "minecraft:block/bamboo_planks",
            "minecraft:block/crimson_planks",
            "minecraft:block/warped_planks",
            "minecraft:block/obsidian",
            "minecraft:block/terracotta",
            "minecraft:block/purple_terracotta",
            "minecraft:block/stone",
            "minecraft:block/glass",
            "minecraft:block/end_portal_frame_top",
        ];
        for &et in ESSENTIAL_TEXTURES {
            if self.textures.contains_key(et) {
                refs.insert(et.to_string());
            }
        }

        // Include all MTR sliding door textures (`mtr:block/apg_door_*`, `mtr:block/psd_door_*`, `mtr:block/lift_door_*`)
        // and all `custom_directory/*` resourcepack textures
        for tex_id in self.textures.keys() {
            let (ns, path) = split_ns(tex_id);
            if path.starts_with("custom_directory/")
                || (ns == "mtr"
                    && (path.starts_with("block/apg_door_")
                        || path.starts_with("block/psd_door_")
                        || path.starts_with("block/lift_door_")))
                || (ns == "minecraft"
                    && (path.ends_with("_wool") || path.ends_with("_shulker_box")))
            {
                refs.insert(tex_id.clone());
            }
        }

        let mut sorted: Vec<String> = refs.into_iter().collect();
        sorted.sort();
        sorted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_multipart_when_or_and_pipe_values() {
        let json = r#"{
            "multipart": [
                {
                    "when": { "OR": [ { "north": "low|tall" }, { "AND": [ { "up": true }, { "east": "tall" } ] } ] },
                    "apply": { "model": "minecraft:block/cobblestone_wall_side" }
                }
            ]
        }"#;
        let def = BlockStateDef::from_json_str(json).unwrap();
        let when = def.multipart[0].when.as_ref().unwrap();
        assert!(when.matches(&[("north".into(), "low".into())], false));
        assert!(when.matches(&[("north".into(), "tall".into())], false));
        assert!(!when.matches(&[("north".into(), "none".into()), ("up".into(), "true".into()), ("east".into(), "low".into())], false));
        assert!(when.matches(&[("north".into(), "none".into()), ("up".into(), "true".into()), ("east".into(), "tall".into())], false));
    }

    #[test]
    fn test_empty_registry_and_zero_jar_fallback() {
        let reg = AssetRegistry::load_from_sources(&[]);
        assert_eq!(reg.stats.sources_scanned, 0);
        assert_eq!(reg.stats.blockstates_loaded, 0);
        let atlas = crate::atlas::AtlasData::build_from_registry(&reg, crate::atlas::AtlasConfig::default());
        assert_eq!(atlas.stats.total_tiles_packed, 4); // 4 procedural fallbacks always available
        let baker = crate::baker::BlockModelBaker::new(std::sync::Arc::new(reg), std::sync::Arc::new(atlas));
        let stone = baker.bake_slice("minecraft:stone", &[]);
        assert!(stone.has_geometry());
        let water = baker.bake_slice("minecraft:water", &[("level", "0")]);
        assert!(water.is_liquid && water.has_geometry());
    }
}

