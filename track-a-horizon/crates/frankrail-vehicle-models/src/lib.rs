//! `frankrail-vehicle-models`: Real 3D MTR 4.0.5/4.0.6 Vehicle Model Loader.
//!
//! Parses authentic Blockbench `.bbmodel` and Wavefront `.obj`/`.mtl` vehicle models + PNG
//! liveries directly at runtime from local mod JARs & resourcepacks (zero copyrighted assets
//! committed in repo) and compiles them into GPU-ready interleaved `VehicleVertex` buffers with
//! packed sliding/plug door animation flags and unified bleed-free RGBA8 texture atlases.

pub mod atlas;
pub mod bbmodel;
pub mod fallback;
pub mod obj_loader;
pub mod registry;
pub mod resources;
pub mod schema;
pub mod types;

pub use atlas::{pack_textures_into_atlas, PackedVehicleAtlas, ATLAS_PADDING_PX};
pub use bbmodel::{mesh_bbmodel_with_properties, prebuild_bbmodel_parts, BbModel};
pub use fallback::build_procedural_fallback;
pub use obj_loader::{mesh_obj_with_properties, parse_mtl, MtlMaterial, ObjModel};
pub use registry::{LibraryStats, VehicleLibrary};
pub use resources::{discover_default_sources, ResourceArchive, RgbaImage};
pub use schema::{
    ModelPropertiesDef, ModelPropertiesPartDef, PositionDefinitionsDef, VehicleModelRef,
    VehicleResourceDef,
};
pub use types::{
    part_flags, AtlasUvRect, CompileOptions, CompiledVehicleMesh, DoorAnimationType,
    PartConditionKind, RenderStage, VehicleBounds, VehicleMeshStats, VehiclePartKind,
    VehicleVertex, VEHICLE_PART_FLAGS_WGSL,
};

#[cfg(test)]
mod tests {
    use super::*;
    use ahash::AHashMap;
    use std::path::{Path, PathBuf};

    const MC_DIR: &str = r"C:\Users\frankniubi\Downloads\newmc\.minecraft";
    const JCMBENCH_OVERWORLD: &str =
        r"C:\Users\frankniubi\Downloads\mtr-optimize\jcm-accel\run\saves\jcmbench\mtr\minecraft\overworld";

    fn local_sources() -> Vec<PathBuf> {
        discover_default_sources(Path::new(MC_DIR))
    }

    fn verify_mesh_finite_and_valid(mesh: &CompiledVehicleMesh) {
        assert!(
            !mesh.vertices.is_empty(),
            "vehicle {} produced 0 vertices",
            mesh.vehicle_id
        );
        assert!(
            !mesh.opaque_indices.is_empty() || !mesh.translucent_indices.is_empty(),
            "vehicle {} produced 0 triangles",
            mesh.vehicle_id
        );
        assert_eq!(mesh.opaque_indices.len() % 3, 0);
        assert_eq!(mesh.translucent_indices.len() % 3, 0);
        let nverts = mesh.vertices.len() as u32;
        for &idx in mesh
            .opaque_indices
            .iter()
            .chain(mesh.translucent_indices.iter())
        {
            assert!(
                idx < nverts,
                "vehicle {} out-of-bounds index {} >= {}",
                mesh.vehicle_id,
                idx,
                nverts
            );
        }
        for (i, v) in mesh.vertices.iter().enumerate() {
            assert!(
                v.pos.iter().all(|c| c.is_finite()),
                "vehicle {} non-finite pos at vert {}",
                mesh.vehicle_id,
                i
            );
            assert!(
                v.normal.iter().all(|c| c.is_finite()),
                "vehicle {} non-finite normal at vert {}",
                mesh.vehicle_id,
                i
            );
            let nlen2 = v.normal[0] * v.normal[0]
                + v.normal[1] * v.normal[1]
                + v.normal[2] * v.normal[2];
            assert!(
                (nlen2 - 1.0).abs() < 0.05,
                "vehicle {} non-unit normal {:?} (len2={}) at vert {}",
                mesh.vehicle_id,
                v.normal,
                nlen2,
                i
            );
            assert!(
                v.uv.iter().all(|c| c.is_finite()),
                "vehicle {} non-finite uv at vert {}",
                mesh.vehicle_id,
                i
            );
        }
        assert!(mesh.bounds.is_valid());
        assert!(mesh.texture_w > 0 && mesh.texture_h > 0);
        if !mesh.texture_rgba.is_empty() {
            assert_eq!(
                mesh.texture_rgba.len(),
                (mesh.texture_w as usize) * (mesh.texture_h as usize) * 4
            );
        }
    }

