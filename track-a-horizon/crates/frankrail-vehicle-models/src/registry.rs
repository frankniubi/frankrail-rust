//! MTR 4.0.5 + Legacy MTR 3.x Vehicle Registry, Parallel Mesh Compiler & Unified GPU Atlas Builder.

use crate::atlas::{
    downscale_if_needed, pack_textures_into_atlas, recommended_tile_cap, PackedVehicleAtlas,
};
use crate::bbmodel::{mesh_bbmodel_with_properties, BbModel, EmittedSubMesh};
use crate::fallback::build_procedural_fallback;
use crate::obj_loader::{mesh_obj_with_properties, ObjModel};
use crate::resources::{
    discover_default_sources, format_resource_id, ResourceArchive, RgbaImage,
};
use crate::schema::{
    convert_legacy_train, parse_mtr_color, ModelPropertiesDef, MtrCustomResourcesFile,
    PositionDefinitionsDef, VehicleModelRef, VehicleResourceDef,
};
use crate::types::{
    AtlasUvRect, CompileOptions, CompiledVehicleMesh, VehicleBounds, VehicleMeshStats,
    VehicleVertex,
};
use ahash::{AHashMap, AHashSet};
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// Summary statistics of the loaded `VehicleLibrary`.
#[derive(Clone, Debug, Default)]
pub struct LibraryStats {
    pub sources_count: usize,
    pub modern_vehicles_defined: usize,
    pub legacy_vehicles_converted: usize,
    pub total_vehicles_defined: usize,
    pub bbmodel_files_discovered: usize,
    pub obj_files_discovered: usize,
}

/// Complete runtime MTR vehicle model & livery library loaded directly from local mod JARs & resourcepacks.
pub struct VehicleLibrary {
    archive: ResourceArchive,
    /// Normalized lowercase vehicle ID -> MTR `VehicleResourceDef`.
    vehicles: AHashMap<String, VehicleResourceDef>,
    /// Sorted list of all defined vehicle IDs (for deterministic fallback prefix resolution).
    sorted_ids: Vec<String>,
    /// Thread-safe caches for parsed models, JSON properties, and decoded PNGs.
    bbmodel_cache: RwLock<AHashMap<String, BbModel>>,
    obj_cache: RwLock<AHashMap<(String, bool), ObjModel>>,
    props_cache: RwLock<AHashMap<String, ModelPropertiesDef>>,
    pos_cache: RwLock<AHashMap<String, PositionDefinitionsDef>>,
    texture_cache: RwLock<AHashMap<String, RgbaImage>>,
    pub stats: LibraryStats,
}

