//! Parallel loader & canonical in-memory graph (`WorldData`) for MTR 4.0.5/4.0.6 saves.

use crate::model::{
    ensure_non_empty, Depot, Lift, PathData, Platform, Rail, Route, Settings, Siding,
    SignalBlockFile, Station,
};
use crate::types::Position;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("I/O error reading {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("decode error in {path}: {source}")]
    Decode {
        path: PathBuf,
        #[source]
        source: crate::msgpack::DecodeError,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CategoryLoadStats {
    pub files_found: usize,
    pub files_decoded: usize,
    pub files_failed: usize,
    pub invalid_filtered: usize,
    pub active_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LoadReport {
    pub stations: CategoryLoadStats,
    pub platforms: CategoryLoadStats,
    pub rails: CategoryLoadStats,
    pub routes: CategoryLoadStats,
    pub depots: CategoryLoadStats,
    pub sidings: CategoryLoadStats,
    pub lifts: CategoryLoadStats,
    pub signal_blocks: CategoryLoadStats,
    pub settings: CategoryLoadStats,
    pub total_files_found: usize,
    pub total_files_decoded: usize,
    pub total_files_failed: usize,
    pub total_vehicles_loaded: usize,
    pub load_time_ms: f64,
    pub sync_time_ms: f64,
}

/// Complete, synced in-memory MTR dimension dataset (analogous to `org.mtr.core.data.Data`).
#[derive(Debug, Clone)]
pub struct WorldData {
    pub stations: Vec<Station>,
    pub platforms: Vec<Platform>,
    pub rails: Vec<Rail>,
    pub routes: Vec<Route>,
    pub depots: Vec<Depot>,
    pub sidings: Vec<Siding>,
    pub lifts: Vec<Lift>,
    pub signal_blocks: Vec<SignalBlockFile>,
    pub settings: Settings,

    // Fast dense-index lookups
    pub station_id_to_idx: FxHashMap<i64, usize>,
    pub platform_id_to_idx: FxHashMap<i64, usize>,
    pub siding_id_to_idx: FxHashMap<i64, usize>,
    pub route_id_to_idx: FxHashMap<i64, usize>,
    pub depot_id_to_idx: FxHashMap<i64, usize>,
    pub lift_id_to_idx: FxHashMap<i64, usize>,
    pub rail_hex_to_idx: FxHashMap<String, usize>,

    /// Canonical `(pos1, pos2) -> rail_idx` (both directions stored).
    pub positions_to_rail: FxHashMap<(Position, Position), usize>,
    /// Adjacency list: `position -> [(neighbor_pos, rail_idx)]` for fast pathfinding & signal BFS.
    pub pos_adjacency: FxHashMap<Position, Vec<(Position, usize)>>,
    /// Per-rail directly connected rails (sharing position1 or position2, excluding self).
    pub rail_connected: Vec<Vec<usize>>,

    /// Airplane runways (matching `Data.runwaysInbound` / `Data.runwaysOutbound`).
    pub runways_inbound: Vec<(Position, usize)>,
    pub runways_outbound: FxHashSet<Position>,

    /// Area ownership mappings.
    pub station_platforms: Vec<Vec<usize>>,
    pub depot_sidings: Vec<Vec<usize>>,
    pub depot_routes: Vec<Vec<usize>>,
    /// Deduplicated ordered list of platform indices per depot (matching `Depot.platformsInRoute`).
    pub depot_platforms_in_route: Vec<Vec<usize>>,
    pub platform_routes: Vec<Vec<usize>>,

    pub load_report: LoadReport,
}

fn collect_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !dir.exists() {
        return out;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Ok(sub) = fs::read_dir(&p) {
                    for sub_entry in sub.flatten() {
                        let sp = sub_entry.path();
                        if sp.is_file() {
                            out.push(sp);
                        }
                    }
                }
            } else if p.is_file() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn load_category<T, F, V>(
    root: &Path,
    subdir: &str,
    decode: F,
    is_valid: V,
    parallel: bool,
) -> (Vec<T>, CategoryLoadStats, Vec<String>)
where
    T: Send,
    F: Fn(&Path, &[u8]) -> std::result::Result<T, crate::msgpack::DecodeError> + Sync,
    V: Fn(&T) -> bool + Sync,
{
    let files = collect_files(&root.join(subdir));
    let files_found = files.len();

    let parse_one = |p: &PathBuf| -> std::result::Result<T, String> {
        let bytes = fs::read(p).map_err(|e| format!("{}: {}", p.display(), e))?;
        ensure_non_empty(&bytes).map_err(|e| format!("{}: {}", p.display(), e))?;
        decode(p, &bytes).map_err(|e| format!("{}: {}", p.display(), e))
    };

    let results: Vec<std::result::Result<T, String>> = if parallel && files_found >= 16 {
        files.par_iter().map(parse_one).collect()
    } else {
        files.iter().map(parse_one).collect()
    };

    let mut items = Vec::with_capacity(files_found);
    let mut errors = Vec::new();
    let mut files_decoded = 0usize;
    let mut invalid_filtered = 0usize;

    for res in results {
        match res {
            Ok(item) => {
                files_decoded += 1;
                if is_valid(&item) {
                    items.push(item);
                } else {
                    invalid_filtered += 1;
                }
            }
            Err(e) => errors.push(e),
        }
    }

    let stats = CategoryLoadStats {
        files_found,
        files_decoded,
        files_failed: errors.len(),
        invalid_filtered,
        active_count: items.len(),
    };
    (items, stats, errors)
}

impl WorldData {
    /// Load an entire MTR dimension folder (e.g. `.../mtr/minecraft/overworld`) and run full `sync()`.
    pub fn load_from_dir(dimension_dir: &Path, parallel: bool) -> std::result::Result<Self, String> {
        let t0 = Instant::now();

        let (stations, st_stats, st_err) = load_category(
            dimension_dir,
            "stations",
            |_, b| Station::decode_msgpack(b),
            Station::is_valid,
            parallel,
        );
        let (platforms, pl_stats, pl_err) = load_category(
            dimension_dir,
            "platforms",
            |_, b| Platform::decode_msgpack(b),
            |_| true,
            parallel,
        );
        let (rails, ra_stats, ra_err) = load_category(
            dimension_dir,
            "rails",
            |_, b| Rail::decode_msgpack(b),
            Rail::is_valid,
            parallel,
        );
        let (routes, ro_stats, ro_err) = load_category(
            dimension_dir,
            "routes",
            |_, b| Route::decode_msgpack(b),
            Route::is_valid,
            parallel,
        );
        let (depots, dp_stats, dp_err) = load_category(
            dimension_dir,
            "depots",
            |_, b| Depot::decode_msgpack(b),
            Depot::is_valid,
            parallel,
        );
        let (sidings, si_stats, si_err) = load_category(
            dimension_dir,
            "sidings",
            |_, b| Siding::decode_msgpack(b),
            |_| true,
            parallel,
        );
        let (lifts, li_stats, li_err) = load_category(
            dimension_dir,
            "lifts",
            |_, b| Lift::decode_msgpack(b),
            Lift::is_valid,
            parallel,
        );
        let (signal_blocks, sb_stats, sb_err) = load_category(
            dimension_dir,
            "signal-blocks",
            |p, b| {
                let id = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_owned();
                SignalBlockFile::decode_msgpack(id, b)
            },
            |_| true,
            parallel,
        );
        let (settings_vec, se_stats, se_err) = load_category(
            dimension_dir,
            "settings",
            |_, b| Settings::decode_msgpack(b),
            |_| true,
            false,
        );

        let all_errors: Vec<String> = st_err
            .into_iter()
            .chain(pl_err)
            .chain(ra_err)
            .chain(ro_err)
            .chain(dp_err)
            .chain(si_err)
            .chain(li_err)
            .chain(sb_err)
            .chain(se_err)
            .collect();

        let load_time_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let total_files_found = st_stats.files_found
            + pl_stats.files_found
            + ra_stats.files_found
            + ro_stats.files_found
            + dp_stats.files_found
            + si_stats.files_found
            + li_stats.files_found
            + sb_stats.files_found
            + se_stats.files_found;
        let total_files_decoded = st_stats.files_decoded
            + pl_stats.files_decoded
            + ra_stats.files_decoded
            + ro_stats.files_decoded
            + dp_stats.files_decoded
            + si_stats.files_decoded
            + li_stats.files_decoded
            + sb_stats.files_decoded
            + se_stats.files_decoded;
        let total_files_failed = all_errors.len();

        if total_files_failed > 0 {
            return Err(format!(
                "Failed to decode {} files (first 5): {:?}",
                total_files_failed,
                &all_errors[..all_errors.len().min(5)]
            ));
        }

        let settings = settings_vec.into_iter().next().unwrap_or_default();

        let mut world = Self {
            stations,
            platforms,
            rails,
            routes,
            depots,
            sidings,
            lifts,
            signal_blocks,
            settings,
            station_id_to_idx: FxHashMap::default(),
            platform_id_to_idx: FxHashMap::default(),
            siding_id_to_idx: FxHashMap::default(),
            route_id_to_idx: FxHashMap::default(),
            depot_id_to_idx: FxHashMap::default(),
            lift_id_to_idx: FxHashMap::default(),
            rail_hex_to_idx: FxHashMap::default(),
            positions_to_rail: FxHashMap::default(),
            pos_adjacency: FxHashMap::default(),
            rail_connected: Vec::new(),
            runways_inbound: Vec::new(),
            runways_outbound: FxHashSet::default(),
            station_platforms: Vec::new(),
            depot_sidings: Vec::new(),
            depot_routes: Vec::new(),
            depot_platforms_in_route: Vec::new(),
            platform_routes: Vec::new(),
            load_report: LoadReport {
                stations: st_stats,
                platforms: pl_stats,
                rails: ra_stats,
                routes: ro_stats,
                depots: dp_stats,
                sidings: si_stats,
                lifts: li_stats,
                signal_blocks: sb_stats,
                settings: se_stats,
                total_files_found,
                total_files_decoded,
                total_files_failed,
                total_vehicles_loaded: 0,
                load_time_ms,
                sync_time_ms: 0.0,
            },
        };

        let t_sync = Instant::now();
        world.sync();
        world.load_report.sync_time_ms = t_sync.elapsed().as_secs_f64() * 1000.0;
        world.load_report.platforms.active_count = world.platforms.len();
        world.load_report.sidings.active_count = world.sidings.len();
        world.load_report.total_vehicles_loaded =
            world.sidings.iter().map(|s| s.vehicles.len()).sum();

        Ok(world)
    }

    /// Mirrors `org.mtr.core.data.Data.sync()` + `PathData.writePathCache`.
    pub fn sync(&mut self) {
        // 1. Rail position maps & adjacency
        self.positions_to_rail.clear();
        self.pos_adjacency.clear();
        self.rail_hex_to_idx.clear();
        self.positions_to_rail.reserve(self.rails.len() * 2);
        self.rail_hex_to_idx.reserve(self.rails.len());

        for (idx, rail) in self.rails.iter().enumerate() {
            self.positions_to_rail
                .insert((rail.position1, rail.position2), idx);
            self.positions_to_rail
                .insert((rail.position2, rail.position1), idx);
            self.rail_hex_to_idx.insert(rail.hex_id(), idx);
        }

        // Build adjacency list from deduplicated positions_to_rail so duplicate pairs cannot double-add
        for (&(p1, p2), &rail_idx) in &self.positions_to_rail {
            self.pos_adjacency.entry(p1).or_default().push((p2, rail_idx));
        }
        // Sort adjacency entries deterministically by neighbor Position for reproducible traversal
        for neighbors in self.pos_adjacency.values_mut() {
            neighbors.sort_unstable_by_key(|&(pos, _)| pos);
        }

        // 2. Per-rail connected rail list (used for signal-color flood fill)
        self.rail_connected = vec![Vec::new(); self.rails.len()];
        for (idx, rail) in self.rails.iter().enumerate() {
            let mut conn = Vec::new();
            if let Some(adj1) = self.pos_adjacency.get(&rail.position1) {
                for &(_, other_idx) in adj1 {
                    if other_idx != idx && !conn.contains(&other_idx) {
                        conn.push(other_idx);
                    }
                }
            }
            if let Some(adj2) = self.pos_adjacency.get(&rail.position2) {
                for &(_, other_idx) in adj2 {
                    if other_idx != idx && !conn.contains(&other_idx) {
                        conn.push(other_idx);
                    }
                }
            }
            self.rail_connected[idx] = conn;
        }

        // 3. Runways for airplanes
        self.runways_inbound.clear();
        self.runways_outbound.clear();
        for (idx, rail) in self.rails.iter().enumerate() {
            if rail.can_connect_remotely {
                let deg1 = self.pos_adjacency.get(&rail.position1).map_or(0, Vec::len);
                let deg2 = self.pos_adjacency.get(&rail.position2).map_or(0, Vec::len);
                if rail.speed_limit1_m_per_ms > 0.0 {
                    if deg1 == 1 {
                        self.runways_inbound.push((rail.position1, idx));
                    }
                    if deg2 == 1 {
                        self.runways_outbound.insert(rail.position2);
                    }
                }
                if rail.speed_limit2_m_per_ms > 0.0 {
                    if deg2 == 1 {
                        self.runways_inbound.push((rail.position2, idx));
                    }
                    if deg1 == 1 {
                        self.runways_outbound.insert(rail.position1);
                    }
                }
            }
        }

        // 4. Filter invalid platforms & sidings (matching Simulator.sync())
        let pos_to_rail = &self.positions_to_rail;
        let rails = &self.rails;
        let pre_platforms = self.platforms.len();
        self.platforms.retain(|p| {
            pos_to_rail
                .get(&(p.position1, p.position2))
                .map_or(false, |&ri| rails[ri].is_platform)
        });
        self.load_report.platforms.invalid_filtered += pre_platforms - self.platforms.len();

        let pre_sidings = self.sidings.len();
        self.sidings.retain(|s| {
            pos_to_rail
                .get(&(s.position1, s.position2))
                .map_or(false, |&ri| rails[ri].is_siding)
        });
        self.load_report.sidings.invalid_filtered += pre_sidings - self.sidings.len();

        // 5. Build ID maps
        self.station_id_to_idx.clear();
        for (i, s) in self.stations.iter().enumerate() {
            self.station_id_to_idx.insert(s.id, i);
        }
        self.platform_id_to_idx.clear();
        for (i, p) in self.platforms.iter().enumerate() {
            self.platform_id_to_idx.insert(p.id, i);
        }
        self.siding_id_to_idx.clear();
        for (i, s) in self.sidings.iter().enumerate() {
            self.siding_id_to_idx.insert(s.id, i);
        }
        self.route_id_to_idx.clear();
        for (i, r) in self.routes.iter().enumerate() {
            self.route_id_to_idx.insert(r.id, i);
        }
        self.depot_id_to_idx.clear();
        for (i, d) in self.depots.iter().enumerate() {
            self.depot_id_to_idx.insert(d.id, i);
        }
        self.lift_id_to_idx.clear();
        for (i, l) in self.lifts.iter().enumerate() {
            self.lift_id_to_idx.insert(l.id, i);
        }

        // 6. Map platforms -> stations & rails
        self.station_platforms = vec![Vec::new(); self.stations.len()];
        for (pi, plat) in self.platforms.iter_mut().enumerate() {
            plat.rail_idx = self.positions_to_rail.get(&(plat.position1, plat.position2)).copied();
            plat.station_idx = None;
            let mid = plat.mid_position();
            for (si, st) in self.stations.iter().enumerate() {
                if st.transport_mode == plat.transport_mode && st.in_area(mid, 0.0) {
                    plat.station_idx = Some(si);
                    self.station_platforms[si].push(pi);
                    break;
                }
            }
        }

        // 7. Map sidings -> depots & rails
        self.depot_sidings = vec![Vec::new(); self.depots.len()];
        for (si, siding) in self.sidings.iter_mut().enumerate() {
            siding.rail_idx = self
                .positions_to_rail
                .get(&(siding.position1, siding.position2))
                .copied();
            siding.depot_idx = None;
            let mid = siding.mid_position();
            for (di, dep) in self.depots.iter().enumerate() {
                if dep.transport_mode == siding.transport_mode && dep.in_area(mid, 0.0) {
                    siding.depot_idx = Some(di);
                    self.depot_sidings[di].push(si);
                    break;
                }
            }
        }

        // 8. Route -> platforms & platform -> routes
        self.platform_routes = vec![Vec::new(); self.platforms.len()];
        for (ri, route) in self.routes.iter_mut().enumerate() {
            route
                .route_platform_data
                .retain(|rpd| self.platform_id_to_idx.contains_key(&rpd.platform_id));
            for rpd in &route.route_platform_data {
                if let Some(&pi) = self.platform_id_to_idx.get(&rpd.platform_id) {
                    if !self.platform_routes[pi].contains(&ri) {
                        self.platform_routes[pi].push(ri);
                    }
                }
            }
        }

        // 9. Depot -> routes & deduplicated platforms_in_route
        self.depot_routes = vec![Vec::new(); self.depots.len()];
        self.depot_platforms_in_route = vec![Vec::new(); self.depots.len()];
        for (di, depot) in self.depots.iter().enumerate() {
            let mut prev_pid = 0i64;
            for &rid in &depot.route_ids {
                if let Some(&r_idx) = self.route_id_to_idx.get(&rid) {
                    self.depot_routes[di].push(r_idx);
                    for rpd in &self.routes[r_idx].route_platform_data {
                        if rpd.platform_id != prev_pid {
                            if let Some(&pi) = self.platform_id_to_idx.get(&rpd.platform_id) {
                                self.depot_platforms_in_route[di].push(pi);
                                prev_pid = rpd.platform_id;
                            }
                        }
                    }
                }
            }
        }

        // 10. Resolve PathData rail_idx & speed_limit caches for all depots and sidings
        let pos_map = &self.positions_to_rail;
        let all_rails = &self.rails;
        for depot in &mut self.depots {
            let default_spd = depot.transport_mode.default_speed_kmh();
            resolve_path_cache(&mut depot.path, pos_map, all_rails, default_spd);
        }
        for siding in &mut self.sidings {
            let default_spd = siding.transport_mode.default_speed_kmh();
            resolve_path_cache(&mut siding.path_siding_to_main, pos_map, all_rails, default_spd);
            resolve_path_cache(&mut siding.path_main_to_siding, pos_map, all_rails, default_spd);
        }
    }

    #[inline]
    pub fn get_rail_between(&self, p1: Position, p2: Position) -> Option<(usize, &Rail)> {
        self.positions_to_rail
            .get(&(p1, p2))
            .map(|&idx| (idx, &self.rails[idx]))
    }
}

/// Mirrors `PathData.writePathCache` + `PathData.getRailSpeed`.
pub fn resolve_path_cache(
    path: &mut [PathData],
    positions_to_rail: &FxHashMap<(Position, Position), usize>,
    rails: &[Rail],
    default_speed_kmh: i64,
) {
    for pd in path.iter_mut() {
        pd.rail_idx = positions_to_rail
            .get(&(pd.start_position, pd.end_position))
            .copied();
        if let Some(ri) = pd.rail_idx {
            pd.cached_rail_length = rails[ri].rail_math.get_length();
        } else {
            // Match PathData.defaultRail() for virtual airplane cruising segments
            let angle_diff_deg = ((pd.end_position.z - pd.start_position.z) as f64)
                .atan2((pd.end_position.x - pd.start_position.x) as f64)
                .to_degrees() as f32;
            let a1_deg = pd.start_angle.angle_degrees();
            let a2_deg = pd.end_angle.angle_degrees();
            let a1 = crate::types::Angle::from_angle(
                a1_deg + if crate::types::Angle::similar_facing_deg(angle_diff_deg, a1_deg) { 0.0 } else { 180.0 },
            );
            let a2 = crate::types::Angle::from_angle(
                a2_deg + if crate::types::Angle::similar_facing_deg(angle_diff_deg, a2_deg) { 0.0 } else { 180.0 },
            );
            let rev = pd.start_position > pd.end_position;
            let rm = if rev {
                crate::rail_math::RailMath::new(
                    pd.end_position,
                    a2,
                    pd.start_position,
                    a1,
                    crate::types::RailShape::Quadratic,
                    0.0,
                )
            } else {
                crate::rail_math::RailMath::new(
                    pd.start_position,
                    a1,
                    pd.end_position,
                    a2,
                    crate::types::RailShape::Quadratic,
                    0.0,
                )
            };
            let len = rm.get_length();
            pd.cached_rail_length = if len > 0.0 {
                len
            } else {
                (pd.end_distance - pd.start_distance).max(0.0)
            };
        }
    }

    let n = path.len();
    let mut resolved_speeds = vec![default_speed_kmh; n];
    for i in 0..n {
        let max_off = i.max(n - i - 1);
        let mut found = None;
        'outer: for offset in 0..=max_off {
            for sign in [-1isize, 1isize] {
                let raw_idx = i as isize + sign * (offset as isize);
                // Match Java Utilities.getElement(list, index): wraps negative indices in [-n, -1]
                let idx = if raw_idx >= n as isize || raw_idx < -(n as isize) {
                    break;
                } else if raw_idx < 0 {
                    (n as isize + raw_idx) as usize
                } else {
                    raw_idx as usize
                };
                let pd = &path[idx];
                let can_accel = pd
                    .rail_idx
                    .map_or(true, |ri| rails[ri].can_accelerate);
                if can_accel {
                    let spd = pd.rail_idx.map_or_else(
                        || {
                            if pd.speed_limit == 0 {
                                300
                            } else {
                                pd.speed_limit
                            }
                        },
                        |ri| rails[ri].get_speed_limit_kmh_rev(pd.reverse_positions),
                    );
                    found = Some(spd);
                    break 'outer;
                }
                if offset == 0 {
                    break;
                }
            }
        }
        resolved_speeds[i] = found.unwrap_or(default_speed_kmh);
    }

    for (pd, spd) in path.iter_mut().zip(resolved_speeds) {
        pd.speed_limit = spd;
    }
}
