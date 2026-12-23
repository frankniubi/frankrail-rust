//! Real concurrent 20 TPS Rust Transit Simulation Server Thread powered directly by
//! `frankrail_tsc::Simulator` (all 175 sidings, ~387 scheduled multi-rail vehicles, 237 lifts,
//! 12,468 rails, signal-block occupancy, timetables, live door animation, and live `frankrail-signage`
//! PIDS arrival computation).

use ahash::AHashMap;
use frankrail_net::{NetLiftCabin, NetPlatformArrival, NetVehicleCar};
use frankrail_signage::{BoardKey, SignageRegistry};
use frankrail_tsc::model::{Lift, PathData};
use frankrail_tsc::sim::SidingRuntime;
use frankrail_tsc::types::{Angle, TransportMode, Vector, binary_search_conditional, clamp_safe_f64};
use frankrail_tsc::{Simulator, WorldData};
use glam::{Mat4, Quat, Vec3};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MSPT_WINDOW: usize = 1000;
const DOOR_MOVE_TIME_MS: f32 = 3200.0;
pub const PIDS_TILE_SLOTS: usize = 32;

#[derive(Debug, Clone)]
pub struct SimulatedCarPose {
    pub siding_id: i64,
    pub sim_vehicle_id: i64,
    pub car_index: u8,
    pub vehicle_id: String,
    /// World position at car center XZ, rail-top Y (`Y = 0` in `frankrail-vehicle-models` space).
    pub pos: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub length: f32,
    pub width: f32,
    pub height: f32,
    pub livery_rgb: [f32; 3],
    pub is_cab: bool,
    pub is_reversed: bool,
    pub is_at_depot: bool,
    pub door_open_left: f32,
    pub door_open_right: f32,
    pub headlight_on: bool,
    pub dwelling_platform_id: Option<i64>,
    pub speed_mps: f32,
    pub transport_mode: TransportMode,
}

#[derive(Debug, Clone)]
pub struct SimulatedLiftPose {
    pub lift_id: i64,
    /// World position at cabin center XZ, cabin floor Y.
    pub pos: Vec3,
    pub size: Vec3,
    pub yaw_rad: f32,
    pub color_rgb: [f32; 3],
    pub door_open: f32,
    pub is_double_sided: bool,
    pub is_transparent: bool,
}

