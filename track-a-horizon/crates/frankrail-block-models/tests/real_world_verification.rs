//! Comprehensive real-world verification tests against Minecraft 1.20.1 + MTR/JCM/LU/RU/mtrsignage
//! JARs, `world_inventory.json`, and all real blockstates inside `jcmbench/region/*.mca`.

use ahash::AHashSet;
use flate2::read::{GzDecoder, ZlibDecoder};
use frankrail_block_models::{
    AtlasConfig, AtlasData, AssetRegistry, BerOverlayFlags, BlockModelEngine, Face, ModelOrigin,
    RenderLayer, biome_foliage_tint, biome_tint, biome_water_tint, block_emissive_info,
    block_tint_rgb,
};
use glam::Vec3;
use rayon::prelude::*;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static ENGINE: OnceLock<BlockModelEngine> = OnceLock::new();

fn engine() -> &'static BlockModelEngine {
    ENGINE.get_or_init(|| BlockModelEngine::load_default(AtlasConfig::default()))
}

#[test]
fn test_asset_registry_and_bleeding_free_atlas() {
    let eng = engine();
    let rs = &eng.registry.stats;
    let as_ = &eng.atlas.stats;

    println!(
        "[ASSETS] sources={} blockstates={} (vanilla={}, modded={}) models={} (block={}) textures={} anim_mcmeta={} parse_errs={}",
        rs.sources_scanned,
        rs.blockstates_loaded,
        rs.vanilla_blockstates,
        rs.modded_blockstates,
        rs.models_loaded,
        rs.block_models_loaded,
        rs.textures_discovered,
        rs.animated_mcmeta_count,
        rs.json_parse_errors,
    );
    println!(
        "[ATLAS] size={}x{} grid={}x{} cell={} (inner={} + gutter={}) mips={} tiles={} (vanilla={}, modded={}) anim_cropped={} transparent={} skipped_cap={} build_ms={:.1}",
        as_.atlas_size,
        as_.atlas_size,
        as_.grid_dim,
        as_.grid_dim,
        as_.cell_px,
        as_.inner_px,
        as_.gutter_px,
        as_.mip_levels,
        as_.total_tiles_packed,
        as_.vanilla_tiles_packed,
        as_.modded_tiles_packed,
        as_.animated_strips_cropped,
        as_.fully_transparent_textures,
        as_.skipped_capacity,
        as_.build_ms,
    );

    assert_eq!(rs.json_parse_errors, 0, "Zero JSON parse errors across all JARs");
    assert!(rs.vanilla_blockstates >= 1000, "Expected 1005 vanilla 1.20.1 blockstates");
    assert!(rs.modded_blockstates >= 400, "Expected MTR/JCM/LU/RU/mtrsignage blockstates");
    assert!(rs.models_loaded >= 5000, "Expected vanilla + modded models");
    assert_eq!(as_.skipped_capacity, 0, "Zero textures dropped for atlas capacity");
    assert!(as_.total_tiles_packed >= 1200, "All model-referenced vanilla+mod textures packed");
    assert!(as_.animated_strips_cropped >= 50, "Animated vertical strips cropped to frame 0");
    assert!(
        eng.atlas.transparent_textures.contains("mtr:block/transparent"),
        "mtr:block/transparent detected as FullyTransparent"
    );
    assert_eq!(eng.atlas.mip_levels_rgba.len(), as_.mip_levels as usize);

    // Verify gutter clamping invariant on real packed stone & MTR APG glass tiles (zero bleeding!)
    for tex in ["minecraft:block/stone", "mtr:block/apg_glass_bottom"] {
        let slot = eng.atlas.tile_index(tex).expect("expected real tile packed") as u32;
        let col = slot % eng.atlas.grid_dim;
        let row = slot / eng.atlas.grid_dim;
        let cx0 = (col * eng.atlas.cell_px) as usize;
        let cy0 = (row * eng.atlas.cell_px) as usize;
        let g = eng.atlas.gutter_px as usize;
        let inner = eng.atlas.inner_px as usize;
        let aw = eng.atlas.atlas_size as usize;
        let buf = eng.atlas.base_rgba();

        // Top-left gutter corner must equal inner pixel (0, 0)
        let corner_i = (cy0 * aw + cx0) * 4;
        let inner00_i = ((cy0 + g) * aw + (cx0 + g)) * 4;
        assert_eq!(
            &buf[corner_i..corner_i + 4],
            &buf[inner00_i..inner00_i + 4],
            "top-left gutter mismatch for {tex}"
        );
        // Bottom-right gutter corner must equal inner pixel (inner-1, inner-1)
        let br_i = ((cy0 + eng.atlas.cell_px as usize - 1) * aw
            + (cx0 + eng.atlas.cell_px as usize - 1))
            * 4;
        let inner_br_i = ((cy0 + g + inner - 1) * aw + (cx0 + g + inner - 1)) * 4;
        assert_eq!(
            &buf[br_i..br_i + 4],
            &buf[inner_br_i..inner_br_i + 4],
            "bottom-right gutter mismatch for {tex}"
        );
    }

    // Verify compact 2048x2048 atlas config also packs ALL textures cleanly with 0 overflow
    let compact = AtlasData::build_from_registry(&eng.registry, AtlasConfig::compact_2048());
    assert_eq!(compact.atlas_size, 2048);
    assert_eq!(compact.stats.skipped_capacity, 0);
    assert_eq!(compact.stats.total_tiles_packed, as_.total_tiles_packed);
}

