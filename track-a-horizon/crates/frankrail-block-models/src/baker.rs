//! Exact Minecraft 1.20.1 + MTR/JCM/LU/RU/mtrsignage Block Model Compiler (`BlockModelBaker`).
//!
//! Compiles any `(block_id, properties)` pair into a cached `BakedBlockModel` containing:
//! - Exact `BakedQuad`s with rotated normals, auto/explicit UVs, face rotation, and `uvlock: true`
//! - Element rotation (`origin`, `axis`, `angle`, `rescale`) + variant `x`/`y` rotation
//! - Exact 6-bit `full_face_mask` (zero X-ray holes on slabs/stairs/panes/bars/lanterns/MTR blocks!)
//! - Exact sub-block AABB `collision_boxes` + `is_escalator` / `is_climbable` / `BerOverlayFlags`

use crate::atlas::{AtlasData, TRANSPARENT_TILE_INDEX, block_emissive_info, is_emissive_texture};
use crate::model_loader::{
    AssetRegistry, BlockStateDef, RawElement, ResolvedModel, VariantSpec, canonicalize_id, split_ns,
};
use crate::types::{
    BakedBlockModel, BakedQuad, BakedVertex, BerOverlayFlags, Face, ModelOrigin, RenderLayer,
    TextureAlphaClass, variant_rotation_matrix,
};
use ahash::AHashMap;
use glam::{Mat3, Vec3};
use rayon::prelude::*;
use std::sync::{Arc, RwLock};

/// Thread-safe, caching blockstate -> `BakedBlockModel` compiler backed by `AssetRegistry` and `AtlasData`.
pub struct BlockModelBaker {
    registry: Arc<AssetRegistry>,
    atlas: Arc<AtlasData>,
    cache: RwLock<AHashMap<String, Arc<BakedBlockModel>>>,
}

impl BlockModelBaker {
    pub fn new(registry: Arc<AssetRegistry>, atlas: Arc<AtlasData>) -> Self {
        Self {
            registry,
            atlas,
            cache: RwLock::new(AHashMap::with_capacity(4096)),
        }
    }

    pub fn registry(&self) -> &AssetRegistry {
        &self.registry
    }

    pub fn atlas(&self) -> &AtlasData {
        &self.atlas
    }

    /// Number of unique blockstates currently cached in this baker.
    pub fn cached_count(&self) -> usize {
        self.cache.read().map(|c| c.len()).unwrap_or(0)
    }

    /// Compile (or fetch cached) `BakedBlockModel` for `(block_id, properties)`.
    pub fn bake(
        &self,
        block_id: &str,
        properties: &[(String, String)],
    ) -> Arc<BakedBlockModel> {
        let key = canonical_state_key(block_id, properties);
        if let Ok(guard) = self.cache.read()
            && let Some(hit) = guard.get(&key)
        {
            return Arc::clone(hit);
        }
        let baked = Arc::new(self.bake_uncached(block_id, properties));
        if let Ok(mut guard) = self.cache.write() {
            guard.entry(key).or_insert_with(|| Arc::clone(&baked));
        }
        baked
    }

    /// Ergonomic helper accepting `&[(&str, &str)]` properties.
    pub fn bake_slice(&self, block_id: &str, properties: &[(&str, &str)]) -> Arc<BakedBlockModel> {
        let owned: Vec<(String, String)> = properties
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        self.bake(block_id, &owned)
    }

    /// Compile a large batch of unique blockstates in parallel via Rayon and populate the cache.
    pub fn bake_batch_parallel(
        &self,
        states: &[(String, Vec<(String, String)>)],
    ) -> Vec<Arc<BakedBlockModel>> {
        let results: Vec<(String, Arc<BakedBlockModel>)> = states
            .par_iter()
            .map(|(bid, props)| {
                let key = canonical_state_key(bid, props);
                let model = Arc::new(self.bake_uncached(bid, props));
                (key, model)
            })
            .collect();
        if let Ok(mut guard) = self.cache.write() {
            for (k, m) in &results {
                guard.entry(k.clone()).or_insert_with(|| Arc::clone(m));
            }
        }
        results.into_iter().map(|(_, m)| m).collect()
    }

    /// Pure non-locking compilation of `(block_id, properties)` into a `BakedBlockModel`.
    pub fn bake_uncached(
        &self,
        block_id: &str,
        properties: &[(String, String)],
    ) -> BakedBlockModel {
        let canon_id = canonicalize_id(block_id);
        let (ns, name) = split_ns(&canon_id);
        let (block_emissive, light_emission) = block_emissive_info(&canon_id, properties);
        let mut ber_flags = classify_ber_flags(ns, name);
        let is_escalator = ns == "mtr" && name == "escalator_step";
        let is_climbable = is_climbable_block(ns, name);

        // 1. Builtin invisible blocks (air, light, barrier, structure_void, etc.)
        if is_invisible_block(ns, name) {
            let collision_boxes = if ns == "minecraft" && name == "barrier" {
                vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]
            } else {
                Vec::new()
            };
            return BakedBlockModel {
                quads: Vec::new(),
                full_face_mask: 0,
                collision_boxes,
                ambient_occlusion: false,
                is_invisible: true,
                is_escalator: false,
                is_climbable: false,
                is_liquid: false,
                emissive: block_emissive,
                light_emission,
                ber_flags,
                origin: ModelOrigin::Invisible,
                element_count: 0,
            };
        }

        // 2. Builtin fluids (minecraft:water, minecraft:lava)
        if ns == "minecraft" && (name == "water" || name == "lava") {
            return self.bake_fluid(name, properties, block_emissive, light_emission);
        }

        // 3. Look up blockstate JSON and select active variant(s)
        if let Some(bs_def) = self.registry.blockstates.get(&canon_id) {
            let selected = select_variants(&canon_id, bs_def, properties);
            let mut quads: Vec<BakedQuad> = Vec::new();
            let mut full_face_mask: u8 = 0;
            let mut raw_aabbs: Vec<[f32; 6]> = Vec::new();
            let mut ambient_occlusion = true;
            let mut element_count: u16 = 0;

            for variant in &selected {
                if let Some(resolved) = self.registry.resolve_model(&variant.model) {
                    if !resolved.ambient_occlusion {
                        ambient_occlusion = false;
                    }
                    self.bake_resolved_model(
                        &canon_id,
                        properties,
                        &resolved,
                        variant,
                        block_emissive,
                        &mut quads,
                        &mut full_face_mask,
                        &mut raw_aabbs,
                        &mut element_count,
                    );
                }
            }

            if !quads.is_empty() {
                ber_flags = ber_flags.union(BerOverlayFlags::HAS_STATIC_JSON_GEOMETRY);
                let collision_boxes = build_collision_boxes(
                    &canon_id,
                    properties,
                    &raw_aabbs,
                    full_face_mask,
                );
                return BakedBlockModel {
                    quads,
                    full_face_mask,
                    collision_boxes,
                    ambient_occlusion,
                    is_invisible: false,
                    is_escalator,
                    is_climbable,
                    is_liquid: false,
                    emissive: block_emissive,
                    light_emission,
                    ber_flags,
                    origin: ModelOrigin::JsonModel,
                    element_count,
                };
            }

            // Blockstate JSON exists and deliberately resolved to 0 elements (e.g. connected `mtr:rail`,
            // `mtr:boat_node`, `mtr:airplane_node`, or upper half of 2-block-tall `moscow_new_ticket_machine`)
            // and is NOT a pure BlockEntityRenderer block — keep it genuinely invisible instead of spawning a cube!
            if !is_pure_ber_block(ns, name) {
                let collision_boxes = if ns == "russianmetro" && name == "moscow_new_ticket_machine"
                {
                    vec![[0.0625, 0.0, 0.375, 0.9375, 1.0, 1.0]]
                } else {
                    Vec::new()
                };
                return BakedBlockModel {
                    quads: Vec::new(),
                    full_face_mask: 0,
                    collision_boxes,
                    ambient_occlusion: false,
                    is_invisible: true,
                    is_escalator,
                    is_climbable,
                    is_liquid: false,
                    emissive: block_emissive,
                    light_emission,
                    ber_flags,
                    origin: ModelOrigin::JsonModel,
                    element_count: 0,
                };
            }
        }

