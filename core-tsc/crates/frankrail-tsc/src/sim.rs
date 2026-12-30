//! Full MTR 4.0.5/4.0.6 Siding, Vehicle, Signal, and Lift simulation engine.
//!
//! Uses dense `rail_idx`-indexed occupancy tables with dirty-list clearing (O(active trains)
//! instead of Java's nested `Object2ObjectAVLTreeMap` allocations), exact MTR vehicle
//! kinematics, signal-block reservation, and optional Rayon parallel kinematic evaluation.

use crate::loader::WorldData;
use crate::model::{
    round_acceleration, round_rail_length, total_vehicle_length, PathData,
    VehicleRecord, ACCELERATION_DEFAULT, MAX_ACCELERATION,
};
use crate::pathfinder::{overlapping_paths, RailGraph};
use crate::signal::{BlockReservation, SignalTracker};
use crate::spatial::SpatialIndex;
use crate::types::{
    binary_search_conditional, circular_difference_i64, clamp_safe_f64, is_intersecting,
    kmh_to_m_per_ms, Position, TransportMode, Vector, HOURS_PER_DAY, MILLIS_PER_DAY,
    MILLIS_PER_HOUR, MILLIS_PER_SECOND,
};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

const POWER_LEVEL_RATIO: i64 = 5;
const MAX_POWER_LEVEL: i64 = 7;
const DOOR_MOVE_TIME: i64 = 3200;
const DOOR_DELAY: i64 = 1000;
const CONTINUOUS_MOVEMENT_FREQUENCY: i64 = 8000;
const FREQUENCY_BASE_MILLIS: i64 = 4 * MILLIS_PER_HOUR;
const DEFAULT_GAME_MILLIS_PER_DAY: i64 = 20 * 60 * MILLIS_PER_SECOND;

/// Blocked vehicle segment on a rail `(start_dist, end_dist, vehicle_id)`.
#[derive(Debug, Clone, Copy)]
pub struct BlockedSegment {
    pub start: f64,
    pub end: f64,
    pub vehicle_id: i64,
}

/// Dense, zero-alloc vehicle occupancy table for one tick slot of one `TransportMode`.
#[derive(Debug, Clone)]
pub struct OccupancySlot {
    by_rail: Vec<SmallVec<[BlockedSegment; 2]>>,
    dirty_rails: Vec<usize>,
    /// Fallback for virtual non-rail segments (e.g. airplane cruising arcs).
    virtual_segs: FxHashMap<(Position, Position), SmallVec<[BlockedSegment; 2]>>,
}

impl OccupancySlot {
    pub fn new(num_rails: usize) -> Self {
        Self {
            by_rail: vec![SmallVec::new(); num_rails],
            dirty_rails: Vec::with_capacity(256),
            virtual_segs: FxHashMap::default(),
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        for &ri in &self.dirty_rails {
            self.by_rail[ri].clear();
        }
        self.dirty_rails.clear();
        if !self.virtual_segs.is_empty() {
            self.virtual_segs.clear();
        }
    }

    #[inline]
    pub fn add_rail_segment(&mut self, rail_idx: usize, start: f64, end: f64, vehicle_id: i64) {
        let slot = &mut self.by_rail[rail_idx];
        if slot.is_empty() {
            self.dirty_rails.push(rail_idx);
        }
        slot.push(BlockedSegment {
            start,
            end,
            vehicle_id,
        });
    }

    #[inline]
    pub fn add_virtual_segment(
        &mut self,
        p1: Position,
        p2: Position,
        start: f64,
        end: f64,
        vehicle_id: i64,
    ) {
        self.virtual_segs
            .entry((p1, p2))
            .or_default()
            .push(BlockedSegment {
                start,
                end,
                vehicle_id,
            });
    }

    #[inline]
    pub fn closest_overlap(
        &self,
        rail_idx: Option<usize>,
        p1: Position,
        p2: Position,
        start: f64,
        end: f64,
        reverse_positions: bool,
        vehicle_id: i64,
    ) -> f64 {
        let segs: &[BlockedSegment] = match rail_idx {
            Some(ri) => &self.by_rail[ri],
            None => match self.virtual_segs.get(&(p1, p2)) {
                Some(v) => v,
                None => return -1.0,
            },
        };
        if segs.is_empty() {
            return -1.0;
        }
        let mut min_overlap = f64::MAX;
        let mut found = false;
        for seg in segs {
            if seg.vehicle_id != vehicle_id && is_intersecting(start, end, seg.start, seg.end) {
                let ov = if reverse_positions {
                    (end - seg.end).max(0.0)
                } else {
                    (seg.start - start).max(0.0)
                };
                if ov < min_overlap {
                    min_overlap = ov;
                }
                found = true;
            }
        }
        if found {
            min_overlap
        } else {
            -1.0
        }
    }
}

/// Time-segment entry matching `Siding.TimeSegment` for timetable deviation calculations.
#[derive(Debug, Clone, Copy)]
pub struct TimeSegment {
    pub start_rail_progress: f64,
    pub start_speed: f64,
    pub start_time: f64,
    pub speed_change: i32,
    pub acceleration: f64,
    pub deceleration: f64,
}

impl TimeSegment {
    #[inline]
    pub fn get_time_along_route(&self, rail_progress: f64) -> f64 {
        let dist = rail_progress - self.start_rail_progress;
        if self.speed_change == 0 {
            self.start_time + dist / self.start_speed
        } else {
            let total_accel = (self.speed_change as f64)
                * if self.speed_change > 0 {
                    self.acceleration
                } else {
                    self.deceleration
                };
            let end_speed_sq = 2.0 * total_accel * dist + self.start_speed * self.start_speed;
            if end_speed_sq < 0.0 {
                -1.0
            } else if dist == 0.0 {
                self.start_time
            } else {
                self.start_time + (end_speed_sq.sqrt() - self.start_speed) / total_accel
            }
        }
    }
}

/// Shared path/kinematics specification for all vehicles dispatched by one `Siding`.
#[derive(Debug, Clone)]
pub struct SidingRuntime {
    pub siding_idx: usize,
    pub siding_id: i64,
    pub depot_idx: Option<usize>,
    pub transport_mode: TransportMode,
    pub rail_length: f64,
    pub total_vehicle_length: f64,
    pub default_position: f64,
    pub total_distance: f64,
    pub repeat_index1: usize,
    pub repeat_index2: usize,
    pub repeat_infinitely: bool,
    pub acceleration: f64,
    pub deceleration: f64,
    pub max_vehicles: i64,
    pub is_manual: bool,
    pub is_unlimited: bool,
    pub delayed_speed_increase_pct: i64,
    pub delayed_reduce_dwell_pct: i64,
    pub early_increase_dwell: bool,
    pub max_manual_speed: f64,
    pub path_siding_to_main_len: usize,
    pub path: Vec<PathData>,
    pub time_segments: Vec<TimeSegment>,
    pub time_offset_for_repeating: f64,
    pub departures: Vec<i64>,
    pub repeat_departures: i64,
    pub depot_use_real_time: bool,
    pub depot_siding_count: usize,
    pub has_vehicle_cars: bool,
    pub vehicles: Vec<SimVehicle>,
}

/// Live simulated vehicle state matching `org.mtr.core.data.Vehicle`.
#[derive(Debug, Clone)]
pub struct SimVehicle {
    pub id: i64,
    pub speed: f64,
    pub rail_progress: f64,
    pub elapsed_dwell_time: i64,
    pub next_stopping_index_ato: usize,
    pub next_stopping_index_manual: usize,
    pub reversed: bool,
    pub departure_index: i64,
    pub siding_departure_time: i64,
    pub stopping_cooldown: i64,
    pub deviation: i64,
    pub deviation_speed_adjustment: f64,
    pub door_cooldown: i64,
    pub door_target: bool,
    pub stopping_point: f64,
    pub speed_target: f64,
    pub power_level: i64,
}

impl SimVehicle {
    fn from_record(rec: &VehicleRecord) -> Self {
        Self {
            id: rec.id,
            speed: rec.speed,
            rail_progress: rec.rail_progress,
            elapsed_dwell_time: rec.elapsed_dwell_time,
            next_stopping_index_ato: rec.next_stopping_index_ato.max(0) as usize,
            next_stopping_index_manual: rec.next_stopping_index_manual.max(0) as usize,
            reversed: rec.reversed,
            departure_index: rec.departure_index,
            siding_departure_time: rec.siding_departure_time,
            stopping_cooldown: 0,
            deviation: 0,
            deviation_speed_adjustment: 0.0,
            door_cooldown: 0,
            door_target: false,
            stopping_point: 0.0,
            speed_target: 0.0,
            power_level: 0,
        }
    }