impl VehicleLibrary {
    /// Loads all vehicle definitions and indexes all `.bbmodel`, `.obj`, `.mtl`, `.json`, and `.png`
    /// assets across the given JAR/ZIP files and unpacked resourcepack directories.
    pub fn load_from_sources(sources: &[PathBuf]) -> Result<Self, String> {
        let archive = ResourceArchive::from_sources(sources)?;
        let mut vehicles: AHashMap<String, VehicleResourceDef> = AHashMap::new();
        let mut modern_count = 0usize;
        let mut legacy_entries: Vec<(String, crate::schema::LegacyCustomTrainDef)> = Vec::new();

        // 1. Read all `mtr_custom_resources*.json` across all sources in load order
        for (_res_id, json_text) in archive.read_all_custom_resource_jsons() {
            if let Ok(parsed) = serde_json::from_str::<MtrCustomResourcesFile>(&json_text) {
                for v in parsed.vehicles {
                    if !v.id.is_empty() {
                        let key = v.id.to_ascii_lowercase();
                        vehicles.insert(key, v);
                        modern_count += 1;
                    }
                }
                for (k, legacy) in parsed.custom_trains {
                    legacy_entries.push((k, legacy));
                }
            }
        }

        // 2. Read any standalone `assets/<ns>/vehicles/*.json` files
        for (_res_id, json_text) in archive.read_all_standalone_vehicle_jsons() {
            if let Ok(v) = serde_json::from_str::<VehicleResourceDef>(&json_text) {
                if !v.id.is_empty() {
                    vehicles.insert(v.id.to_ascii_lowercase(), v);
                    modern_count += 1;
                }
            } else if let Ok(list) = serde_json::from_str::<Vec<VehicleResourceDef>>(&json_text) {
                for v in list {
                    if !v.id.is_empty() {
                        vehicles.insert(v.id.to_ascii_lowercase(), v);
                        modern_count += 1;
                    }
                }
            }
        }

        // 3. Convert legacy MTR 3.x `custom_trains` (e.g. London Underground Addon) AFTER modern
        //    vehicles are registered so `base_train_type` inherits authentic MTR models & properties!
        let mut legacy_converted = 0usize;
        for (legacy_id, entry) in &legacy_entries {
            let converted = convert_legacy_train(legacy_id, entry, &vehicles, |res| {
                archive.read_text(res, Some("json"))
            });
            for v in converted {
                vehicles.insert(v.id.to_ascii_lowercase(), v);
                legacy_converted += 1;
            }
        }

        let mut sorted_ids: Vec<String> = vehicles.keys().cloned().collect();
        sorted_ids.sort();

        let stats = LibraryStats {
            sources_count: sources.iter().filter(|p| p.exists()).count(),
            modern_vehicles_defined: modern_count,
            legacy_vehicles_converted: legacy_converted,
            total_vehicles_defined: vehicles.len(),
            bbmodel_files_discovered: archive.bbmodel_paths.len(),
            obj_files_discovered: archive.obj_paths.len(),
        };

        Ok(Self {
            archive,
            vehicles,
            sorted_ids,
            bbmodel_cache: RwLock::new(AHashMap::new()),
            obj_cache: RwLock::new(AHashMap::new()),
            props_cache: RwLock::new(AHashMap::new()),
            pos_cache: RwLock::new(AHashMap::new()),
            texture_cache: RwLock::new(AHashMap::new()),
            stats,
        })
    }

    /// Convenience loader that automatically discovers vanilla 1.20.1, MTR, LU/JCM/RU addons, and
    /// resourcepacks inside a `.minecraft` directory.
    pub fn load_from_minecraft_dir(mc_dir: &Path) -> Result<Self, String> {
        let sources = discover_default_sources(mc_dir);
        Self::load_from_sources(&sources)
    }

    /// Underlying read-only asset archive.
    pub fn archive(&self) -> &ResourceArchive {
        &self.archive
    }

    /// Number of unique vehicle definitions loaded across all sources.
    pub fn defined_vehicle_count(&self) -> usize {
        self.vehicles.len()
    }

    /// All defined vehicle IDs in sorted order.
    pub fn defined_vehicle_ids(&self) -> &[String] {
        &self.sorted_ids
    }

    /// Looks up raw MTR `VehicleResourceDef` by exact or fallback ID.
    pub fn get_vehicle_def(&self, vehicle_id: &str) -> Option<&VehicleResourceDef> {
        let resolved = self.resolve_vehicle_id(vehicle_id)?;
        self.vehicles.get(resolved)
    }