        // 4. Builtin BER fallback geometry for 0-element BER blocks (chests, signs, banners, beds,
        //    shulker boxes, skulls, MTR apg_door / psd_door / station_name_wall)
        self.bake_ber_fallback(
            &canon_id,
            properties,
            block_emissive,
            light_emission,
            ber_flags,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn bake_resolved_model(
        &self,
        block_id: &str,
        _properties: &[(String, String)],
        resolved: &ResolvedModel,
        variant: &VariantSpec,
        block_emissive: bool,
        out_quads: &mut Vec<BakedQuad>,
        out_full_face_mask: &mut u8,
        out_aabbs: &mut Vec<[f32; 6]>,
        out_element_count: &mut u16,
    ) {
        let variant_rot = variant_rotation_matrix(variant.x, variant.y);
        let variant_has_rot = (variant.x % 360 != 0) || (variant.y % 360 != 0);
        let force_translucent = is_translucent_block(block_id)
            || resolved
                .render_type
                .as_deref()
                .is_some_and(|rt| rt.eq_ignore_ascii_case("translucent"));
        let force_cutout = is_cutout_block(block_id)
            || resolved
                .render_type
                .as_deref()
                .is_some_and(|rt| rt.eq_ignore_ascii_case("cutout") || rt.eq_ignore_ascii_case("cutout_mipped"));

        for el in &resolved.elements {
            let from = Vec3::from(el.from) / 16.0;
            let to = Vec3::from(el.to) / 16.0;

            let (elem_rot, elem_origin, elem_scale, is_elem_axis_aligned) =
                compute_element_transform(el);
            let combined_rot = variant_rot * elem_rot;

            let transform_pos = |p: Vec3| -> Vec3 {
                let mut q = elem_rot * (p - elem_origin);
                q *= elem_scale;
                q += elem_origin;
                variant_rot * (q - Vec3::splat(0.5)) + Vec3::splat(0.5)
            };

            let mut elem_had_visible_quad = false;

            for orig_face in Face::ALL {
                let face_key = face_json_name(orig_face);
                let Some(raw_face) = el.faces.get(face_key) else {
                    continue;
                };

                // Resolve `#variable` texture chain
                let tex_id = self
                    .registry
                    .resolve_texture_id(&resolved.textures, &raw_face.texture, &resolved.source_namespace)
                    .unwrap_or_else(|| "__fallback__:stone".to_string());

                // Look up atlas tile & alpha class; skip 100% transparent placeholder faces (e.g. mtr:block/transparent)
                let (tile_index, alpha_class) = match self.atlas.tile_index(&tex_id) {
                    Some(TRANSPARENT_TILE_INDEX) => continue,
                    Some(slot) => (slot, self.atlas.tile_alpha(slot)),
                    None => {
                        if force_translucent {
                            (self.atlas.fallback_glass_tile, TextureAlphaClass::Translucent)
                        } else {
                            (self.atlas.fallback_stone_tile, TextureAlphaClass::Opaque)
                        }
                    }
                };

                // Build raw local face corners [TL, BL, BR, TR] and default UV in [0..16]
                let raw_corners = face_corners(orig_face, from, to);
                let uv16 = raw_face
                    .uv
                    .unwrap_or_else(|| default_face_uv16(orig_face, el.from, el.to));
                let (u1, v1, u2, v2) = (
                    uv16[0] / 16.0,
                    uv16[1] / 16.0,
                    uv16[2] / 16.0,
                    uv16[3] / 16.0,
                );
                let base_uvs = [(u1, v1), (u1, v2), (u2, v2), (u2, v1)];

                // Apply face CW rotation (0/90/180/270)
                let rot_steps = raw_face.rotation.div_euclid(90).rem_euclid(4) as usize;
                let mut local_uvs = [(0.0f32, 0.0f32); 4];
                for i in 0..4 {
                    local_uvs[i] = base_uvs[(i + rot_steps) % 4];
                }

                // Apply Minecraft exact `uvlock: true` world-axis counter-projection
                if variant.uvlock && variant_has_rot {
                    let rot_face = orig_face.rotate_xy(variant.x, variant.y);
                    let u_rot = variant_rot * orig_face.u_dir();
                    let v_rot = variant_rot * orig_face.v_dir();
                    let u_dst = rot_face.u_dir();
                    let v_dst = rot_face.v_dir();
                    let m_uu = u_rot.dot(u_dst);
                    let m_vu = v_rot.dot(u_dst);
                    let m_uv = u_rot.dot(v_dst);
                    let m_vv = v_rot.dot(v_dst);
                    for uv in &mut local_uvs {
                        let du = uv.0 - 0.5;
                        let dv = uv.1 - 0.5;
                        uv.0 = 0.5 + du * m_uu + dv * m_vu;
                        uv.1 = 0.5 + du * m_uv + dv * m_vv;
                    }
                }

                // Transform 4 vertex positions
                let pos = [
                    transform_pos(raw_corners[0]),
                    transform_pos(raw_corners[1]),
                    transform_pos(raw_corners[2]),
                    transform_pos(raw_corners[3]),
                ];

                // Reject degenerate zero-area faces
                let area_vec = (pos[1] - pos[0]).cross(pos[2] - pos[0]);
                if area_vec.length_squared() < 1e-10 {
                    continue;
                }

                let normal_vec = (combined_rot * orig_face.normal()).normalize_or_zero();
                let normal = [normal_vec.x, normal_vec.y, normal_vec.z];

                let cull_face = raw_face
                    .cullface
                    .as_deref()
                    .and_then(Face::parse)
                    .map(|f| f.rotate_xy(variant.x, variant.y));

                let geom_face = if is_elem_axis_aligned {
                    Face::from_normal(normal_vec, 0.02)
                } else {
                    None
                };

                let is_full_face = geom_face
                    .is_some_and(|gf| check_quad_covers_unit_face(&pos, gf));

                let quad_emissive = block_emissive || is_emissive_texture(&tex_id);

                let render_layer = if force_translucent || alpha_class == TextureAlphaClass::Translucent {
                    RenderLayer::Translucent
                } else if force_cutout || alpha_class == TextureAlphaClass::Cutout {
                    RenderLayer::Cutout
                } else if quad_emissive {
                    RenderLayer::Emissive
                } else {
                    RenderLayer::Opaque
                };

                // ONLY opaque/emissive-opaque full unit faces set full_face_mask bits (zero X-ray holes!)
                if is_full_face
                    && alpha_class == TextureAlphaClass::Opaque
                    && matches!(render_layer, RenderLayer::Opaque | RenderLayer::Emissive)
                    && let Some(gf) = geom_face
                {
                    *out_full_face_mask |= gf.bit();
                }

                let vertices = [0, 1, 2, 3].map(|i| {
                    let (lu, lv) = local_uvs[i];
                    let atlas_uv = self.atlas.map_uv(tile_index, lu, lv);
                    BakedVertex {
                        pos: [pos[i].x, pos[i].y, pos[i].z],
                        uv: atlas_uv,
                        normal,
                        local_uv: [lu, lv],
                    }
                });

                out_quads.push(BakedQuad {
                    vertices,
                    cull_face,
                    face: geom_face,
                    render_layer,
                    tint_index: raw_face.tintindex.clamp(-1, 127) as i8,
                    shade: el.shade,
                    tile_index,
                    emissive: quad_emissive,
                    is_full_face,
                });
                elem_had_visible_quad = true;
            }

            if elem_had_visible_quad {
                *out_element_count = out_element_count.saturating_add(1);
                // Compute transformed AABB over the 8 corners of this element
                let corners = [
                    Vec3::new(from.x, from.y, from.z),
                    Vec3::new(to.x, from.y, from.z),
                    Vec3::new(from.x, to.y, from.z),
                    Vec3::new(to.x, to.y, from.z),
                    Vec3::new(from.x, from.y, to.z),
                    Vec3::new(to.x, from.y, to.z),
                    Vec3::new(from.x, to.y, to.z),
                    Vec3::new(to.x, to.y, to.z),
                ];
                let mut mn = Vec3::splat(f32::INFINITY);
                let mut mx = Vec3::splat(f32::NEG_INFINITY);
                for c in corners {
                    let tc = transform_pos(c);
                    mn = mn.min(tc);
                    mx = mx.max(tc);
                }
                out_aabbs.push([
                    snap_zero_one(mn.x),
                    snap_zero_one(mn.y),
                    snap_zero_one(mn.z),
                    snap_zero_one(mx.x),
                    snap_zero_one(mx.y),
                    snap_zero_one(mx.z),
                ]);
            }
        }
    }

    fn bake_fluid(
        &self,
        name: &str,
        properties: &[(String, String)],
        block_emissive: bool,
        light_emission: u8,
    ) -> BakedBlockModel {
        let level: u8 = prop_val(properties, "level")
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(0);
        let h: f32 = if level == 0 {
            14.0 / 16.0
        } else if level >= 8 {
            1.0
        } else {
            ((8 - level) as f32 / 9.0).clamp(0.125, 0.875)
        };

        let is_water = name == "water";
        let tex_id = if is_water {
            "minecraft:block/water_still"
        } else {
            "minecraft:block/lava_still"
        };
        let tile_index = self
            .atlas
            .tile_index(tex_id)
            .filter(|&s| s != TRANSPARENT_TILE_INDEX)
            .unwrap_or(if is_water {
                self.atlas.fallback_glass_tile
            } else {
                self.atlas.fallback_white_tile
            });

        let layer = if is_water {
            RenderLayer::Water
        } else {
            RenderLayer::Emissive
        };
        let tint_index = if is_water { 0 } else { -1 };
        let from = Vec3::new(0.0, 0.0, 0.0);
        let to = Vec3::new(1.0, h, 1.0);
        let mut quads = Vec::with_capacity(6);
        for f in Face::ALL {
            let corners = face_corners(f, from, to);
            let uv16 = default_face_uv16(f, [0.0, 0.0, 0.0], [16.0, h * 16.0, 16.0]);
            let (u1, v1, u2, v2) = (
                uv16[0] / 16.0,
                uv16[1] / 16.0,
                uv16[2] / 16.0,
                uv16[3] / 16.0,
            );
            let local_uvs = [(u1, v1), (u1, v2), (u2, v2), (u2, v1)];
            let normal = f.normal_array();
            let vertices = [0, 1, 2, 3].map(|i| {
                let (lu, lv) = local_uvs[i];
                BakedVertex {
                    pos: [corners[i].x, corners[i].y, corners[i].z],
                    uv: self.atlas.map_uv(tile_index, lu, lv),
                    normal,
                    local_uv: [lu, lv],
                }
            });
            quads.push(BakedQuad {
                vertices,
                cull_face: Some(f),
                face: Some(f),
                render_layer: layer,
                tint_index,
                shade: !block_emissive,
                tile_index,
                emissive: block_emissive,
                is_full_face: false,
            });
        }

        BakedBlockModel {
            quads,
            full_face_mask: 0,
            collision_boxes: Vec::new(),
            ambient_occlusion: false,
            is_invisible: false,
            is_escalator: false,
            is_climbable: false,
            is_liquid: true,
            emissive: block_emissive,
            light_emission,
            ber_flags: BerOverlayFlags::NONE,
            origin: ModelOrigin::BuiltinFluid,
            element_count: 1,
        }
    }

    fn bake_ber_fallback(
        &self,
        canon_id: &str,
        properties: &[(String, String)],
        block_emissive: bool,
        light_emission: u8,
        ber_flags: BerOverlayFlags,
    ) -> BakedBlockModel {
        let (ns, name) = split_ns(canon_id);
        let facing_y = match prop_val(properties, "facing") {
            Some("east") => 90,
            Some("south") => 180,
            Some("west") => 270,
            _ => 0,
        };

        // MTR dynamic sliding doors (`mtr:apg_door`, `mtr:psd_door`, `mtr:psd_door_2`, `mtr:lift_door_*` middle)
        if ns == "mtr"
            && (name == "apg_door"
                || name == "psd_door"
                || name == "psd_door_2"
                || name.starts_with("lift_door_"))
        {
            let is_upper = prop_val(properties, "half") == Some("upper");
            let is_right = prop_val(properties, "side") == Some("right");
            let is_open = prop_val(properties, "open")
                .and_then(|v| v.parse::<i32>().ok())
                .is_some_and(|v| v > 0);
            let tex_candidate = match (name, is_upper, is_right) {
                ("apg_door", false, false) => "mtr:block/apg_door_bottom_left",
                ("apg_door", false, true) => "mtr:block/apg_door_bottom_right",
                ("apg_door", true, false) => "mtr:block/apg_door_top_left",
                ("apg_door", true, true) => "mtr:block/apg_door_top_right",
                ("psd_door_2", false, false) => "mtr:block/psd_door_bottom_left_2",
                ("psd_door_2", false, true) => "mtr:block/psd_door_bottom_right_2",
                ("psd_door_2", true, false) => "mtr:block/psd_door_top_left_2",
                ("psd_door_2", true, true) => "mtr:block/psd_door_top_right_2",
                (n, false, false) if n.starts_with("lift_door_") => "mtr:block/lift_door_bottom_left_1",
                (n, false, true) if n.starts_with("lift_door_") => "mtr:block/lift_door_bottom_right_1",
                (n, true, false) if n.starts_with("lift_door_") => "mtr:block/lift_door_top_left_1",
                (n, true, true) if n.starts_with("lift_door_") => "mtr:block/lift_door_top_right_1",
                (_, false, false) => "mtr:block/psd_door_bottom_left_1",
                (_, false, true) => "mtr:block/psd_door_bottom_right_1",
                (_, true, false) => "mtr:block/psd_door_top_left_1",
                (_, true, true) => "mtr:block/psd_door_top_right_1",
            };
            let max_y = if name == "apg_door" && is_upper { 0.5 } else { 1.0 };
            let box_local = [0.0, 0.0, 0.0625, 1.0, max_y, 0.25];
            let rot_box = rotate_aabb_y(box_local, facing_y);
            let (quads, _) = self.emit_simple_box(
                rot_box,
                tex_candidate,
                Some(RenderLayer::Cutout),
                block_emissive,
                false,
            );
            let collision_boxes = if is_open { Vec::new() } else { vec![rot_box] };
            return BakedBlockModel {
                quads,
                full_face_mask: 0,
                collision_boxes,
                ambient_occlusion: false,
                is_invisible: false,
                is_escalator: false,
                is_climbable: false,
                is_liquid: false,
                emissive: block_emissive,
                light_emission,
                ber_flags,
                origin: ModelOrigin::BuiltinBerFallback,
                element_count: 1,
            };
        }

        // MTR station_name_wall / station_name_wall_gray
        if ns == "mtr" && name.starts_with("station_name_wall") {
            let box_local = [0.0625, 0.1875, 0.9375, 0.9375, 0.8125, 1.0];
            let rot_box = rotate_aabb_y(box_local, facing_y);
            let tex = if name.contains("gray") {
                "minecraft:block/gray_concrete"
            } else {
                "minecraft:block/white_concrete"
            };
            let (quads, _) = self.emit_simple_box(rot_box, tex, None, block_emissive, false);
            return BakedBlockModel {
                quads,
                full_face_mask: 0,
                collision_boxes: Vec::new(),
                ambient_occlusion: false,
                is_invisible: false,
                is_escalator: false,
                is_climbable: false,
                is_liquid: false,
                emissive: block_emissive,
                light_emission,
                ber_flags,
                origin: ModelOrigin::BuiltinBerFallback,
                element_count: 1,
            };
        }

        // Vanilla BER blocks: chests, beds, signs, banners, shulker boxes, heads/skulls, conduit, pot, end_portal
        let (aabb, tex_id, collidable, full_opaque) = if name == "chest" || name == "trapped_chest"
        {
            (
                [0.0625, 0.0, 0.0625, 0.9375, 0.875, 0.9375],
                "minecraft:block/oak_planks".to_string(),
                true,
                false,
            )
        } else if name == "ender_chest" {
            (
                [0.0625, 0.0, 0.0625, 0.9375, 0.875, 0.9375],
                "minecraft:block/obsidian".to_string(),
                true,
                false,
            )
        } else if let Some(color) = name.strip_suffix("_bed") {
            (
                [0.0, 0.0, 0.0, 1.0, 0.5625, 1.0],
                format!("minecraft:block/{color}_wool"),
                true,
                false,
            )
        } else if name == "shulker_box" || name.ends_with("_shulker_box") {
            let tex = if let Some(color) = name.strip_suffix("_shulker_box") {
                format!("minecraft:block/{color}_shulker_box")
            } else {
                "minecraft:block/shulker_box".to_string()
            };
            ([0.0, 0.0, 0.0, 1.0, 1.0, 1.0], tex, true, true)
        } else if name.ends_with("_wall_sign") || name.ends_with("_wall_hanging_sign") {
            let wood = wood_prefix(name);
            let rot = rotate_aabb_y([0.0, 0.25, 0.875, 1.0, 0.78125, 1.0], facing_y);
            (rot, format!("minecraft:block/{wood}_planks"), false, false)
        } else if name.ends_with("_sign") || name.ends_with("_hanging_sign") {
            let wood = wood_prefix(name);
            (
                [0.25, 0.0, 0.25, 0.75, 1.0, 0.75],
                format!("minecraft:block/{wood}_planks"),
                false,
                false,
            )
        } else if name.ends_with("_wall_banner") {
            let color = name.strip_suffix("_wall_banner").unwrap_or("white");
            let rot = rotate_aabb_y([0.0625, 0.0, 0.875, 0.9375, 1.0, 1.0], facing_y);
            (rot, format!("minecraft:block/{color}_wool"), false, false)
        } else if name.ends_with("_banner") {
            let color = name.strip_suffix("_banner").unwrap_or("white");
            (
                [0.375, 0.0, 0.375, 0.625, 1.0, 0.625],
                format!("minecraft:block/{color}_wool"),
                false,
                false,
            )
        } else if name.ends_with("_head") || name.ends_with("_skull") {
            (
                [0.25, 0.0, 0.25, 0.75, 0.5, 0.75],
                "minecraft:block/bone_block_side".to_string(),
                true,
                false,
            )
        } else if name == "decorated_pot" {
            (
                [0.0625, 0.0, 0.0625, 0.9375, 1.0, 0.9375],
                "minecraft:block/terracotta".to_string(),
                true,
                false,
            )
        } else if name == "conduit" {
            (
                [0.3125, 0.3125, 0.3125, 0.6875, 0.6875, 0.6875],
                "minecraft:block/prismarine".to_string(),
                true,
                false,
            )
        } else if name == "end_portal" || name == "end_gateway" {
            (
                [0.0, 0.25, 0.0, 1.0, 0.75, 1.0],
                "minecraft:block/obsidian".to_string(),
                false,
                false,
            )
        } else {
            // Generic unknown block fallback
            (
                [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                "__fallback__:stone".to_string(),
                true,
                false,
            )
        };

        let (quads, full_face_mask) =
            self.emit_simple_box(aabb, &tex_id, None, block_emissive, full_opaque);
        let collision_boxes = if collidable { vec![aabb] } else { Vec::new() };

        BakedBlockModel {
            quads,
            full_face_mask,
            collision_boxes,
            ambient_occlusion: full_opaque,
            is_invisible: false,
            is_escalator: false,
            is_climbable: false,
            is_liquid: false,
            emissive: block_emissive,
            light_emission,
            ber_flags,
            origin: ModelOrigin::BuiltinBerFallback,
            element_count: 1,
        }
    }

    fn emit_simple_box(
        &self,
        aabb: [f32; 6],
        tex_id: &str,
        layer_override: Option<RenderLayer>,
        emissive: bool,
        allow_full_mask: bool,
    ) -> (Vec<BakedQuad>, u8) {
        let tile_index = self
            .atlas
            .tile_index(tex_id)
            .filter(|&s| s != TRANSPARENT_TILE_INDEX)
            .unwrap_or(self.atlas.fallback_stone_tile);
        let alpha_class = self.atlas.tile_alpha(tile_index);
        let render_layer = layer_override.unwrap_or(match alpha_class {
            TextureAlphaClass::Translucent => RenderLayer::Translucent,
            TextureAlphaClass::Cutout => RenderLayer::Cutout,
            _ if emissive => RenderLayer::Emissive,
            _ => RenderLayer::Opaque,
        });

        let from = Vec3::new(aabb[0], aabb[1], aabb[2]);
        let to = Vec3::new(aabb[3], aabb[4], aabb[5]);
        let from16 = [aabb[0] * 16.0, aabb[1] * 16.0, aabb[2] * 16.0];
        let to16 = [aabb[3] * 16.0, aabb[4] * 16.0, aabb[5] * 16.0];

        let mut quads = Vec::with_capacity(6);
        let mut full_mask = 0u8;
        for f in Face::ALL {
            let corners = face_corners(f, from, to);
            let uv16 = default_face_uv16(f, from16, to16);
            let (u1, v1, u2, v2) = (
                uv16[0] / 16.0,
                uv16[1] / 16.0,
                uv16[2] / 16.0,
                uv16[3] / 16.0,
            );
            let local_uvs = [(u1, v1), (u1, v2), (u2, v2), (u2, v1)];
            let normal = f.normal_array();
            let is_full_face = check_quad_covers_unit_face(&corners, f);
            if allow_full_mask
                && is_full_face
                && alpha_class == TextureAlphaClass::Opaque
                && matches!(render_layer, RenderLayer::Opaque | RenderLayer::Emissive)
            {
                full_mask |= f.bit();
            }
            let vertices = [0, 1, 2, 3].map(|i| {
                let (lu, lv) = local_uvs[i];
                BakedVertex {
                    pos: [corners[i].x, corners[i].y, corners[i].z],
                    uv: self.atlas.map_uv(tile_index, lu, lv),
                    normal,
                    local_uv: [lu, lv],
                }
            });
            quads.push(BakedQuad {
                vertices,
                cull_face: if is_full_face { Some(f) } else { None },
                face: Some(f),
                render_layer,
                tint_index: -1,
                shade: !emissive,
                tile_index,
                emissive,
                is_full_face,
            });
        }
        (quads, full_mask)
    }
}

// ---------------------------------------------------------------------------
// Variant & Multipart Selection
// ---------------------------------------------------------------------------

fn select_variants(
    block_id: &str,
    bs: &BlockStateDef,
    properties: &[(String, String)],
) -> Vec<VariantSpec> {
    let mut out = Vec::new();

    if !bs.variants.is_empty() {
        // 1. Exact subset matches (every k=v in variant key matches `properties`), pick highest specificity
        let mut best_exact: Option<(usize, &VariantSpec)> = None;
        for (conds, vlist) in &bs.variants {
            if vlist.is_empty() {
                continue;
            }
            let all_match = conds.iter().all(|(ck, cv)| {
                properties
                    .iter()
                    .find(|(pk, _)| pk == ck)
                    .is_some_and(|(_, pv)| pv == cv)
            });
            if all_match {
                let spec_len = conds.len();
                if best_exact.is_none_or(|(best_len, _)| spec_len > best_len) {
                    best_exact = Some((spec_len, &vlist[0]));
                }
            }
        }
        if let Some((_, v)) = best_exact {
            out.push(v.clone());
        } else {
            // 2. Graceful fallback when caller omitted required properties (e.g. default bare block query)
            let mut best_score = (usize::MAX, usize::MAX, usize::MAX);
            let mut best_var: Option<&VariantSpec> = None;
            for (conds, vlist) in &bs.variants {
                if vlist.is_empty() {
                    continue;
                }
                let mut mismatches = 0usize;
                let mut matches = 0usize;
                let mut default_penalty = 0usize;
                for (ck, cv) in conds {
                    if let Some((_, pv)) = properties.iter().find(|(pk, _)| pk == ck) {
                        if pv == cv {
                            matches += 1;
                        } else {
                            mismatches += 1;
                        }
                    } else if !is_typical_default_value(ck, cv) {
                        default_penalty += 1;
                    }
                }
                let score = (mismatches, usize::MAX - matches, default_penalty);
                if score < best_score {
                    best_score = score;
                    best_var = Some(&vlist[0]);
                }
            }
            if let Some(v) = best_var {
                out.push(v.clone());
            }
        }
    }

    if !bs.multipart.is_empty() {
        // Default wall query without properties needs `up=true` to show the wall post
        let wall_defaults: Vec<(String, String)> =
            if properties.is_empty() && split_ns(block_id).1.ends_with("_wall") {
                vec![("up".to_string(), "true".to_string())]
            } else {
                Vec::new()
            };
        let eff_props = if wall_defaults.is_empty() {
            properties
        } else {
            &wall_defaults
        };

        // Pass 1: exact match when all referenced properties exist; fall back to treating omitted
        // property keys as "false"/"none" so partial queries like `mtr:platform[facing=north]` work cleanly.
        for case in &bs.multipart {
            let matched = match &case.when {
                None => true,
                Some(w) => w.matches(eff_props, true),
            };
            if matched && let Some(first) = case.apply.first() {
                out.push(first.clone());
            }
        }

        // Only fall back to first multipart entry for bare property-less default queries;
        // real world blockstates that match 0 multipart rules (e.g. `mtr:rail[is_connected=true]`)
        // are intentionally empty/invisible!
        if out.is_empty()
            && properties.is_empty()
            && let Some(first_case) = bs.multipart.first()
            && let Some(first_var) = first_case.apply.first()
        {
            out.push(first_var.clone());
        }
    }

    out
}

fn is_typical_default_value(key: &str, val: &str) -> bool {
    match key {
        "facing" => val == "north" || val == "east",
        "half" => val == "bottom" || val == "lower",
        "type" => val == "bottom" || val == "single",
        "axis" => val == "y",
        "shape" => val == "straight" || val == "north_south",
        "up" => val == "true",
        "open" => val == "false" || val == "closed",
        _ => matches!(
            val,
            "false" | "0" | "none" | "normal" | "middle" | "single" | "bottom" | "lower"
        ),
    }
}

// ---------------------------------------------------------------------------
// Exact Minecraft Face Geometry, Default UVs & Element Rotation
// ---------------------------------------------------------------------------

#[inline]
fn face_json_name(face: Face) -> &'static str {
    match face {
        Face::East => "east",
        Face::West => "west",
        Face::Up => "up",
        Face::Down => "down",
        Face::South => "south",
        Face::North => "north",
    }
}

/// Exact CCW front-facing `[TL, BL, BR, TR]` corners for each of the 6 unit-box faces.
#[inline]
fn face_corners(face: Face, from: Vec3, to: Vec3) -> [Vec3; 4] {
    let (x0, y0, z0) = (from.x, from.y, from.z);
    let (x1, y1, z1) = (to.x, to.y, to.z);
    match face {
        Face::North => [
            Vec3::new(x1, y1, z0),
            Vec3::new(x1, y0, z0),
            Vec3::new(x0, y0, z0),
            Vec3::new(x0, y1, z0),
        ],
        Face::South => [
            Vec3::new(x0, y1, z1),
            Vec3::new(x0, y0, z1),
            Vec3::new(x1, y0, z1),
            Vec3::new(x1, y1, z1),
        ],
        Face::West => [
            Vec3::new(x0, y1, z0),
            Vec3::new(x0, y0, z0),
            Vec3::new(x0, y0, z1),
            Vec3::new(x0, y1, z1),
        ],
        Face::East => [
            Vec3::new(x1, y1, z1),
            Vec3::new(x1, y0, z1),
            Vec3::new(x1, y0, z0),
            Vec3::new(x1, y1, z0),
        ],
        Face::Up => [
            Vec3::new(x0, y1, z0),
            Vec3::new(x0, y1, z1),
            Vec3::new(x1, y1, z1),
            Vec3::new(x1, y1, z0),
        ],
        Face::Down => [
            Vec3::new(x0, y0, z1),
            Vec3::new(x0, y0, z0),
            Vec3::new(x1, y0, z0),
            Vec3::new(x1, y0, z1),
        ],
    }
}

/// Exact Minecraft `FaceBakery.defaultFaceUV` computation in `[0..16]` units when `"uv"` is omitted.
#[inline]
fn default_face_uv16(face: Face, from: [f32; 3], to: [f32; 3]) -> [f32; 4] {
    match face {
        Face::North => [16.0 - to[0], 16.0 - to[1], 16.0 - from[0], 16.0 - from[1]],
        Face::South => [from[0], 16.0 - to[1], to[0], 16.0 - from[1]],
        Face::West => [from[2], 16.0 - to[1], to[2], 16.0 - from[1]],
        Face::East => [16.0 - to[2], 16.0 - to[1], 16.0 - from[2], 16.0 - from[1]],
        Face::Up => [from[0], from[2], to[0], to[2]],
        Face::Down => [from[0], 16.0 - to[2], to[0], 16.0 - from[2]],
    }
}

fn compute_element_transform(el: &RawElement) -> (Mat3, Vec3, Vec3, bool) {
    let Some(ref rot) = el.rotation else {
        return (Mat3::IDENTITY, Vec3::ZERO, Vec3::ONE, true);
    };
    let origin = Vec3::from(rot.origin) / 16.0;
    let angle = rot.angle;
    let rad = angle.to_radians();
    let mat = match rot.axis.as_str() {
        "x" => Mat3::from_rotation_x(rad),
        "y" => Mat3::from_rotation_y(rad),
        "z" => Mat3::from_rotation_z(rad),
        _ => Mat3::IDENTITY,
    };
    let scale = if rot.rescale && angle.abs() > 1e-4 {
        let s = 1.0 / angle.abs().to_radians().cos().max(0.1);
        match rot.axis.as_str() {
            "x" => Vec3::new(1.0, s, s),
            "y" => Vec3::new(s, 1.0, s),
            "z" => Vec3::new(s, s, 1.0),
            _ => Vec3::ONE,
        }
    } else {
        Vec3::ONE
    };
    let rem = angle.abs() % 90.0;
    let is_axis_aligned = rem < 1e-3 || (90.0 - rem).abs() < 1e-3;
    (mat, origin, scale, is_axis_aligned)
}

/// True iff the 4 quad vertices lie flush on the unit-cube boundary plane of `face`
/// and span the entire `[0..1] x [0..1]` square.
fn check_quad_covers_unit_face(pos: &[Vec3; 4], face: Face) -> bool {
    const EPS: f32 = 1e-3;
    let (plane_coord, target) = match face {
        Face::East => (0usize, 1.0f32),
        Face::West => (0usize, 0.0f32),
        Face::Up => (1usize, 1.0f32),
        Face::Down => (1usize, 0.0f32),
        Face::South => (2usize, 1.0f32),
        Face::North => (2usize, 0.0f32),
    };
    let (a_idx, b_idx) = match plane_coord {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };

    let mut min_a = f32::INFINITY;
    let mut max_a = f32::NEG_INFINITY;
    let mut min_b = f32::INFINITY;
    let mut max_b = f32::NEG_INFINITY;

    for p in pos {
        let arr = [p.x, p.y, p.z];
        if (arr[plane_coord] - target).abs() > EPS {
            return false;
        }
        min_a = min_a.min(arr[a_idx]);
        max_a = max_a.max(arr[a_idx]);
        min_b = min_b.min(arr[b_idx]);
        max_b = max_b.max(arr[b_idx]);
    }

    min_a <= EPS && max_a >= 1.0 - EPS && min_b <= EPS && max_b >= 1.0 - EPS
}

// ---------------------------------------------------------------------------
// Sub-Block AABB Collision Shape Builder
// ---------------------------------------------------------------------------

fn build_collision_boxes(
    block_id: &str,
    properties: &[(String, String)],
    raw_aabbs: &[[f32; 6]],
    full_face_mask: u8,
) -> Vec<[f32; 6]> {
    let (ns, name) = split_ns(block_id);

    // 1. Non-collidable vegetation, flowers, signs, buttons, torches, carpets, rails, open gates
    if is_non_collidable_block(ns, name, properties) {
        return Vec::new();
    }

    // 2. Full solid cube fast path (collapses multi-overlay full cubes like grass_block into 1 exact AABB)
    if full_face_mask == 0x3F && !name.ends_with("_stairs") {
        return vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
    }

    // 3. Exact Minecraft thin glass panes & iron bars (`0.4375..0.5625` center + connected arms)
    if ns == "minecraft" && (name == "iron_bars" || name.ends_with("_glass_pane") || name == "glass_pane")
    {
        return build_pane_collision_boxes(properties);
    }

    // 4. Snow layers: 1 layer = walkable 0 height; 2..8 layers = (layers - 1) / 8 height
    if ns == "minecraft" && name == "snow" {
        let layers: u8 = prop_val(properties, "layers")
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        if layers <= 1 {
            return Vec::new();
        }
        let h = ((layers - 1) as f32 / 8.0).clamp(0.125, 1.0);
        return vec![[0.0, 0.0, 0.0, 1.0, h, 1.0]];
    }

    // 5. Derive directly from baked element AABBs, cleaning degenerate planes and deduplicating
    let extend_1_5 = ns == "minecraft"
        && (name.ends_with("_fence")
            || name.ends_with("_wall")
            || name.ends_with("_fence_gate"));

    let mut boxes: Vec<[f32; 6]> = Vec::with_capacity(raw_aabbs.len());
    for &b in raw_aabbs {
        let mut bx = b;
        // Inflate zero-thickness collidable panels slightly to 1/16 block so AABB sweeps never tunnel
        if (bx[3] - bx[0]).abs() < 1e-4 {
            bx[0] = (bx[0] - 0.03125).clamp(0.0, 1.0);
            bx[3] = (bx[3] + 0.03125).clamp(0.0, 1.0);
        }
        if (bx[4] - bx[1]).abs() < 1e-4 {
            bx[1] = (bx[1] - 0.03125).clamp(0.0, 1.0);
            bx[4] = (bx[4] + 0.03125).clamp(0.0, 1.0);
        }
        if (bx[5] - bx[2]).abs() < 1e-4 {
            bx[2] = (bx[2] - 0.03125).clamp(0.0, 1.0);
            bx[5] = (bx[5] + 0.03125).clamp(0.0, 1.0);
        }
        if extend_1_5 {
            bx[4] = bx[4].max(1.5);
        }
        if bx[3] - bx[0] < 1e-4 || bx[4] - bx[1] < 1e-4 || bx[5] - bx[2] < 1e-4 {
            continue;
        }
        // Deduplicate exact or contained boxes
        let already_covered = boxes.iter().any(|existing| {
            existing[0] <= bx[0] + 1e-4
                && existing[1] <= bx[1] + 1e-4
                && existing[2] <= bx[2] + 1e-4
                && existing[3] >= bx[3] - 1e-4
                && existing[4] >= bx[4] - 1e-4
                && existing[5] >= bx[5] - 1e-4
        });
        if !already_covered {
            // Remove any earlier smaller boxes strictly contained inside `bx`
            boxes.retain(|existing| {
                !(bx[0] <= existing[0] + 1e-4
                    && bx[1] <= existing[1] + 1e-4
                    && bx[2] <= existing[2] + 1e-4
                    && bx[3] >= existing[3] - 1e-4
                    && bx[4] >= existing[4] - 1e-4
                    && bx[5] >= existing[5] - 1e-4)
            });
            boxes.push(bx);
        }
    }
    boxes
}

fn build_pane_collision_boxes(properties: &[(String, String)]) -> Vec<[f32; 6]> {
    const LO: f32 = 7.0 / 16.0; // 0.4375
    const HI: f32 = 9.0 / 16.0; // 0.5625
    let north = prop_val(properties, "north") == Some("true");
    let south = prop_val(properties, "south") == Some("true");
    let west = prop_val(properties, "west") == Some("true");
    let east = prop_val(properties, "east") == Some("true");

    let mut boxes = Vec::new();
    let has_ns = north || south;
    let has_ew = east || west;

    if has_ns {
        let z0 = if north { 0.0 } else { LO };
        let z1 = if south { 1.0 } else { HI };
        boxes.push([LO, 0.0, z0, HI, 1.0, z1]);
    }
    if has_ew {
        let x0 = if west { 0.0 } else { LO };
        let x1 = if east { 1.0 } else { HI };
        boxes.push([x0, 0.0, LO, x1, 1.0, HI]);
    }
    if !has_ns && !has_ew {
        boxes.push([LO, 0.0, LO, HI, 1.0, HI]);
    }
    boxes
}

// ---------------------------------------------------------------------------
// Classification Helpers (Invisible, Non-Collidable, Translucent, Cutout, BER)
// ---------------------------------------------------------------------------

fn is_invisible_block(ns: &str, name: &str) -> bool {
    match (ns, name) {
        (
            "minecraft",
            "air"
            | "cave_air"
            | "void_air"
            | "light"
            | "barrier"
            | "structure_void"
            | "bubble_column"
            | "moving_piston",
        ) => true,
        ("jsblock", "light_block" | "pids_projector") => true,
        _ => false,
    }
}

/// True for blocks that intentionally have 0 JSON model elements in Minecraft/MTR because
/// their visuals are rendered purely by a Java BlockEntityRenderer (BER).
fn is_pure_ber_block(ns: &str, name: &str) -> bool {
    match ns {
        "mtr" => {
            name == "apg_door"
                || name == "psd_door"
                || name == "psd_door_2"
                || name.starts_with("lift_door_")
                || name.starts_with("station_name_wall")
        }
        "minecraft" => {
            matches!(
                name,
                "chest"
                    | "trapped_chest"
                    | "ender_chest"
                    | "shulker_box"
                    | "conduit"
                    | "decorated_pot"
                    | "end_portal"
                    | "end_gateway"
            ) || name.ends_with("_bed")
                || name.ends_with("_sign")
                || name.ends_with("_banner")
                || name.ends_with("_shulker_box")
                || name.ends_with("_head")
                || name.ends_with("_skull")
        }
        _ => false,
    }
}

fn is_climbable_block(ns: &str, name: &str) -> bool {
    ns == "minecraft"
        && matches!(
            name,
            "ladder"
                | "scaffolding"
                | "vine"
                | "twisting_vines"
                | "twisting_vines_plant"
                | "weeping_vines"
                | "weeping_vines_plant"
                | "cave_vines"
                | "cave_vines_plant"
        )
}

fn is_non_collidable_block(ns: &str, name: &str, properties: &[(String, String)]) -> bool {
    if ns == "mtr" {
        if name == "rail"
            || name == "boat_node"
            || name == "airplane_node"
            || name == "bus_node"
            || name.starts_with("railway_sign_")
            || name.starts_with("station_name_wall")
            || name.starts_with("lift_buttons_")
            || name.starts_with("lift_panel_")
            || name == "lift_track_1"
            || name == "lift_track_horizontal_1"
            || name == "lift_track_diagonal_1"
            || name == "lift_track_floor_1"
            || name == "destination_station_sign"
        {
            return true;
        }
        // Open ticket barriers allow passage
        if name.starts_with("ticket_barrier_")
            && prop_val(properties, "open").is_some_and(|v| v != "closed")
        {
            return true;
        }
        return false;
    }

    if ns == "jsblock" {
        return name == "operator_button"
            || name == "light_block"
            || name == "pids_projector"
            || name.contains("sign")
            || name == "spot_lamp";
    }
    if ns == "kitclaim" && name.ends_with("_button") {
        return true;
    }
    if ns == "clicksigns" || ns == "mtrsignage" {
        return true;
    }
    if ns == "londonunderground" && name.contains("sign") {
        return true;
    }
    if ns != "minecraft" {
        return false;
    }

    // Open fence gates are walk-through
    if name.ends_with("_fence_gate") && prop_val(properties, "open") == Some("true") {
        return true;
    }

    // Carpets, rails, torches, buttons, pressure plates, signs, banners, flowers, saplings, crops, vines
    if name.ends_with("_carpet")
        || name == "moss_carpet"
        || name.ends_with("_rail")
        || name == "rail"
        || name.ends_with("_button")
        || name.ends_with("_pressure_plate")
        || name.ends_with("_sign")
        || name.ends_with("_banner")
        || name.ends_with("_sapling")
        || name.ends_with("_tulip")
        || name.ends_with("_coral")
        || name.ends_with("_coral_fan")
        || name.ends_with("_coral_wall_fan")
        || name.ends_with("torch")
        || name.ends_with("_mushroom")
        || name.ends_with("_fungus")
        || name.ends_with("_roots")
        || name.ends_with("_vines")
        || name.ends_with("_vines_plant")
        || name.ends_with("_stem")
    {
        return true;
    }

    matches!(
        name,
        "grass"
            | "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dead_bush"
            | "seagrass"
            | "tall_seagrass"
            | "kelp"
            | "kelp_plant"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "wither_rose"
            | "pink_petals"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "pitcher_plant"
            | "pitcher_crop"
            | "torchflower"
            | "torchflower_crop"
            | "sugar_cane"
            | "vine"
            | "glow_lichen"
            | "sculk_vein"
            | "hanging_roots"
            | "spore_blossom"
            | "nether_sprouts"
            | "sweet_berry_bush"
            | "wheat"
            | "carrots"
            | "potatoes"
            | "beetroots"
            | "nether_wart"
            | "lever"
            | "tripwire"
            | "tripwire_hook"
            | "redstone_wire"
            | "fire"
            | "soul_fire"
            | "cobweb"
            | "small_dripleaf"
            | "big_dripleaf_stem"
            | "nether_portal"
            | "end_portal"
            | "end_gateway"
            | "frogspawn"
    )
}

fn is_translucent_block(block_id: &str) -> bool {
    let (ns, name) = split_ns(block_id);
    if ns == "minecraft" {
        return name.ends_with("_stained_glass")
            || name.ends_with("_stained_glass_pane")
            || matches!(
                name,
                "tinted_glass"
                    | "ice"
                    | "frosted_ice"
                    | "slime_block"
                    | "honey_block"
                    | "nether_portal"
            );
    }
    false
}

fn is_cutout_block(block_id: &str) -> bool {
    let (ns, name) = split_ns(block_id);
    if ns == "minecraft" {
        return name.ends_with("_leaves")
            || name == "glass"
            || name == "glass_pane"
            || name == "iron_bars"
            || name.ends_with("_door")
            || name.ends_with("_trapdoor")
            || name == "spawner"
            || name == "chain"
            || name == "lantern"
            || name == "soul_lantern"
            || name == "beacon"
            || name == "ladder"
            || name == "vine"
            || name == "cobweb"
            || name == "grass"
            || name == "short_grass"
            || name == "tall_grass"
            || name == "fern"
            || name == "large_fern"
            || name.ends_with("_rail")
            || name == "rail";
    }
    if ns == "mtr" {
        return name.starts_with("apg_")
            || name.starts_with("psd_glass")
            || name.starts_with("psd_door")
            || name.starts_with("glass_fence_")
            || name.starts_with("lift_door_");
    }
    false
}

/// Classify dynamic BlockEntityRenderer (BER) overlay flags for any Minecraft / MTR / JCM / LU / RU block.
pub fn classify_ber_flags(ns: &str, name: &str) -> BerOverlayFlags {
    match ns {
        "mtr" => {
            if name == "apg_door"
                || name.starts_with("psd_door")
                || name.starts_with("lift_door_")
            {
                BerOverlayFlags::DYNAMIC_SLIDING_DOOR
            } else if name.starts_with("railway_sign_") || name == "destination_station_sign" {
                BerOverlayFlags::DYNAMIC_RAILWAY_SIGN
            } else if name.starts_with("route_sign_") {
                BerOverlayFlags::DYNAMIC_ROUTE_SIGN
            } else if name.starts_with("pids_") {
                BerOverlayFlags::DYNAMIC_PIDS
            } else if name.starts_with("station_name_") {
                BerOverlayFlags::DYNAMIC_STATION_NAME
            } else if name == "escalator_step" || name == "escalator_side" {
                BerOverlayFlags::DYNAMIC_ESCALATOR
            } else if name.starts_with("lift_panel_")
                || name.starts_with("lift_buttons_")
                || name.starts_with("lift_track_")
            {
                BerOverlayFlags::DYNAMIC_LIFT_COMPONENT
            } else if name == "clock" {
                BerOverlayFlags::DYNAMIC_CLOCK
            } else if name == "rail" || name == "boat_node" || name == "airplane_node" || name == "bus_node" {
                BerOverlayFlags::DYNAMIC_RAIL_NODE
            } else {
                BerOverlayFlags::NONE
            }
        }
        "jsblock" => {
            if name.contains("pids") || name.starts_with("departure_") {
                BerOverlayFlags::DYNAMIC_PIDS
            } else if name.contains("name_sign") || name == "station_name_standing" {
                BerOverlayFlags::DYNAMIC_STATION_NAME
            } else {
                BerOverlayFlags::NONE
            }
        }
        "londonunderground" => {
            if name.contains("pid") {
                BerOverlayFlags::DYNAMIC_PIDS
            } else if name.contains("sign") || name == "station_a2b" {
                BerOverlayFlags::DYNAMIC_RAILWAY_SIGN
            } else {
                BerOverlayFlags::NONE
            }
        }
        "mtrsignage" | "clicksigns" => BerOverlayFlags::DYNAMIC_RAILWAY_SIGN,
        "minecraft" => {
            if matches!(
                name,
                "chest"
                    | "trapped_chest"
                    | "ender_chest"
                    | "shulker_box"
                    | "beacon"
                    | "conduit"
                    | "decorated_pot"
                    | "enchanting_table"
                    | "end_portal"
                    | "end_gateway"
            ) || name.ends_with("_bed")
                || name.ends_with("_sign")
                || name.ends_with("_banner")
                || name.ends_with("_shulker_box")
                || name.ends_with("_head")
                || name.ends_with("_skull")
            {
                BerOverlayFlags::VANILLA_BER
            } else {
                BerOverlayFlags::NONE
            }
        }
        _ => BerOverlayFlags::NONE,
    }
}

// ---------------------------------------------------------------------------
// Utility Helpers
// ---------------------------------------------------------------------------

#[inline]
fn prop_val<'a>(props: &'a [(String, String)], key: &str) -> Option<&'a str> {
    props
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