    fn new_in_depot(id: i64, default_position: f64) -> Self {
        Self {
            id,
            speed: 0.0,
            rail_progress: default_position,
            elapsed_dwell_time: 0,
            next_stopping_index_ato: 0,
            next_stopping_index_manual: 0,
            reversed: false,
            departure_index: -1,
            siding_departure_time: -1,
            stopping_cooldown: 0,
            deviation: 0,
            deviation_speed_adjustment: 0.0,
            door_cooldown: 0,
            door_target: false,
            stopping_point: 0.0,
            speed_target: 0.0,
            power_level: 0,
        }
    }

    #[inline]
    pub fn is_on_route(&self, default_position: f64) -> bool {
        self.rail_progress > default_position
    }

    #[inline]
    pub fn close_to_depot(&self, default_position: f64, total_len: f64, rail_len: f64) -> bool {
        !self.is_on_route(default_position) || self.rail_progress < total_len + rail_len
    }
}

/// Complete high-performance Rust TSC Simulator.
pub struct Simulator {
    pub world: WorldData,
    pub spatial: SpatialIndex,
    pub graph: RailGraph,
    pub signals: SignalTracker,
    pub sidings: Vec<SidingRuntime>,
    /// 5 transport modes × 2 tick slots (`[0]` = previous tick, `[1]` = current tick).
    pub vehicle_positions: [[OccupancySlot; 2]; 5],
    pub current_millis: i64,
    pub last_millis: i64,
    pub game_millis: i64,
    pub game_millis_per_day: i64,
    pub is_time_moving: bool,
    pub last_set_game_millis_midnight: i64,
    next_spawn_id: i64,
}

impl Simulator {
    /// Build and initialize a full `Simulator` from a loaded `WorldData` (matching `new Simulator(...)`),
    /// aligning `current_millis` to the current wall-clock day via `Settings::get_last_simulation_millis()`.
    pub fn from_world(world: WorldData) -> Self {
        let start_millis = world.settings.get_last_simulation_millis();
        Self::from_world_with_start_millis(world, start_millis)
    }

    /// Build and initialize a `Simulator` using an explicit reference Unix epoch timestamp `now_millis`
    /// for `Settings::aligned_last_simulation_millis(now_millis)` (deterministic testing across days).
    pub fn from_world_at(world: WorldData, now_millis: i64) -> Self {
        let start_millis = world.settings.aligned_last_simulation_millis(now_millis);
        Self::from_world_with_start_millis(world, start_millis)
    }

    /// Build and initialize a `Simulator` with an explicit already-aligned initial `current_millis`.
    pub fn from_world_with_start_millis(world: WorldData, current_millis: i64) -> Self {
        let spatial = SpatialIndex::build(&world);
        let graph = RailGraph::build(&world);
        let num_rails = world.rails.len();
        let signals = SignalTracker::new(num_rails);
        let vehicle_positions = [
            [OccupancySlot::new(num_rails), OccupancySlot::new(num_rails)],
            [OccupancySlot::new(num_rails), OccupancySlot::new(num_rails)],
            [OccupancySlot::new(num_rails), OccupancySlot::new(num_rails)],
            [OccupancySlot::new(num_rails), OccupancySlot::new(num_rails)],
            [OccupancySlot::new(num_rails), OccupancySlot::new(num_rails)],
        ];

        let mut sim = Self {
            world,
            spatial,
            graph,
            signals,
            sidings: Vec::new(),
            vehicle_positions,
            current_millis,
            last_millis: current_millis,
            game_millis: 0,
            game_millis_per_day: DEFAULT_GAME_MILLIS_PER_DAY,
            is_time_moving: false,
            last_set_game_millis_midnight: 0,
            next_spawn_id: 0x5A00_0000_0000_0001_i64,
        };

        sim.init_sidings_and_departures();
        sim.init_vehicle_positions();
        sim
    }

