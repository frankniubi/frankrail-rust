//! CLI driver for inspecting MTR worlds, verifying bit/epsilon equivalence against
//! Java MTR 4.0.5 golden outputs, and running reproducible release benchmarks.

use frankrail_tsc::loader::{LoadReport, WorldData};
use frankrail_tsc::pathfinder::PathfinderScratch;
use frankrail_tsc::sim::Simulator;
use frankrail_tsc::types::Position;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::Path;
use std::time::Instant;

#[cfg(windows)]
fn peak_working_set_bytes() -> u64 {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessMemoryCounters {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    unsafe {
        let mut pmc: ProcessMemoryCounters = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
            pmc.PeakWorkingSetSize as u64
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
fn peak_working_set_bytes() -> u64 {
    0
}

#[derive(Debug, Deserialize)]
struct JavaGolden {
    world_counts: JavaWorldCounts,
    rail_math_cases: Vec<JavaRailMathCase>,
    platform_queries: Vec<JavaPlatformQuery>,
    rail_radius_queries: Vec<JavaRailRadiusQuery>,
    route_path_cases: Vec<JavaRoutePathCase>,
    #[serde(default)]
    sim_now_millis: Option<i64>,
    #[serde(default)]
    sim_start_millis: Option<i64>,
    sim_tick_count: usize,
    sim_tick_dt_ms: i64,
    sim_vehicles_after: Vec<JavaVehicleSnap>,
    bench_iterations: JavaBenchConfig,
    java_timings: JavaTimings,
}

#[derive(Debug, Deserialize, Serialize)]
struct JavaWorldCounts {
    stations: usize,
    platforms: usize,
    rails: usize,
    routes: usize,
    depots: usize,
    sidings: usize,
    lifts: usize,
    initial_vehicles: usize,
}

#[derive(Debug, Deserialize)]
struct JavaRailMathCase {
    hex_id: String,
    length: f64,
    min_x: i64,
    min_y: i64,
    min_z: i64,
    max_x: i64,
    max_y: i64,
    max_z: i64,
    samples: Vec<JavaCurveSample>,
}

#[derive(Debug, Deserialize)]
struct JavaCurveSample {
    t: f64,
    rev: bool,
    x: f64,
    y: f64,
    z: f64,
}

#[derive(Debug, Deserialize)]
struct JavaPlatformQuery {
    x: i64,
    y: i64,
    z: i64,
    radius: i64,
    hit: bool,
    platform_id: i64,
    distance: f64,
}

#[derive(Debug, Deserialize)]
struct JavaRailRadiusQuery {
    x: i64,
    y: i64,
    z: i64,
    radius: f64,
    count: usize,
}

#[derive(Debug, Deserialize)]
struct JavaRoutePathCase {
    #[allow(dead_code)]
    depot_id: i64,
    start_platform_id: i64,
    end_platform_id: i64,
    cruising_altitude: i64,
    found: bool,
    segment_count: usize,
    total_time_ms: i64,
    rail_hex_sequence: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct JavaVehicleSnap {
    siding_id: i64,
    vehicle_id: i64,
    rail_progress: f64,
    speed: f64,
    reversed: bool,
    departure_index: i64,
}

#[derive(Debug, Deserialize, Serialize)]
struct JavaBenchConfig {
    rail_eval_passes: usize,
    rail_eval_samples_per_rail: usize,
    sim_bench_ticks: usize,
    sim_bench_dt_ms: i64,
    platform_query_passes: usize,
    rail_radius_query_passes: usize,
    pathfind_passes: usize,
}

#[derive(Debug, Deserialize, Serialize)]
struct JavaTimings {
    load_and_sync_ms: f64,
    rail_eval_ms: f64,
    sim_ticks_ms: f64,
    platform_queries_ms: f64,
    rail_radius_queries_ms: f64,
    pathfind_ms: f64,
    #[serde(default)]
    pathfind_solvable_ms: f64,
    #[serde(default)]
    pathfind_solvable_count: usize,
    #[serde(default)]
    pathfind_timeout_count: usize,
    peak_heap_mb: f64,
}

#[derive(Debug, Serialize)]
struct DiffMetrics {
    counts_match: bool,
    sim_start_millis_exact: bool,
    rail_math_rails_checked: usize,
    rail_math_rails_missing: usize,
    rail_math_max_length_err: f64,
    rail_math_points_checked: usize,
    rail_math_max_pos_err: f64,
    rail_math_non_seam_max_pos_err: f64,
    rail_math_bbox_exact_matches: usize,
    platform_queries_checked: usize,
    platform_queries_exact_id_matches: usize,
    platform_queries_exact_dist_matches: usize,
    rail_radius_queries_checked: usize,
    rail_radius_exact_matches: usize,
    route_paths_checked: usize,
    route_paths_both_found: usize,
    route_paths_exact_sequence_matches: usize,
    route_paths_exact_segment_count_matches: usize,
    route_paths_rust_faster_or_equal_time: usize,
    route_paths_rust_slower_time: usize,
    sim_vehicles_java_count: usize,
    sim_vehicles_rust_count: usize,
    sim_vehicles_matched_by_id: usize,
    sim_vehicles_within_1e6: usize,
    sim_vehicles_newly_spawned_matched: usize,
    sim_vehicles_max_progress_err: f64,
    sim_vehicles_max_speed_err: f64,
    sim_vehicles_exact_reversed_matches: usize,
    sim_vehicles_exact_departure_index_matches: usize,
}

#[derive(Debug, Serialize)]
struct RustTimings {
    load_and_sync_single_ms: f64,
    load_and_sync_parallel_ms: f64,
    spatial_and_graph_build_ms: f64,
    rail_eval_single_ms: f64,
    rail_eval_parallel_ms: f64,
    sim_ticks_ms: f64,
    platform_queries_ms: f64,
    rail_radius_queries_ms: f64,
    pathfind_single_ms: f64,
    pathfind_solvable_single_ms: f64,
    pathfind_parallel_ms: f64,
    peak_rss_mb: f64,
}

#[derive(Debug, Serialize)]
struct FullReport {
    load_report: LoadReport,
    java_counts: JavaWorldCounts,
    diff: DiffMetrics,
    bench_config: JavaBenchConfig,
    java_timings: JavaTimings,
    rust_timings: RustTimings,
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage:");
        eprintln!("  frankrail-tsc-cli inspect <overworld_mtr_dir>");
        eprintln!("  frankrail-tsc-cli verify-and-bench <overworld_mtr_dir> <java_golden.json> <out_report.json>");
        std::process::exit(1);
    }

    match args[1].as_str() {
        "inspect" => {
            let dir = Path::new(&args[2]);
            let world = WorldData::load_from_dir(dir, true).expect("Failed to load MTR world");
            let sim = Simulator::from_world(world);
            println!(
                "{}",
                serde_json::to_string_pretty(&sim.world.load_report).unwrap()
            );
            println!(
                "Active vehicles: {}, On-route: {}, Spatial platform cells: {}, Rail cells: {}, Graph vertices: {}, Peak RSS: {:.2} MiB",
                sim.active_vehicle_count(),
                sim.on_route_vehicle_count(),
                sim.spatial.platform_cell_count(),
                sim.spatial.rail_cell_count(),
                sim.graph.positions.len(),
                peak_working_set_bytes() as f64 / (1024.0 * 1024.0)
            );
        }
        "standalone-rss" => {
            let dir = Path::new(&args[2]);
            let t0 = Instant::now();
            let world = WorldData::load_from_dir(dir, true).expect("load");
            let mut sim = Simulator::from_world(world);
            let init_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let t1 = Instant::now();
            for _ in 0..500 {
                sim.tick(50);
            }
            let tick_ms = t1.elapsed().as_secs_f64() * 1000.0;
            let rss_mb = peak_working_set_bytes() as f64 / (1024.0 * 1024.0);
            println!(
                "{{\"init_ms\":{:.3},\"sim_500_ticks_ms\":{:.3},\"active_vehicles\":{},\"peak_rss_mb\":{:.2}}}",
                init_ms, tick_ms, sim.active_vehicle_count(), rss_mb
            );
        }
        "verify-and-bench" => {
            if args.len() < 5 {
                eprintln!("Expected: verify-and-bench <dir> <java_golden.json> <out_report.json>");
                std::process::exit(1);
            }
            run_verify_and_bench(Path::new(&args[2]), Path::new(&args[3]), Path::new(&args[4]));
        }
        other => {
            eprintln!("Unknown subcommand: {}", other);
            std::process::exit(1);
        }
    }
}

fn run_verify_and_bench(dir: &Path, golden_path: &Path, out_path: &Path) {
    let golden_text = fs::read_to_string(golden_path).expect("read java golden json");
    let golden: JavaGolden = serde_json::from_str(&golden_text).expect("parse java golden json");

    // 1. Measure single-threaded and parallel load+sync
    let t_st = Instant::now();
    let world_st = WorldData::load_from_dir(dir, false).expect("single-threaded load");
    let load_and_sync_single_ms = t_st.elapsed().as_secs_f64() * 1000.0;
    drop(world_st);

    let t_par = Instant::now();
    let world = WorldData::load_from_dir(dir, true).expect("parallel load");
    let load_and_sync_parallel_ms = t_par.elapsed().as_secs_f64() * 1000.0;
    let load_report = world.load_report.clone();

    let t_init = Instant::now();
    let sim = Simulator::from_world(world);
    let spatial_and_graph_build_ms = t_init.elapsed().as_secs_f64() * 1000.0;

    let counts_match = sim.world.stations.len() == golden.world_counts.stations
        && sim.world.platforms.len() == golden.world_counts.platforms
        && sim.world.rails.len() == golden.world_counts.rails
        && sim.world.routes.len() == golden.world_counts.routes
        && sim.world.depots.len() == golden.world_counts.depots
        && sim.world.sidings.len() == golden.world_counts.sidings
        && sim.world.lifts.len() == golden.world_counts.lifts
        && sim.active_vehicle_count() == golden.world_counts.initial_vehicles;

    // 2. Differential check: RailMath across every rail in Java golden
    let mut rm_checked = 0usize;
    let mut rm_missing = 0usize;
    let mut rm_max_len_err = 0.0f64;
    let mut rm_pts_checked = 0usize;
    let mut rm_max_pos_err = 0.0f64;
    let mut rm_non_seam_max_pos_err = 0.0f64;
    let mut rm_bbox_exact = 0usize;

    let debug = env::var("FRAI_DEBUG").is_ok();
    let mut dbg_rail_prints = 0usize;
    for case in &golden.rail_math_cases {
        let Some(&ri) = sim.world.rail_hex_to_idx.get(&case.hex_id) else {
            rm_missing += 1;
            continue;
        };
        rm_checked += 1;
        let rail = &sim.world.rails[ri];
        let rm = &rail.rail_math;
        let len_err = (rm.get_length() - case.length).abs();
        if len_err > rm_max_len_err {
            rm_max_len_err = len_err;
        }
        let bbox_ok = rm.min_x == case.min_x
            && rm.min_y == case.min_y
            && rm.min_z == case.min_z
            && rm.max_x == case.max_x
            && rm.max_y == case.max_y
            && rm.max_z == case.max_z;
        if bbox_ok {
            rm_bbox_exact += 1;
        } else if debug && dbg_rail_prints < 10 {
            dbg_rail_prints += 1;
            eprintln!(
                "[DBG BBOX] {} shape={:?} vr={} y=({},{}) rust=({},{},{})..({},{},{}) java=({},{},{})..({},{},{})",
                case.hex_id, rail.shape, rail.vertical_radius, rm.y_start, rm.y_end,
                rm.min_x, rm.min_y, rm.min_z, rm.max_x, rm.max_y, rm.max_z,
                case.min_x, case.min_y, case.min_z, case.max_x, case.max_y, case.max_z
            );
        }
        let half_len = case.length * 0.5;
        for s in &case.samples {
            rm_pts_checked += 1;
            let v = rm.get_position(s.t, s.rev);
            let err = (v.x - s.x)
                .abs()
                .max((v.y - s.y).abs())
                .max((v.z - s.z).abs());
            if err > rm_max_pos_err {
                rm_max_pos_err = err;
            }
            if (s.t - half_len).abs() > 1e-6 && err > rm_non_seam_max_pos_err {
                rm_non_seam_max_pos_err = err;
            }
            if debug && err > 1e-8 && dbg_rail_prints < 20 {
                dbg_rail_prints += 1;
                eprintln!(
                    "[DBG POS] {} shape={:?} vr={} t={} rev={} err={:.3e} rust=({:.6},{:.6},{:.6}) java=({:.6},{:.6},{:.6})",
                    case.hex_id, rail.shape, rail.vertical_radius, s.t, s.rev, err,
                    v.x, v.y, v.z, s.x, s.y, s.z
                );
            }
        }
    }

    // 3. Differential check: findClosePlatform
    let mut pq_id_matches = 0usize;
    let mut pq_dist_matches = 0usize;
    for q in &golden.platform_queries {
        let res = sim
            .spatial
            .find_close_platform(Position::new(q.x, q.y, q.z), q.radius);
        match (q.hit, res) {
            (false, None) => {
                pq_id_matches += 1;
                pq_dist_matches += 1;
            }
            (true, Some(hit)) => {
                if (hit.distance - q.distance).abs() < 1e-9 {
                    pq_dist_matches += 1;
                }
                if hit.platform_id == q.platform_id {
                    pq_id_matches += 1;
                }
            }
            _ => {}
        }
    }

    // 4. Differential check: findRailsInRadius
    let mut rq_exact = 0usize;
    for q in &golden.rail_radius_queries {
        let cnt = sim
            .spatial
            .count_rails_in_radius(Position::new(q.x, q.y, q.z), q.radius);
        if cnt == q.count {
            rq_exact += 1;
        }
    }

    // 5. Differential check: Route pathfinding
    let mut scratch = PathfinderScratch::with_vertices(sim.graph.positions.len());
    let mut rp_both_found = 0usize;
    let mut rp_exact_seq = 0usize;
    let mut rp_exact_seg_cnt = 0usize;
    let mut rp_faster_or_eq = 0usize;
    let mut rp_slower = 0usize;
    for c in &golden.route_path_cases {
        let (Some(&si), Some(&ei)) = (
            sim.world.platform_id_to_idx.get(&c.start_platform_id),
            sim.world.platform_id_to_idx.get(&c.end_platform_id),
        ) else {
            continue;
        };
        let ps = &sim.world.platforms[si];
        let pe = &sim.world.platforms[ei];
        let res = sim.graph.find_path_between_saved_rails(
            &sim.world,
            ps.position1,
            ps.position2,
            pe.position1,
            pe.position2,
            pe.id,
            pe.effective_dwell_time(),
            0,
            ps.transport_mode,
            c.cruising_altitude,
            &mut scratch,
        );
        if c.found {
            if let Some(found) = res {
                rp_both_found += 1;
                if found.segments.len() == c.segment_count {
                    rp_exact_seg_cnt += 1;
                }
                let rust_hex: Vec<String> = found
                    .segments
                    .iter()
                    .map(|seg| Position::hex_id_pair_raw(seg.start_position, seg.end_position))
                    .collect();
                if rust_hex == c.rail_hex_sequence {
                    rp_exact_seq += 1;
                }
                if found.total_time_ms <= c.total_time_ms {
                    rp_faster_or_eq += 1;
                } else {
                    rp_slower += 1;
                }
            }
        } else if res.is_none() {
            rp_exact_seq += 1;
            rp_exact_seg_cnt += 1;
        }
    }

    // 6. Differential check: Simulator deterministic N ticks at the EXACT Java aligned epoch
    let (mut diff_sim, sim_start_millis_exact) = match (golden.sim_now_millis, golden.sim_start_millis) {
        (Some(now_ms), Some(java_start_ms)) => {
            let aligned = sim.world.settings.aligned_last_simulation_millis(now_ms);
            let exact = aligned == java_start_ms;
            let s = if exact {
                Simulator::from_world_at(sim.world.clone(), now_ms)
            } else {
                // Only possible if wall clock crossed the exact saved-time-of-day millisecond between
                // Java's Simulator.<init> and System.currentTimeMillis() right after it.
                Simulator::from_world_with_start_millis(sim.world.clone(), java_start_ms)
            };
            (s, exact)
        }
        (None, Some(java_start_ms)) => (
            Simulator::from_world_with_start_millis(sim.world.clone(), java_start_ms),
            true,
        ),
        (Some(now_ms), None) => (Simulator::from_world_at(sim.world.clone(), now_ms), true),
        (None, None) => (Simulator::from_world(sim.world.clone()), true),
    };
    for _ in 0..golden.sim_tick_count {
        diff_sim.tick(golden.sim_tick_dt_ms);
    }
    let mut rust_veh_map: FxHashMap<(i64, i64), (f64, f64, bool, i64)> = FxHashMap::default();
    let mut rust_total_veh = 0usize;
    for s in &diff_sim.sidings {
        for v in &s.vehicles {
            rust_total_veh += 1;
            rust_veh_map.insert((s.siding_id, v.id), (v.rail_progress, v.speed, v.reversed, v.departure_index));
        }
    }
    let mut matched_by_id = 0usize;
    let mut max_prog_err = 0.0f64;
    let mut max_spd_err = 0.0f64;
    let mut exact_rev_matches = 0usize;
    let mut exact_dep_idx_matches = 0usize;
    let mut dbg_veh_diffs = 0usize;
    let mut exact_within_1e6 = 0usize;
    let mut matched_rust_keys: rustc_hash::FxHashSet<(i64, i64)> = Default::default();
    let mut unmatched_java_vehs: Vec<&JavaVehicleSnap> = Vec::new();
    for jv in &golden.sim_vehicles_after {
        if let Some(&(rp, sp, rev, di)) = rust_veh_map.get(&(jv.siding_id, jv.vehicle_id)) {
            matched_rust_keys.insert((jv.siding_id, jv.vehicle_id));
            matched_by_id += 1;
            let pe = (rp - jv.rail_progress).abs();
            let se = (sp - jv.speed).abs();
            if pe < 1e-6 && se < 1e-6 {
                exact_within_1e6 += 1;
            } else if debug && dbg_veh_diffs < 25 {
                dbg_veh_diffs += 1;
                eprintln!(
                    "[DBG VEH] siding={} veh={} pe={:.6} se={:.6} rust=(prog={:.6},spd={:.6},rev={},di={}) java=(prog={:.6},spd={:.6},rev={},di={})",
                    jv.siding_id, jv.vehicle_id, pe, se, rp, sp, rev, di,
                    jv.rail_progress, jv.speed, jv.reversed, jv.departure_index
                );
            }
            if pe > max_prog_err {
                max_prog_err = pe;
            }
            if se > max_spd_err {
                max_spd_err = se;
            }
            if rev == jv.reversed {
                exact_rev_matches += 1;
            }
            if di == jv.departure_index {
                exact_dep_idx_matches += 1;
            }
        } else {
            unmatched_java_vehs.push(jv);
        }
    }
    // Pair newly spawned vehicles (which get independent random/sequential IDs) by siding + kinematics
    let mut unmatched_rust_vehs: Vec<(i64, f64, f64, bool, i64)> = rust_veh_map
        .iter()
        .filter(|&(k, _)| !matched_rust_keys.contains(k))
        .map(|(&(sid, _), &(rp, sp, rev, di))| (sid, rp, sp, rev, di))
        .collect();
    let mut newly_spawned_matched = 0usize;
    for jv in unmatched_java_vehs {
        if let Some(pos) = unmatched_rust_vehs.iter().position(|&(sid, rp, sp, rev, di)| {
            sid == jv.siding_id
                && di == jv.departure_index
                && rev == jv.reversed
                && (rp - jv.rail_progress).abs() < 1e-6
                && (sp - jv.speed).abs() < 1e-6
        }) {
            let (_, rp, sp, _, _) = unmatched_rust_vehs.swap_remove(pos);
            newly_spawned_matched += 1;
            let pe = (rp - jv.rail_progress).abs();
            let se = (sp - jv.speed).abs();
            if pe > max_prog_err {
                max_prog_err = pe;
            }
            if se > max_spd_err {
                max_spd_err = se;
            }
        }
    }
    if debug {
        eprintln!("[DBG VEH SUMMARY] matched={} within_1e-6={} diffs={}", matched_by_id, exact_within_1e6, matched_by_id - exact_within_1e6);
    }

    // =========================================================================
    // 7. Timed Benchmarks (matching exact Java workloads, with warmup!)
    // =========================================================================
    let cfg = &golden.bench_iterations;

    // 7a. RailMath evaluation (single-threaded & parallel Rayon)
    let eval_samples = cfg.rail_eval_samples_per_rail;
    let mut sink = 0.0f64;
    // Warmup
    for rail in &sim.world.rails {
        let len = rail.rail_math.get_length();
        for s in 0..eval_samples {
            let d = len * (s as f64) / ((eval_samples - 1).max(1) as f64);
            let p = rail.rail_math.get_position(d, false);
            sink += p.x + p.y + p.z;
        }
    }
    let t_rm_st = Instant::now();
    for _ in 0..cfg.rail_eval_passes {
        for rail in &sim.world.rails {
            let len = rail.rail_math.get_length();
            let denom = (eval_samples - 1).max(1) as f64;
            for s in 0..eval_samples {
                let d = len * (s as f64) / denom;
                let p = rail.rail_math.get_position(d, false);
                sink += p.x + p.y + p.z;
                let pr = rail.rail_math.get_position(d, true);
                sink += pr.x + pr.y + pr.z;
            }
        }
    }
    let rail_eval_single_ms = t_rm_st.elapsed().as_secs_f64() * 1000.0;

    let t_rm_par = Instant::now();
    let par_sum: f64 = (0..cfg.rail_eval_passes)
        .map(|_| {
            sim.world
                .rails
                .par_iter()
                .map(|rail| {
                    let len = rail.rail_math.get_length();
                    let denom = (eval_samples - 1).max(1) as f64;
                    let mut acc = 0.0;
                    for s in 0..eval_samples {
                        let d = len * (s as f64) / denom;
                        let p = rail.rail_math.get_position(d, false);
                        let pr = rail.rail_math.get_position(d, true);
                        acc += p.x + p.y + p.z + pr.x + pr.y + pr.z;
                    }
                    acc
                })
                .sum::<f64>()
        })
        .sum();
    sink += par_sum;
    let rail_eval_parallel_ms = t_rm_par.elapsed().as_secs_f64() * 1000.0;

    // 7b. Simulator tick benchmark (fresh clone, warmup 50 ticks, then timed N ticks)
    let mut bench_sim = Simulator::from_world(sim.world.clone());
    for _ in 0..50 {
        bench_sim.tick(cfg.sim_bench_dt_ms);
    }
    let t_sim = Instant::now();
    for _ in 0..cfg.sim_bench_ticks {
        bench_sim.tick(cfg.sim_bench_dt_ms);
    }
    let sim_ticks_ms = t_sim.elapsed().as_secs_f64() * 1000.0;
    sink += bench_sim.active_vehicle_count() as f64;

    // 7c. findClosePlatform benchmark
    let mut pq_acc = 0i64;
    for q in &golden.platform_queries {
        if let Some(h) = sim
            .spatial
            .find_close_platform(Position::new(q.x, q.y, q.z), q.radius)
        {
            pq_acc = pq_acc.wrapping_add(h.platform_id);
        }
    }
    let t_pq = Instant::now();
    for _ in 0..cfg.platform_query_passes {
        for q in &golden.platform_queries {
            if let Some(h) = sim
                .spatial
                .find_close_platform(Position::new(q.x, q.y, q.z), q.radius)
            {
                pq_acc = pq_acc.wrapping_add(h.platform_id);
            }
        }
    }
    let platform_queries_ms = t_pq.elapsed().as_secs_f64() * 1000.0;
    sink += (pq_acc & 0xff) as f64;

    // 7d. findRailsInRadius benchmark
    let mut rq_acc = 0usize;
    for q in &golden.rail_radius_queries {
        rq_acc += sim
            .spatial
            .count_rails_in_radius(Position::new(q.x, q.y, q.z), q.radius);
    }
    let t_rq = Instant::now();
    for _ in 0..cfg.rail_radius_query_passes {
        for q in &golden.rail_radius_queries {
            rq_acc += sim
                .spatial
                .count_rails_in_radius(Position::new(q.x, q.y, q.z), q.radius);
        }
    }
    let rail_radius_queries_ms = t_rq.elapsed().as_secs_f64() * 1000.0;
    sink += (rq_acc & 0xff) as f64;

    // 7e. Pathfinding benchmark (single-threaded & parallel Rayon across route_path_cases)
    let resolved_pairs: Vec<(usize, usize, i64, bool)> = golden
        .route_path_cases
        .iter()
        .filter_map(|c| {
            let &si = sim.world.platform_id_to_idx.get(&c.start_platform_id)?;
            let &ei = sim.world.platform_id_to_idx.get(&c.end_platform_id)?;
            Some((si, ei, c.cruising_altitude, c.found))
        })
        .collect();
    let solvable_pairs: Vec<(usize, usize, i64)> = resolved_pairs
        .iter()
        .filter(|&&(_, _, _, found)| found)
        .map(|&(si, ei, alt, _)| (si, ei, alt))
        .collect();

    // Warmup
    let mut pf_acc = 0usize;
    for &(si, ei, alt, _) in &resolved_pairs {
        let ps = &sim.world.platforms[si];
        let pe = &sim.world.platforms[ei];
        if let Some(f) = sim.graph.find_path_between_saved_rails(
            &sim.world,
            ps.position1,
            ps.position2,
            pe.position1,
            pe.position2,
            pe.id,
            pe.effective_dwell_time(),
            0,
            ps.transport_mode,
            alt,
            &mut scratch,
        ) {
            pf_acc += f.segments.len();
        }
    }

    // Apples-to-apples timing on ONLY the Java-solvable pairs (49 pairs × pathfind_passes)
    let t_pf_solv = Instant::now();
    for _ in 0..cfg.pathfind_passes {
        for &(si, ei, alt) in &solvable_pairs {
            let ps = &sim.world.platforms[si];
            let pe = &sim.world.platforms[ei];
            if let Some(f) = sim.graph.find_path_between_saved_rails(
                &sim.world,
                ps.position1,
                ps.position2,
                pe.position1,
                pe.position2,
                pe.id,
                pe.effective_dwell_time(),
                0,
                ps.transport_mode,
                alt,
                &mut scratch,
            ) {
                pf_acc += f.segments.len();
            }
        }
    }
    let pathfind_solvable_single_ms = t_pf_solv.elapsed().as_secs_f64() * 1000.0;

    let t_pf_st = Instant::now();
    for _ in 0..cfg.pathfind_passes {
        for &(si, ei, alt, _) in &resolved_pairs {
            let ps = &sim.world.platforms[si];
            let pe = &sim.world.platforms[ei];
            if let Some(f) = sim.graph.find_path_between_saved_rails(
                &sim.world,
                ps.position1,
                ps.position2,
                pe.position1,
                pe.position2,
                pe.id,
                pe.effective_dwell_time(),
                0,
                ps.transport_mode,
                alt,
                &mut scratch,
            ) {
                pf_acc += f.segments.len();
            }
        }
    }
    let pathfind_single_ms = t_pf_st.elapsed().as_secs_f64() * 1000.0;

    // Pre-allocate one scratch buffer per Rayon thread outside timed loop
    let n_threads = rayon::current_num_threads().max(1);
    let mut thread_scratches: Vec<PathfinderScratch> = (0..n_threads)
        .map(|_| PathfinderScratch::with_vertices(sim.graph.positions.len()))
        .collect();
    let chunk_size = (resolved_pairs.len() + n_threads - 1) / n_threads;

    let t_pf_par = Instant::now();
    let mut par_pf_acc = 0usize;
    for _ in 0..cfg.pathfind_passes {
        let pass_sum: usize = thread_scratches
            .par_iter_mut()
            .enumerate()
            .map(|(tid, local_scratch)| {
                let start = tid * chunk_size;
                let end = (start + chunk_size).min(resolved_pairs.len());
                if start >= end {
                    return 0;
                }
                let mut local_sum = 0usize;
                for &(si, ei, alt, _) in &resolved_pairs[start..end] {
                    let ps = &sim.world.platforms[si];
                    let pe = &sim.world.platforms[ei];
                    if let Some(f) = sim.graph.find_path_between_saved_rails(
                        &sim.world,
                        ps.position1,
                        ps.position2,
                        pe.position1,
                        pe.position2,
                        pe.id,
                        pe.effective_dwell_time(),
                        0,
                        ps.transport_mode,
                        alt,
                        local_scratch,
                    ) {
                        local_sum += f.segments.len();
                    }
                }
                local_sum
            })
            .sum();
        par_pf_acc += pass_sum;
    }
    let pathfind_parallel_ms = t_pf_par.elapsed().as_secs_f64() * 1000.0;
    sink += ((pf_acc + par_pf_acc) & 0xff) as f64;
    std::hint::black_box(sink);

    let peak_rss_mb = (peak_working_set_bytes() as f64) / (1024.0 * 1024.0);

    let report = FullReport {
        load_report,
        java_counts: golden.world_counts,
        diff: DiffMetrics {
            counts_match,
            sim_start_millis_exact,
            rail_math_rails_checked: rm_checked,
            rail_math_rails_missing: rm_missing,
            rail_math_max_length_err: rm_max_len_err,
            rail_math_points_checked: rm_pts_checked,
            rail_math_max_pos_err: rm_max_pos_err,
            rail_math_non_seam_max_pos_err: rm_non_seam_max_pos_err,
            rail_math_bbox_exact_matches: rm_bbox_exact,
            platform_queries_checked: golden.platform_queries.len(),
            platform_queries_exact_id_matches: pq_id_matches,
            platform_queries_exact_dist_matches: pq_dist_matches,
            rail_radius_queries_checked: golden.rail_radius_queries.len(),
            rail_radius_exact_matches: rq_exact,
            route_paths_checked: golden.route_path_cases.len(),
            route_paths_both_found: rp_both_found,
            route_paths_exact_sequence_matches: rp_exact_seq,
            route_paths_exact_segment_count_matches: rp_exact_seg_cnt,
            route_paths_rust_faster_or_equal_time: rp_faster_or_eq,
            route_paths_rust_slower_time: rp_slower,
            sim_vehicles_java_count: golden.sim_vehicles_after.len(),
            sim_vehicles_rust_count: rust_total_veh,
            sim_vehicles_matched_by_id: matched_by_id,
            sim_vehicles_within_1e6: exact_within_1e6,
            sim_vehicles_newly_spawned_matched: newly_spawned_matched,
            sim_vehicles_max_progress_err: max_prog_err,
            sim_vehicles_max_speed_err: max_spd_err,
            sim_vehicles_exact_reversed_matches: exact_rev_matches,
            sim_vehicles_exact_departure_index_matches: exact_dep_idx_matches,
        },
        bench_config: golden.bench_iterations,
        java_timings: golden.java_timings,
        rust_timings: RustTimings {
            load_and_sync_single_ms,
            load_and_sync_parallel_ms,
            spatial_and_graph_build_ms,
            rail_eval_single_ms,
            rail_eval_parallel_ms,
            sim_ticks_ms,
            platform_queries_ms,
            rail_radius_queries_ms,
            pathfind_single_ms,
            pathfind_solvable_single_ms,
            pathfind_parallel_ms,
            peak_rss_mb,
        },
    };

    let json = serde_json::to_string_pretty(&report).expect("serialize report");
    fs::write(out_path, &json).expect("write report json");
    println!("{}", json);
}