#[derive(Debug, Clone)]
pub struct PidsArrivalEntry {
    pub platform_id: i64,
    pub station_name: String,
    pub platform_name: String,
    pub route_name: String,
    pub destination: String,
    pub route_color: [u8; 3],
    pub eta_seconds: u32,
    pub car_count: u8,
    pub next_eta_seconds: u32,
    pub next_destination: String,
    pub is_live_eta: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TransitSimSnapshot {
    pub tick: u64,
    pub sim_time_sec: f64,
    pub cars: Vec<SimulatedCarPose>,
    pub lifts: Vec<SimulatedLiftPose>,
    pub pids_boards: Vec<PidsArrivalEntry>,
    pub platform_id_to_slot: HashMap<i64, u32>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SimTickStats {
    pub ticks_executed: u64,
    pub mean_mspt: f64,
    pub p50_mspt: f64,
    pub p95_mspt: f64,
    pub p99_mspt: f64,
    pub max_mspt: f64,
    pub active_sidings: usize,
    pub active_vehicles: usize,
    pub on_route_vehicles: usize,
    pub active_cars: usize,
    pub active_lifts: usize,
}

/// Shared live signage bridge updated directly from `frankrail_tsc::Simulator` inside the sim thread.
pub struct SignageLiveBridge {
    pub registry: RwLock<SignageRegistry>,
    pub dirty_keys: Mutex<Vec<BoardKey>>,
}

impl SignageLiveBridge {
    pub fn new(registry: SignageRegistry) -> Arc<Self> {
        Arc::new(Self {
            registry: RwLock::new(registry),
            dirty_keys: Mutex::new(Vec::new()),
        })
    }

    pub fn take_dirty_keys(&self) -> Vec<BoardKey> {
        let Ok(mut g) = self.dirty_keys.lock() else {
            return Vec::new();
        };
        std::mem::take(&mut *g)
    }
}

#[derive(Debug, Clone)]
struct WatchedPlatform {
    platform_id: i64,
    platform_name: String,
    station_name: String,
    default_route_name: String,
    default_destination: String,
    default_color: [u8; 3],
    default_cars: u8,
    mid_xz: (f64, f64),
}

fn hex_to_rgb_f32(c: i64) -> [f32; 3] {
    let u = (c as u32) & 0x00FF_FFFF;
    if u == 0 {
        return [0.21, 0.56, 0.85];
    }
    [
        (((u >> 16) & 0xFF) as f32) / 255.0,
        (((u >> 8) & 0xFF) as f32) / 255.0,
        ((u & 0xFF) as f32) / 255.0,
    ]
}

fn hex_to_rgb_u8(c: i64) -> [u8; 3] {
    let u = (c as u32) & 0x00FF_FFFF;
    if u == 0 {
        return [54, 131, 93];
    }
    [
        ((u >> 16) & 0xFF) as u8,
        ((u >> 8) & 0xFF) as u8,
        (u & 0xFF) as u8,
    ]
}

fn format_mtr_name(raw: &str) -> String {
    let main = raw.split("||").next().unwrap_or(raw);
    let parts: Vec<&str> = main
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(2)
        .collect();
    if parts.is_empty() {
        raw.trim().to_string()
    } else {
        parts.join(" | ")
    }
}

fn angle_to_yaw_rad(a: Angle) -> f32 {
    match a {
        Angle::N => std::f32::consts::PI,
        Angle::S => 0.0,
        Angle::E => -std::f32::consts::FRAC_PI_2,
        Angle::W => std::f32::consts::FRAC_PI_2,
        other => -(other.angle_radians() as f32) - std::f32::consts::FRAC_PI_2,
    }
}

fn build_watched_platforms(world: &WorldData) -> (Vec<WatchedPlatform>, HashMap<i64, u32>) {
    let center_x = 186.5f64;
    let center_z = -368.5f64;

    let mut candidates: Vec<(f64, usize)> = world
        .platforms
        .iter()
        .enumerate()
        .filter(|(pi, p)| {
            !p.name.is_empty()
                && p.station_idx.is_some()
                && !world.platform_routes[*pi].is_empty()
        })
        .map(|(pi, p)| {
            let mid = p.mid_position();
            let dx = mid.x as f64 - center_x;
            let dz = mid.z as f64 - center_z;
            let dist = (dx * dx + dz * dz).sqrt();
            let boost = p
                .station_idx
                .map(|si| {
                    let nm = &world.stations[si].name;
                    if nm.contains("树园北") || nm.contains("North Treetrunk") {
                        -10_000.0
                    } else {
                        0.0
                    }
                })
                .unwrap_or(0.0);
            (dist + boost, pi)
        })
        .collect();

    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut watched = Vec::with_capacity(PIDS_TILE_SLOTS);
    let mut id_to_slot = HashMap::new();

    for (_, pi) in candidates.into_iter().take(PIDS_TILE_SLOTS) {
        let p = &world.platforms[pi];
        let station_name = p
            .station_idx
            .map(|si| format_mtr_name(&world.stations[si].name))
            .unwrap_or_else(|| "Station".into());

        let route_idx = world.platform_routes[pi]
            .iter()
            .copied()
            .find(|&ri| !world.routes[ri].hidden)
            .or_else(|| world.platform_routes[pi].first().copied());

        let (route_name, dest_name, color) = if let Some(ri) = route_idx {
            let r = &world.routes[ri];
            let rname = format_mtr_name(&r.name);
            let custom = r
                .route_platform_data
                .iter()
                .find(|rp| rp.platform_id == p.id && !rp.custom_destination.is_empty())
                .map(|rp| format_mtr_name(&rp.custom_destination));
            let terminus = r
                .route_platform_data
                .last()
                .and_then(|rp| world.platform_id_to_idx.get(&rp.platform_id))
                .and_then(|&last_pi| world.platforms[last_pi].station_idx)
                .map(|si| format_mtr_name(&world.stations[si].name));
            let dest = custom.or(terminus).unwrap_or_else(|| rname.clone());
            let col = if r.color != 0 {
                hex_to_rgb_u8(r.color)
            } else if let Some(si) = p.station_idx {
                hex_to_rgb_u8(world.stations[si].color)
            } else {
                [54, 131, 93]
            };
            (rname, dest, col)
        } else {
            ("Local".into(), station_name.clone(), [54, 131, 93])
        };

        let mid = p.mid_position();
        let slot = watched.len() as u32;
        id_to_slot.insert(p.id, slot);
        watched.push(WatchedPlatform {
            platform_id: p.id,
            platform_name: p.name.clone(),
            station_name,
            default_route_name: route_name,
            default_destination: dest_name,
            default_color: color,
            default_cars: 6,
            mid_xz: (mid.x as f64, mid.z as f64),
        });
    }

    (watched, id_to_slot)
}

fn eval_path_pos(siding: &SidingRuntime, world: &WorldData, progress: f64) -> Option<Vector> {
    if siding.path.is_empty() {
        return None;
    }
    let clamped = progress.clamp(0.0, siding.total_distance.max(0.0));
    let idx = binary_search_conditional(&siding.path, |pd: &PathData| clamped >= pd.start_distance)?;
    let pd = &siding.path[idx];
    let raw = clamped - pd.start_distance;
    if let Some(ri) = pd.rail_idx {
        Some(world.rails[ri].rail_math.get_position(raw, pd.reverse_positions))
    } else {
        let ratio = clamp_safe_f64(raw / pd.cached_rail_length.max(1e-6), 0.0, 1.0);
        Some(Vector::new(
            pd.start_position.x as f64
                + ratio * (pd.end_position.x - pd.start_position.x) as f64
                + 0.5,
            pd.start_position.y as f64
                + ratio * (pd.end_position.y - pd.start_position.y) as f64
                + 0.5,
            pd.start_position.z as f64
                + ratio * (pd.end_position.z - pd.start_position.z) as f64
                + 0.5,
        ))
    }
}

fn eval_lift_pose(lift: &Lift) -> Option<SimulatedLiftPose> {
    if lift.floors.is_empty() {
        return None;
    }
    let mut cx = lift.floors[0].position.x as f64;
    let mut cy = lift.floors[0].position.y as f64;
    let mut cz = lift.floors[0].position.z as f64;

    if lift.floors.len() >= 2 && lift.distances.len() == lift.floors.len() {
        let prog = lift.rail_progress.max(0.0);
        for i in 1..lift.floors.len() {
            let d0 = lift.distances[i - 1] as f64;
            let d1 = lift.distances[i] as f64;
            if prog <= d1 || i + 1 == lift.floors.len() {
                let t = if (d1 - d0).abs() > 1e-6 {
                    ((prog - d0) / (d1 - d0)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let p0 = lift.floors[i - 1].position;
                let p1 = lift.floors[i].position;
                cx = p0.x as f64 + (p1.x - p0.x) as f64 * t;
                cy = p0.y as f64 + (p1.y - p0.y) as f64 * t;
                cz = p0.z as f64 + (p1.z - p0.z) as f64 * t;
                break;
            }
        }
    }

    let w = (lift.width as f32).clamp(1.5, 6.0);
    let h = (lift.height as f32).clamp(2.0, 4.0);
    let d = (lift.depth as f32).clamp(1.5, 6.0);
    let door_open = if lift.stopping_cool_down > 0 {
        // Smooth open/hold/close profile across MTR lift stop dwell
        let cd = lift.stopping_cool_down as f32;
        if cd > 4500.0 {
            ((6000.0 - cd) / 1500.0).clamp(0.0, 1.0)
        } else if cd < 1500.0 {
            (cd / 1500.0).clamp(0.0, 1.0)
        } else {
            1.0
        }
    } else {
        0.0
    };

    Some(SimulatedLiftPose {
        lift_id: lift.id,
        pos: Vec3::new(
            (cx + lift.offset_x + 0.5) as f32,
            (cy + lift.offset_y) as f32,
            (cz + lift.offset_z + 0.5) as f32,
        ),
        size: Vec3::new(w, h, d),
        yaw_rad: angle_to_yaw_rad(lift.angle),
        color_rgb: hex_to_rgb_f32(lift.color),
        door_open,
        is_double_sided: lift.is_double_sided,
        is_transparent: lift.style.is_empty()
            || lift.style.to_ascii_lowercase().contains("transparent"),
    })
}

fn build_snapshot(
    tsc: &Simulator,
    watched: &[WatchedPlatform],
    id_to_slot: &HashMap<i64, u32>,
    tick: u64,
    sim_time_sec: f64,
) -> TransitSimSnapshot {
    let mut cars = Vec::with_capacity(tsc.active_vehicle_count() * 4);
    let mut arrivals_by_plat: HashMap<i64, Vec<(u32, String, String, [u8; 3], u8)>> =
        HashMap::with_capacity(watched.len());

    for siding in &tsc.sidings {
        let model_siding = &tsc.world.sidings[siding.siding_idx];
        let depot_opt = siding.depot_idx.map(|di| &tsc.world.depots[di]);

        let (route_name_default, route_color_i64, route_dest_default) = depot_opt
            .and_then(|d| d.route_ids.first())
            .and_then(|rid| tsc.world.route_id_to_idx.get(rid))
            .map(|&ri| {
                let r = &tsc.world.routes[ri];
                let dest = r
                    .route_platform_data
                    .last()
                    .and_then(|rp| tsc.world.platform_id_to_idx.get(&rp.platform_id))
                    .and_then(|&pi| tsc.world.platforms[pi].station_idx)
                    .map(|si| format_mtr_name(&tsc.world.stations[si].name))
                    .unwrap_or_else(|| format_mtr_name(&r.name));
                (format_mtr_name(&r.name), r.color, dest)
            })
            .unwrap_or_else(|| {
                let col = depot_opt.map(|d| d.color).unwrap_or(model_siding.color);
                (format_mtr_name(&model_siding.name), col, String::new())
            });

        let livery_rgb = hex_to_rgb_f32(route_color_i64);
        let livery_u8 = hex_to_rgb_u8(route_color_i64);
        let car_specs = &model_siding.vehicle_cars;
        let car_count_u8 = car_specs.len().clamp(1, 24) as u8;

        for v in &siding.vehicles {
            let is_on_route = v.is_on_route(siding.default_position);
            let is_at_depot = !is_on_route;
            let raw_door = (v.door_cooldown as f32 / DOOR_MOVE_TIME_MS).clamp(0.0, 1.0);
            // Smooth S-curve easing for realistic MTR door motion
            let door_open = raw_door * raw_door * (3.0 - 2.0 * raw_door);

            let dwelling_platform_id = if is_on_route && !siding.path.is_empty() && (door_open > 0.01 || v.elapsed_dwell_time > 0) {
                binary_search_conditional(&siding.path, |pd: &PathData| {
                    v.rail_progress >= pd.start_distance
                })
                .and_then(|idx| {
                    let pid = siding.path[idx].saved_rail_base_id;
                    (pid != 0).then_some(pid)
                })
            } else {
                None
            };

            // 1) Extract exact 3D multi-car bogie-aligned poses along the real multi-rail path!
            if !siding.path.is_empty() && !car_specs.is_empty() {
                let mut cursor = v.rail_progress;
                let ncars = car_specs.len();
                for (ci, spec) in car_specs.iter().enumerate() {
                    let car_total = spec.total_length(ci == 0, ci + 1 == ncars).max(4.0);
                    let car_len = (spec.length as f32).clamp(3.0, 28.0);
                    let car_w = (spec.width as f32).clamp(2.0, 4.0);
                    let mid_prog = cursor - car_total * 0.5;
                    let b1_off = if spec.bogie1_position.abs() > 0.5 {
                        spec.bogie1_position.abs()
                    } else {
                        (car_len as f64 * 0.35).max(1.0)
                    };
                    let b2_off = if spec.bogie2_position.abs() > 0.5 {
                        spec.bogie2_position.abs()
                    } else {
                        b1_off
                    };
                    if let (Some(pf), Some(pb)) = (
                        eval_path_pos(siding, &tsc.world, mid_prog + b1_off),
                        eval_path_pos(siding, &tsc.world, mid_prog - b2_off),
                    ) {
                        // Sit wheels directly on rail top (`y + 0.12` above block base; rail ribbon sits at `y + 0.08`)
                        let center = Vec3::new(
                            ((pf.x + pb.x) * 0.5) as f32,
                            ((pf.y + pb.y) * 0.5) as f32 + 0.12,
                            ((pf.z + pb.z) * 0.5) as f32,
                        );
                        let dx = pf.x - pb.x;
                        let dy = pf.y - pb.y;
                        let dz = pf.z - pb.z;
                        let horiz = (dx * dx + dz * dz).sqrt().max(1e-6);
                        let yaw = dx.atan2(dz) as f32;
                        let pitch = (-dy).atan2(horiz).clamp(-0.5, 0.5) as f32;
                        cars.push(SimulatedCarPose {
                            siding_id: siding.siding_id,
                            sim_vehicle_id: v.id,
                            car_index: ci as u8,
                            vehicle_id: spec.vehicle_id.clone(),
                            pos: center,
                            yaw,
                            pitch,
                            length: car_len,
                            width: car_w,
                            height: 3.4,
                            livery_rgb,
                            is_cab: ci == 0 || ci + 1 == ncars,
                            is_reversed: v.reversed,
                            is_at_depot,
                            door_open_left: door_open,
                            door_open_right: door_open,
                            headlight_on: is_on_route,
                            dwelling_platform_id,
                            speed_mps: (v.speed * 1000.0) as f32,
                            transport_mode: siding.transport_mode,
                        });
                    }
                    cursor -= car_total;
                }
            }

            // 2) Compute legacy 32-slot PIDS arrivals (for horizon_hook / backward compatibility)
            if is_on_route && !siding.path.is_empty() {
                let start_idx = binary_search_conditional(&siding.path, |pd: &PathData| {
                    v.rail_progress >= pd.start_distance
                })
                .unwrap_or(0);
                let est_speed_mps = (v.speed * 1000.0).max(12.0);
                for pd in &siding.path[start_idx..] {
                    if pd.saved_rail_base_id != 0 && id_to_slot.contains_key(&pd.saved_rail_base_id)
                    {
                        let rem_dist = (pd.end_distance - v.rail_progress).max(0.0);
                        let eta_s = if rem_dist < 1.5 && v.speed < 0.001 {
                            0
                        } else {
                            (rem_dist / est_speed_mps).round() as u32
                        };
                        if eta_s <= 3600 {
                            arrivals_by_plat
                                .entry(pd.saved_rail_base_id)
                                .or_default()
                                .push((
                                    eta_s,
                                    route_name_default.clone(),
                                    route_dest_default.clone(),
                                    livery_u8,
                                    car_count_u8,
                                ));
                        }
                    }
                }
            }
        }
    }

    // Extract ALL 237 real MTR lift cabins from `tsc.world.lifts`!
    let mut lifts = Vec::with_capacity(tsc.world.lifts.len());
    for lift in &tsc.world.lifts {
        if let Some(pose) = eval_lift_pose(lift) {
            lifts.push(pose);
        }
    }

    let mut pids_boards = Vec::with_capacity(watched.len());
    for wp in watched {
        if let Some(list) = arrivals_by_plat.get_mut(&wp.platform_id) {
            list.sort_by_key(|a| a.0);
            let first = &list[0];
            let (next_eta, next_dest) = if list.len() >= 2 {
                (list[1].0, list[1].2.clone())
            } else {
                (first.0.saturating_add(180), wp.default_destination.clone())
            };
            pids_boards.push(PidsArrivalEntry {
                platform_id: wp.platform_id,
                station_name: wp.station_name.clone(),
                platform_name: wp.platform_name.clone(),
                route_name: if first.1.is_empty() {
                    wp.default_route_name.clone()
                } else {
                    first.1.clone()
                },
                destination: if first.2.is_empty() {
                    wp.default_destination.clone()
                } else {
                    first.2.clone()
                },
                route_color: first.3,
                eta_seconds: first.0,
                car_count: first.4,
                next_eta_seconds: next_eta,
                next_destination: next_dest,
                is_live_eta: true,
            });
        } else {
            pids_boards.push(PidsArrivalEntry {
                platform_id: wp.platform_id,
                station_name: wp.station_name.clone(),
                platform_name: wp.platform_name.clone(),
                route_name: wp.default_route_name.clone(),
                destination: wp.default_destination.clone(),
                route_color: wp.default_color,
                eta_seconds: 0,
                car_count: wp.default_cars,
                next_eta_seconds: 0,
                next_destination: wp.default_destination.clone(),
                is_live_eta: false,
            });
        }
    }

    TransitSimSnapshot {
        tick,
        sim_time_sec,
        cars,
        lifts,
        pids_boards,
        platform_id_to_slot: id_to_slot.clone(),
    }
}

pub struct TransitServerSim {
    pub snapshot: Arc<RwLock<TransitSimSnapshot>>,
    pub stats: Arc<RwLock<SimTickStats>>,
    pub watched_platform_positions: Vec<(i64, u32, f64, f64)>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TransitServerSim {
    /// Start the real 20 TPS `frankrail_tsc::Simulator` background thread on a loaded `WorldData`.
    pub fn start(world: WorldData) -> Self {
        Self::start_with_options(world, None, 1)
    }

    /// Start the real 20 TPS `frankrail_tsc::Simulator` with an optional live `SignageLiveBridge`
    /// and optional synchronous initial warmup ticks (so dwelling trains have doors smoothly open
    /// and live PIDS boards are populated on frame 0!).
    pub fn start_with_options(
        world: WorldData,
        signage_bridge: Option<Arc<SignageLiveBridge>>,
        initial_warmup_ticks: u64,
    ) -> Self {
        let (watched, id_to_slot) = build_watched_platforms(&world);
        let watched_platform_positions: Vec<(i64, u32, f64, f64)> = watched
            .iter()
            .enumerate()
            .map(|(i, w)| (w.platform_id, i as u32, w.mid_xz.0, w.mid_xz.1))
            .collect();

        let mut tsc = Simulator::from_world(world);
        let warmup = initial_warmup_ticks.max(1);
        for _ in 0..warmup {
            tsc.tick(50);
        }

        // Refresh live signage arrivals immediately on startup before frame 0!
        if let Some(ref bridge) = signage_bridge
            && let Ok(mut reg) = bridge.registry.write()
        {
            let changed = reg.refresh_live_arrivals(&tsc);
            if !changed.is_empty()
                && let Ok(mut dq) = bridge.dirty_keys.lock()
            {
                dq.extend(changed);
            }
        }

        let initial_snap = build_snapshot(&tsc, &watched, &id_to_slot, warmup, warmup as f64 * 0.05);
        let initial_stats = SimTickStats {
            ticks_executed: warmup,
            mean_mspt: 0.0,
            p50_mspt: 0.0,
            p95_mspt: 0.0,
            p99_mspt: 0.0,
            max_mspt: 0.0,
            active_sidings: tsc.sidings.len(),
            active_vehicles: tsc.active_vehicle_count(),
            on_route_vehicles: tsc.on_route_vehicle_count(),
            active_cars: initial_snap.cars.len(),
            active_lifts: initial_snap.lifts.len(),
        };

        let snapshot = Arc::new(RwLock::new(initial_snap));
        let stats = Arc::new(RwLock::new(initial_stats));
        let stop = Arc::new(AtomicBool::new(false));

        let snap_ref = snapshot.clone();
        let stats_ref = stats.clone();
        let stop_ref = stop.clone();

        let handle = thread::Builder::new()
            .name("frankrail-tsc-sim".into())
            .spawn(move || {
                let mut tick: u64 = warmup + 1;
                let mut mspt_ring: VecDeque<f64> = VecDeque::with_capacity(MSPT_WINDOW);
                let mut max_mspt: f64 = 0.0;
                let mut scratch_sorted: Vec<f64> = Vec::with_capacity(MSPT_WINDOW);

                while !stop_ref.load(Ordering::Relaxed) {
                    let tick_start = Instant::now();
                    tsc.tick(50);
                    let sim_elapsed_ms = tick_start.elapsed().as_secs_f64() * 1000.0;

                    if mspt_ring.len() == MSPT_WINDOW {
                        mspt_ring.pop_front();
                    }
                    mspt_ring.push_back(sim_elapsed_ms);
                    if sim_elapsed_ms > max_mspt {
                        max_mspt = sim_elapsed_ms;
                    }

                    // Update live frankrail-signage PIDS arrivals every 10 ticks (0.5 s)
                    if tick % 10 == 0
                        && let Some(ref bridge) = signage_bridge
                        && let Ok(mut reg) = bridge.registry.write()
                    {
                        let changed = reg.refresh_live_arrivals(&tsc);
                        if !changed.is_empty()
                            && let Ok(mut dq) = bridge.dirty_keys.lock()
                        {
                            dq.extend(changed);
                        }
                    }

                    let sim_time_sec = tick as f64 * 0.05;
                    let snap = build_snapshot(&tsc, &watched, &id_to_slot, tick, sim_time_sec);
                    let active_cars = snap.cars.len();
                    let active_lifts = snap.lifts.len();
                    if let Ok(mut guard) = snap_ref.write() {
                        *guard = snap;
                    }

                    if tick % 5 == 0 || mspt_ring.len() <= 20 {
                        scratch_sorted.clear();
                        scratch_sorted.extend(mspt_ring.iter().copied());
                        scratch_sorted.sort_by(|a, b| a.total_cmp(b));
                        let n = scratch_sorted.len();
                        let mean = scratch_sorted.iter().sum::<f64>() / n as f64;
                        let p50 = scratch_sorted[n / 2];
                        let p95 = scratch_sorted[((n as f64 * 0.95) as usize).min(n - 1)];
                        let p99 = scratch_sorted[((n as f64 * 0.99) as usize).min(n - 1)];
                        if let Ok(mut st) = stats_ref.write() {
                            *st = SimTickStats {
                                ticks_executed: tick,
                                mean_mspt: mean,
                                p50_mspt: p50,
                                p95_mspt: p95,
                                p99_mspt: p99,
                                max_mspt,
                                active_sidings: tsc.sidings.len(),
                                active_vehicles: tsc.active_vehicle_count(),
                                on_route_vehicles: tsc.on_route_vehicle_count(),
                                active_cars,
                                active_lifts,
                            };
                        }
                    }

                    tick += 1;
                    let used = tick_start.elapsed();
                    if let Some(rem) = Duration::from_millis(50).checked_sub(used) {
                        thread::sleep(rem);
                    }
                }
            })
            .expect("spawn frankrail-tsc sim thread");

        Self {
            snapshot,
            stats,
            watched_platform_positions,
            stop,
            handle: Some(handle),
        }
    }

    pub fn stop_and_stats(mut self) -> SimTickStats {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.stats.read().unwrap().clone()
    }
}

impl Drop for TransitServerSim {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn model_matrix(pos: Vec3, yaw: f32, pitch: f32, scale: Vec3) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        scale,
        Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch),
        pos,
    )
}

/// Map `(siding_id, car_index)` -> authentic MTR `.bbmodel`/`.obj` `vehicle_id` from `WorldData`
/// so multiplayer `S2C::TransitSnapshot` cars render with all 103/103 authentic 3D train models!
pub fn build_siding_car_model_map(world: &WorldData) -> AHashMap<(i64, u8), String> {
    let mut map = AHashMap::with_capacity(world.sidings.len() * 6);
    for siding in &world.sidings {
        for (ci, spec) in siding.vehicle_cars.iter().enumerate() {
            if !spec.vehicle_id.is_empty() {
                map.insert((siding.id, ci as u8), spec.vehicle_id.clone());
            }
        }
    }
    map
}

fn parse_transport_mode(s: &str) -> TransportMode {
    match s.to_ascii_uppercase().as_str() {
        "BOAT" => TransportMode::Boat,
        "AIRPLANE" => TransportMode::Airplane,
        "CABLE_CAR" | "CABLECAR" => TransportMode::CableCar,
        _ => TransportMode::Train,
    }
}

/// Convert a network `S2C::TransitSnapshot` payload from `FrankRailNetServer` into our GPU
/// renderer's `TransitSimSnapshot` with exact rail-top Y, lift-floor Y, and authentic 3D model IDs.
pub fn snapshot_from_network(
    tick: u64,
    sim_millis: i64,
    vehicles: &[NetVehicleCar],
    lifts: &[NetLiftCabin],
    arrivals: &[NetPlatformArrival],
    siding_car_models: &AHashMap<(i64, u8), String>,
) -> TransitSimSnapshot {
    let cars: Vec<SimulatedCarPose> = vehicles
        .iter()
        .map(|v| {
            let model_id = siding_car_models
                .get(&(v.siding_id, v.car_index))
                .or_else(|| siding_car_models.get(&(v.siding_id, 0)))
                .cloned()
                .unwrap_or_else(|| "sp1900_cab_1".to_string());
            let door = v.door_open.clamp(0.0, 1.0);
            SimulatedCarPose {
                siding_id: v.siding_id,
                sim_vehicle_id: v.vehicle_id,
                car_index: v.car_index,
                vehicle_id: model_id,
                // Server NetVehicleCar.y is rail_y + 1.85; renderer places wheels at rail_y + 0.12.
                pos: Vec3::new(v.x as f32, (v.y - 1.73) as f32, v.z as f32),
                yaw: v.yaw,
                pitch: v.pitch,
                length: v.length,
                width: v.width,
                height: v.height.max(3.1),
                livery_rgb: [
                    v.livery_rgb[0] as f32 / 255.0,
                    v.livery_rgb[1] as f32 / 255.0,
                    v.livery_rgb[2] as f32 / 255.0,
                ],
                is_cab: v.is_cab,
                is_reversed: false,
                is_at_depot: false,
                door_open_left: door,
                door_open_right: door,
                headlight_on: true,
                dwelling_platform_id: None,
                speed_mps: v.speed_mps,
                transport_mode: parse_transport_mode(&v.transport_mode),
            }
        })
        .collect();

    let sim_lifts: Vec<SimulatedLiftPose> = lifts
        .iter()
        .map(|l| SimulatedLiftPose {
            lift_id: l.lift_id,
            // Server NetLiftCabin.y is cabin center (floor + height * 0.5); renderer expects cabin floor Y.
            pos: Vec3::new(
                l.x as f32,
                (l.y - (l.height as f64) * 0.5) as f32,
                l.z as f32,
            ),
            size: Vec3::new(l.width, l.height, l.depth),
            yaw_rad: (l.angle_deg - 90.0).to_radians(),
            color_rgb: [
                l.color_rgb[0] as f32 / 255.0,
                l.color_rgb[1] as f32 / 255.0,
                l.color_rgb[2] as f32 / 255.0,
            ],
            door_open: l.door_open,
            is_double_sided: false,
            is_transparent: true,
        })
        .collect();

    let mut pids_boards = Vec::with_capacity(arrivals.len());
    let mut platform_id_to_slot = HashMap::with_capacity(arrivals.len());
    for (idx, a) in arrivals.iter().enumerate() {
        platform_id_to_slot.insert(a.platform_id, idx as u32);
        pids_boards.push(PidsArrivalEntry {
            platform_id: a.platform_id,
            station_name: a.station_name.clone(),
            platform_name: a.platform_name.clone(),
            route_name: a.route_name.clone(),
            destination: a.destination.clone(),
            route_color: a.route_color,
            eta_seconds: a.eta_seconds,
            car_count: a.car_count,
            next_eta_seconds: a.next_eta_seconds,
            next_destination: a.destination.clone(),
            is_live_eta: a.is_live_eta,
        });
    }

    TransitSimSnapshot {
        tick,
        sim_time_sec: (sim_millis as f64) * 0.001,
        cars,
        lifts: sim_lifts,
        pids_boards,
        platform_id_to_slot,
    }
}