    /// Resolves any MTR `vehicle_id` (exact match, variation stripping like `minecart_cab_1` -> `minecart`,
    /// `_mini`/`_small` size fallback, `mtr_custom_train_` handling, or base family prefix match).
    pub fn resolve_vehicle_id(&self, raw_id: &str) -> Option<&str> {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed
            .strip_prefix("mtr:")
            .unwrap_or(trimmed)
            .to_ascii_lowercase();

        // 1. Exact match
        if let Some((k, _)) = self.vehicles.get_key_value(&lower) {
            return Some(k.as_str());
        }

        // 2. Strip variation suffix (`_trailer`, `_cab_1`, `_cab_2`, `_cab_3`) -> handles `minecart_cab_1` -> `minecart`!
        let (base_no_var, role_suffix) = split_variation_suffix(&lower);
        if let Some((k, _)) = self.vehicles.get_key_value(base_no_var) {
            return Some(k.as_str());
        }

        // 3. Size-variant fallback (`_mini` <-> `_small` <-> full) preserving role suffix
        let base_no_size = strip_size_suffix(base_no_var);
        for size_variant in ["", "_small", "_mini"] {
            if let Some(role) = role_suffix {
                let cand = format!("{}{}{}", base_no_size, size_variant, role);
                if let Some((k, _)) = self.vehicles.get_key_value(&cand) {
                    return Some(k.as_str());
                }
            }
            let cand_bare = format!("{}{}", base_no_size, size_variant);
            if let Some((k, _)) = self.vehicles.get_key_value(&cand_bare) {
                return Some(k.as_str());
            }
        }

        // 4. Handle `mtr_custom_train_` prefix variations (either adding or stripping prefix)
        if let Some(stripped) = lower.strip_prefix("mtr_custom_train_") {
            if let Some((k, _)) = self.vehicles.get_key_value(stripped) {
                return Some(k.as_str());
            }
            let (s_base, s_role) = split_variation_suffix(stripped);
            if let Some(r) = s_role {
                let cand = format!("{}{}", strip_size_suffix(s_base), r);
                if let Some((k, _)) = self.vehicles.get_key_value(&cand) {
                    return Some(k.as_str());
                }
            }
            if let Some((k, _)) = self.vehicles.get_key_value(s_base) {
                return Some(k.as_str());
            }
        } else {
            let prefixed = format!("mtr_custom_train_{}", lower);
            if let Some((k, _)) = self.vehicles.get_key_value(&prefixed) {
                return Some(k.as_str());
            }
        }

        // 5. Fallback to another role of the exact same base (e.g. `_cab_3` -> `_cab_1` -> `_trailer`)
        for fallback_role in ["_cab_1", "_trailer", "_cab_2", "_cab_3", "_lht", "_rht"] {
            for b in [base_no_var, base_no_size] {
                let cand = format!("{}{}", b, fallback_role);
                if let Some((k, _)) = self.vehicles.get_key_value(&cand) {
                    return Some(k.as_str());
                }
            }
        }

        // 6. Longest family prefix match (token boundary `_`)
        let tokens: Vec<&str> = base_no_size.split('_').collect();
        for take in (1..tokens.len()).rev() {
            let prefix = tokens[..take].join("_");
            if prefix.len() < 3 {
                break;
            }
            if let Some(r) = role_suffix {
                let cand = format!("{}{}", prefix, r);
                if let Some((k, _)) = self.vehicles.get_key_value(&cand) {
                    return Some(k.as_str());
                }
            }
            if let Some((k, _)) = self.vehicles.get_key_value(&prefix) {
                return Some(k.as_str());
            }
            let p_us = format!("{}_", prefix);
            if let Some(found) = self.sorted_ids.iter().find(|id| id.starts_with(&p_us)) {
                return Some(found.as_str());
            }
        }

        None
    }

    /// Parses and returns all `.bbmodel` files discovered in the archive (useful for full validation).
    pub fn parse_all_bbmodels(&self) -> Vec<(String, Result<BbModel, String>)> {
        self.archive
            .bbmodel_paths
            .par_iter()
            .map(|p| {
                let res = match self.archive.read_text(p, Some("bbmodel")) {
                    Some(txt) => BbModel::parse_str(&txt),
                    None => Err(format!("missing bbmodel {}", p)),
                };
                (p.clone(), res)
            })
            .collect()
    }

    /// Parses and returns all `.obj` files discovered in the archive (useful for full validation).
    pub fn parse_all_objs(&self) -> Vec<(String, Result<ObjModel, String>)> {
        self.archive
            .obj_paths
            .par_iter()
            .map(|p| {
                let res = match self.archive.read_text(p, Some("obj")) {
                    Some(txt) => ObjModel::parse_str(&txt, true),
                    None => Err(format!("missing obj {}", p)),
                };
                (p.clone(), res)
            })
            .collect()
    }