#[test]
fn test_vanilla_non_cube_geometry_occlusion_and_collisions() {
    let baker = &engine().baker;

    // 1. Stone: full solid cube, full_face_mask == 0x3F
    let stone = baker.bake_slice("minecraft:stone", &[]);
    assert_eq!(stone.origin, ModelOrigin::JsonModel);
    assert_eq!(stone.quads.len(), 6);
    assert_eq!(stone.full_face_mask, 0x3F);
    assert!(stone.is_full_opaque_cube());
    assert!(!stone.is_non_cube_geometry());
    assert_eq!(stone.collision_boxes, vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);
    assert!(stone.quads.iter().all(|q| q.is_full_face && q.cull_face.is_some()));

    // 2. Slabs: top vs bottom vs double
    let slab_bottom = baker.bake_slice("minecraft:smooth_stone_slab", &[("type", "bottom")]);
    assert_eq!(slab_bottom.origin, ModelOrigin::JsonModel);
    assert!(slab_bottom.is_non_cube_geometry());
    assert_eq!(slab_bottom.full_face_mask, Face::Down.bit());
    assert_eq!(slab_bottom.collision_boxes.len(), 1);
    assert!((slab_bottom.collision_boxes[0][1] - 0.0).abs() < 1e-4);
    assert!((slab_bottom.collision_boxes[0][4] - 0.5).abs() < 1e-4);

    let slab_top = baker.bake_slice("minecraft:smooth_stone_slab", &[("type", "top")]);
    assert_eq!(slab_top.origin, ModelOrigin::JsonModel);
    assert!(slab_top.is_non_cube_geometry());
    assert_eq!(slab_top.full_face_mask, Face::Up.bit());
    assert_eq!(slab_top.collision_boxes.len(), 1);
    assert!((slab_top.collision_boxes[0][1] - 0.5).abs() < 1e-4);
    assert!((slab_top.collision_boxes[0][4] - 1.0).abs() < 1e-4);

    let slab_double = baker.bake_slice("minecraft:smooth_stone_slab", &[("type", "double")]);
    assert_eq!(slab_double.full_face_mask, 0x3F);
    assert_eq!(slab_double.collision_boxes, vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);

    // 3. Stairs: L-shaped 2 AABBs (base + upper step), exact y=90 & x=180 rotations + uvlock
    let stairs_east = baker.bake_slice(
        "minecraft:oak_stairs",
        &[("facing", "east"), ("half", "bottom"), ("shape", "straight")],
    );
    assert_eq!(stairs_east.origin, ModelOrigin::JsonModel);
    assert!(stairs_east.is_non_cube_geometry());
    assert_eq!(stairs_east.full_face_mask, Face::Down.bit());
    assert_eq!(stairs_east.collision_boxes.len(), 2);
    assert!(stairs_east.collision_boxes.contains(&[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]));
    assert!(stairs_east.collision_boxes.contains(&[0.5, 0.5, 0.0, 1.0, 1.0, 1.0]));

    let stairs_south = baker.bake_slice(
        "minecraft:oak_stairs",
        &[("facing", "south"), ("half", "bottom"), ("shape", "straight")],
    );
    assert_eq!(stairs_south.collision_boxes.len(), 2);
    assert!(
        stairs_south.collision_boxes.contains(&[0.0, 0.5, 0.5, 1.0, 1.0, 1.0]),
        "South stairs upper step must be on +Z half: {:?}",
        stairs_south.collision_boxes
    );
    // Verify `uvlock: true` on South stairs upper-step Up face: local_uv spans u=[0..1], v=[0.5..1.0]
    let south_top_quad = stairs_south
        .quads
        .iter()
        .find(|q| q.face == Some(Face::Up) && q.vertices.iter().all(|v| (v.pos[1] - 1.0).abs() < 1e-4))
        .expect("south stairs top step quad");
    let min_u = south_top_quad.vertices.iter().map(|v| v.local_uv[0]).fold(f32::INFINITY, f32::min);
    let max_u = south_top_quad.vertices.iter().map(|v| v.local_uv[0]).fold(f32::NEG_INFINITY, f32::max);
    let min_v = south_top_quad.vertices.iter().map(|v| v.local_uv[1]).fold(f32::INFINITY, f32::min);
    let max_v = south_top_quad.vertices.iter().map(|v| v.local_uv[1]).fold(f32::NEG_INFINITY, f32::max);
    assert!((min_u - 0.0).abs() < 1e-3 && (max_u - 1.0).abs() < 1e-3, "uvlock u range: [{min_u}..{max_u}]");
    assert!((min_v - 0.5).abs() < 1e-3 && (max_v - 1.0).abs() < 1e-3, "uvlock v range: [{min_v}..{max_v}]");

    let stairs_top_east = baker.bake_slice(
        "minecraft:oak_stairs",
        &[("facing", "east"), ("half", "top"), ("shape", "straight")],
    );
    assert_eq!(stairs_top_east.full_face_mask, Face::Up.bit());
    assert_eq!(stairs_top_east.collision_boxes.len(), 2);
    assert!(stairs_top_east.collision_boxes.contains(&[0.0, 0.5, 0.0, 1.0, 1.0, 1.0]));
    assert!(stairs_top_east.collision_boxes.contains(&[0.5, 0.0, 0.0, 1.0, 0.5, 1.0]));

    let stairs_inner = baker.bake_slice(
        "minecraft:oak_stairs",
        &[("facing", "north"), ("half", "bottom"), ("shape", "inner_left")],
    );
    assert_eq!(stairs_inner.collision_boxes.len(), 3);

    // 4. Iron bars & Glass panes: thin 0.4375..0.5625 center + connected arms, full_face_mask == 0
    for block in ["minecraft:iron_bars", "minecraft:glass_pane", "minecraft:light_blue_stained_glass_pane"] {
        let isolated = baker.bake_slice(
            block,
            &[("north", "false"), ("south", "false"), ("east", "false"), ("west", "false")],
        );
        assert_eq!(isolated.full_face_mask, 0, "{block} must never cull neighbors");
        assert!(isolated.has_geometry());
        assert_eq!(
            isolated.collision_boxes,
            vec![[0.4375, 0.0, 0.4375, 0.5625, 1.0, 0.5625]],
            "{block} isolated collision"
        );

        let corner = baker.bake_slice(
            block,
            &[("north", "true"), ("south", "false"), ("east", "true"), ("west", "false")],
        );
        assert_eq!(corner.full_face_mask, 0);
        assert_eq!(corner.collision_boxes.len(), 2);
        assert!(corner.collision_boxes.contains(&[0.4375, 0.0, 0.0, 0.5625, 1.0, 0.5625]));
        assert!(corner.collision_boxes.contains(&[0.4375, 0.0, 0.4375, 1.0, 1.0, 0.5625]));
    }

    // 5. Lantern, Fence, Wall, Carpet, Torch, Flower, Grass Block, Leaves, Water, Ladder
    let lantern = baker.bake_slice("minecraft:lantern", &[("hanging", "false")]);
    assert_eq!(lantern.origin, ModelOrigin::JsonModel);
    assert_eq!(lantern.full_face_mask, 0);
    assert!(lantern.is_non_cube_geometry());
    assert!(lantern.emissive && lantern.light_emission == 15);
    assert!(!lantern.collision_boxes.is_empty());

    let wall = baker.bake_slice(
        "minecraft:cobblestone_wall",
        &[("up", "true"), ("north", "low"), ("south", "tall"), ("east", "none"), ("west", "none")],
    );
    assert_eq!(wall.origin, ModelOrigin::JsonModel);
    assert_eq!(wall.full_face_mask, 0);
    assert!(wall.element_count >= 3);
    assert!(wall.collision_boxes.iter().all(|b| (b[4] - 1.5).abs() < 1e-4));

    let fence = baker.bake_slice(
        "minecraft:oak_fence",
        &[("north", "true"), ("south", "false"), ("east", "false"), ("west", "false")],
    );
    assert_eq!(fence.full_face_mask, 0);
    assert!(fence.element_count >= 3);
    assert!(fence.collision_boxes.iter().all(|b| (b[4] - 1.5).abs() < 1e-4));

    let carpet = baker.bake_slice("minecraft:red_carpet", &[]);
    assert_eq!(carpet.full_face_mask, Face::Down.bit(), "Carpet only covers bottom y=0 face");
    assert!(!carpet.is_full_opaque_cube());
    assert!(carpet.collision_boxes.is_empty(), "Carpets are non-collidable");
    assert!(carpet.has_geometry());

    let poppy = baker.bake_slice("minecraft:poppy", &[]);
    assert_eq!(poppy.full_face_mask, 0);
    assert!(poppy.collision_boxes.is_empty());
    assert_eq!(poppy.element_count, 2, "Crossed 45-deg flower quads");
    assert!(poppy.quads.iter().all(|q| !q.is_full_face && q.face.is_none()));

    let torch = baker.bake_slice("minecraft:torch", &[]);
    assert_eq!(torch.full_face_mask, 0);
    assert!(torch.collision_boxes.is_empty());
    assert!(torch.emissive && torch.light_emission == 14);

    let grass_block = baker.bake_slice("minecraft:grass_block", &[("snowy", "false")]);
    assert_eq!(grass_block.full_face_mask, 0x3F);
    assert!(grass_block.quads.iter().any(|q| q.tint_index == 0));
    assert!(grass_block.quads.iter().any(|q| q.tint_index == -1 && q.render_layer == RenderLayer::Opaque));

    let leaves = baker.bake_slice("minecraft:oak_leaves", &[]);
    assert_eq!(leaves.full_face_mask, 0);
    assert!(leaves.quads.iter().all(|q| q.render_layer == RenderLayer::Cutout && q.tint_index == 0));

    let stained = baker.bake_slice("minecraft:light_blue_stained_glass", &[]);
    assert_eq!(stained.full_face_mask, 0);
    assert!(stained.quads.iter().all(|q| q.render_layer == RenderLayer::Translucent));

    let water = baker.bake_slice("minecraft:water", &[("level", "0")]);
    assert_eq!(water.origin, ModelOrigin::BuiltinFluid);
    assert!(water.is_liquid);
    assert_eq!(water.full_face_mask, 0);
    assert!(water.collision_boxes.is_empty());
    assert!(water.quads.iter().all(|q| q.render_layer == RenderLayer::Water));
    let water_max_y = water.quads.iter().flat_map(|q| q.vertices.iter()).map(|v| v.pos[1]).fold(0.0f32, f32::max);
    assert!((water_max_y - 0.875).abs() < 1e-4);

    let ladder = baker.bake_slice("minecraft:ladder", &[("facing", "north")]);
    assert!(ladder.is_climbable);
    assert_eq!(ladder.full_face_mask, 0);

    let air = baker.bake_slice("minecraft:air", &[]);
    assert!(air.is_invisible && !air.has_geometry() && air.collision_boxes.is_empty());
}