    fn init_sidings_and_departures(&mut self) {
        let mut runtimes = Vec::with_capacity(self.world.sidings.len());

        for (s_idx, s) in self.world.sidings.iter().enumerate() {
            let depot = s.depot_idx.map(|di| &self.world.depots[di]);
            let rail_len_rounded = round_rail_length(s.rail_length);
            let total_veh_len = total_vehicle_length(&s.vehicle_cars);
            let default_pos = (rail_len_rounded + total_veh_len) / 2.0;
            let accel = if s.transport_mode.continuous_movement() {
                MAX_ACCELERATION
            } else {
                round_acceleration(s.acceleration)
            };
            let decel = if s.transport_mode.continuous_movement() {
                MAX_ACCELERATION
            } else {
                round_acceleration(s.deceleration)
            };

            let default_path_data = s.rail_idx.map(|ri| {
                let rail = &self.world.rails[ri];
                let len = rail.rail_math.get_length();
                PathData::new(
                    s.id,
                    1,
                    -1,
                    0.0,
                    len,
                    s.position1,
                    rail.get_start_angle(s.position1),
                    s.position2,
                    rail.get_start_angle(s.position2),
                    Some(ri),
                    len,
                    rail.get_speed_limit_kmh_rev(s.position1 > s.position2),
                )
            });

            let mut path_s2m = s.path_siding_to_main.clone();
            let mut path_main = depot.map(|d| d.path.clone()).unwrap_or_default();
            let mut path_m2s = s.path_main_to_siding.clone();
            let repeat_inf = depot.map_or(false, |d| d.repeat_infinitely);

            let mut time_segments = Vec::new();
            let mut time_offset_for_repeating = 0.0;

            if path_s2m.is_empty()
                || depot.is_none()
                || path_main.is_empty()
                || (!repeat_inf && path_m2s.is_empty())
            {
                path_s2m.clear();
                path_main.clear();
                path_m2s.clear();
            } else {
                let overlapping_from_repeating = overlapping_paths(&path_main, &path_main);
                if overlapping_paths(&path_s2m, &path_main) {
                    let first = path_main.remove(0);
                    if repeat_inf && !overlapping_from_repeating {
                        path_main.push(first);
                    }
                } else if repeat_inf && overlapping_from_repeating {
                    let first = path_main.remove(0);
                    path_s2m.push(first);
                }
                if overlapping_paths(&path_main, &path_m2s) {
                    path_m2s.remove(0);
                }

                generate_path_distances(&mut path_s2m, 0.0);
                let after_s2m = path_s2m.last().map_or(0.0, |p| p.end_distance);
                generate_path_distances(&mut path_main, after_s2m);
                let after_main = path_main.last().map_or(after_s2m, |p| p.end_distance);
                generate_path_distances(&mut path_m2s, after_main);

                let mut combined =
                    Vec::with_capacity(path_s2m.len() + path_main.len() + path_m2s.len());
                combined.extend(path_s2m.iter().cloned());
                combined.extend(path_main.iter().cloned());
                combined.extend(path_m2s.iter().cloned());

                compute_time_segments(
                    &combined,
                    path_s2m.len(),
                    s.rail_length,
                    total_veh_len,
                    accel,
                    decel,
                    &mut time_segments,
                    &mut time_offset_for_repeating,
                );
            }

            // Build VehicleExtraData path (matching VehicleExtraData.createPathData)
            let mut full_path = Vec::new();
            if path_s2m.is_empty()
                || path_main.is_empty()
                || (!repeat_inf && path_m2s.is_empty())
            {
                if let Some(dpd) = default_path_data {
                    full_path.push(dpd);
                }
            } else {
                full_path.extend(path_s2m.iter().cloned());
                full_path.extend(path_main.iter().cloned());
                if repeat_inf {
                    let last_end = path_main.last().map_or(0.0, |p| p.end_distance);
                    full_path.push(PathData::new(
                        0,
                        0,
                        0,
                        last_end,
                        f64::MAX,
                        Position::default(),
                        crate::types::Angle::E,
                        Position::default(),
                        crate::types::Angle::E,
                        None,
                        0.0,
                        0,
                    ));
                } else {
                    full_path.extend(path_m2s.iter().cloned());
                }
            }

            let repeat_index1 = path_s2m.len();
            let repeat_index2 = if repeat_inf {
                repeat_index1 + path_main.len()
            } else {
                0
            };
            let total_distance = if full_path.is_empty() {
                0.0
            } else if repeat_inf && repeat_index2 < full_path.len() {
                full_path[repeat_index2].start_distance
            } else {
                full_path.last().unwrap().end_distance
            };

            let vehicles = if depot.is_some() && !full_path.is_empty() {
                s.vehicles
                    .iter()
                    .map(|rec| {
                        let mut v = SimVehicle::from_record(rec);
                        // Preserve exact equality invariant with persisted platform stop nodes
                        // across tiny (~1e-11) libm vs Java FdLibm cumulative rail length ULPs.
                        if v.speed == 0.0 {
                            for pd in &full_path {
                                if (v.rail_progress - pd.start_distance).abs() < 1e-6 {
                                    v.rail_progress = pd.start_distance;
                                    break;
                                }
                            }
                        }
                        v
                    })
                    .collect()
            } else {
                Vec::new()
            };

            let depot_use_real_time = depot.map_or(false, |d| d.use_real_time);
            let depot_siding_count = s
                .depot_idx
                .map_or(0, |di| self.world.depot_sidings[di].len());

            runtimes.push(SidingRuntime {
                siding_idx: s_idx,
                siding_id: s.id,
                depot_idx: s.depot_idx,
                transport_mode: s.transport_mode,
                rail_length: rail_len_rounded,
                total_vehicle_length: total_veh_len,
                default_position: default_pos,
                total_distance,
                repeat_index1,
                repeat_index2,
                repeat_infinitely: repeat_inf,
                acceleration: accel,
                deceleration: decel,
                max_vehicles: s.max_vehicles,
                is_manual: s.is_manual(),
                is_unlimited: s.is_unlimited(),
                delayed_speed_increase_pct: s.delayed_vehicle_speed_increase_pct,
                delayed_reduce_dwell_pct: s.delayed_vehicle_reduce_dwell_pct,
                early_increase_dwell: s.early_vehicle_increase_dwell,
                max_manual_speed: s.max_manual_speed.max(kmh_to_m_per_ms(1.0)),
                path_siding_to_main_len: path_s2m.len(),
                path: full_path,
                time_segments,
                time_offset_for_repeating,
                departures: Vec::new(),
                repeat_departures: 1,
                depot_use_real_time,
                depot_siding_count,
                has_vehicle_cars: !s.vehicle_cars.is_empty(),
                vehicles,
            });
        }

        // Generate departures per depot identically to Depot.generatePlatformDirectionsAndWriteDeparturesToSidings
        for (di, depot) in self.world.depots.iter().enumerate() {
            let mut siding_indices = self.world.depot_sidings[di].clone();
            if siding_indices.is_empty() {
                continue;
            }
            // Sort sidings deterministically matching SavedRailBase.compareTo
            siding_indices.sort_by(|&a, &b| compare_sidings(&self.world.sidings[a], &self.world.sidings[b]));

            let mut departures: Vec<i64> = Vec::new();
            let mut repeat_interval_millis = 0i64;
            let mut repeat_departures = 1i64;

            if depot.transport_mode.continuous_movement() {
                for i in 0..siding_indices.len() {
                    departures.push((i as i64) * CONTINUOUS_MOVEMENT_FREQUENCY);
                }
            } else if depot.use_real_time {
                departures.extend_from_slice(&depot.real_time_departures);
            } else {
                repeat_interval_millis = self.game_millis_per_day;
                let highest_journey = siding_indices
                    .iter()
                    .map(|&si| get_journey_time(&runtimes[si].time_segments))
                    .max()
                    .unwrap_or(0);
                repeat_departures = if self.game_millis_per_day <= 0 || highest_journey == 0 {
                    1
                } else {
                    ((highest_journey as f64) / (self.game_millis_per_day as f64)).ceil() as i64
                };
                let mut last_dep = i64::MIN / 2;
                let game_hour = self.get_game_hour();
                let midnight = self.get_millis_of_game_midnight();

                for hour in 0..HOURS_PER_DAY {
                    let freq_hour = if self.is_time_moving { hour } else { game_hour };
                    let freq = depot.frequencies.get(freq_hour as usize).copied().unwrap_or(0);
                    if freq <= 0 {
                        continue;
                    }
                    let interval_ms = FREQUENCY_BASE_MILLIS / freq;
                    let hour_min = MILLIS_PER_HOUR * hour;
                    let hour_max = MILLIS_PER_HOUR * (hour + 1);
                    loop {
                        let new_dep = hour_min.max(last_dep.saturating_add(interval_ms));
                        if new_dep < hour_max {
                            let sim_ms = if self.game_millis_per_day <= 0 {
                                self.current_millis
                            } else {
                                midnight
                                    + new_dep.rem_euclid(MILLIS_PER_DAY) * self.game_millis_per_day
                                        / MILLIS_PER_DAY
                            };
                            departures.push(sim_ms);
                            last_dep = new_dep;
                        } else {
                            break;
                        }
                    }
                }
            }

            departures.sort_unstable();
            let mut temp_returns: Vec<Vec<i64>> = siding_indices
                .iter()
                .map(|&si| {
                    let m = runtimes[si].max_vehicles.max(0) as usize;
                    vec![0i64; m]
                })
                .collect();
            for &si in &siding_indices {
                runtimes[si].departures.clear();
                runtimes[si].repeat_departures = repeat_departures;
            }

            let mut siding_cursor = 0usize;
            for rep in 0..repeat_departures {
                for &dep in &departures {
                    let abs_dep = dep + repeat_interval_millis * rep;
                    for j in 0..siding_indices.len() {
                        let slot = (siding_cursor + j) % siding_indices.len();
                        let si = siding_indices[slot];
                        let rt = &mut runtimes[si];
                        let added = if rt.is_manual {
                            false
                        } else if rt.is_unlimited {
                            rt.departures.push(abs_dep);
                            true
                        } else if !rt.time_segments.is_empty() {
                            let jt = get_journey_time(&rt.time_segments);
                            let mut ok = false;
                            for rtime in &mut temp_returns[slot] {
                                if abs_dep >= *rtime {
                                    rt.departures.push(abs_dep);
                                    *rtime = if rt.repeat_infinitely {
                                        i64::MAX
                                    } else {
                                        abs_dep.saturating_add(jt)
                                    };
                                    ok = true;
                                    break;
                                }
                            }
                            ok
                        } else {
                            false
                        };
                        if added {
                            siding_cursor += 1;
                            break;
                        }
                    }
                }
            }
        }

        self.sidings = runtimes;
    }