    /// Compiles a single MTR `vehicle_id` into a GPU-ready `CompiledVehicleMesh` with its own
    /// packed composite RGBA8 livery texture.
    pub fn compile_vehicle(
        &self,
        vehicle_id: &str,
        options: CompileOptions,
    ) -> CompiledVehicleMesh {
        self.compile_vehicle_with_dims(vehicle_id, 18.0, 2.8, 0x2266AA, options)
    }

    /// Compiles a single MTR `vehicle_id`, using `fallback_len` / `fallback_width` / `fallback_rgb`
    /// only if no local `.bbmodel`/`.obj` definition matches.
    pub fn compile_vehicle_with_dims(
        &self,
        vehicle_id: &str,
        fallback_len: f32,
        fallback_width: f32,
        fallback_rgb: u32,
        options: CompileOptions,
    ) -> CompiledVehicleMesh {
        let Some(resolved_id) = self.resolve_vehicle_id(vehicle_id) else {
            return build_procedural_fallback(vehicle_id, fallback_len, fallback_width, fallback_rgb);
        };
        let resolved_id = resolved_id.to_string();
        let def = &self.vehicles[&resolved_id];

        let (submeshes, source_models) = self.emit_vehicle_submeshes(def, options);
        if submeshes.is_empty()
            || submeshes
                .iter()
                .all(|s| s.opaque_indices.is_empty() && s.translucent_indices.is_empty())
        {
            let len = if def.length > 0.0 {
                def.length as f32
            } else {
                fallback_len
            };
            let wid = if def.width > 0.0 {
                def.width as f32
            } else {
                fallback_width
            };
            return build_procedural_fallback(vehicle_id, len, wid, parse_mtr_color(&def.color));
        }

        // Collect unique textures referenced by this vehicle's submeshes
        let mut tex_order: Vec<String> = Vec::new();
        let mut seen_tex: AHashSet<String> = AHashSet::new();
        for sm in &submeshes {
            let norm = format_resource_id(&sm.texture_resource, Some("png"));
            if seen_tex.insert(norm.clone()) {
                tex_order.push(norm);
            }
        }

        let tiles: Vec<(String, RgbaImage)> = tex_order
            .iter()
            .map(|t| {
                let raw = self.load_texture_cached(t);
                let scaled = downscale_if_needed(&raw, options.max_texture_dim);
                (t.clone(), scaled)
            })
            .collect();

        let composite = pack_textures_into_atlas(&tiles, false);
        assemble_compiled_mesh(
            vehicle_id,
            &resolved_id,
            def,
            &submeshes,
            &composite.uv_rects,
            composite.rgba,
            composite.width,
            composite.height,
            source_models,
            tex_order,
        )
    }

    /// Compiles a batch of `vehicle_id`s in parallel via `rayon`, each with its own composite texture.
    pub fn compile_batch_for_ids(
        &self,
        vehicle_ids: &[String],
        options: CompileOptions,
    ) -> AHashMap<String, CompiledVehicleMesh> {
        let unique: Vec<String> = {
            let mut set = AHashSet::with_capacity(vehicle_ids.len());
            vehicle_ids
                .iter()
                .filter(|id| set.insert((*id).clone()))
                .cloned()
                .collect()
        };

        let pairs: Vec<(String, CompiledVehicleMesh)> = unique
            .par_iter()
            .map(|vid| (vid.clone(), self.compile_vehicle(vid, options)))
            .collect();
        pairs.into_iter().collect()
    }