#[test]
fn test_mtr_jcm_lu_ru_models_and_textures() {
    let eng = engine();
    let baker = &eng.baker;
    let atlas = &eng.atlas;

    let cases: &[(&str, &[(&str, &str)], bool)] = &[
        ("mtr:platform", &[("facing", "north"), ("indented", "0")], true),
        ("mtr:platform_uk_1", &[("facing", "east"), ("indented", "0")], true),
        ("mtr:apg_glass", &[("facing", "west"), ("side", "left"), ("half", "lower")], true),
        ("mtr:apg_glass", &[("facing", "north"), ("side", "middle"), ("half", "upper")], true),
        ("mtr:escalator_step", &[("direction", "false"), ("facing", "west"), ("orientation", "landing_bottom"), ("side", "left"), ("status", "true")], true),
        ("mtr:escalator_side", &[("facing", "west"), ("orientation", "landing_bottom"), ("side", "left")], true),
        ("mtr:psd_top", &[("facing", "north"), ("side", "left")], true),
        ("mtr:ticket_barrier_entrance_1", &[("facing", "north"), ("open", "closed")], true),
        ("mtr:lift_buttons_1", &[("facing", "north")], true),
        ("mtr:lift_door_odd_1", &[("facing", "north"), ("side", "left"), ("odd", "false")], true),
        ("mtr:railway_sign_3_even", &[("facing", "north")], true),
        ("mtr:route_sign_standing_metal", &[("facing", "north"), ("half", "lower")], true),
        ("mtr:pids_3", &[("facing", "north")], true),
        ("jsblock:rv_pids", &[("facing", "north")], true),
        ("jsblock:pids_1a", &[("facing", "north")], true),
        ("jsblock:mtr_stairs", &[("facing", "east"), ("half", "bottom"), ("shape", "straight")], true),
        ("londonunderground:platform_tfl_1", &[("facing", "north")], true),
        ("londonunderground:exit_sign", &[("facing", "north")], true),
        ("russianmetro:moscow_new_ticket_machine", &[("facing", "north"), ("half", "lower")], true),
        ("mtrsignage:exit_board", &[("facing", "north")], true),
    ];

    for &(bid, props, expect_json) in cases {
        let m = baker.bake_slice(bid, props);
        assert!(m.has_geometry(), "{bid} must emit geometry");
        if expect_json {
            assert_eq!(m.origin, ModelOrigin::JsonModel, "{bid} must compile from real JSON model");
        }
        // Assert real JAR textures (not fallback missing/checker tiles)
        let real_tex_quads = m
            .quads
            .iter()
            .filter(|q| {
                q.tile_index != atlas.fallback_stone_tile
                    && q.tile_index != atlas.fallback_missing_tile
                    && q.tile_index != atlas.fallback_white_tile
                    && q.tile_index != atlas.fallback_glass_tile
            })
            .count();
        assert!(
            real_tex_quads > 0,
            "{bid} must resolve real JAR textures (quads={}, fallback_only)",
            m.quads.len()
        );
    }

    // Specific MTR behavioral assertions
    let esc = baker.bake_slice(
        "mtr:escalator_step",
        &[("direction", "false"), ("facing", "west"), ("orientation", "landing_bottom"), ("side", "left"), ("status", "true")],
    );
    assert!(esc.is_escalator);
    assert!(esc.ber_flags.contains(BerOverlayFlags::DYNAMIC_ESCALATOR));
    assert!(esc.ber_flags.contains(BerOverlayFlags::HAS_STATIC_JSON_GEOMETRY));

    let apg_door = baker.bake_slice("mtr:apg_door", &[("facing", "north"), ("half", "lower"), ("side", "left")]);
    assert_eq!(apg_door.origin, ModelOrigin::BuiltinBerFallback);
    assert!(apg_door.ber_flags.contains(BerOverlayFlags::DYNAMIC_SLIDING_DOOR));
    assert!(apg_door.has_geometry());
    let apg_door_tile = apg_door.quads[0].tile_index;
    assert_eq!(
        atlas.tile_names[apg_door_tile as usize],
        "mtr:block/apg_door_bottom_left"
    );

    let lift_btn = baker.bake_slice("mtr:lift_buttons_1", &[("facing", "north")]);
    assert!(lift_btn.collision_boxes.is_empty());
    assert!(lift_btn.ber_flags.contains(BerOverlayFlags::DYNAMIC_LIFT_COMPONENT));

    let rail_sign = baker.bake_slice("mtr:railway_sign_3_even", &[("facing", "north")]);
    assert!(rail_sign.ber_flags.contains(BerOverlayFlags::DYNAMIC_RAILWAY_SIGN));
    assert!(rail_sign.ber_flags.contains(BerOverlayFlags::HAS_STATIC_JSON_GEOMETRY));
    assert!(rail_sign.emissive);

    let gate_closed = baker.bake_slice("mtr:ticket_barrier_entrance_1", &[("facing", "north"), ("open", "closed")]);
    let gate_open = baker.bake_slice("mtr:ticket_barrier_entrance_1", &[("facing", "north"), ("open", "open_constrained")]);
    assert!(!gate_closed.collision_boxes.is_empty());
    assert!(gate_open.collision_boxes.is_empty());

    // Connected MTR rail node is intentionally invisible (spline renderer draws rails); disconnected shows placement node
    let rail_disconnected = baker.bake_slice(
        "mtr:rail",
        &[("facing", "false"), ("is_22_5", "false"), ("is_45", "false"), ("is_connected", "false")],
    );
    let rail_connected = baker.bake_slice(
        "mtr:rail",
        &[("facing", "false"), ("is_22_5", "false"), ("is_45", "false"), ("is_connected", "true")],
    );
    assert!(rail_disconnected.has_geometry() && !rail_disconnected.is_invisible);
    assert!(rail_connected.is_invisible && !rail_connected.has_geometry());

    // 2-block-tall russianmetro machine: lower has 12 JSON elements, upper is intentionally invisible placeholder (no floating cube!)
    let ru_lower = baker.bake_slice("russianmetro:moscow_new_ticket_machine", &[("facing", "north"), ("half", "lower")]);
    let ru_upper = baker.bake_slice("russianmetro:moscow_new_ticket_machine", &[("facing", "north"), ("half", "upper")]);
    assert_eq!(ru_lower.origin, ModelOrigin::JsonModel);
    assert_eq!(ru_lower.element_count, 12);
    assert!(ru_upper.is_invisible && !ru_upper.has_geometry());
}