    fn init_vehicle_positions(&mut self) {
        for siding in &self.sidings {
            let mode = siding.transport_mode as usize;
            for v in &siding.vehicles {
                if let Some(cur_idx) =
                    binary_search_conditional(&siding.path, |pd| v.rail_progress >= pd.start_distance)
                {
                    write_vehicle_positions_inner(
                        v,
                        siding,
                        cur_idx,
                        &mut self.vehicle_positions[mode][1],
                        &mut self.signals,
                        &self.world,
                    );
                }
            }
        }
    }

    #[inline]
    pub fn get_millis_of_game_midnight(&self) -> i64 {
        if self.game_millis_per_day > 0 && self.is_time_moving {
            (self.last_set_game_millis_midnight
                - self.last_set_game_millis_midnight / self.game_millis_per_day
                    * self.game_millis_per_day)
                .max(0)
        } else {
            0
        }
    }

    #[inline]
    pub fn get_game_hour(&self) -> i64 {
        if self.game_millis_per_day > 0 {
            self.game_millis.rem_euclid(self.game_millis_per_day) * HOURS_PER_DAY
                / self.game_millis_per_day
        } else {
            0
        }
    }

    #[inline]
    pub fn match_millis(&self, millis: i64) -> i32 {
        if circular_difference_i64(self.current_millis, millis, MILLIS_PER_DAY) < 0 {
            1
        } else if circular_difference_i64(millis, self.last_millis, MILLIS_PER_DAY) > 0 {
            0
        } else {
            -1
        }
    }

    /// Execute one deterministic simulation tick advancing by `millis_elapsed` ms.
    /// Faithfully matches `org.mtr.core.simulation.Simulator.tick(long millisElapsed)`.
    pub fn tick(&mut self, millis_elapsed: i64) {
        self.last_millis = self.current_millis;
        self.current_millis += millis_elapsed;

        // 1. Rotate vehiclePositions slots: [0] <- [1], [1] <- cleared old [0]
        for mode_slots in &mut self.vehicle_positions {
            mode_slots.swap(0, 1);
            mode_slots[1].clear();
        }

        // 2. Rail tick1 & tick2 (O(dirty blocked rails))
        self.signals.tick1();
        self.signals.tick2(millis_elapsed, &self.world);

        // 3. Simulate all sidings & vehicles
        let cur_ms = self.current_millis;
        let last_ms = self.last_millis;
        let game_day_ms = self.game_millis_per_day;

        for siding_i in 0..self.sidings.len() {
            if self.sidings[siding_i].depot_idx.is_none() {
                self.sidings[siding_i].vehicles.clear();
                continue;
            }
            let mode = self.sidings[siding_i].transport_mode as usize;

            let mut trains_at_depot = 0usize;
            let mut spawn_train = true;
            let mut remove_indices: SmallVec<[usize; 4]> = SmallVec::new();
            let mut visited_dep_indices: SmallVec<[i64; 8]> = SmallVec::new();

            let num_vehicles = self.sidings[siding_i].vehicles.len();
            for vi in 0..num_vehicles {
                // Simulate vehicle vi
                simulate_single_vehicle(
                    &mut self.sidings[siding_i],
                    vi,
                    millis_elapsed,
                    cur_ms,
                    game_day_ms,
                    &mut self.vehicle_positions[mode],
                    &mut self.signals,
                    &self.world,
                );

                let siding = &self.sidings[siding_i];
                let v = &siding.vehicles[vi];
                if v.close_to_depot(
                    siding.default_position,
                    siding.total_vehicle_length,
                    siding.rail_length,
                ) {
                    spawn_train = false;
                }

                if v.is_on_route(siding.default_position) {
                    if !siding.is_unlimited {
                        let di = v.departure_index;
                        if (di < 0 && !siding.is_manual)
                            || di >= siding.departures.len() as i64
                            || visited_dep_indices.contains(&di)
                        {
                            remove_indices.push(vi);
                        } else {
                            visited_dep_indices.push(di);
                        }
                    }
                    if siding.is_manual && siding.departures.is_empty() {
                        let dep_t = v.siding_departure_time - MILLIS_PER_DAY;
                        self.sidings[siding_i].departures.push(dep_t);
                    }
                } else {
                    trains_at_depot += 1;
                    if trains_at_depot > 1 {
                        remove_indices.push(vi);
                    } else if siding.path_siding_to_main_len > 0 && !siding.is_manual {
                        if let Some(dep_idx) = match_siding_departure(siding, cur_ms, last_ms, game_day_ms)
                        {
                            let already = !siding.transport_mode.continuous_movement()
                                && siding
                                    .vehicles
                                    .iter()
                                    .any(|cv| cv.departure_index == dep_idx as i64);
                            if !already {
                                let dep_time = siding.departures[dep_idx];
                                vehicle_start_up(
                                    &mut self.sidings[siding_i],
                                    vi,
                                    dep_idx as i64,
                                    dep_time,
                                    cur_ms,
                                    game_day_ms,
                                );
                            }
                        }
                    }
                    if self.sidings[siding_i].is_manual {
                        self.sidings[siding_i].departures.clear();
                    }
                }
            }

            // Spawn new vehicle in depot if eligible
            let siding = &mut self.sidings[siding_i];
            let effective_max = if siding.is_manual {
                1
            } else {
                siding.max_vehicles
            };
            if !siding.path.is_empty()
                && siding.has_vehicle_cars
                && spawn_train
                && (siding.is_unlimited || (siding.vehicles.len() as i64) < effective_max)
            {
                let new_id = self.next_spawn_id;
                self.next_spawn_id = self.next_spawn_id.wrapping_add(1);
                siding
                    .vehicles
                    .push(SimVehicle::new_in_depot(new_id, siding.default_position));
            }

            // Remove flagged vehicles in reverse index order
            for &ri in remove_indices.iter().rev() {
                siding.vehicles.swap_remove(ri);
            }
        }

        // 4. Tick lifts
        for lift in &mut self.world.lifts {
            lift.tick(millis_elapsed);
        }
    }

