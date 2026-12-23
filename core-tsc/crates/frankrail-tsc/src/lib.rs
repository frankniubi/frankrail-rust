//! `frankrail-tsc`: High-performance Rust implementation of MTR 4.0.5/4.0.6 Transport Simulation Core.

pub mod ffi;
pub mod loader;
pub mod model;
pub mod msgpack;
pub mod pathfinder;
pub mod rail_math;
pub mod signal;
pub mod sim;
pub mod spatial;
pub mod types;

pub use loader::{CategoryLoadStats, LoadReport, WorldData};
pub use pathfinder::{FoundRailPath, PathfinderScratch, RailGraph};
pub use rail_math::RailMath;
pub use signal::{BlockReservation, SignalTracker};
pub use sim::Simulator;
pub use spatial::{ClosePlatformHit, SpatialIndex};
pub use types::{Angle, Position, RailShape, TransportMode, Vector};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn jcmbench_overworld() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("run")
            .join("saves")
            .join("jcmbench")
            .join("mtr")
            .join("minecraft")
            .join("overworld")
    }

    #[test]
    fn test_settings_last_simulation_millis_alignment() {
        use crate::model::Settings;
        let zero = Settings { last_simulation_millis: 0 };
        assert_eq!(zero.aligned_last_simulation_millis(1_797_650_000_000), 1_797_650_000_000);

        // Real jcmbench saved timestamp (2026-10-10) shifted by 70 days on 2026-12-20
        let saved = 1_791_573_318_713_i64;
        let s = Settings { last_simulation_millis: saved };
        let now_70d_plus = saved + 70 * Settings::MILLIS_PER_DAY + 12_345_678;
        assert_eq!(
            s.aligned_last_simulation_millis(now_70d_plus),
            saved + 70 * Settings::MILLIS_PER_DAY
        );
        // Same day (< 86_400_000 ms elapsed) stays at saved
        assert_eq!(
            s.aligned_last_simulation_millis(saved + Settings::MILLIS_PER_DAY - 1),
            saved
        );
        // Negative delta matches Java signed lrem semantics
        let now_before = saved - (2 * Settings::MILLIS_PER_DAY + 5000);
        assert_eq!(
            s.aligned_last_simulation_millis(now_before),
            saved - 2 * Settings::MILLIS_PER_DAY
        );
    }

    #[test]
    fn test_angle_table_matches_java() {
        assert_eq!(Angle::E.angle_degrees(), 0.0);
        assert_eq!(Angle::S.angle_degrees(), 90.0);
        assert_eq!(Angle::W.angle_degrees(), -180.0);
        assert_eq!(Angle::N.angle_degrees(), -90.0);
        assert_eq!(Angle::N.opposite(), Angle::S);
        assert_eq!(Angle::SEE.opposite(), Angle::NWW);
        assert!(Angle::E.is_parallel(Angle::W));
        assert_eq!(Angle::from_angle(270.0), Angle::N);
        assert_eq!(Angle::from_angle(-90.0), Angle::N);
        assert_eq!(Angle::S.sub(Angle::E), Angle::S);
    }

    #[test]
    fn test_rail_math_straight_and_curve() {
        // Straight east-west rail of length 100
        let rm = RailMath::new(
            Position::new(0, 64, 0),
            Angle::E,
            Position::new(100, 64, 0),
            Angle::W,
            RailShape::Quadratic,
            0.0,
        );
        assert!(rm.is_valid());
        assert!((rm.get_length() - 100.0).abs() < 1e-9);
        let p0 = rm.get_position(0.0, false);
        let p50 = rm.get_position(50.0, false);
        let p100 = rm.get_position(100.0, false);
        assert!((p0.x - 0.5).abs() < 1e-9 && (p0.z - 0.5).abs() < 1e-9);
        assert!((p50.x - 50.5).abs() < 1e-9 && (p50.z - 0.5).abs() < 1e-9);
        assert!((p100.x - 100.5).abs() < 1e-9 && (p100.z - 0.5).abs() < 1e-9);

        // 90-degree curve from (0,64,0) facing E to (50,64,50) facing N
        let curve = RailMath::new(
            Position::new(0, 64, 0),
            Angle::E,
            Position::new(50, 64, 50),
            Angle::N,
            RailShape::Quadratic,
            0.0,
        );
        assert!(curve.is_valid());
        let expected_arc = 50.0 * std::f64::consts::FRAC_PI_2;
        assert!((curve.get_length() - expected_arc).abs() < 1e-6);
        let mid = curve.get_position(curve.get_length() * 0.5, false);
        assert!(mid.x > 30.0 && mid.x < 40.0 && mid.z > 10.0 && mid.z < 20.0);
        let tan = curve.get_tangent(curve.get_length() * 0.5, false);
        let norm = (tan.x * tan.x + tan.y * tan.y + tan.z * tan.z).sqrt();
        assert!((norm - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_load_real_jcmbench_world_zero_failures() {
        let dir = jcmbench_overworld();
        if !dir.exists() {
            return;
        }
        let world = WorldData::load_from_dir(&dir, true).expect("load jcmbench overworld");
        assert_eq!(world.load_report.total_files_failed, 0);
        assert_eq!(
            world.load_report.total_files_decoded,
            world.load_report.total_files_found
        );
        assert_eq!(world.load_report.stations.files_found, 443);
        assert_eq!(world.load_report.platforms.files_found, 1306);
        assert_eq!(world.load_report.rails.files_found, 12468);
        assert_eq!(world.load_report.routes.files_found, 304);
        assert_eq!(world.load_report.depots.files_found, 149);
        assert_eq!(world.load_report.sidings.files_found, 175);
        assert_eq!(world.load_report.lifts.files_found, 237);
        assert_eq!(world.load_report.settings.files_found, 1);

        let mut sim = Simulator::from_world(world);
        assert!(sim.active_vehicle_count() > 0);

        // Verify spatial index matches naive linear scan on 50 sample platform positions
        for plat in sim.world.platforms.iter().take(50) {
            let q = plat.mid_position().offset(2, 0, -2);
            let fast = sim.spatial.find_close_platform(q, 32);
            // Naive scan
            let mut naive: Option<(i64, f64)> = None;
            for p in &sim.world.platforms {
                if !p.close_to(q, 32.0) {
                    continue;
                }
                let d = match p.rail_idx {
                    None => f64::MAX,
                    Some(ri) => sim.world.rails[ri]
                        .rail_math
                        .sample_platform_floor_points()
                        .iter()
                        .map(|fp| fp.manhattan_distance(q) as f64)
                        .fold(f64::MAX, f64::min),
                };
                if naive.map_or(true, |(bid, bd)| d < bd || (d == bd && p.id < bid)) {
                    naive = Some((p.id, d));
                }
            }
            let fast_pair = fast.map(|h| (h.platform_id, h.distance));
            assert_eq!(fast_pair, naive, "spatial vs naive mismatch at {:?}", q);
        }

        // Run 20 simulation ticks and verify vehicles advance cleanly without NaNs
        for _ in 0..20 {
            sim.tick(50);
        }
        for s in &sim.sidings {
            for v in &s.vehicles {
                assert!(v.rail_progress.is_finite());
                assert!(v.speed.is_finite());
            }
        }
    }

    #[test]
    fn test_ffi_roundtrip_on_jcmbench() {
        let dir = jcmbench_overworld();
        if !dir.exists() {
            return;
        }
        let c_path = std::ffi::CString::new(dir.to_str().unwrap()).unwrap();
        unsafe {
            let h = ffi::frai_tsc_load(c_path.as_ptr(), true);
            assert!(!h.is_null());
            let mut st = ffi::FraiWorldStats::default();
            assert_eq!(ffi::frai_tsc_stats(h, &mut st), 0);
            assert!(st.rails > 12000);
            assert_eq!(ffi::frai_tsc_tick(h, 50), 0);
            let mut rx = 0.0;
            let mut ry = 0.0;
            let mut rz = 0.0;
            assert_eq!(
                ffi::frai_tsc_rail_eval_position(h, 0, 1.0, false, &mut rx, &mut ry, &mut rz),
                0
            );
            assert!(rx.is_finite() && ry.is_finite() && rz.is_finite());
            ffi::frai_tsc_free(h);
        }
    }
}