#[test]
fn test_jcmbench_world_inventory_and_real_mca_blockstates() {
    let eng = engine();
    let baker = &eng.baker;

    // 1. Load ALL 133 modded block IDs from world_inventory.json
    let inv_path = PathBuf::from(
        r"C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\core-tsc\bench-java-vs-rust\out\world_inventory.json",
    );
    let inv_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&inv_path).expect("read world_inventory.json"))
            .expect("parse world_inventory.json");
    let modded_ids: Vec<String> = inv_json["all_modded_blocks"]
        .as_array()
        .expect("all_modded_blocks array")
        .iter()
        .map(|v| v["block_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(modded_ids.len(), 133, "Expected all 133 modded blocks from world_inventory.json");

    let mut modded_json_ok = 0usize;
    let mut modded_ber_ok = 0usize;
    let mut modded_invis = 0usize;
    for bid in &modded_ids {
        let m = baker.bake(bid, &[]);
        match m.origin {
            ModelOrigin::JsonModel => modded_json_ok += 1,
            ModelOrigin::BuiltinBerFallback => modded_ber_ok += 1,
            ModelOrigin::Invisible => modded_invis += 1,
            ModelOrigin::BuiltinFluid => {}
        }
        if !m.is_invisible {
            assert!(m.has_geometry(), "Modded block {bid} must produce geometry");
            verify_quads_finite_and_valid(&m.quads, bid);
        }
    }
    let modded_non_invis = modded_ids.len() - modded_invis;
    let modded_json_pct = 100.0 * (modded_json_ok as f64) / (modded_non_invis as f64);
    println!(
        "[WORLD_INVENTORY MODDED] total=133 non_invis={} json_models={} ({:.2}%) ber_fallback={} invis={}",
        modded_non_invis, modded_json_ok, modded_json_pct, modded_ber_ok, modded_invis
    );
    assert!(modded_json_pct >= 94.0, "Expected >=94% modded JSON coverage, got {modded_json_pct:.2}%");

    // 2. Scan REAL `jcmbench/region/*.mca` to extract EVERY real vanilla + modded blockstate!
    let region_dir = PathBuf::from(
        r"C:\Users\frankniubi\Downloads\mtr-optimize\jcm-accel\run\saves\jcmbench\region",
    );
    let real_states = extract_all_mca_palette_states(&region_dir);
    assert!(
        real_states.len() >= 3500,
        "Expected ~3,799 unique real blockstates from jcmbench, got {}",
        real_states.len()
    );

    let mut vanilla_ids: BTreeSet<String> = BTreeSet::new();
    let mut modded_real_ids: BTreeSet<String> = BTreeSet::new();
    for (bid, _) in &real_states {
        if bid.starts_with("minecraft:") {
            vanilla_ids.insert(bid.clone());
        } else {
            modded_real_ids.insert(bid.clone());
        }
    }

    let baked_all = baker.bake_batch_parallel(&real_states);

    let mut van_non_air_ids_total = 0usize;
    let mut van_non_air_ids_json = 0usize;
    let mut van_id_best_origin: ahash::AHashMap<String, ModelOrigin> = ahash::AHashMap::new();

    let mut van_states_non_air = 0usize;
    let mut van_states_json = 0usize;
    let mut van_states_fluid = 0usize;
    let mut van_states_ber = 0usize;
    let mut van_non_cube_states = 0usize;

    let mut mod_states_non_invis = 0usize;
    let mut mod_states_json = 0usize;
    let mut mod_states_ber = 0usize;
    let mut van_ber_ids: BTreeSet<String> = BTreeSet::new();
    let mut mod_ber_ids: BTreeSet<String> = BTreeSet::new();
    let mut van_json_eligible_states = 0usize;
    let mut mod_json_eligible_states = 0usize;
    let mut van_non_cube_checked = 0usize;

    for ((bid, props), model) in real_states.iter().zip(baked_all.iter()) {
        if !model.is_invisible {
            assert!(model.has_geometry(), "Real jcmbench state {bid} must have geometry");
            verify_quads_finite_and_valid(&model.quads, bid);
        }
        // Global X-ray occlusion safety check across ALL 3,797 real jcmbench blockstates!
        let short_name = bid.split_once(':').map(|(_, n)| n).unwrap_or(bid.as_str());
        let is_non_full_family = short_name.ends_with("_stairs")
            || short_name.ends_with("_pane")
            || short_name == "iron_bars"
            || short_name.ends_with("_fence")
            || short_name.ends_with("_wall")
            || short_name.ends_with("_leaves")
            || short_name == "glass"
            || short_name.ends_with("_stained_glass")
            || short_name == "tinted_glass"
            || short_name == "lantern"
            || short_name == "soul_lantern"
            || short_name == "apg_glass"
            || short_name == "apg_glass_end"
            || (short_name.ends_with("_slab")
                && props.iter().any(|(k, v)| k == "type" && v != "double"));
        if is_non_full_family {
            van_non_cube_checked += 1;
            assert_ne!(
                model.full_face_mask, 0x3F,
                "Non-full block {bid} {props:?} must NEVER set full_face_mask=0x3F!"
            );
        }

        if bid.starts_with("minecraft:") {
            if !model.is_invisible {
                van_states_non_air += 1;
                if model.is_non_cube_geometry() {
                    van_non_cube_states += 1;
                }
                if model.origin == ModelOrigin::JsonModel
                    || (!model.is_liquid && !model.ber_flags.contains(BerOverlayFlags::VANILLA_BER))
                {
                    van_json_eligible_states += 1;
                }
                match model.origin {
                    ModelOrigin::JsonModel => van_states_json += 1,
                    ModelOrigin::BuiltinFluid => van_states_fluid += 1,
                    ModelOrigin::BuiltinBerFallback => {
                        van_states_ber += 1;
                        van_ber_ids.insert(bid.clone());
                    }
                    ModelOrigin::Invisible => {}
                }
                van_id_best_origin
                    .entry(bid.clone())
                    .and_modify(|o| {
                        if *o != ModelOrigin::JsonModel && model.origin == ModelOrigin::JsonModel {
                            *o = ModelOrigin::JsonModel;
                        }
                    })
                    .or_insert(model.origin);
            }
        } else if !model.is_invisible {
            mod_states_non_invis += 1;
            if model.origin == ModelOrigin::JsonModel
                || !model.ber_flags.contains(BerOverlayFlags::DYNAMIC_SLIDING_DOOR)
                    && !model.ber_flags.contains(BerOverlayFlags::DYNAMIC_STATION_NAME)
            {
                mod_json_eligible_states += 1;
            }
            match model.origin {
                ModelOrigin::JsonModel => mod_states_json += 1,
                ModelOrigin::BuiltinBerFallback => {
                    mod_states_ber += 1;
                    mod_ber_ids.insert(bid.clone());
                }
                _ => {}
            }
        }
    }

    for origin in van_id_best_origin.values() {
        van_non_air_ids_total += 1;
        if *origin == ModelOrigin::JsonModel {
            van_non_air_ids_json += 1;
        }
    }

    let van_id_json_pct = 100.0 * van_non_air_ids_json as f64 / van_non_air_ids_total as f64;
    let van_state_json_pct = 100.0 * van_states_json as f64 / van_states_non_air as f64;
    let van_eligible_pct = 100.0 * van_states_json as f64 / van_json_eligible_states as f64;
    let van_non_air_complete_pct =
        100.0 * (van_states_json + van_states_fluid + van_states_ber) as f64 / van_states_non_air as f64;
    let mod_state_json_pct = 100.0 * mod_states_json as f64 / mod_states_non_invis as f64;
    let mod_eligible_pct = 100.0 * mod_states_json as f64 / mod_json_eligible_states as f64;

    println!(
        "[JCMBENCH REAL MCA] unique_states={} vanilla_ids={} modded_ids={} non_full_occlusion_checked={}",
        real_states.len(),
        vanilla_ids.len(),
        modded_real_ids.len(),
        van_non_cube_checked
    );
    println!(
        "[JCMBENCH VANILLA] non_air_ids={} json_ids={} ({:.2}%) | non_air_states={} json={} ({:.2}%, {:.2}% of JSON-backed) fluid={} ber={} ({:.2}% total geometry) non_cube_states={}",
        van_non_air_ids_total,
        van_non_air_ids_json,
        van_id_json_pct,
        van_states_non_air,
        van_states_json,
        van_state_json_pct,
        van_eligible_pct,
        van_states_fluid,
        van_states_ber,
        van_non_air_complete_pct,
        van_non_cube_states
    );
    println!(
        "[JCMBENCH MODDED]  non_invis_states={} json={} ({:.2}%, {:.2}% of JSON-backed) ber_fallback={} ids={:?}",
        mod_states_non_invis, mod_states_json, mod_state_json_pct, mod_eligible_pct, mod_states_ber, mod_ber_ids
    );

    assert_eq!(vanilla_ids.len(), 605, "Scanned all 605 vanilla block IDs from jcmbench");
    assert_eq!(modded_real_ids.len(), 133, "Scanned all 133 modded block IDs from jcmbench");
    assert!((van_eligible_pct - 100.0).abs() < 1e-6, "Expected 100.00% of JSON-backed vanilla states compiled via JSON, got {van_eligible_pct:.2}%");
    assert!((mod_eligible_pct - 100.0).abs() < 1e-6, "Expected 100.00% of JSON-backed modded states compiled via JSON, got {mod_eligible_pct:.2}%");
    assert!((van_non_air_complete_pct - 100.0).abs() < 1e-6);
    assert!(baker.cached_count() >= real_states.len());
}

#[test]
fn test_biome_tints_emissive_and_quad_winding_math() {
    // Biome grass / foliage / water tint tests
    let plains = biome_tint("minecraft:plains", 0);
    let desert = biome_tint("minecraft:desert", 0);
    let swamp = biome_tint("minecraft:swamp", 0);
    let cherry = biome_tint("minecraft:cherry_grove", 0);
    assert!(plains[1] > plains[0], "Plains grass is green");
    assert!(desert[0] > swamp[0], "Desert grass is yellower than swamp");
    assert!(cherry[1] > 0.8, "Cherry grove grass is bright spring green");
    assert_eq!(biome_tint("minecraft:plains", -1), [1.0, 1.0, 1.0]);

    let oak_fol = biome_foliage_tint("minecraft:forest");
    let water_warm = biome_water_tint("minecraft:warm_ocean");
    assert!(oak_fol[1] > oak_fol[2]);
    assert!(water_warm[2] > 0.85);

    // Fixed leaves vs biome leaves
    let spruce = block_tint_rgb("minecraft:spruce_leaves", "minecraft:desert", 0, &[]);
    let spruce_plains = block_tint_rgb("minecraft:spruce_leaves", "minecraft:plains", 0, &[]);
    assert_eq!(spruce, spruce_plains, "Spruce leaves ignore biome tint");
    assert_eq!(
        block_tint_rgb("minecraft:cherry_leaves", "minecraft:plains", 0, &[]),
        [1.0, 1.0, 1.0],
        "Cherry leaves are untinted"
    );

    // Emissive checks
    assert_eq!(block_emissive_info("minecraft:pearlescent_froglight", &[]), (true, 15));
    assert_eq!(block_emissive_info("minecraft:sea_lantern", &[]), (true, 15));
    assert_eq!(block_emissive_info("minecraft:glowstone", &[]), (true, 15));
    assert_eq!(
        block_emissive_info("minecraft:redstone_lamp", &[("lit".into(), "false".into())]),
        (false, 0)
    );
    assert_eq!(
        block_emissive_info("minecraft:redstone_lamp", &[("lit".into(), "true".into())]),
        (true, 15)
    );
    assert_eq!(block_emissive_info("mtr:ceiling_light", &[]), (true, 15));

    // Verify exact CCW winding & outward normal agreement across ALL 6 faces of stone + rotated piston
    let baker = &engine().baker;
    for (bid, props) in [
        ("minecraft:stone", vec![]),
        ("minecraft:piston", vec![("extended".into(), "false".into()), ("facing".into(), "down".into())]),
        ("minecraft:piston", vec![("extended".into(), "false".into()), ("facing".into(), "up".into())]),
        ("minecraft:piston", vec![("extended".into(), "false".into()), ("facing".into(), "east".into())]),
        ("minecraft:oak_stairs", vec![("facing".into(), "west".into()), ("half".into(), "top".into()), ("shape".into(), "outer_left".into())]),
    ] {
        let m = baker.bake(bid, &props);
        for q in &m.quads {
            let p0 = Vec3::from(q.vertices[0].pos);
            let p1 = Vec3::from(q.vertices[1].pos);
            let p2 = Vec3::from(q.vertices[2].pos);
            let cross_n = (p1 - p0).cross(p2 - p0).normalize();
            let stored_n = Vec3::from(q.vertices[0].normal);
            assert!(
                cross_n.dot(stored_n) > 0.99,
                "CCW winding mismatch on {bid}: cross={cross_n:?} stored={stored_n:?}"
            );
            if let (Some(cf), Some(gf)) = (q.cull_face, q.face)
                && q.is_full_face
            {
                assert_eq!(cf, gf, "Rotated cull_face must match rotated outward face on {bid}");
            }
        }
    }

    // Verify all 1,005 vanilla blockstates from 1.20.1-Quilt.jar compile cleanly with zero panics
    let reg: &AssetRegistry = &engine().registry;
    let vanilla_all: Vec<(String, Vec<(String, String)>)> = reg
        .blockstates
        .keys()
        .filter(|k| k.starts_with("minecraft:"))
        .map(|k| (k.clone(), Vec::new()))
        .collect();
    let baked_all = baker.bake_batch_parallel(&vanilla_all);
    assert_eq!(baked_all.len(), vanilla_all.len());
    for ((bid, _), m) in vanilla_all.iter().zip(baked_all.iter()) {
        if !m.is_invisible {
            assert!(m.has_geometry(), "Vanilla block {bid} must produce geometry");
            verify_quads_finite_and_valid(&m.quads, bid);
        }
    }
}

fn verify_quads_finite_and_valid(quads: &[frankrail_block_models::BakedQuad], label: &str) {
    for q in quads {
        for v in &q.vertices {
            assert!(
                v.pos.iter().all(|c| c.is_finite()),
                "Non-finite vertex pos on {label}"
            );
            assert!(
                v.uv.iter().all(|c| c.is_finite() && *c >= -0.05 && *c <= 1.05),
                "Out-of-bounds atlas UV {:?} on {label}",
                v.uv
            );
            let nlen = Vec3::from(v.normal).length();
            assert!(
                (nlen - 1.0).abs() < 0.02,
                "Non-unit normal {:?} (len={nlen}) on {label}",
                v.normal
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal Read-Only Anvil `.mca` + NBT Palette Extractor (test verification only)
// ---------------------------------------------------------------------------

fn extract_all_mca_palette_states(region_dir: &Path) -> Vec<(String, Vec<(String, String)>)> {
    let mcas: Vec<PathBuf> = std::fs::read_dir(region_dir)
        .expect("read jcmbench/region")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "mca"))
        .collect();

    let per_file: Vec<AHashSet<(String, Vec<(String, String)>)>> = mcas
        .par_iter()
        .map(|mca| {
            let mut local: AHashSet<(String, Vec<(String, String)>)> = AHashSet::new();
            let Ok(data) = std::fs::read(mca) else {
                return local;
            };
            if data.len() < 8192 {
                return local;
            }
            for i in 0..1024usize {
                let off_sectors = ((data[i * 4] as usize) << 16)
                    | ((data[i * 4 + 1] as usize) << 8)
                    | (data[i * 4 + 2] as usize);
                let sector_count = data[i * 4 + 3] as usize;
                if off_sectors == 0 || sector_count == 0 {
                    continue;
                }
                let byte_off = off_sectors * 4096;
                if byte_off + 5 > data.len() {
                    continue;
                }
                let len = u32::from_be_bytes([
                    data[byte_off],
                    data[byte_off + 1],
                    data[byte_off + 2],
                    data[byte_off + 3],
                ]) as usize;
                if len <= 1 || byte_off + 4 + len > data.len() {
                    continue;
                }
                let comp = data[byte_off + 4];
                let payload = &data[byte_off + 5..byte_off + 4 + len];
                let mut decompressed = Vec::new();
                let ok = match comp {
                    1 => GzDecoder::new(payload).read_to_end(&mut decompressed).is_ok(),
                    2 => ZlibDecoder::new(payload).read_to_end(&mut decompressed).is_ok(),
                    3 => {
                        decompressed.extend_from_slice(payload);
                        true
                    }
                    _ => false,
                };
                if ok {
                    let mut cur = NbtCursor::new(&decompressed);
                    cur.extract_chunk_palettes(&mut local);
                }
            }
            local
        })
        .collect();

    let mut merged: AHashSet<(String, Vec<(String, String)>)> = AHashSet::new();
    for s in per_file {
        merged.extend(s);
    }
    let mut out: Vec<_> = merged.into_iter().collect();
    out.sort();
    out
}

struct NbtCursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> NbtCursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn u8(&mut self) -> Option<u8> {
        let b = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }
    fn i16(&mut self) -> Option<i16> {
        let s = self.buf.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(i16::from_be_bytes([s[0], s[1]]))
    }
    fn i32(&mut self) -> Option<i32> {
        let s = self.buf.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        if self.pos + n <= self.buf.len() {
            self.pos += n;
            Some(())
        } else {
            None
        }
    }
    fn string(&mut self) -> Option<String> {
        let len = self.i16()? as u16 as usize;
        let s = self.buf.get(self.pos..self.pos + len)?;
        self.pos += len;
        Some(String::from_utf8_lossy(s).into_owned())
    }
    fn skip_payload(&mut self, tag: u8) -> Option<()> {
        match tag {
            0 => Some(()),
            1 => self.skip(1),
            2 => self.skip(2),
            3 | 5 => self.skip(4),
            4 | 6 => self.skip(8),
            7 => {
                let n = self.i32()?.max(0) as usize;
                self.skip(n)
            }
            8 => {
                let n = self.i16()? as u16 as usize;
                self.skip(n)
            }
            9 => {
                let elem = self.u8()?;
                let n = self.i32()?.max(0) as usize;
                for _ in 0..n {
                    self.skip_payload(elem)?;
                }
                Some(())
            }
            10 => {
                loop {
                    let t = self.u8()?;
                    if t == 0 {
                        break;
                    }
                    let n = self.i16()? as u16 as usize;
                    self.skip(n)?;
                    self.skip_payload(t)?;
                }
                Some(())
            }
            11 => {
                let n = self.i32()?.max(0) as usize;
                self.skip(n * 4)
            }
            12 => {
                let n = self.i32()?.max(0) as usize;
                self.skip(n * 8)
            }
            _ => None,
        }
    }

    fn extract_chunk_palettes(&mut self, out: &mut AHashSet<(String, Vec<(String, String)>)>) {
        if self.u8() != Some(10) {
            return;
        }
        let Some(_) = self.string() else { return };
        // Root compound
        while let Some(t) = self.u8() {
            if t == 0 {
                break;
            }
            let Some(name) = self.string() else { return };
            if name == "sections" && t == 9 {
                let Some(elem_t) = self.u8() else { return };
                let Some(count) = self.i32() else { return };
                if elem_t == 10 {
                    for _ in 0..count.max(0) {
                        self.parse_section(out);
                    }
                } else {
                    for _ in 0..count.max(0) {
                        if self.skip_payload(elem_t).is_none() {
                            return;
                        }
                    }
                }
            } else if self.skip_payload(t).is_none() {
                return;
            }
        }
    }

    fn parse_section(&mut self, out: &mut AHashSet<(String, Vec<(String, String)>)>) {
        while let Some(t) = self.u8() {
            if t == 0 {
                break;
            }
            let Some(name) = self.string() else { return };
            if name == "block_states" && t == 10 {
                self.parse_block_states(out);
            } else if self.skip_payload(t).is_none() {
                return;
            }
        }
    }

    fn parse_block_states(&mut self, out: &mut AHashSet<(String, Vec<(String, String)>)>) {
        while let Some(t) = self.u8() {
            if t == 0 {
                break;
            }
            let Some(name) = self.string() else { return };
            if name == "palette" && t == 9 {
                let Some(elem_t) = self.u8() else { return };
                let Some(count) = self.i32() else { return };
                if elem_t == 10 {
                    for _ in 0..count.max(0) {
                        self.parse_palette_entry(out);
                    }
                } else {
                    for _ in 0..count.max(0) {
                        if self.skip_payload(elem_t).is_none() {
                            return;
                        }
                    }
                }
            } else if self.skip_payload(t).is_none() {
                return;
            }
        }
    }

    fn parse_palette_entry(&mut self, out: &mut AHashSet<(String, Vec<(String, String)>)>) {
        let mut block_name = String::new();
        let mut props: Vec<(String, String)> = Vec::new();
        while let Some(t) = self.u8() {
            if t == 0 {
                break;
            }
            let Some(name) = self.string() else { return };
            if name == "Name" && t == 8 {
                if let Some(s) = self.string() {
                    block_name = s;
                }
            } else if name == "Properties" && t == 10 {
                while let Some(pt) = self.u8() {
                    if pt == 0 {
                        break;
                    }
                    let Some(pk) = self.string() else { return };
                    if pt == 8 {
                        if let Some(pv) = self.string() {
                            props.push((pk, pv));
                        }
                    } else if self.skip_payload(pt).is_none() {
                        return;
                    }
                }
            } else if self.skip_payload(t).is_none() {
                return;
            }
        }
        if !block_name.is_empty() {
            props.sort();
            out.insert((block_name, props));
        }
    }
}
