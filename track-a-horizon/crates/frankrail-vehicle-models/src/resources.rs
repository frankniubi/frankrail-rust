//! Layered resource archive loader reading `.bbmodel`, `.obj`, `.mtl`, `.json`, and `.png`
//! assets directly from local mod JARs, resourcepack ZIPs, and unpacked resourcepack folders
//! (zero copyrighted assets ever embedded in the repository).

use ahash::AHashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use zip::ZipArchive;

/// Decoded RGBA8 image in row-major top-down order.
#[derive(Clone, Debug)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaImage {
    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut data = Vec::with_capacity((width as usize) * (height as usize) * 4);
        for _ in 0..(width as usize * height as usize) {
            data.extend_from_slice(&rgba);
        }
        Self {
            width,
            height,
            data,
        }
    }

    pub fn white_16x16() -> Self {
        Self::solid(16, 16, [255, 255, 255, 255])
    }
}

/// Source entry for a single asset inside either a ZIP/JAR archive or a directory on disk.
#[derive(Clone, Debug)]
enum AssetLocation {
    ZipEntry {
        archive_idx: usize,
        entry_name: String,
    },
    DiskFile(PathBuf),
}

/// Layered virtual filesystem mapping Minecraft `namespace:path` assets across multiple JARs & resourcepacks.
/// Later sources override earlier sources for the same resource path, while `mtr_custom_resources.json`
/// files are collected from ALL sources in load order (matching MTR `ResourceManagerHelper.readAllResources`).
pub struct ResourceArchive {
    zip_paths: Vec<PathBuf>,
    /// Normalized key `"namespace:path"` (lowercase, forward slashes) -> winning asset location.
    files: AHashMap<String, AssetLocation>,
    /// All occurrences of `mtr_custom_resources*.json` across all sources in load order.
    custom_resource_jsons: Vec<(String, AssetLocation)>,
    /// All standalone `assets/<ns>/vehicles/*.json` entries across all sources.
    standalone_vehicle_jsons: Vec<(String, AssetLocation)>,
    /// Count of discovered `.bbmodel` and `.obj` files across sources.
    pub bbmodel_paths: Vec<String>,
    pub obj_paths: Vec<String>,
}

impl ResourceArchive {
    /// Indexes all provided JAR/ZIP files and unpacked resourcepack directories.
    /// Non-existent paths are skipped gracefully so callers can pass a candidate list.
    pub fn from_sources(sources: &[PathBuf]) -> Result<Self, String> {
        let mut archive = Self {
            zip_paths: Vec::new(),
            files: AHashMap::new(),
            custom_resource_jsons: Vec::new(),
            standalone_vehicle_jsons: Vec::new(),
            bbmodel_paths: Vec::new(),
            obj_paths: Vec::new(),
        };

        for src in sources {
            if !src.exists() {
                continue;
            }
            if src.is_dir() {
                archive.index_dir(src)?;
            } else if src.is_file() {
                archive.index_zip(src)?;
            }
        }

        // Collect deduplicated sorted lists of all `.bbmodel` and `.obj` assets.
        for key in archive.files.keys() {
            if key.ends_with(".bbmodel") {
                archive.bbmodel_paths.push(key.clone());
            } else if key.ends_with(".obj") {
                archive.obj_paths.push(key.clone());
            }
        }
        archive.bbmodel_paths.sort();
        archive.obj_paths.sort();

        Ok(archive)
    }

    fn index_zip(&mut self, path: &Path) -> Result<(), String> {
        let file = fs::File::open(path)
            .map_err(|e| format!("failed to open archive {}: {}", path.display(), e))?;
        let zip = ZipArchive::new(file)
            .map_err(|e| format!("failed to read zip {}: {}", path.display(), e))?;

        let archive_idx = self.zip_paths.len();
        self.zip_paths.push(path.to_path_buf());

        for i in 0..zip.len() {
            let name = match zip.name_for_index(i) {
                Some(Ok(n)) => n.into_owned(),
                _ => continue,
            };
            if name.ends_with('/') {
                continue;
            }
            if let Some(res_id) = asset_path_to_id(&name) {
                let loc = AssetLocation::ZipEntry {
                    archive_idx,
                    entry_name: name,
                };
                self.register_asset(res_id, loc);
            }
        }
        Ok(())
    }

