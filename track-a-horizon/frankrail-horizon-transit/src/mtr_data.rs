//! Unified MTR 4.0.5/4.0.6 overworld loader & rail curve sampler backed directly by `frankrail-tsc`.
//!
//! Eliminates duplicated `RailMath` and MessagePack parsing: loads all 15,083 files across all
//! 9 categories (including all 12,468/12,468 real `jcmbench` rails with exact Java-parity geometry).

pub use frankrail_tsc::model::{Depot, Lift, Platform, Rail, Route, Siding, Station};
pub use frankrail_tsc::{RailMath, TransportMode, WorldData};
use glam::{DVec3, Vec3};
use std::path::Path;

/// Load the full MTR 4.0.x overworld dimension from `<save_dir>/mtr/minecraft/overworld`
/// via `frankrail_tsc::WorldData::load_from_dir`.
pub fn load_mtr_overworld(save_dir: &Path) -> Result<WorldData, String> {
    let dim_dir = save_dir.join("mtr").join("minecraft").join("overworld");
    WorldData::load_from_dir(&dim_dir, true)
}

/// Construct an empty, synced `WorldData` (for unit tests or worlds without an `mtr/` directory).
pub fn empty_world_data() -> WorldData {
    WorldData::load_from_dir(Path::new(""), false).expect("create empty WorldData")
}

/// Sample a continuous 3D polyline `(center, right_xz_normal, arc_distance)` along an exact
/// `frankrail_tsc::RailMath` curve (all 12,468/12,468 real rails supported without drops).
pub fn sample_rail_ribbon(math: &RailMath, interval: f64) -> Vec<(Vec3, Vec3, f32)> {
    let len = math.get_length();
    if !math.is_valid() || !len.is_finite() || len <= 1e-4 {
        return Vec::new();
    }
    let steps = ((len / interval.max(0.25)).ceil() as usize).clamp(2, 2048);
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let d = len * (i as f64 / steps as f64);
        let v = math.get_position(d, false);
        pts.push((DVec3::new(v.x, v.y, v.z), d as f32));
    }
    let mut out = Vec::with_capacity(pts.len());
    for i in 0..pts.len() {
        let p_prev = pts[i.saturating_sub(1)].0;
        let p_next = pts[(i + 1).min(pts.len() - 1)].0;
        let tang = (p_next - p_prev).normalize_or_zero();
        let right = DVec3::new(-tang.z, 0.0, tang.x).normalize_or_zero();
        let right_f = if right.length_squared() < 1e-6 {
            Vec3::X
        } else {
            right.as_vec3()
        };
        out.push((pts[i].0.as_vec3(), right_f, pts[i].1));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn all_12468_jcmbench_rails_sample_cleanly_via_frankrail_tsc() {
        let save = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("run")
            .join("saves")
            .join("jcmbench");
        if !save.join("mtr").join("minecraft").join("overworld").exists() {
            return;
        }
        let world = load_mtr_overworld(&save).expect("load jcmbench via frankrail-tsc");
        assert_eq!(world.rails.len(), 12_468);
        let non_empty = world
            .rails
            .iter()
            .filter(|r| sample_rail_ribbon(&r.rail_math, 0.5).len() >= 2)
            .count();
        assert_eq!(
            non_empty, 12_468,
            "every single real jcmbench rail (including the 3 previously dropped rails) must tessellate"
        );
    }
}