    #[test]
    fn vertex_layout_and_part_flags_roundtrip() {
        assert_eq!(std::mem::size_of::<VehicleVertex>(), 36);
        assert_eq!(std::mem::align_of::<VehicleVertex>(), 4);

        let flags_l = part_flags::encode(
            VehiclePartKind::DoorLeft {
                slide_x: 0.0625,
                slide_z: -0.875,
            },
            false,
            false,
            true,
            PartConditionKind::Normal,
            false,
        );
        let v = VehicleVertex {
            pos: [1.25, 2.0, 0.5],
            normal: [1.0, 0.0, 0.0],
            uv: [0.25, 0.5],
            part_flags: flags_l,
        };
        assert!(v.is_door());
        assert!(v.is_door_left());
        assert!(!v.is_door_right());
        assert!(v.is_interior_bright());
        assert!(!v.is_emissive());
        assert_ne!(flags_l & part_flags::FLAG_DOOR_SLIDE_NEG, 0);
        let (sx, sz) = v.door_slide_xz();
        assert!((sx - 0.0625).abs() < 1e-4, "sx={}", sx);
        assert!((sz - (-0.875)).abs() < 1e-4, "sz={}", sz);
        let open_pos = v.animated_pos(1.0);
        assert!((open_pos[0] - 1.3125).abs() < 1e-4);
        assert!((open_pos[2] - (-0.375)).abs() < 1e-4);

        // Verify DoorAnimationType exact MTR parity
        assert!((DoorAnimationType::Standard.eval_z(14.0, false, 1.0, true) - 14.0).abs() < 1e-6);
        assert!((DoorAnimationType::Standard.eval_z(14.0, true, 1.0, true) - (-14.0)).abs() < 1e-6);
        assert!(DoorAnimationType::PlugFast.eval_x(-1.0, false, 1.0) < -1.0);
        assert!(DoorAnimationType::PlugFast.eval_x(-1.0, true, 1.0) > 1.0);
    }

    #[test]
    fn procedural_fallback_is_detailed_not_bare_box() {
        let mesh = build_procedural_fallback("unknown_custom_hsr_cab_1", 24.0, 3.0, 0xCC1122);
        verify_mesh_finite_and_valid(&mesh);
        assert!(mesh.is_procedural_fallback);
        assert!(
            mesh.stats.total_triangles() > 200,
            "fallback should have rich geometry, got {}",
            mesh.stats.total_triangles()
        );
        assert!(mesh.stats.door_left_verts > 0);
        assert!(mesh.stats.door_right_verts > 0);
        assert!(mesh.stats.headlight_verts > 0);
        assert!(mesh.stats.taillight_verts > 0);
        assert!(mesh.stats.glass_translucent_verts > 0);
        assert!(mesh.stats.light_emissive_verts > 0);
        assert!(mesh.bounds.min.y >= 0.0 && mesh.bounds.min.y < 0.1);
    }

