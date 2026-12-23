//! `frankrail-signage`: Authentic MTR 4.0.5/4.0.6 & JCM Dynamic Signage, Railway Signs,
//! Route Maps, Destination Signs, Live PIDS, and Deduplicated Incremental Rayon Texture Atlas.
//!
//! # Architecture
//! - [`nbt_extract`]: Extracts real 1.20.1 Anvil chunk signage BlockEntities + co-located
//!   blockstate properties (`facing`, `half`, `third`, `color`, `metal`) directly from `.mca`
//!   files or raw chunk NBT buffers.
//! - [`icons`]: Runtime loader for authentic MTR JAR (`assets/mtr/textures/block/sign/*.png` +
//!   144 built-in sign specs + bilingual `en_us.json`), FrankRail `mcmtr-rcpk1` custom signs,
//!   JCM PIDS textures, and procedural `tiny-skia` vector fallbacks.
//! - [`binding`]: Semantic [`SignageRegistry`] & [`WorldSignBinding`] linking every world sign
//!   to live `frankrail-tsc` stations, platforms, routes, interchanges, exits, and live ETAs.
//! - [`rasterizer`]: Triple-font bilingual CJK/Latin/Symbol `tiny-skia` + `ab_glyph` rasterizer
//!   with zero-tofu guarantees and luminance-aware color contrast.
//! - [`atlas`]: Multi-page shelf-packed [`SignageAtlas`] deduplicating identical boards by
//!   canonical content hash and re-rasterizing only dirty live PIDS tiles in parallel via Rayon.

pub mod atlas;
pub mod binding;
pub mod icons;
pub mod nbt_extract;
pub mod rasterizer;

pub use atlas::{AtlasConfig, AtlasPage, AtlasUpdateStats, AtlasUv, SignageAtlas};
pub use binding::{
    decode_exit_letter_id, BilingualText, BoardKey, LiveArrivalRow, PidsTheme, RegistryStats,
    ResolvedDestinationSign, ResolvedExitBoard, ResolvedPidsBoard, ResolvedRailwaySign,
    ResolvedRoadSign, ResolvedRouteMap, ResolvedSignBoard, ResolvedStationName, SignBoardKind,
    SignageRegistry, WorldSignBinding,
};
pub use icons::{blit_icon, IconBitmap, IconPack, IconPackConfig, IconPackStats, SignDefinition};
pub use nbt_extract::{
    extract_from_chunk_nbt, extract_from_region_dir, railway_sign_block_width, BlockHalf,
    CardinalFacing, DestinationSignNbt, ExitBoardNbt, ExtractError, ExtractionReport,
    ExtractionStats, PidsNbt, PidsVariant, ProjectorTransform, RailwaySignNbt, RoadSignNbt,
    RouteSignNbt, SignageBlockEntity, StationNameSignNbt, StationNameStyle,
};
pub use rasterizer::{
    rasterize_board, rasterize_destination_sign, rasterize_exit_board, rasterize_pids,
    rasterize_railway_sign, rasterize_road_sign, rasterize_route_map, rasterize_station_name,
    FontPair,
};

#[cfg(test)]
mod tests {
    use super::*;
    use frankrail_tsc::{Simulator, SpatialIndex, WorldData};
    use std::path::PathBuf;