    /// Compiles all requested `vehicle_id`s and packs EVERY deduplicated livery/overlay/bogie
    /// texture across the entire fleet into ONE single GPU-ready `PackedVehicleAtlas`!
    ///
    /// Every returned `CompiledVehicleMesh` has its vertex `uv` coordinates already remapped into
    /// the unified atlas so ALL trains can render using ONE bound atlas texture!
    /// (Per-mesh `texture_rgba` is left empty to save RAM; `texture_w`/`texture_h` reflect the atlas size.)
    pub fn build_unified_atlas(
        &self,
        vehicle_ids: &[String],
        max_atlas_dim: u32,
        options: CompileOptions,
    ) -> (PackedVehicleAtlas, AHashMap<String, CompiledVehicleMesh>) {
        let unique: Vec<String> = {
            let mut set = AHashSet::with_capacity(vehicle_ids.len());
            vehicle_ids
                .iter()
                .filter(|id| set.insert((*id).clone()))
                .cloned()
                .collect()
        };

        // Stage 1: Emit all submeshes in parallel
        enum PreparedVehicle {
            Authentic {
                vehicle_id: String,
                resolved_id: String,
                submeshes: Vec<EmittedSubMesh>,
                source_models: Vec<String>,
            },
            Fallback(CompiledVehicleMesh),
        }

        let prepared: Vec<PreparedVehicle> = unique
            .par_iter()
            .map(|vid| {
                if let Some(res_id) = self.resolve_vehicle_id(vid) {
                    let def = &self.vehicles[res_id];
                    let (submeshes, source_models) = self.emit_vehicle_submeshes(def, options);
                    if !submeshes.is_empty()
                        && submeshes
                            .iter()
                            .any(|s| !s.opaque_indices.is_empty() || !s.translucent_indices.is_empty())
                    {
                        return PreparedVehicle::Authentic {
                            vehicle_id: vid.clone(),
                            resolved_id: res_id.to_string(),
                            submeshes,
                            source_models,
                        };
                    }
                }
                PreparedVehicle::Fallback(build_procedural_fallback(vid, 18.0, 2.8, 0x2266AA))
            })
            .collect();

        // Stage 2: Collect deduplicated textures across the entire fleet
        let mut tex_keys: Vec<String> = Vec::new();
        let mut seen_tex: AHashSet<String> = AHashSet::new();
        let mut fallback_tex_tiles: Vec<(String, RgbaImage)> = Vec::new();

        for p in &prepared {
            match p {
                PreparedVehicle::Authentic { submeshes, .. } => {
                    for sm in submeshes {
                        let norm = format_resource_id(&sm.texture_resource, Some("png"));
                        if seen_tex.insert(norm.clone()) {
                            tex_keys.push(norm);
                        }
                    }
                }
                PreparedVehicle::Fallback(mesh) => {
                    let key = format!("procedural:{}", mesh.vehicle_id);
                    if seen_tex.insert(key.clone()) {
                        fallback_tex_tiles.push((
                            key,
                            RgbaImage {
                                width: mesh.texture_w,
                                height: mesh.texture_h,
                                data: mesh.texture_rgba.clone(),
                            },
                        ));
                    }
                }
            }
        }
        tex_keys.sort();

        let total_tiles = tex_keys.len() + fallback_tex_tiles.len();
        let tile_cap = {
            let rec = recommended_tile_cap(total_tiles, max_atlas_dim);
            if options.max_texture_dim > 0 {
                rec.min(options.max_texture_dim)
            } else {
                rec
            }
        };

        let mut tiles: Vec<(String, RgbaImage)> = tex_keys
            .par_iter()
            .map(|k| {
                let raw = self.load_texture_cached(k);
                (k.clone(), downscale_if_needed(&raw, tile_cap))
            })
            .collect();
        for (k, img) in fallback_tex_tiles {
            tiles.push((k, downscale_if_needed(&img, tile_cap)));
        }

        let atlas = pack_textures_into_atlas(&tiles, true);

        // Stage 3: Assemble all meshes with UVs remapped directly into the unified atlas
        let mesh_pairs: Vec<(String, CompiledVehicleMesh)> = prepared
            .into_par_iter()
            .map(|p| match p {
                PreparedVehicle::Authentic {
                    vehicle_id,
                    resolved_id,
                    submeshes,
                    source_models,
                } => {
                    let def = &self.vehicles[&resolved_id];
                    let mut source_textures: Vec<String> = Vec::new();
                    let mut st_seen = AHashSet::new();
                    for sm in &submeshes {
                        let norm = format_resource_id(&sm.texture_resource, Some("png"));
                        if st_seen.insert(norm.clone()) {
                            source_textures.push(norm);
                        }
                    }
                    let mesh = assemble_compiled_mesh(
                        &vehicle_id,
                        &resolved_id,
                        def,
                        &submeshes,
                        &atlas.uv_rects,
                        Vec::new(),
                        atlas.width,
                        atlas.height,
                        source_models,
                        source_textures,
                    );
                    (vehicle_id, mesh)
                }
                PreparedVehicle::Fallback(mut mesh) => {
                    let key = format!("procedural:{}", mesh.vehicle_id);
                    if let Some(rect) = atlas.uv_rects.get(&key) {
                        for v in &mut mesh.vertices {
                            v.uv = rect.remap_uv(v.uv[0], v.uv[1]);
                        }
                    }
                    mesh.texture_rgba.clear();
                    mesh.texture_w = atlas.width;
                    mesh.texture_h = atlas.height;
                    (mesh.vehicle_id.clone(), mesh)
                }
            })
            .collect();
        let meshes: AHashMap<String, CompiledVehicleMesh> = mesh_pairs.into_iter().collect();

        (atlas, meshes)
    }