    fn index_dir(&mut self, root: &Path) -> Result<(), String> {
        let assets_dir = root.join("assets");
        if !assets_dir.is_dir() {
            return Ok(());
        }
        let mut stack = vec![assets_dir];
        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.is_file() {
                    if let Ok(rel) = p.strip_prefix(root) {
                        let rel_str = rel.to_string_lossy().replace('\\', "/");
                        if let Some(res_id) = asset_path_to_id(&rel_str) {
                            self.register_asset(res_id, AssetLocation::DiskFile(p));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn register_asset(&mut self, res_id: String, loc: AssetLocation) {
        if res_id.ends_with(":mtr_custom_resources.json")
            || res_id.ends_with(":mtr_custom_resources_pending_migration.json")
        {
            self.custom_resource_jsons
                .push((res_id.clone(), loc.clone()));
        } else if let Some((_, sub)) = res_id.split_once(':') {
            if sub.starts_with("vehicles/") && sub.ends_with(".json") {
                self.standalone_vehicle_jsons
                    .push((res_id.clone(), loc.clone()));
            }
        }
        self.files.insert(res_id, loc);
    }

    /// Reads raw bytes for a resource identifier (e.g. `"mtr:models/vehicle/sp1900.bbmodel"`).
    pub fn read_bytes(&self, resource_id: &str, default_ext: Option<&str>) -> Option<Vec<u8>> {
        let key = format_resource_id(resource_id, default_ext);
        let loc = self.files.get(&key)?;
        self.read_location(loc).ok()
    }

    /// Reads UTF-8 text for a resource identifier.
    pub fn read_text(&self, resource_id: &str, default_ext: Option<&str>) -> Option<String> {
        let bytes = self.read_bytes(resource_id, default_ext)?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Reads and decodes a PNG resource into an `RgbaImage`.
    pub fn read_png(&self, resource_id: &str) -> Option<RgbaImage> {
        let bytes = self.read_bytes(resource_id, Some("png"))?;
        decode_png_rgba(&bytes).ok()
    }

    /// Returns all `(resource_id, text_content)` pairs for `mtr_custom_resources*.json` across every source.
    pub fn read_all_custom_resource_jsons(&self) -> Vec<(String, String)> {
        let mut out = Vec::with_capacity(self.custom_resource_jsons.len());
        for (id, loc) in &self.custom_resource_jsons {
            if let Ok(bytes) = self.read_location(loc) {
                out.push((id.clone(), String::from_utf8_lossy(&bytes).into_owned()));
            }
        }
        out
    }

    /// Returns all `(resource_id, text_content)` pairs for standalone `assets/*/vehicles/*.json` files.
    pub fn read_all_standalone_vehicle_jsons(&self) -> Vec<(String, String)> {
        let mut out = Vec::with_capacity(self.standalone_vehicle_jsons.len());
        for (id, loc) in &self.standalone_vehicle_jsons {
            if let Ok(bytes) = self.read_location(loc) {
                out.push((id.clone(), String::from_utf8_lossy(&bytes).into_owned()));
            }
        }
        out
    }

    pub fn contains(&self, resource_id: &str, default_ext: Option<&str>) -> bool {
        let key = format_resource_id(resource_id, default_ext);
        self.files.contains_key(&key)
    }

    fn read_location(&self, loc: &AssetLocation) -> Result<Vec<u8>, String> {
        match loc {
            AssetLocation::DiskFile(p) => {
                fs::read(p).map_err(|e| format!("failed to read {}: {}", p.display(), e))
            }
            AssetLocation::ZipEntry {
                archive_idx,
                entry_name,
            } => {
                let zip_path = &self.zip_paths[*archive_idx];
                let file = fs::File::open(zip_path)
                    .map_err(|e| format!("open {}: {}", zip_path.display(), e))?;
                let mut zip = ZipArchive::new(file)
                    .map_err(|e| format!("zip {}: {}", zip_path.display(), e))?;
                let mut entry = zip
                    .by_name(entry_name)
                    .map_err(|e| format!("entry {} in {}: {}", entry_name, zip_path.display(), e))?;
                let mut buf = Vec::with_capacity(entry.size() as usize);
                entry
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("read {}: {}", entry_name, e))?;
                Ok(buf)
            }
        }
    }
}

/// Converts `"assets/<namespace>/<path>"` into normalized `"<namespace>:<path>"`.
pub fn asset_path_to_id(asset_path: &str) -> Option<String> {
    let norm = asset_path.replace('\\', "/");
    let stripped = norm.strip_prefix("assets/")?;
    let (ns, rest) = stripped.split_once('/')?;
    if ns.is_empty() || rest.is_empty() {
        return None;
    }
    Some(format!(
        "{}:{}",
        ns.to_ascii_lowercase(),
        rest.to_ascii_lowercase()
    ))
}

/// Normalizes an MTR/Minecraft resource identifier with an optional default file extension
/// (matching `CustomResourceTools.formatIdentifierWithDefault`).
pub fn format_resource_id(raw: &str, default_ext: Option<&str>) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    if trimmed.is_empty() {
        return String::new();
    }
    let (ns, path) = match trimmed.split_once(':') {
        Some((n, p)) => (n.to_ascii_lowercase(), p.to_ascii_lowercase()),
        None => ("mtr".to_string(), trimmed.to_ascii_lowercase()),
    };
    let path = path.trim_start_matches('/').to_string();
    let final_path = if let Some(ext) = default_ext {
        let dot_ext = format!(".{}", ext.to_ascii_lowercase());
        if path.ends_with(&dot_ext) || has_extension(&path) {
            path
        } else {
            format!("{}{}", path, dot_ext)
        }
    } else {
        path
    };
    format!("{}:{}", ns, final_path)
}

/// Resolves a relative filename (e.g. `"sw_advert3.png"` or `"2_wide.mtl"`) against the directory
/// of a parent resource identifier (matching `CustomResourceTools.getResourceFromSamePath`).
pub fn resolve_sibling_resource(parent_id: &str, relative: &str, default_ext: Option<&str>) -> String {
    let rel = relative.trim().replace('\\', "/");
    if rel.contains(':') {
        return format_resource_id(&rel, default_ext);
    }
    let parent = format_resource_id(parent_id, None);
    let (ns, parent_path) = parent.split_once(':').unwrap_or(("mtr", &parent));
    let dir = match parent_path.rsplit_once('/') {
        Some((d, _)) => d,
        None => "",
    };
    let joined = if dir.is_empty() {
        rel
    } else {
        format!("{}/{}", dir, rel.trim_start_matches("./"))
    };
    // Collapse any `..` segments cleanly
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format_resource_id(&format!("{}:{}", ns, parts.join("/")), default_ext)
}

fn has_extension(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.contains('.')
}

/// Decodes any PNG color type (RGBA8, RGB8, Grayscale, GrayscaleAlpha, Indexed Palette, 16-bit)
/// cleanly into 8-bit RGBA (`4` bytes/pixel).
pub fn decode_png_rgba(bytes: &[u8]) -> Result<RgbaImage, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("png header error: {}", e))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| "png output buffer size overflow".to_string())?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("png decode error: {}", e))?;
    let pixels = &buf[..info.buffer_size()];
    let w = info.width;
    let h = info.height;
    let npix = (w as usize) * (h as usize);

    let data = match info.color_type {
        png::ColorType::Rgba => pixels.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(npix * 4);
            for chunk in pixels.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(npix * 4);
            for chunk in pixels.chunks_exact(2) {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(npix * 4);
            for &g in pixels {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        other => {
            return Err(format!("unsupported expanded png color type: {:?}", other));
        }
    };

    Ok(RgbaImage {
        width: w,
        height: h,
        data,
    })
}

/// Discovers standard local Minecraft + MTR + addon JARs and resourcepacks under a `.minecraft` root
/// in proper override order: vanilla 1.20.1 JAR -> MTR core JAR -> addon JARs -> resourcepacks.
pub fn discover_default_sources(mc_dir: &Path) -> Vec<PathBuf> {
    let mut sources = Vec::new();

    // 1. Vanilla 1.20.1 client JAR (for boat & minecart textures)
    let versions_dir = mc_dir.join("versions");
    if let Ok(entries) = fs::read_dir(&versions_dir) {
        let mut jars: Vec<PathBuf> = Vec::new();
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Ok(sub) = fs::read_dir(&p) {
                    for se in sub.flatten() {
                        let sp = se.path();
                        if sp.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar"))
                            && sp
                                .file_name()
                                .is_some_and(|n| n.to_string_lossy().contains("1.20.1"))
                        {
                            jars.push(sp);
                        }
                    }
                }
            }
        }
        jars.sort();
        sources.extend(jars);
    }

    // 2. MTR core JAR first, then addon JARs (LU, JCM, RU)
    let mods_dir = mc_dir.join("mods");
    if let Ok(entries) = fs::read_dir(&mods_dir) {
        let mut mtr_core = Vec::new();
        let mut addons = Vec::new();
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_file() || !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar")) {
                continue;
            }
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if name.starts_with("mtr-fabric-") || name.starts_with("mtr-forge-") {
                mtr_core.push(p);
            } else if name.contains("mtr") || name.starts_with("jcm") {
                addons.push(p);
            }
        }
        mtr_core.sort();
        addons.sort();
        sources.extend(mtr_core);
        sources.extend(addons);
    }

    // 3. Resourcepacks (directories and ZIPs)
    let rp_dir = mc_dir.join("resourcepacks");
    if let Ok(entries) = fs::read_dir(&rp_dir) {
        let mut rps: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir() || p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip"))
            })
            .collect();
        rps.sort();
        sources.extend(rps);
    }

    sources
}