    /// Parallel Rayon evaluation of 3D head positions for all active vehicles across all sidings.
    pub fn compute_all_vehicle_head_positions_parallel(&self) -> Vec<(i64, Vector)> {
        let rails = &self.world.rails;
        self.sidings
            .par_iter()
            .flat_map_iter(|siding| {
                siding.vehicles.iter().filter_map(move |v| {
                    let idx = binary_search_conditional(&siding.path, |pd| {
                        v.rail_progress >= pd.start_distance
                    })?;
                    let pd = &siding.path[idx];
                    let raw = v.rail_progress - pd.start_distance;
                    let pos = if let Some(ri) = pd.rail_idx {
                        rails[ri].rail_math.get_position(raw, pd.reverse_positions)
                    } else {
                        let ratio = clamp_safe_f64(raw / pd.cached_rail_length.max(1e-6), 0.0, 1.0);
                        Vector::new(
                            pd.start_position.x as f64
                                + ratio * (pd.end_position.x - pd.start_position.x) as f64
                                + 0.5,
                            pd.start_position.y as f64
                                + ratio * (pd.end_position.y - pd.start_position.y) as f64,
                            pd.start_position.z as f64
                                + ratio * (pd.end_position.z - pd.start_position.z) as f64
                                + 0.5,
                        )
                    };
                    Some((v.id, pos))
                })
            })
            .collect()
    }

    pub fn active_vehicle_count(&self) -> usize {
        self.sidings.iter().map(|s| s.vehicles.len()).sum()
    }