    fn emit_vehicle_submeshes(
        &self,
        def: &VehicleResourceDef,
        options: CompileOptions,
    ) -> (Vec<EmittedSubMesh>, Vec<String>) {
        let mut submeshes: Vec<EmittedSubMesh> = Vec::new();
        let mut source_models: Vec<String> = Vec::new();
        let mut seen_models: AHashSet<String> = AHashSet::new();

        // 1. Main car body / head / end / door overlay layers
        for mref in &def.models {
            if !options.include_overlays
                && mref
                    .model_resource
                    .to_ascii_lowercase()
                    .contains("door_overlay")
            {
                continue;
            }
            self.emit_one_model_ref(mref, 0.0, &mut submeshes, &mut source_models, &mut seen_models);
        }

        // 2. Front & rear bogie sub-models (in car-local +Z forward space, bogie Z = -bogie_position)
        if options.include_bogies {
            let b1_z = -(def.bogie1_position as f32);
            for mref in &def.bogie1_models {
                self.emit_one_model_ref(
                    mref,
                    b1_z,
                    &mut submeshes,
                    &mut source_models,
                    &mut seen_models,
                );
            }
            let b2_z = -(def.bogie2_position as f32);
            for mref in &def.bogie2_models {
                self.emit_one_model_ref(
                    mref,
                    b2_z,
                    &mut submeshes,
                    &mut source_models,
                    &mut seen_models,
                );
            }
        }

        (submeshes, source_models)
    }

    fn emit_one_model_ref(
        &self,
        mref: &VehicleModelRef,
        extra_car_z_offset: f32,
        out_submeshes: &mut Vec<EmittedSubMesh>,
        source_models: &mut Vec<String>,
        seen_models: &mut AHashSet<String>,
    ) {
        let model_res = mref.model_resource.trim();
        if model_res.is_empty() {
            return;
        }
        let lower = model_res.to_ascii_lowercase();
        let props = match &mref.inline_properties {
            Some(p) => p.clone(),
            None => self.load_props_cached(&mref.model_properties_resource),
        };
        let pos_defs = match &mref.inline_positions {
            Some(p) => p.clone(),
            None => self.load_pos_defs_cached(&mref.position_definitions_resource),
        };

        if lower.ends_with(".bbmodel") {
            if let Some(bb) = self.load_bbmodel_cached(model_res) {
                let norm_m = format_resource_id(model_res, Some("bbmodel"));
                if seen_models.insert(norm_m.clone()) {
                    source_models.push(norm_m);
                }
                let sm = mesh_bbmodel_with_properties(
                    &bb,
                    &mref.texture_resource,
                    &props,
                    &pos_defs,
                    extra_car_z_offset,
                );
                if !sm.opaque_indices.is_empty() || !sm.translucent_indices.is_empty() {
                    out_submeshes.push(sm);
                }
            }
        } else if lower.ends_with(".obj") {
            if let Some(obj) = self.load_obj_cached(model_res, mref.flip_texture_v) {
                let norm_m = format_resource_id(model_res, Some("obj"));
                if seen_models.insert(norm_m.clone()) {
                    source_models.push(norm_m);
                }
                let sms = mesh_obj_with_properties(
                    &obj,
                    model_res,
                    &mref.texture_resource,
                    &self.archive,
                    &props,
                    &pos_defs,
                    extra_car_z_offset,
                );
                for sm in sms {
                    if !sm.opaque_indices.is_empty() || !sm.translucent_indices.is_empty() {
                        out_submeshes.push(sm);
                    }
                }
            }
        }
    }