    #[test]
    fn obj_loader_handles_quads_ngons_negative_indices_and_mtl() {
        let obj_text = r#"
mtllib test.mtl
o door_left
usemtl body_mat
v 1.0 1.0 0.0
v 1.0 1.0 1.0
v 1.0 2.5 1.0
v 1.0 2.5 0.0
v 1.0 2.8 0.5
vt 0.0 0.0
vt 1.0 0.0
vt 1.0 1.0
vt 0.0 1.0
vt 0.5 1.0
vn 1.0 0.0 0.0
f 1/1/1 2/2/1 3/3/1 4/4/1
f -5/-5/-1 -4/-4/-1 -3/-3/-1 -2/-2/-1 -1/-1/-1
g headlights
usemtl glass_mat
f 1//1 2//1 3//1
"#;
        let obj = ObjModel::parse_str(obj_text, true).expect("parse synthetic obj");
        assert_eq!(obj.groups.len(), 2);
        assert!(obj.groups.contains_key("door_left"));
        assert!(obj.groups.contains_key("headlights"));
        // Quad (2 tris) + pentagon (3 tris) + tri (1 tri) = 6 triangles
        assert_eq!(obj.total_triangles, 6);

        let mtl = parse_mtl(
            "newmtl body_mat\nmap_Kd livery.png\nd 1.0\nnewmtl glass_mat\nKd 0.2 0.4 0.8\nd 0.45\n",
        );
        assert_eq!(mtl["body_mat"].map_kd.as_deref(), Some("livery.png"));
        assert!((mtl["glass_mat"].alpha - 0.45).abs() < 1e-4);
    }

    #[test]
    fn parse_all_local_bbmodels_and_objs_zero_panics() {
        let sources = local_sources();
        if sources.is_empty() {
            return;
        }
        let lib = VehicleLibrary::load_from_sources(&sources).expect("load local VehicleLibrary");
        println!(
            "Loaded VehicleLibrary: sources={}, modern_vehicles={}, legacy_vehicles={}, total_unique={}, bbmodels={}, objs={}",
            lib.stats.sources_count,
            lib.stats.modern_vehicles_defined,
            lib.stats.legacy_vehicles_converted,
            lib.stats.total_vehicles_defined,
            lib.stats.bbmodel_files_discovered,
            lib.stats.obj_files_discovered,
        );
        assert!(
            lib.stats.bbmodel_files_discovered >= 40,
            "expected >= 40 bbmodels, found {}",
            lib.stats.bbmodel_files_discovered
        );
        assert!(
            lib.stats.obj_files_discovered >= 18,
            "expected >= 18 objs, found {}",
            lib.stats.obj_files_discovered
        );
        assert!(
            lib.stats.legacy_vehicles_converted >= 40,
            "expected London Underground legacy trains converted, found {}",
            lib.stats.legacy_vehicles_converted
        );

        let bb_results = lib.parse_all_bbmodels();
        let mut total_bb_cubes = 0usize;
        let mut total_bb_tris = 0usize;
        for (path, res) in &bb_results {
            let bb = res
                .as_ref()
                .unwrap_or_else(|e| panic!("failed to parse {}: {}", path, e));
            assert!(bb.tex_width > 0.0 && bb.tex_height > 0.0);
            total_bb_cubes += bb.elements.len();
            let parts = prebuild_bbmodel_parts(bb, 1.0);
            for (gname, part) in &parts {
                total_bb_tris += part.indices.len() / 3;
                for p in &part.positions {
                    assert!(
                        p.iter().all(|c| c.is_finite()),
                        "non-finite bb pos in {}::{}",
                        path,
                        gname
                    );
                }
                for n in &part.normals {
                    assert!(
                        n.iter().all(|c| c.is_finite()),
                        "non-finite bb normal in {}::{}",
                        path,
                        gname
                    );
                }
                for uv in &part.uvs {
                    assert!(
                        uv.iter().all(|c| c.is_finite()),
                        "non-finite bb uv in {}::{}",
                        path,
                        gname
                    );
                }
            }
        }

        let obj_results = lib.parse_all_objs();
        let mut total_obj_tris = 0usize;
        for (path, res) in &obj_results {
            let obj = res
                .as_ref()
                .unwrap_or_else(|e| panic!("failed to parse {}: {}", path, e));
            assert!(
                obj.total_triangles > 0,
                "OBJ {} parsed 0 triangles",
                path
            );
            total_obj_tris += obj.total_triangles;
            for g in obj.groups.values() {
                for m in &g.meshes {
                    for p in &m.positions {
                        assert!(p.iter().all(|c| c.is_finite()));
                    }
                    for n in &m.normals {
                        assert!(n.iter().all(|c| c.is_finite()));
                    }
                    for uv in &m.uvs {
                        assert!(uv.iter().all(|c| c.is_finite()));
                    }
                }
            }
        }

        println!(
            "Parsed {}/{} .bbmodel files ({} cubes, {} raw tris) & {}/{} .obj files ({} tris) with 0 errors!",
            bb_results.len(),
            bb_results.len(),
            total_bb_cubes,
            total_bb_tris,
            obj_results.len(),
            obj_results.len(),
            total_obj_tris,
        );
    }

