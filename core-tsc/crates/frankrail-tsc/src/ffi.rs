//! Clean C-ABI FFI surface for embedding `frankrail-tsc` into Track A (Horizon) or Track B (Fabric JNI/FFM).
//!
//! All exported symbols use `#[no_mangle] pub extern "C"` and opaque handles with explicit
//! ownership/lifetimes (`frai_tsc_load` / `frai_tsc_free`).

use crate::loader::WorldData;
use crate::pathfinder::PathfinderScratch;
use crate::sim::Simulator;
use crate::types::Position;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::path::Path;

/// Opaque handle to a loaded and initialized Rust TSC simulator.
pub struct FraiTscHandle {
    pub sim: Simulator,
    scratch: PathfinderScratch,
}

/// Summary statistics returned by `frai_tsc_stats`.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct FraiWorldStats {
    pub stations: u32,
    pub platforms: u32,
    pub rails: u32,
    pub routes: u32,
    pub depots: u32,
    pub sidings: u32,
    pub lifts: u32,
    pub active_vehicles: u32,
    pub on_route_vehicles: u32,
    pub active_blocked_rails: u32,
    pub current_millis: i64,
}

/// Load an MTR 4.0.5/4.0.6 dimension directory (UTF-8 path) and initialize the simulator.
/// Returns null on error.
#[no_mangle]
pub unsafe extern "C" fn frai_tsc_load(
    dimension_dir_utf8: *const c_char,
    parallel: bool,
) -> *mut FraiTscHandle {
    if dimension_dir_utf8.is_null() {
        return std::ptr::null_mut();
    }
    let Ok(path_str) = CStr::from_ptr(dimension_dir_utf8).to_str() else {
        return std::ptr::null_mut();
    };
    let Ok(world) = WorldData::load_from_dir(Path::new(path_str), parallel) else {
        return std::ptr::null_mut();
    };
    let sim = Simulator::from_world(world);
    let scratch = PathfinderScratch::with_vertices(sim.graph.positions.len());
    Box::into_raw(Box::new(FraiTscHandle { sim, scratch }))
}

/// Free a handle returned by `frai_tsc_load`. Safe to call with null.
#[no_mangle]
pub unsafe extern "C" fn frai_tsc_free(handle: *mut FraiTscHandle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}

/// Populate `out_stats` with current entity & simulation counts. Returns 0 on success, -1 on null pointer.
#[no_mangle]
pub unsafe extern "C" fn frai_tsc_stats(
    handle: *const FraiTscHandle,
    out_stats: *mut FraiWorldStats,
) -> i32 {
    if handle.is_null() || out_stats.is_null() {
        return -1;
    }
    let h = &*handle;
    let sim = &h.sim;
    *out_stats = FraiWorldStats {
        stations: sim.world.stations.len() as u32,
        platforms: sim.world.platforms.len() as u32,
        rails: sim.world.rails.len() as u32,
        routes: sim.world.routes.len() as u32,
        depots: sim.world.depots.len() as u32,
        sidings: sim.world.sidings.len() as u32,
        lifts: sim.world.lifts.len() as u32,
        active_vehicles: sim.active_vehicle_count() as u32,
        on_route_vehicles: sim.on_route_vehicle_count() as u32,
        active_blocked_rails: sim.signals.active_blocked_rail_count() as u32,
        current_millis: sim.current_millis,
    };
    0
}

/// Advance the simulation by `millis_elapsed` milliseconds (e.g. 50 ms per MC tick).
/// Returns 0 on success, -1 on null handle.
#[no_mangle]
pub unsafe extern "C" fn frai_tsc_tick(handle: *mut FraiTscHandle, millis_elapsed: i64) -> i32 {
    if handle.is_null() {
        return -1;
    }
    let h = &mut *handle;
    h.sim.tick(millis_elapsed);
    0
}

/// Spatial index query matching MTR `findClosePlatform(pos, radius)`.
/// Returns 1 if a platform was found (writing `out_platform_id` & `out_dist`), 0 if none, -1 on null.
#[no_mangle]
pub unsafe extern "C" fn frai_tsc_find_close_platform(
    handle: *const FraiTscHandle,
    x: i64,
    y: i64,
    z: i64,
    radius: i64,
    out_platform_id: *mut i64,
    out_dist: *mut f64,
) -> i32 {
    if handle.is_null() {
        return -1;
    }
    let h = &*handle;
    match h
        .sim
        .spatial
        .find_close_platform(Position::new(x, y, z), radius)
    {
        Some(hit) => {
            if !out_platform_id.is_null() {
                *out_platform_id = hit.platform_id;
            }
            if !out_dist.is_null() {
                *out_dist = hit.distance;
            }
            1
        }
        None => 0,
    }
}

/// Spatial index count of rails whose bounding box is within `radius` of `(x, y, z)`.
#[no_mangle]
pub unsafe extern "C" fn frai_tsc_count_rails_in_radius(
    handle: *const FraiTscHandle,
    x: i64,
    y: i64,
    z: i64,
    radius: f64,
) -> u32 {
    if handle.is_null() {
        return 0;
    }
    let h = &*handle;
    h.sim
        .spatial
        .count_rails_in_radius(Position::new(x, y, z), radius) as u32
}

/// Evaluate 3D curve position on rail `rail_idx` at `distance` meters (`reverse` flips direction).
/// Returns 0 on success, -1 on invalid pointer or out-of-range index.
#[no_mangle]
pub unsafe extern "C" fn frai_tsc_rail_eval_position(
    handle: *const FraiTscHandle,
    rail_idx: u32,
    distance: f64,
    reverse: bool,
    out_x: *mut f64,
    out_y: *mut f64,
    out_z: *mut f64,
) -> i32 {
    if handle.is_null() || out_x.is_null() || out_y.is_null() || out_z.is_null() {
        return -1;
    }
    let h = &*handle;
    let Some(rail) = h.sim.world.rails.get(rail_idx as usize) else {
        return -1;
    };
    let v = rail.rail_math.get_position(distance, reverse);
    *out_x = v.x;
    *out_y = v.y;
    *out_z = v.z;
    0
}

/// Find shortest rail path between two platform IDs.
/// Returns 1 if found (writing `out_segments` & `out_time_ms`), 0 if not found, -1 on null/unknown ID.
#[no_mangle]
pub unsafe extern "C" fn frai_tsc_find_path_between_platforms(
    handle: *mut FraiTscHandle,
    start_platform_id: i64,
    end_platform_id: i64,
    out_segments: *mut u32,
    out_time_ms: *mut i64,
) -> i32 {
    if handle.is_null() {
        return -1;
    }
    let h = &mut *handle;
    let (Some(&si), Some(&ei)) = (
        h.sim.world.platform_id_to_idx.get(&start_platform_id),
        h.sim.world.platform_id_to_idx.get(&end_platform_id),
    ) else {
        return -1;
    };
    let ps = &h.sim.world.platforms[si];
    let pe = &h.sim.world.platforms[ei];
    match h.sim.graph.find_path_between_saved_rails(
        &h.sim.world,
        ps.position1,
        ps.position2,
        pe.position1,
        pe.position2,
        pe.id,
        pe.effective_dwell_time(),
        0,
        ps.transport_mode,
        0,
        &mut h.scratch,
    ) {
        Some(found) => {
            if !out_segments.is_null() {
                *out_segments = found.segments.len() as u32;
            }
            if !out_time_ms.is_null() {
                *out_time_ms = found.total_time_ms;
            }
            1
        }
        None => 0,
    }
}