    fn load_bbmodel_cached(&self, res: &str) -> Option<BbModel> {
        let key = format_resource_id(res, Some("bbmodel"));
        if let Ok(guard) = self.bbmodel_cache.read() {
            if let Some(m) = guard.get(&key) {
                return Some(m.clone());
            }
        }
        let text = self.archive.read_text(&key, Some("bbmodel"))?;
        let parsed = BbModel::parse_str(&text).ok()?;
        if let Ok(mut guard) = self.bbmodel_cache.write() {
            guard.insert(key, parsed.clone());
        }
        Some(parsed)
    }

    fn load_obj_cached(&self, res: &str, flip_v: bool) -> Option<ObjModel> {
        let key = (format_resource_id(res, Some("obj")), flip_v);
        if let Ok(guard) = self.obj_cache.read() {
            if let Some(m) = guard.get(&key) {
                return Some(m.clone());
            }
        }
        let text = self.archive.read_text(&key.0, Some("obj"))?;
        let parsed = ObjModel::parse_str(&text, flip_v).ok()?;
        if let Ok(mut guard) = self.obj_cache.write() {
            guard.insert(key, parsed.clone());
        }
        Some(parsed)
    }

    fn load_props_cached(&self, res: &str) -> ModelPropertiesDef {
        if res.trim().is_empty() {
            return ModelPropertiesDef::default();
        }
        let key = format_resource_id(res, Some("json"));
        if let Ok(guard) = self.props_cache.read() {
            if let Some(p) = guard.get(&key) {
                return p.clone();
            }
        }
        let parsed = self
            .archive
            .read_text(&key, Some("json"))
            .and_then(|t| serde_json::from_str::<ModelPropertiesDef>(&t).ok())
            .unwrap_or_default();
        if let Ok(mut guard) = self.props_cache.write() {
            guard.insert(key, parsed.clone());
        }
        parsed
    }

    fn load_pos_defs_cached(&self, res: &str) -> PositionDefinitionsDef {
        if res.trim().is_empty() {
            return PositionDefinitionsDef::default();
        }
        let key = format_resource_id(res, Some("json"));
        if let Ok(guard) = self.pos_cache.read() {
            if let Some(p) = guard.get(&key) {
                return p.clone();
            }
        }
        let parsed = self
            .archive
            .read_text(&key, Some("json"))
            .and_then(|t| serde_json::from_str::<PositionDefinitionsDef>(&t).ok())
            .unwrap_or_default();
        if let Ok(mut guard) = self.pos_cache.write() {
            guard.insert(key, parsed.clone());
        }
        parsed
    }

    fn load_texture_cached(&self, norm_tex_id: &str) -> RgbaImage {
        if norm_tex_id.is_empty() {
            return RgbaImage::white_16x16();
        }
        if let Ok(guard) = self.texture_cache.read() {
            if let Some(img) = guard.get(norm_tex_id) {
                return img.clone();
            }
        }
        let img = self
            .archive
            .read_png(norm_tex_id)
            .unwrap_or_else(RgbaImage::white_16x16);
        if let Ok(mut guard) = self.texture_cache.write() {
            guard.insert(norm_tex_id.to_string(), img.clone());
        }
        img
    }
}