    #[test]
    fn real_mtr_trains_have_doors_headlights_taillights_and_valid_orientation() {
        let sources = local_sources();
        if sources.is_empty() {
            return;
        }
        let lib = VehicleLibrary::load_from_sources(&sources).expect("load local VehicleLibrary");
        let opts = CompileOptions::default();

        for vid in [
            "sp1900_cab_1",
            "k_train_ael_mini_cab_1",
            "mlr_mini_cab_3",
            "s_train_mini_cab_1",
            "london_underground_1938_cab_1",
            "mtr_custom_train_london_underground_1995_roundel_cab_1",
        ] {
            let mesh = lib.compile_vehicle(vid, opts);
            verify_mesh_finite_and_valid(&mesh);
            assert!(
                !mesh.is_procedural_fallback,
                "{} must compile from authentic MTR .bbmodel",
                vid
            );
            println!(
                "Verified {:56}: tris={:5} (op={:5}, tr={:4}) doorL={:4} doorR={:4} head={:3} tail={:3} door_max={:.2}m tex={}x{} Y=[{:.2},{:.2}] Z=[{:.2},{:.2}]",
                vid,
                mesh.stats.total_triangles(),
                mesh.stats.opaque_triangles,
                mesh.stats.translucent_triangles,
                mesh.stats.door_left_verts,
                mesh.stats.door_right_verts,
                mesh.stats.headlight_verts,
                mesh.stats.taillight_verts,
                mesh.door_max_open,
                mesh.texture_w,
                mesh.texture_h,
                mesh.bounds.min.y,
                mesh.bounds.max.y,
                mesh.bounds.min.z,
                mesh.bounds.max.z,
            );
            assert!(
                mesh.stats.door_left_verts > 0,
                "{} missing DoorLeft vertices",
                vid
            );
            assert!(
                mesh.stats.door_right_verts > 0,
                "{} missing DoorRight vertices",
                vid
            );
            assert!(
                mesh.stats.headlight_verts > 0,
                "{} missing Headlight vertices",
                vid
            );
            assert!(
                mesh.stats.taillight_verts > 0,
                "{} missing Taillight vertices",
                vid
            );
            assert!(
                mesh.door_max_open > 0.4,
                "{} door_max_open too small: {}",
                vid,
                mesh.door_max_open
            );
            // Verify car sits upright Y-up near rail top (0.0 .. ~4.5m)
            assert!(
                mesh.bounds.min.y >= -0.25 && mesh.bounds.min.y <= 1.2,
                "{} unexpected min.y = {}",
                vid,
                mesh.bounds.min.y
            );
            assert!(
                mesh.bounds.max.y >= 2.5 && mesh.bounds.max.y <= 5.5,
                "{} unexpected max.y = {}",
                vid,
                mesh.bounds.max.y
            );
        }

        // Verify sp1900_cab_1 front headlights sit at +Z (leading cab nose) and doors slide cleanly apart!
        let sp = lib.compile_vehicle("sp1900_cab_1", opts);
        let avg_head_z: f32 = {
            let hs: Vec<f32> = sp
                .vertices
                .iter()
                .filter(|v| v.is_headlight())
                .map(|v| v.pos[2])
                .collect();
            hs.iter().sum::<f32>() / (hs.len() as f32)
        };
        assert!(
            avg_head_z > 10.0,
            "sp1900_cab_1 headlights should be at leading +Z nose (>10.0), got {:.2}",
            avg_head_z
        );
        // Check both positive and negative Z door slides exist on both left and right sides
        let has_l_pos = sp
            .vertices
            .iter()
            .any(|v| v.is_door_left() && v.door_slide_xz().1 > 0.5);
        let has_l_neg = sp
            .vertices
            .iter()
            .any(|v| v.is_door_left() && v.door_slide_xz().1 < -0.5);
        let has_r_pos = sp
            .vertices
            .iter()
            .any(|v| v.is_door_right() && v.door_slide_xz().1 > 0.5);
        let has_r_neg = sp
            .vertices
            .iter()
            .any(|v| v.is_door_right() && v.door_slide_xz().1 < -0.5);
        assert!(
            has_l_pos && has_l_neg && has_r_pos && has_r_neg,
            "sp1900_cab_1 must have symmetric opposing sliding door leaves on both left & right sides"
        );
    }