    pub fn on_route_vehicle_count(&self) -> usize {
        self.sidings
            .iter()
            .flat_map(|s| {
                let dp = s.default_position;
                s.vehicles.iter().filter(move |v| v.is_on_route(dp))
            })
            .count()
    }
}

fn generate_path_distances(path: &mut [PathData], initial_distance: f64) {
    let mut end_dist = initial_distance;
    for pd in path.iter_mut() {
        let start = end_dist;
        end_dist += pd.cached_rail_length;
        pd.start_distance = start;
        pd.end_distance = end_dist;
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_time_segments(
    path: &[PathData],
    siding_to_main_len: usize,
    rail_length: f64,
    total_veh_len: f64,
    acceleration: f64,
    deceleration: f64,
    time_segments: &mut Vec<TimeSegment>,
    time_offset_for_repeating: &mut f64,
) {
    if path.is_empty() {
        return;
    }
    let total_distance = path.last().unwrap().end_distance;
    let mut stopping_distances: Vec<f64> = path
        .iter()
        .filter(|pd| pd.dwell_time > 0)
        .map(|pd| pd.end_distance)
        .collect();
    let mut stop_cursor = 0usize;

    let mut rail_progress = (rail_length + total_veh_len) / 2.0;
    let mut next_stopping_distance = 0.0;
    let mut speed = 0.0;
    let mut time = 0.0;

    for i in 0..path.len() {
        if rail_progress >= next_stopping_distance {
            if stop_cursor < stopping_distances.len() {
                next_stopping_distance = stopping_distances[stop_cursor];
                stop_cursor += 1;
            } else {
                next_stopping_distance = total_distance;
            }
        }
        if i == siding_to_main_len {
            *time_offset_for_repeating = time;
        }
        let pd = &path[i];
        let current_distance = pd.end_distance;
        let rail_speed = pd.speed_limit_m_per_ms();

        while rail_progress < current_distance {
            let speed_change: i32;
            if next_stopping_distance - rail_progress + 1.0 < 0.5 * speed * speed / deceleration {
                speed = (speed - deceleration).max(deceleration);
                speed_change = -1;
            } else {
                let upcoming =
                    get_upcoming_slower_speed(path, i, rail_progress, speed, deceleration);
                if upcoming >= 0.0 && speed > upcoming {
                    speed = (speed - deceleration).max(upcoming);
                    speed_change = -1;
                } else if rail_speed < speed {
                    speed = (speed - deceleration).max(rail_speed);
                    speed_change = -1;
                } else if rail_speed > speed {
                    speed = (speed + acceleration).min(rail_speed);
                    speed_change = 1;
                } else {
                    speed_change = 0;
                }
            }

            if time_segments.is_empty()
                || time_segments.last().unwrap().speed_change != speed_change
            {
                time_segments.push(TimeSegment {
                    start_rail_progress: rail_progress,
                    start_speed: speed,
                    start_time: time,
                    speed_change,
                    acceleration,
                    deceleration,
                });
            }

            rail_progress = (rail_progress + speed).min(current_distance);
            time += 1.0;
        }

        time += pd.dwell_time as f64;
        if i + 1 < path.len() && pd.is_opposite_rail(&path[i + 1]) {
            rail_progress += total_veh_len;
        }
    }

    stopping_distances.clear();
    *time_offset_for_repeating = time - *time_offset_for_repeating;
}

#[inline]
fn get_journey_time(time_segments: &[TimeSegment]) -> i64 {
    match time_segments.last() {
        None => 0,
        Some(last) => (last.start_time + last.start_speed / last.acceleration).ceil() as i64,
    }
}

#[inline]
fn get_siding_repeat_interval(siding: &SidingRuntime, default_amount: i64, game_day_ms: i64) -> i64 {
    if siding.depot_idx.is_none() {
        default_amount
    } else if siding.transport_mode.continuous_movement() {
        CONTINUOUS_MOVEMENT_FREQUENCY * (siding.depot_siding_count as i64)
    } else if siding.repeat_infinitely {
        crate::types::java_round_f64(siding.time_offset_for_repeating)
    } else if !siding.depot_use_real_time {
        game_day_ms * siding.repeat_departures
    } else {
        default_amount
    }
}

#[inline]
fn get_time_along_route(time_segments: &[TimeSegment], rail_progress: f64) -> f64 {
    match binary_search_conditional(time_segments, |ts| rail_progress >= ts.start_rail_progress) {
        None => -1.0,
        Some(idx) => time_segments[idx].get_time_along_route(rail_progress),
    }
}

#[inline]
pub fn get_upcoming_slower_speed(
    path: &[PathData],
    current_index: usize,
    rail_progress: f64,
    current_speed: f64,
    deceleration: f64,
) -> f64 {
    let stopping_distance = 0.5 * current_speed * current_speed / deceleration;
    let mut index = current_index + 1;
    let mut rail_speed = -1.0;
    let mut best_distance = 0.0;

    while let Some(pd) = path.get(index) {
        let new_speed = pd.speed_limit_m_per_ms();
        let distance = pd.start_distance - rail_progress;
        if new_speed < current_speed
            && distance >= best_distance
            && distance
                <= 0.5 * (current_speed * current_speed - new_speed * new_speed) / deceleration
        {
            rail_speed = new_speed;
            best_distance = distance;
        }
        if pd.end_distance >= rail_progress + stopping_distance {
            return rail_speed;
        }
        index += 1;
    }
    -1.0
}

fn match_siding_departure(
    siding: &SidingRuntime,
    current_millis: i64,
    last_millis: i64,
    game_day_ms: i64,
) -> Option<usize> {
    if siding.departures.is_empty() {
        return None;
    }
    let repeat_interval = get_siding_repeat_interval(siding, 0, game_day_ms);
    let offset = if repeat_interval == 0 {
        0
    } else {
        (current_millis - siding.departures[0]) / repeat_interval * repeat_interval
    };
    for (i, &dep) in siding.departures.iter().enumerate() {
        let target = dep + offset;
        let matched = if circular_difference_i64(current_millis, target, MILLIS_PER_DAY) < 0 {
            1
        } else if circular_difference_i64(target, last_millis, MILLIS_PER_DAY) > 0 {
            0
        } else {
            -1
        };
        if matched == 0 {
            return Some(i);
        }
    }
    None
}

#[inline]
fn update_vehicle_deviation(
    siding: &SidingRuntime,
    v: &mut SimVehicle,
    current_millis: i64,
    game_day_ms: i64,
) {
    if siding.transport_mode.continuous_movement() {
        v.deviation = 0;
        return;
    }
    let t_route = (get_time_along_route(
        &siding.time_segments,
        v.rail_progress - if v.speed == 0.0 { 1.0 } else { 0.0 },
    ) + v.elapsed_dwell_time as f64)
        .floor() as i64;
    let repeat = get_siding_repeat_interval(siding, MILLIS_PER_DAY, game_day_ms);
    v.deviation = circular_difference_i64(current_millis - v.siding_departure_time, t_route, repeat);
}

fn set_next_stopping_index(siding: &SidingRuntime, v: &mut SimVehicle) {
    let last_idx = siding.path.len().saturating_sub(1);
    v.next_stopping_index_ato = last_idx;
    v.next_stopping_index_manual = last_idx;
    v.stopping_point = siding.total_distance;
    let start =
        binary_search_conditional(&siding.path, |pd| v.rail_progress >= pd.start_distance)
            .unwrap_or(0);
    for i in start..siding.path.len() {
        let pd = &siding.path[i];
        if pd.dwell_time > 0 {
            if siding.is_manual {
                v.next_stopping_index_ato = v.next_stopping_index_ato.min(i);
                if i + 1 < siding.path.len() && siding.path[i + 1].is_opposite_rail(pd) {
                    v.next_stopping_index_manual = i;
                    v.stopping_point = pd.end_distance;
                    break;
                }
            } else {
                v.next_stopping_index_ato = i;
                v.next_stopping_index_manual = i;
                v.stopping_point = pd.end_distance;
                break;
            }
        }
    }
}

fn vehicle_start_up(
    siding: &mut SidingRuntime,
    vi: usize,
    new_dep_idx: i64,
    new_dep_time: i64,
    current_millis: i64,
    game_day_ms: i64,
) {
    let v_door_cd = siding.vehicles[vi].door_cooldown;
    siding.vehicles[vi].door_target = false;
    if v_door_cd == 0 {
        {
            let v = &mut siding.vehicles[vi];
            v.departure_index = new_dep_idx;
            v.siding_departure_time = new_dep_time;
            v.rail_progress += ACCELERATION_DEFAULT;
            v.elapsed_dwell_time = 0;
            v.speed = ACCELERATION_DEFAULT;
            v.speed_target = v.speed;
        }
        // Split borrows via local copy of metadata
        let mut v = siding.vehicles[vi].clone();
        set_next_stopping_index(siding, &mut v);
        update_vehicle_deviation(siding, &mut v, current_millis, game_day_ms);

        if v.deviation > 0
            && v.next_stopping_index_ato + 1 < siding.path.len()
            && siding.delayed_speed_increase_pct > 0
        {
            let end_prog = siding.path[v.next_stopping_index_ato].end_distance;
            let distance = end_prog - v.rail_progress;
            let t_end = (get_time_along_route(
                &siding.time_segments,
                end_prog - if v.speed == 0.0 { 1.0 } else { 0.0 },
            ) + v.elapsed_dwell_time as f64)
                .floor();
            let t_now = (get_time_along_route(
                &siding.time_segments,
                v.rail_progress - if v.speed == 0.0 { 1.0 } else { 0.0 },
            ) + v.elapsed_dwell_time as f64)
                .floor();
            let sched_dur = t_end - t_now;
            let exp_dur = (sched_dur - v.deviation as f64).max(1.0);
            let avg_spd = distance / sched_dur;
            let exp_spd = distance / exp_dur;
            let max_adj = (siding.delayed_speed_increase_pct as f32 / 100.0 + 1.0) as f64;
            v.deviation_speed_adjustment = (exp_spd / avg_spd).min(max_adj);
        } else {
            v.deviation_speed_adjustment = 1.0;
        }
        siding.vehicles[vi] = v;
    }
}

#[allow(clippy::too_many_arguments)]
fn simulate_single_vehicle(
    siding: &mut SidingRuntime,
    vi: usize,
    millis_elapsed: i64,
    current_millis: i64,
    game_day_ms: i64,
    mode_positions: &mut [OccupancySlot; 2],
    signals: &mut SignalTracker,
    world: &WorldData,
) {
    let mut v = siding.vehicles[vi].clone();
    v.door_cooldown = if v.door_target {
        DOOR_MOVE_TIME + DOOR_DELAY
    } else {
        (v.door_cooldown - millis_elapsed).max(0)
    };

    let current_index: usize;
    if v.is_on_route(siding.default_position) {
        if siding.repeat_index2 == 0
            && v.rail_progress
                >= siding.total_distance - (siding.rail_length - siding.total_vehicle_length) / 2.0
        {
            current_index = 0;
            v.power_level = v.power_level.min(-1);
            simulate_in_depot(siding, &mut v);
        } else {
            current_index =
                binary_search_conditional(&siding.path, |pd| v.rail_progress >= pd.start_distance)
                    .unwrap_or(0);
            if v.speed <= 0.0 {
                v.speed = 0.0;
                simulate_stopped(
                    siding,
                    &mut v,
                    millis_elapsed,
                    current_index,
                    current_millis,
                    game_day_ms,
                    mode_positions,
                    signals,
                    world,
                );
            } else {
                simulate_moving(
                    siding,
                    &mut v,
                    millis_elapsed,
                    current_index,
                    current_millis,
                    game_day_ms,
                    mode_positions,
                    signals,
                    world,
                );
            }
        }
    } else {
        current_index = 0;
        simulate_in_depot(siding, &mut v);
    }

    v.stopping_cooldown = (v.stopping_cooldown - millis_elapsed).max(0);

    if current_index < siding.path.len() {
        write_vehicle_positions_inner(
            &v,
            siding,
            current_index,
            &mut mode_positions[1],
            signals,
            world,
        );
    }

    siding.vehicles[vi] = v;
}

#[inline]
fn simulate_in_depot(siding: &SidingRuntime, v: &mut SimVehicle) {
    v.rail_progress = siding.default_position;
    v.reversed = false;
    v.speed = 0.0;
    v.next_stopping_index_ato = 0;
    v.next_stopping_index_manual = 0;
    v.departure_index = -1;
    v.siding_departure_time = -1;
    v.door_target = false;
}

#[allow(clippy::too_many_arguments)]
fn simulate_stopped(
    siding: &SidingRuntime,
    v: &mut SimVehicle,
    millis_elapsed: i64,
    current_index: usize,
    current_millis: i64,
    game_day_ms: i64,
    mode_positions: &[OccupancySlot; 2],
    signals: &mut SignalTracker,
    world: &WorldData,
) {
    let Some(path_data) = siding.path.get(current_index) else {
        return;
    };
    v.stopping_point = v.rail_progress;
    v.stopping_cooldown = 0;

    if v.rail_progress == path_data.start_distance {
        let current_pd = current_index.checked_sub(1).and_then(|i| siding.path.get(i));
        let next_idx = if siding.repeat_index2 > 0 && current_index >= siding.repeat_index2 {
            siding.repeat_index1
        } else {
            current_index
        };
        let next_pd = siding.path.get(next_idx);
        let is_opposite = match (current_pd, next_pd) {
            (Some(c), Some(n)) => c.is_opposite_rail(n),
            _ => false,
        };
        let next_start_dist = match next_pd {
            None => 0.0,
            Some(n) => {
                n.start_distance
                    + if is_opposite {
                        siding.total_vehicle_length
                    } else {
                        0.0
                    }
            }
        };
        let total_dwell = current_pd.map_or(0, |c| c.dwell_time);
        let door_close_time = (total_dwell / 2).max(total_dwell - DOOR_MOVE_TIME - DOOR_DELAY);

        if total_dwell > 0
            && v.elapsed_dwell_time >= DOOR_DELAY
            && v.elapsed_dwell_time < door_close_time
        {
            v.door_target = true;
        } else if v.elapsed_dwell_time >= door_close_time
            && rail_blocked_distance(
                siding,
                v.id,
                current_index,
                next_start_dist,
                0.0,
                mode_positions,
                signals,
                world,
                true,
                false,
            ) < 0.0
        {
            if v.door_cooldown == 0 {
                v.rail_progress = next_start_dist;
                if is_opposite {
                    v.reversed = !v.reversed;
                }
            }
            inline_start_up(siding, v, v.departure_index, v.siding_departure_time, current_millis, game_day_ms);
        }

        let dev_adj = if v.elapsed_dwell_time >= DOOR_DELAY + DOOR_MOVE_TIME
            && v.elapsed_dwell_time < door_close_time
            && v.deviation != 0
        {
            if v.deviation > 0 {
                let adj = v
                    .deviation
                    .min((door_close_time - v.elapsed_dwell_time) * siding.delayed_reduce_dwell_pct / 100);
                v.deviation = 0;
                adj
            } else {
                let adj = if siding.early_increase_dwell {
                    v.deviation.max(-millis_elapsed)
                } else {
                    0
                };
                v.deviation -= adj;
                adj
            }
        } else {
            0
        };
        v.elapsed_dwell_time = (v.elapsed_dwell_time + millis_elapsed + dev_adj).min(total_dwell);
    } else if rail_blocked_distance(
        siding,
        v.id,
        current_index,
        v.rail_progress,
        0.0,
        mode_positions,
        signals,
        world,
        true,
        false,
    ) < 0.0
    {
        inline_start_up(siding, v, v.departure_index, v.siding_departure_time, current_millis, game_day_ms);
    }
}

fn inline_start_up(
    siding: &SidingRuntime,
    v: &mut SimVehicle,
    new_dep_idx: i64,
    new_dep_time: i64,
    current_millis: i64,
    game_day_ms: i64,
) {
    v.door_target = false;
    if v.door_cooldown == 0 {
        v.departure_index = new_dep_idx;
        v.siding_departure_time = new_dep_time;
        v.rail_progress += ACCELERATION_DEFAULT;
        v.elapsed_dwell_time = 0;
        v.speed = ACCELERATION_DEFAULT;
        v.speed_target = v.speed;
        set_next_stopping_index(siding, v);
        update_vehicle_deviation(siding, v, current_millis, game_day_ms);

        if v.deviation > 0
            && v.next_stopping_index_ato + 1 < siding.path.len()
            && siding.delayed_speed_increase_pct > 0
        {
            let end_prog = siding.path[v.next_stopping_index_ato].end_distance;
            let distance = end_prog - v.rail_progress;
            let t_end = (get_time_along_route(
                &siding.time_segments,
                end_prog - if v.speed == 0.0 { 1.0 } else { 0.0 },
            ) + v.elapsed_dwell_time as f64)
                .floor();
            let t_now = (get_time_along_route(
                &siding.time_segments,
                v.rail_progress - if v.speed == 0.0 { 1.0 } else { 0.0 },
            ) + v.elapsed_dwell_time as f64)
                .floor();
            let sched_dur = t_end - t_now;
            let exp_dur = (sched_dur - v.deviation as f64).max(1.0);
            let avg_spd = distance / sched_dur;
            let exp_spd = distance / exp_dur;
            let max_adj = (siding.delayed_speed_increase_pct as f32 / 100.0 + 1.0) as f64;
            v.deviation_speed_adjustment = (exp_spd / avg_spd).min(max_adj);
        } else {
            v.deviation_speed_adjustment = 1.0;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn simulate_moving(
    siding: &SidingRuntime,
    v: &mut SimVehicle,
    millis_elapsed: i64,
    current_index: usize,
    current_millis: i64,
    game_day_ms: i64,
    mode_positions: &[OccupancySlot; 2],
    signals: &mut SignalTracker,
    world: &WorldData,
) {
    let safe_stopping_distance = 0.5 * v.speed * v.speed / siding.deceleration;

    let stopping_point = if siding.transport_mode.continuous_movement() {
        if siding.path[current_index].dwell_time > 0 {
            v.door_target = true;
        } else {
            v.door_target = false;
        }
        f64::MAX
    } else {
        let path_stopping_point = get_path_stopping_point(siding, v);
        if v.stopping_cooldown > 0 {
            v.stopping_point.min(path_stopping_point)
        } else {
            let blocked_dist = rail_blocked_distance(
                siding,
                v.id,
                current_index,
                v.rail_progress,
                safe_stopping_distance,
                mode_positions,
                signals,
                world,
                true,
                false,
            );
            if blocked_dist < 0.0 {
                path_stopping_point
            } else {
                v.stopping_cooldown = 1000;
                (blocked_dist + v.rail_progress).min(path_stopping_point)
            }
        }
    };

    let (speed_target, power_level) = if stopping_point - v.rail_progress < safe_stopping_distance {
        (-1.0, v.power_level.min(-POWER_LEVEL_RATIO))
    } else {
        let upcoming = get_upcoming_slower_speed(
            &siding.path,
            current_index,
            v.rail_progress,
            v.speed,
            siding.deceleration,
        );
        if upcoming >= 0.0 && upcoming < v.speed {
            (upcoming * v.deviation_speed_adjustment, -POWER_LEVEL_RATIO)
        } else {
            let target =
                siding.path[current_index].speed_limit_m_per_ms() * v.deviation_speed_adjustment;
            let cmp = if target > v.speed {
                1
            } else if target < v.speed {
                -1
            } else {
                0
            };
            (target, cmp * POWER_LEVEL_RATIO)
        }
    };

    v.stopping_point = stopping_point;
    v.speed_target = speed_target;
    v.power_level = power_level;

    let dt = millis_elapsed as f64;
    if speed_target < 0.0 {
        let stopping_dist = stopping_point - v.rail_progress;
        v.speed = if stopping_dist <= 0.0 {
            ACCELERATION_DEFAULT
        } else {
            (v.speed - (0.5 * v.speed * v.speed / stopping_dist) * dt).max(ACCELERATION_DEFAULT)
        };
    } else if power_level > 0 {
        v.speed = (v.speed
            + siding.acceleration * (power_level as f64) / (POWER_LEVEL_RATIO as f64) * dt)
            .min(speed_target);
    } else if power_level < 0 {
        let dec = if power_level < -MAX_POWER_LEVEL {
            -MAX_ACCELERATION * 2.0
        } else {
            siding.deceleration * (power_level as f64) / (POWER_LEVEL_RATIO as f64)
        };
        v.speed = (v.speed + dec * dt).max(speed_target);
    } else {
        v.speed = speed_target;
    }

    v.rail_progress += v.speed * dt;
    if v.rail_progress >= stopping_point {
        v.rail_progress = stopping_point;
        v.speed = 0.0;
        v.speed_target = 0.0;
        update_vehicle_deviation(siding, v, current_millis, game_day_ms);
        v.power_level = v.power_level.min(-1);
    } else if siding.repeat_index2 > 0 && v.rail_progress >= siding.total_distance {
        v.rail_progress =
            siding.path[siding.repeat_index1].start_distance + v.rail_progress - siding.total_distance;
    }
}

fn get_path_stopping_point(siding: &SidingRuntime, v: &mut SimVehicle) -> f64 {
    let past_ato = siding
        .path
        .get(v.next_stopping_index_ato)
        .map_or(false, |pd| v.rail_progress > pd.end_distance);
    let next_idx = if past_ato {
        v.next_stopping_index_manual
    } else {
        v.next_stopping_index_ato
    };
    let result = if next_idx + 1 >= siding.path.len() {
        siding.total_distance
            - if siding.repeat_index2 > 0 {
                0.0
            } else {
                (siding.rail_length - siding.total_vehicle_length) / 2.0
            }
    } else {
        siding.path[next_idx].end_distance
    };
    if past_ato {
        set_next_stopping_index(siding, v);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn rail_blocked_distance(
    siding: &SidingRuntime,
    vehicle_id: i64,
    current_index: usize,
    check_rail_progress: f64,
    check_distance: f64,
    mode_positions: &[OccupancySlot; 2],
    signals: &mut SignalTracker,
    world: &WorldData,
    reserve_rail: bool,
    second_pass: bool,
) -> f64 {
    let stopping_space = siding.transport_mode.stopping_space();
    let check_end = check_rail_progress + check_distance + stopping_space;
    let mut index = current_index;

    while let Some(pd) = siding.path.get(index) {
        if pd.start_distance >= check_end {
            return -1.0;
        }
        let blocked_start_offset = (pd.start_distance - check_rail_progress).max(0.0);

        if check_and_block_signal(
            siding,
            vehicle_id,
            index,
            mode_positions,
            signals,
            world,
            reserve_rail,
            second_pass,
        ) {
            return blocked_start_offset;
        } else if is_intersecting(pd.start_distance, pd.end_distance, check_rail_progress, check_end)
        {
            let dist_from_start =
                clamp_safe_f64(check_rail_progress, pd.start_distance, pd.end_distance)
                    - pd.start_distance;
            let dist_to_end = pd.end_distance
                - clamp_safe_f64(check_end, pd.start_distance, pd.end_distance);
            let left = if pd.reverse_positions {
                dist_to_end
            } else {
                dist_from_start
            };
            let right = (pd.end_distance - pd.start_distance)
                - if pd.reverse_positions {
                    dist_from_start
                } else {
                    dist_to_end
                };
            let (p1, p2) = pd.ordered_positions();
            for slot in mode_positions {
                let ov = slot.closest_overlap(
                    pd.rail_idx,
                    p1,
                    p2,
                    left,
                    right,
                    pd.reverse_positions,
                    vehicle_id,
                );
                if ov >= 0.0 {
                    return (blocked_start_offset + ov - stopping_space).max(0.0);
                }
            }
        }
        index += 1;
    }

    -1.0
}

/// Exact MTR 4.0.5 signal lookahead & reservation logic (matching `VehicleMixin.checkAndBlockSignal`).
#[allow(clippy::too_many_arguments)]
fn check_and_block_signal(
    siding: &SidingRuntime,
    vehicle_id: i64,
    current_index: usize,
    mode_positions: &[OccupancySlot; 2],
    signals: &mut SignalTracker,
    world: &WorldData,
    reserve_rail: bool,
    second_pass: bool,
) -> bool {
    let first_pd = &siding.path[current_index];
    let Some(first_ri) = first_pd.rail_idx else {
        return false;
    };

    if second_pass {
        return signals.is_blocked_and_reserve(
            first_ri,
            vehicle_id,
            BlockReservation::DoNotReserve,
            world,
        );
    }

    let first_colors = &world.rails[first_ri].signal_colors;
    if first_colors.is_empty() {
        return false;
    }

    let mut index = current_index + 1;
    while let Some(pd) = siding.path.get(index) {
        let next_colors: &[i64] = pd
            .rail_idx
            .map_or(&[], |ri| &world.rails[ri].signal_colors);
        let any_match = next_colors.iter().any(|c| first_colors.contains(c));
        if !any_match {
            let blocked_dist = rail_blocked_distance(
                siding,
                vehicle_id,
                index,
                pd.start_distance,
                siding.total_vehicle_length,
                mode_positions,
                signals,
                world,
                false,
                true,
            );
            return (blocked_dist >= 0.0 && blocked_dist < siding.total_vehicle_length)
                || signals.is_blocked_and_reserve(
                    first_ri,
                    vehicle_id,
                    if reserve_rail {
                        BlockReservation::PreReserve
                    } else {
                        BlockReservation::DoNotReserve
                    },
                    world,
                );
        }
        index += 1;
    }

    false
}

fn write_vehicle_positions_inner(
    v: &SimVehicle,
    siding: &SidingRuntime,
    current_index: usize,
    current_slot: &mut OccupancySlot,
    signals: &mut SignalTracker,
    world: &WorldData,
) {
    let lower_progress = v.rail_progress - siding.total_vehicle_length;
    let upper_progress = v.rail_progress - 0.01;
    let continuous = siding.transport_mode.continuous_movement();
    let on_route = v.is_on_route(siding.default_position);

    let mut index = current_index as isize;
    while index >= 0 {
        let idx = index as usize;
        let pd = &siding.path[idx];
        if lower_progress > pd.end_distance {
            break;
        }

        if !continuous && on_route && idx > 0 {
            let dist_from_start =
                clamp_safe_f64(lower_progress, pd.start_distance, pd.end_distance)
                    - pd.start_distance;
            let dist_to_end = pd.end_distance
                - clamp_safe_f64(upper_progress, pd.start_distance, pd.end_distance);
            let left = if pd.reverse_positions {
                dist_to_end
            } else {
                dist_from_start
            };
            let right = (pd.end_distance - pd.start_distance)
                - if pd.reverse_positions {
                    dist_from_start
                } else {
                    dist_to_end
                };
            if right - left > 0.01 {
                if let Some(ri) = pd.rail_idx {
                    current_slot.add_rail_segment(ri, left, right, v.id);
                    signals.is_blocked_and_reserve(
                        ri,
                        v.id,
                        BlockReservation::CurrentlyReserve,
                        world,
                    );
                } else {
                    let (p1, p2) = pd.ordered_positions();
                    current_slot.add_virtual_segment(p1, p2, left, right, v.id);
                }
            }
        }
        index -= 1;
    }
}

fn compare_sidings(a: &crate::model::Siding, b: &crate::model::Siding) -> std::cmp::Ordering {
    let a_num = a.name.parse::<f32>().ok();
    let b_num = b.name.parse::<f32>().ok();
    let fallback = || {
        let ka = format!("{}{}{}", a.name, a.color, a.id).to_ascii_lowercase();
        let kb = format!("{}{}{}", b.name, b.color, b.id).to_ascii_lowercase();
        ka.cmp(&kb)
    };
    match (a_num, b_num) {
        (Some(fa), Some(fb)) => fa.total_cmp(&fb).then_with(fallback),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => fallback(),
    }
}