#[allow(clippy::too_many_arguments)]
fn assemble_compiled_mesh(
    vehicle_id: &str,
    resolved_id: &str,
    def: &VehicleResourceDef,
    submeshes: &[EmittedSubMesh],
    uv_rects: &AHashMap<String, AtlasUvRect>,
    texture_rgba: Vec<u8>,
    texture_w: u32,
    texture_h: u32,
    source_models: Vec<String>,
    source_textures: Vec<String>,
) -> CompiledVehicleMesh {
    let total_v: usize = submeshes.iter().map(|s| s.vertices.len()).sum();
    let total_op: usize = submeshes.iter().map(|s| s.opaque_indices.len()).sum();
    let total_tr: usize = submeshes.iter().map(|s| s.translucent_indices.len()).sum();

    let mut vertices: Vec<VehicleVertex> = Vec::with_capacity(total_v);
    let mut opaque_indices: Vec<u32> = Vec::with_capacity(total_op);
    let mut translucent_indices: Vec<u32> = Vec::with_capacity(total_tr);
    let mut bounds = VehicleBounds::default();
    let mut door_max_open = 0.0f32;

    for sm in submeshes {
        let norm_tex = format_resource_id(&sm.texture_resource, Some("png"));
        let rect = uv_rects.get(&norm_tex).copied();
        let base_v = vertices.len() as u32;
        door_max_open = door_max_open.max(sm.max_door_slide_z);

        for &v in &sm.vertices {
            let mut out_v = v;
            if let Some(r) = rect {
                out_v.uv = r.remap_uv(v.uv[0], v.uv[1]);
            }
            bounds.include(out_v.pos);
            vertices.push(out_v);
        }
        for &i in &sm.opaque_indices {
            opaque_indices.push(base_v + i);
        }
        for &i in &sm.translucent_indices {
            translucent_indices.push(base_v + i);
        }
    }

    let stats = VehicleMeshStats::from_mesh(&vertices, &opaque_indices, &translucent_indices);
    let bsize = bounds.size();
    let length = if def.length > 0.0 {
        def.length as f32
    } else {
        bsize.z.max(4.0)
    };
    let width = if def.width > 0.0 {
        def.width as f32
    } else {
        bsize.x.max(2.0)
    };
    let height = bsize.y.max(1.0);

    CompiledVehicleMesh {
        vehicle_id: vehicle_id.to_string(),
        resolved_id: resolved_id.to_string(),
        display_name: if def.name.is_empty() {
            resolved_id.to_string()
        } else {
            def.name.clone()
        },
        transport_mode: def.transport_mode.clone(),
        color_rgb: parse_mtr_color(&def.color),
        is_procedural_fallback: false,
        vertices,
        opaque_indices,
        translucent_indices,
        texture_rgba,
        texture_w,
        texture_h,
        length,
        width,
        height,
        door_max_open,
        // Car-local +Z forward: MTR bogie1Position (-8.5) maps to +8.5, bogie2Position (+8.5) maps to -8.5
        bogie1_pos: -(def.bogie1_position as f32),
        bogie2_pos: -(def.bogie2_position as f32),
        bounds,
        stats,
        source_models,
        source_textures,
    }
}

fn split_variation_suffix(id: &str) -> (&str, Option<&str>) {
    for suffix in ["_trailer", "_cab_1", "_cab_2", "_cab_3"] {
        if let Some(base) = id.strip_suffix(suffix) {
            return (base, Some(suffix));
        }
    }
    (id, None)
}

fn strip_size_suffix(base: &str) -> &str {
    base.strip_suffix("_mini")
        .or_else(|| base.strip_suffix("_small"))
        .unwrap_or(base)
}