    #[test]
    fn jcmbench_real_world_vehicle_coverage_and_unified_atlas() {
        let sources = local_sources();
        let world_dir = Path::new(JCMBENCH_OVERWORLD);
        if sources.is_empty() || !world_dir.exists() {
            return;
        }

        let world = frankrail_tsc::WorldData::load_from_dir(world_dir, true)
            .expect("load jcmbench overworld via frankrail-tsc");
        let mut vid_counts: AHashMap<String, usize> = AHashMap::new();
        for siding in &world.sidings {
            let mult = siding.vehicles.len().max(1);
            for car in &siding.vehicle_cars {
                if !car.vehicle_id.is_empty() {
                    *vid_counts.entry(car.vehicle_id.clone()).or_insert(0) += mult;
                }
            }
        }
        let mut all_vids: Vec<String> = vid_counts.keys().cloned().collect();
        all_vids.sort();
        assert!(
            !all_vids.is_empty(),
            "jcmbench should have active vehicle_ids"
        );

        let lib = VehicleLibrary::load_from_sources(&sources).expect("load local VehicleLibrary");
        let opts = CompileOptions {
            max_texture_dim: 512,
            include_bogies: true,
            include_overlays: true,
        };

        let (atlas, compiled_map) = lib.build_unified_atlas(&all_vids, 4096, opts);
        assert!(atlas.width > 0 && atlas.height > 0);
        assert_eq!(
            atlas.rgba.len(),
            (atlas.width as usize) * (atlas.height as usize) * 4
        );

        let mut exact_matches = 0usize;
        let mut authentic_matches = 0usize;
        let mut unmatched: Vec<String> = Vec::new();
        let mut total_tris = 0usize;
        let mut total_verts = 0usize;
        let mut total_door_verts = 0usize;
        let mut total_light_verts = 0usize;

        for vid in &all_vids {
            let mesh = &compiled_map[vid];
            verify_mesh_finite_and_valid(mesh);
            if !mesh.is_procedural_fallback {
                authentic_matches += 1;
                if mesh.resolved_id.eq_ignore_ascii_case(vid) {
                    exact_matches += 1;
                }
            } else {
                unmatched.push(vid.clone());
            }
            total_tris += mesh.stats.total_triangles();
            total_verts += mesh.stats.total_vertices;
            total_door_verts += mesh.stats.door_left_verts + mesh.stats.door_right_verts;
            total_light_verts += mesh.stats.headlight_verts
                + mesh.stats.taillight_verts
                + mesh.stats.light_emissive_verts;
        }

        let pct = (authentic_matches as f64) * 100.0 / (all_vids.len() as f64);
        println!(
            "=== JCMBENCH REAL-WORLD VEHICLE COVERAGE ===\n  Unique jcmbench vehicle_ids : {}\n  Exact MTR registry matches  : {}/{}\n  Authentic 3D meshes resolved: {}/{} ({:.1}%)\n  Unmatched (procedural)      : {:?}\n  Compiled meshes total verts : {}\n  Compiled meshes total tris  : {}\n  Door verts across fleet     : {}\n  Emissive light verts        : {}\n  Unified GPU Atlas           : {}x{} ({} unique packed textures, {:.2} MB RGBA8)",
            all_vids.len(),
            exact_matches,
            all_vids.len(),
            authentic_matches,
            all_vids.len(),
            pct,
            unmatched,
            total_verts,
            total_tris,
            total_door_verts,
            total_light_verts,
            atlas.width,
            atlas.height,
            atlas.uv_rects.len(),
            (atlas.rgba.len() as f64) / (1024.0 * 1024.0),
        );

        assert!(
            pct >= 95.0,
            "expected >=95% authentic 3D mesh resolution for jcmbench, got {:.1}% (unmatched: {:?})",
            pct,
            unmatched
        );
        assert_eq!(unmatched.len(), 0, "expected 100% authentic resolution on jcmbench!");
    }