#[inline]
fn snap_zero_one(v: f32) -> f32 {
    if v.abs() < 1e-5 {
        0.0
    } else if (v - 1.0).abs() < 1e-5 {
        1.0
    } else if (v - 0.5).abs() < 1e-5 {
        0.5
    } else {
        v
    }
}

fn rotate_aabb_y(aabb: [f32; 6], y_deg: i32) -> [f32; 6] {
    if y_deg % 360 == 0 {
        return aabb;
    }
    let rot = variant_rotation_matrix(0, y_deg);
    let corners = [
        Vec3::new(aabb[0], aabb[1], aabb[2]),
        Vec3::new(aabb[3], aabb[1], aabb[2]),
        Vec3::new(aabb[0], aabb[4], aabb[2]),
        Vec3::new(aabb[3], aabb[4], aabb[2]),
        Vec3::new(aabb[0], aabb[1], aabb[5]),
        Vec3::new(aabb[3], aabb[1], aabb[5]),
        Vec3::new(aabb[0], aabb[4], aabb[5]),
        Vec3::new(aabb[3], aabb[4], aabb[5]),
    ];
    let mut mn = Vec3::splat(f32::INFINITY);
    let mut mx = Vec3::splat(f32::NEG_INFINITY);
    for c in corners {
        let rc = rot * (c - Vec3::splat(0.5)) + Vec3::splat(0.5);
        mn = mn.min(rc);
        mx = mx.max(rc);
    }
    [
        snap_zero_one(mn.x),
        snap_zero_one(mn.y),
        snap_zero_one(mn.z),
        snap_zero_one(mx.x),
        snap_zero_one(mx.y),
        snap_zero_one(mx.z),
    ]
}

fn wood_prefix(name: &str) -> &str {
    for wood in [
        "dark_oak", "oak", "spruce", "birch", "jungle", "acacia", "mangrove", "cherry", "bamboo",
        "crimson", "warped",
    ] {
        if name.starts_with(wood) {
            return wood;
        }
    }
    "oak"
}

fn canonical_state_key(block_id: &str, properties: &[(String, String)]) -> String {
    let cid = canonicalize_id(block_id);
    if properties.is_empty() {
        return cid;
    }
    let mut sorted: Vec<(&str, &str)> = properties
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    sorted.sort_unstable();
    let mut key = String::with_capacity(cid.len() + sorted.len() * 14);
    key.push_str(&cid);
    key.push('[');
    for (i, (k, v)) in sorted.iter().enumerate() {
        if i > 0 {
            key.push(',');
        }
        key.push_str(k);
        key.push('=');
        key.push_str(v);
    }
    key.push(']');
    key
}