    fn jcmbench_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("run")
            .join("saves")
            .join("jcmbench")
    }

    #[test]
    fn test_exit_letter_big_endian_ascii_decoding() {
        assert_eq!(decode_exit_letter_id(65).as_deref(), Some("A"));
        assert_eq!(decode_exit_letter_id(67).as_deref(), Some("C"));
        assert_eq!(decode_exit_letter_id(16689).as_deref(), Some("A1"));
        assert_eq!(decode_exit_letter_id(17201).as_deref(), Some("C1"));
        assert_eq!(decode_exit_letter_id(17717).as_deref(), Some("E5"));
        assert_eq!(decode_exit_letter_id(19506).as_deref(), Some("L2"));
        assert_eq!(decode_exit_letter_id(0), None);
        assert_eq!(decode_exit_letter_id(-42), None);
        // 24-bit route color (0xE9E323 = 15328035) is NOT an ASCII exit code
        assert_eq!(decode_exit_letter_id(15_328_035), None);
    }

    #[test]
    fn test_railway_sign_exact_block_widths() {
        assert_eq!(railway_sign_block_width(2, false), 2);
        assert_eq!(railway_sign_block_width(2, true), 1);
        assert_eq!(railway_sign_block_width(3, false), 2);
        assert_eq!(railway_sign_block_width(3, true), 3);
        assert_eq!(railway_sign_block_width(4, false), 2);
        assert_eq!(railway_sign_block_width(4, true), 3);
        assert_eq!(railway_sign_block_width(5, false), 4);
        assert_eq!(railway_sign_block_width(5, true), 3);
        assert_eq!(railway_sign_block_width(6, false), 4);
        assert_eq!(railway_sign_block_width(6, true), 3);
        assert_eq!(railway_sign_block_width(7, false), 4);
        assert_eq!(railway_sign_block_width(7, true), 5);
    }

    #[test]
    fn test_vector_fallback_icon_pack_without_external_jars() {
        let pack = IconPack::load(&IconPackConfig::default());
        assert!(pack.stats.vector_fallbacks > 0);
        assert!(pack.resolve_sign("arrow_left").is_some());
        assert!(pack.resolve_sign("arrow_right").is_some());
        assert!(pack.resolve_sign("arrow_turn_back_left").is_some());
        assert!(pack.resolve_sign("exit_1").is_some());
        assert!(pack.resolve_sign("xrl_1_trains").is_some());
    }

    #[test]
    fn test_real_jcmbench_extraction_binding_atlas_and_previews() {
        let root = jcmbench_root();
        let region_dir = root.join("region");
        let mtr_dir = root.join("mtr").join("minecraft").join("overworld");
        if !region_dir.exists() || !mtr_dir.exists() {
            return;
        }

        // 1. Load authentic runtime MTR + JCM + mcmtr-rcpk1 icon pack
        let icon_cfg = IconPackConfig::discover_local_defaults();
        let icons = IconPack::load(&icon_cfg);
        println!(
            "ICON PACK: total_bitmaps={} (mtr_jar={}, mtr_defs={}, custom_pack={}, custom_defs={}, jcm={}, fallbacks={})",
            icons.total_icons(),
            icons.stats.mtr_jar_icons,
            icons.stats.mtr_builtin_defs,
            icons.stats.custom_pack_icons,
            icons.stats.custom_pack_defs,
            icons.stats.jcm_icons,
            icons.stats.vector_fallbacks,
        );
        assert!(icons.total_icons() > 50, "expected real MTR + mcmtr-rcpk1 icons");

        // 2. Extract 100% of real jcmbench signage BlockEntities + co-located blockstates
        let report = extract_from_region_dir(&region_dir).expect("extract jcmbench signage");
        println!(
            "EXTRACTED: total={} in {:.1}ms (railway={} [non_blank={}], route={}, dest={}, pids_mtr={}, pids_jcm={}, station_name={}, exit_board={}, road_sign={})",
            report.stats.total_signage_entities,
            report.stats.elapsed_ms,
            report.stats.railway_signs,
            report.stats.railway_signs_non_blank,
            report.stats.route_signs,
            report.stats.destination_signs,
            report.stats.pids_mtr,
            report.stats.pids_jcm,
            report.stats.station_name_signs,
            report.stats.exit_boards,
            report.stats.road_signs,
        );
        assert_eq!(report.stats.mca_files_scanned, 9);
        assert!(report.stats.railway_signs >= 2400);
        assert!(report.stats.route_signs >= 1000);
        assert!(report.stats.pids_mtr + report.stats.pids_jcm >= 2200);
        assert!(report.stats.destination_signs >= 2);
        assert!(report.stats.station_name_signs >= 2200);
        assert!(report.stats.exit_boards >= 7);

        // 3. Load real frankrail-tsc world & run live simulation ticks
        let world = WorldData::load_from_dir(&mtr_dir, true).expect("load jcmbench MTR world");
        let spatial = SpatialIndex::build(&world);
        let mut registry = SignageRegistry::build(report.entities, &world, &spatial, &icons);

        let mut sim = Simulator::from_world(world);
        for _ in 0..40 {
            sim.tick(50);
        }
        let initial_live_changed = registry.refresh_live_arrivals(&sim);
        println!(
            "REGISTRY: bindings={} (station_bound={}, plat_bound={}), unique_boards={} (railway={}, route={}, dest={}, pids={}, station_name={}, exit={}, road={}), watched_plats={}, initial_live_updated={}",
            registry.stats.total_world_bindings,
            registry.stats.bound_to_station,
            registry.stats.bound_to_platform,
            registry.stats.unique_boards_total,
            registry.stats.unique_railway_signs,
            registry.stats.unique_route_maps,
            registry.stats.unique_destination_signs,
            registry.stats.unique_pids_boards,
            registry.stats.unique_station_names,
            registry.stats.unique_exit_boards,
            registry.stats.unique_road_signs,
            registry.stats.watched_platforms,
            initial_live_changed.len(),
        );
        assert!(registry.stats.unique_boards_total < registry.stats.total_world_bindings / 2);
        assert!(!initial_live_changed.is_empty(), "expected live frankrail-tsc arrivals");

        // 4. Build full deduplicated multi-page SignageAtlas
        let fonts = FontPair::load_default(None);
        assert!(fonts.has_cjk(), "CJK font required for crisp Chinese rendering");
        assert!(fonts.has_latin(), "Latin font required");

        let mut atlas = SignageAtlas::build(
            &registry,
            &icons,
            &fonts,
            2.0,
            AtlasConfig::default(),
        );
        println!(
            "ATLAS INITIAL BUILD: unique_tiles={} (static={}, dynamic={}), pages={} (static={}, dynamic={}), time={:.2}ms",
            atlas.last_build_stats.total_unique_tiles,
            atlas.last_build_stats.static_tiles,
            atlas.last_build_stats.dynamic_tiles,
            atlas.pages.len(),
            atlas.last_build_stats.static_pages,
            atlas.last_build_stats.dynamic_pages,
            atlas.last_build_stats.elapsed_ms,
        );

        // Verify EVERY world binding resolves to a valid UV rect in bounds [0, 1]
        for b in &registry.bindings {
            let uv = atlas
                .uv_for_pos(&registry, b.pos)
                .expect("every world binding must have UV");
            assert!(uv.uv[0] >= 0.0 && uv.uv[2] <= 1.0 && uv.uv[0] < uv.uv[2]);
            assert!(uv.uv[1] >= 0.0 && uv.uv[3] <= 1.0 && uv.uv[1] < uv.uv[3]);
        }

        // 5. Simulate 1 second (20 ticks) and measure incremental dirty-tile Rayon re-rasterization!
        for _ in 0..20 {
            sim.tick(50);
        }
        let dirty_keys = registry.refresh_live_arrivals(&sim);
        let inc_stats = atlas.update_dirty_tiles(
            &registry,
            &icons,
            &fonts,
            3.0,
            Some(&dirty_keys),
            false,
        );
        println!(
            "ATLAS INCREMENTAL TICK: dirty_keys={}, rasterized={}, elapsed={:.2}ms",
            dirty_keys.len(),
            inc_stats.dirty_tiles_rasterized,
            inc_stats.elapsed_ms,
        );
        assert!(
            inc_stats.elapsed_ms < 15.0,
            "incremental Rayon update took {:.2}ms (target < 15ms)",
            inc_stats.elapsed_ms
        );

        // 6. Export high-res preview PNG contact sheets for visual inspection!
        let target_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
        let n_rs = SignageAtlas::save_preview_sheet(
            &registry,
            SignBoardKind::RailwaySign,
            &icons,
            &fonts,
            3.0,
            3,
            24,
            &target_dir.join("signage_preview_railway_signs.png"),
        )
        .expect("save railway signs preview");
        let n_rm = SignageAtlas::save_preview_sheet(
            &registry,
            SignBoardKind::RouteMap,
            &icons,
            &fonts,
            3.0,
            3,
            9,
            &target_dir.join("signage_preview_route_maps.png"),
        )
        .expect("save route maps preview");
        let n_pids = SignageAtlas::save_preview_sheet(
            &registry,
            SignBoardKind::Pids,
            &icons,
            &fonts,
            3.0,
            3,
            15,
            &target_dir.join("signage_preview_pids.png"),
        )
        .expect("save pids preview");
        let n_dest = SignageAtlas::save_preview_sheet(
            &registry,
            SignBoardKind::DestinationSign,
            &icons,
            &fonts,
            3.0,
            2,
            2,
            &target_dir.join("signage_preview_destination_signs.png"),
        )
        .expect("save destination signs preview");
        println!(
            "PREVIEWS SAVED: railway_signs={} tiles, route_maps={} tiles, pids={} tiles, dest_signs={} tiles in {}",
            n_rs,
            n_rm,
            n_pids,
            n_dest,
            target_dir.display()
        );
        assert!(n_rs >= 12);
        assert!(n_rm >= 6);
        assert!(n_pids >= 9);
        assert_eq!(n_dest, 2);

        // 7. Verify all remaining categories (StationName, ExitBoard, RoadSign) rasterize cleanly
        for kind in [
            SignBoardKind::StationName,
            SignBoardKind::ExitBoard,
            SignBoardKind::RoadSign,
        ] {
            let sample = registry
                .boards
                .values()
                .find(|b| b.kind() == kind)
                .expect("expected real board of every category in jcmbench");
            let pm = rasterize_board(sample, &icons, &fonts, 3.0);
            assert!(pm.width() >= 256 && pm.height() >= 128);
            // Verify non-uniform rendered pixels (text + badges actually drawn)
            let first_px = &pm.data()[0..4];
            let diff_pixels = pm
                .data()
                .chunks_exact(4)
                .filter(|px| *px != first_px)
                .count();
            assert!(diff_pixels > 500, "board {:?} appeared blank", kind);
        }

        // 8. Verify 2nd consecutive incremental tick stays well under 15ms with warm TLS glyph cache
        for _ in 0..20 {
            sim.tick(50);
        }
        let dirty_keys_2 = registry.refresh_live_arrivals(&sim);
        let inc_stats_2 = atlas.update_dirty_tiles(
            &registry,
            &icons,
            &fonts,
            4.0,
            Some(&dirty_keys_2),
            false,
        );
        println!(
            "ATLAS WARM INCREMENTAL TICK #2: dirty_keys={}, rasterized={}, elapsed={:.2}ms",
            dirty_keys_2.len(),
            inc_stats_2.dirty_tiles_rasterized,
            inc_stats_2.elapsed_ms,
        );
        assert!(
            inc_stats_2.elapsed_ms < 15.0,
            "warm incremental tick took {:.2}ms (target < 15ms)",
            inc_stats_2.elapsed_ms
        );
    }

    #[test]
    fn test_bilingual_mtr_name_parsing() {
        let bt = BilingualText::from_mtr("树园北|North Treetrunk||L7");
        assert_eq!(bt.primary, "树园北");
        assert_eq!(bt.secondary, "North Treetrunk");
        assert_eq!(bt.joined(), "树园北 | North Treetrunk");

        let single = BilingualText::from_mtr("往第三城 To City Three");
        assert_eq!(single.primary, "往第三城 To City Three");
        assert!(single.secondary.is_empty());
    }

    #[test]
    fn test_cardinal_facing_geometry() {
        assert_eq!(CardinalFacing::North.opposite(), CardinalFacing::South);
        assert_eq!(CardinalFacing::East.step_xz(), (1, 0));
        assert_eq!(CardinalFacing::North.right_xz(), (1, 0));
        assert_eq!(CardinalFacing::from_str_opt("west"), Some(CardinalFacing::West));
    }
}