    #[test]
    fn all_470_defined_vehicles_compile_cleanly_with_real_textures() {
        let sources = local_sources();
        if sources.is_empty() {
            return;
        }
        let lib = VehicleLibrary::load_from_sources(&sources).expect("load local VehicleLibrary");
        let all_ids: Vec<String> = lib.defined_vehicle_ids().to_vec();
        assert!(all_ids.len() >= 460, "expected >=460 defined vehicles, got {}", all_ids.len());

        let opts = CompileOptions {
            max_texture_dim: 256,
            include_bogies: true,
            include_overlays: true,
        };
        let compiled = lib.compile_batch_for_ids(&all_ids, opts);
        assert_eq!(compiled.len(), all_ids.len());

        let mut total_tris = 0usize;
        let mut missing_textures: Vec<(String, String)> = Vec::new();
        for id in &all_ids {
            let mesh = &compiled[id];
            verify_mesh_finite_and_valid(mesh);
            assert!(
                !mesh.is_procedural_fallback,
                "defined vehicle {} unexpectedly fell back to procedural!",
                id
            );
            total_tris += mesh.stats.total_triangles();
            for tex in &mesh.source_textures {
                if !tex.is_empty() && !lib.archive().contains(tex, Some("png")) {
                    missing_textures.push((id.clone(), tex.clone()));
                }
            }
        }
        println!(
            "Compiled ALL {}/{} defined MTR+LU vehicles cleanly! Total triangles across catalog: {}, missing textures: {}",
            compiled.len(),
            all_ids.len(),
            total_tris,
            missing_textures.len(),
        );
        assert!(
            missing_textures.is_empty(),
            "missing textures in local JARs: {:?}",
            &missing_textures[..missing_textures.len().min(10)]
        );
    }

    #[test]
    fn cab_orientation_and_plug_door_directions_verified_across_families() {
        let sources = local_sources();
        if sources.is_empty() {
            return;
        }
        let lib = VehicleLibrary::load_from_sources(&sources).expect("load local VehicleLibrary");
        let opts = CompileOptions {
            max_texture_dim: 256,
            include_bogies: true,
            include_overlays: true,
        };

        // Leading cab_1 trains: forward headlights must be on the +Z leading nose
        for cab1 in [
            "sp1900_cab_1",
            "k_train_ael_mini_cab_1",
            "s_train_mini_cab_1",
            "a_train_tcl_mini_cab_1",
            "c_train_mini_cab_1",
            "r_train_mini_cab_1",
            "m_train_mini_cab_1",
            "class_802_tpe_cab_1",
            "class_377_southern_cab_1",
            "class_345_cab_1",
            "br_423_cab_1",
            "london_underground_1938_cab_1",
            "mtr_custom_train_london_underground_1995_roundel_cab_1",
            "r211t_mini_cab_1",
        ] {
            let mesh = lib.compile_vehicle(cab1, opts);
            let fwd_heads: Vec<f32> = mesh
                .vertices
                .iter()
                .filter(|v| {
                    v.is_headlight() && v.condition_kind() == PartConditionKind::OnRouteForwards
                })
                .map(|v| v.pos[2])
                .collect();
            assert!(!fwd_heads.is_empty(), "{} missing forward headlights", cab1);
            let mean_z = fwd_heads.iter().sum::<f32>() / (fwd_heads.len() as f32);
            assert!(
                mean_z > 2.0,
                "{} forward headlights should be at +Z nose (>2.0), got {:.2}",
                cab1,
                mean_z
            );
        }

        // Trailing cab_2 trains: forward taillights must be on the -Z rear end
        for cab2 in ["sp1900_cab_2", "k_train_ael_mini_cab_2", "class_802_tpe_cab_2"] {
            let mesh = lib.compile_vehicle(cab2, opts);
            let fwd_tails: Vec<f32> = mesh
                .vertices
                .iter()
                .filter(|v| {
                    v.is_taillight() && v.condition_kind() == PartConditionKind::OnRouteForwards
                })
                .map(|v| v.pos[2])
                .collect();
            assert!(!fwd_tails.is_empty(), "{} missing rear taillights", cab2);
            let mean_z = fwd_tails.iter().sum::<f32>() / (fwd_tails.len() as f32);
            assert!(
                mean_z < -2.0,
                "{} rear taillights should be at -Z tail (<-2.0), got {:.2}",
                cab2,
                mean_z
            );
        }

        // Plug doors (a_train_ael): verify DoorLeft (+X) pops outward (+X) and DoorRight (-X) pops outward (-X)
        let ael = lib.compile_vehicle("a_train_ael_cab_1", opts);
        let plug_l: Vec<f32> = ael
            .vertices
            .iter()
            .filter(|v| v.is_door_left())
            .map(|v| v.door_slide_xz().0)
            .collect();
        let plug_r: Vec<f32> = ael
            .vertices
            .iter()
            .filter(|v| v.is_door_right())
            .map(|v| v.door_slide_xz().0)
            .collect();
        assert!(!plug_l.is_empty() && !plug_r.is_empty());
        assert!(
            plug_l.iter().all(|&sx| sx > 0.0),
            "a_train_ael DoorLeft (+X) must pop outward (+X)"
        );
        assert!(
            plug_r.iter().all(|&sx| sx < 0.0),
            "a_train_ael DoorRight (-X) must pop outward (-X)"
        );
    }

    #[test]
    fn obj_and_mtl_end_to_end_pipeline_on_real_jar_models() {
        let sources = local_sources();
        if sources.is_empty() {
            return;
        }
        let lib = VehicleLibrary::load_from_sources(&sources).expect("load local VehicleLibrary");
        let archive = lib.archive();

        // Test real LU Addon OBJ + MTL + PNG texture resolution
        let obj_res = "mtrsteamloco:eyecandies/2_wide/2_wide.obj";
        let text = archive
            .read_text(obj_res, Some("obj"))
            .expect("2_wide.obj present in LU JAR");
        let obj = ObjModel::parse_str(&text, true).expect("parse 2_wide.obj");
        let submeshes = mesh_obj_with_properties(
            &obj,
            obj_res,
            "mtr:textures/block/white.png",
            archive,
            &ModelPropertiesDef::default(),
            &PositionDefinitionsDef::default(),
            0.0,
        );
        assert!(!submeshes.is_empty());
        let total_tris: usize = submeshes
            .iter()
            .map(|s| (s.opaque_indices.len() + s.translucent_indices.len()) / 3)
            .sum();
        assert!(total_tris > 0);
        // Verify MTL map_Kd resolved to a real PNG inside LU JAR and decodes cleanly!
        let mtl_tex = &submeshes[0].texture_resource;
        assert!(
            mtl_tex.ends_with(".png"),
            "expected resolved PNG texture from MTL, got {}",
            mtl_tex
        );
        let decoded = archive
            .read_png(mtl_tex)
            .unwrap_or_else(|| panic!("expected to decode MTL PNG {}", mtl_tex));
        assert!(decoded.width > 0 && decoded.height > 0);
        println!(
            "Verified real OBJ+MTL+PNG pipeline: {} -> {} tris, texture {} ({}x{})",
            obj_res, total_tris, mtl_tex, decoded.width, decoded.height
        );
    }
}
