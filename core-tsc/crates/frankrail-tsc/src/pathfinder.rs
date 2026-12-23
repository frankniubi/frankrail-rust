//! Exact rail-graph shortest pathfinder matching `SidingPathFinder` semantics.
//!
//! Uses flat compact vertex-ID indexing + Dijkstra over `(vertex_id, arrival_angle)` states,
//! respecting exact MTR rail directionality (`speed_limit > 0`), `angle == rail.start_angle`
//! or `rail.can_turn_back`, airplane runway hops, `pad_connection_details`, and turnback dwell.

use crate::loader::WorldData;
use crate::model::{PathData, Rail};
use crate::types::{java_round_f64, Angle, Position, TransportMode, Vector};
use rustc_hash::FxHashMap;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

pub const AIRPLANE_SPEED: i64 = 300;
const MAX_AIRPLANE_TURN_ARC: i64 = 128;

/// Pre-indexed compact rail graph for ultra-fast repeated shortest-path queries.
#[derive(Debug, Clone)]
pub struct RailGraph {
    pub positions: Vec<Position>,
    pub pos_to_vid: FxHashMap<Position, u32>,
    /// CSR-like adjacency: edges[vid] = list of outgoing directed rail edges.
    pub edges: Vec<Vec<GraphEdge>>,
    /// Outbound runway vertex flags and inbound runway targets `(vid, arrival_angle, rail_idx)`.
    pub is_runway_outbound: Vec<bool>,
    pub runways_inbound: Vec<(u32, Angle, usize)>,
}

#[derive(Debug, Clone, Copy)]
pub struct GraphEdge {
    pub to_vid: u32,
    pub rail_idx: usize,
    pub start_angle: Angle,
    pub arrival_angle: Angle,
    pub duration_ms: i64,
    pub can_turn_back: bool,
}

#[derive(Debug, Clone)]
pub struct FoundRailPath {
    pub total_time_ms: i64,
    pub segments: Vec<PathData>,
}

/// Reusable scratch buffers for zero-reallocation batch pathfinding.
#[derive(Default)]
pub struct PathfinderScratch {
    dist: Vec<i64>,
    hops: Vec<u32>,
    parent: Vec<u32>,
    epoch: Vec<u32>,
    cur_epoch: u32,
    heap: BinaryHeap<Reverse<(i64, u32, u32)>>,
}

impl PathfinderScratch {
    pub fn with_vertices(num_vertices: usize) -> Self {
        let states = num_vertices * 17;
        Self {
            dist: vec![i64::MAX; states],
            hops: vec![u32::MAX; states],
            parent: vec![u32::MAX; states],
            epoch: vec![0; states],
            cur_epoch: 0,
            heap: BinaryHeap::with_capacity(1024),
        }
    }

    #[inline]
    fn reset(&mut self, num_states: usize) {
        if self.epoch.len() < num_states {
            self.dist.resize(num_states, i64::MAX);
            self.hops.resize(num_states, u32::MAX);
            self.parent.resize(num_states, u32::MAX);
            self.epoch.resize(num_states, 0);
        }
        self.cur_epoch = self.cur_epoch.wrapping_add(1);
        if self.cur_epoch == 0 {
            self.epoch.fill(0);
            self.cur_epoch = 1;
        }
        self.heap.clear();
    }
}

#[inline]
fn encode_state(vid: u32, angle: Option<Angle>) -> u32 {
    let slot = match angle {
        None => 16u32,
        Some(a) => a as u32,
    };
    vid * 17 + slot
}

#[inline]
fn decode_state(state: u32) -> (u32, Option<Angle>) {
    let vid = state / 17;
    let slot = (state % 17) as u8;
    let angle = if slot >= 16 {
        None
    } else {
        Some(Angle::from_u8(slot))
    };
    (vid, angle)
}

impl RailGraph {
    pub fn build(world: &WorldData) -> Self {
        let mut positions: Vec<Position> = world.pos_adjacency.keys().copied().collect();
        positions.sort_unstable();
        let mut pos_to_vid = FxHashMap::default();
        pos_to_vid.reserve(positions.len());
        for (i, &p) in positions.iter().enumerate() {
            pos_to_vid.insert(p, i as u32);
        }

        let mut edges = vec![Vec::new(); positions.len()];
        for (vid, &p1) in positions.iter().enumerate() {
            if let Some(adj) = world.pos_adjacency.get(&p1) {
                let list = &mut edges[vid];
                list.reserve(adj.len());
                for &(p2, rail_idx) in adj {
                    let rail = &world.rails[rail_idx];
                    let speed_limit = rail.get_speed_limit_m_per_ms_from(p1);
                    if speed_limit > 0.0 {
                        let to_vid = pos_to_vid[&p2];
                        let start_angle = rail.get_start_angle(p1);
                        let arrival_angle = rail.get_start_angle(p2).opposite();
                        let duration_ms =
                            java_round_f64(rail.rail_math.get_length() / speed_limit).max(1);
                        list.push(GraphEdge {
                            to_vid,
                            rail_idx,
                            start_angle,
                            arrival_angle,
                            duration_ms,
                            can_turn_back: rail.can_turn_back,
                        });
                    }
                }
            }
        }

        let mut is_runway_outbound = vec![false; positions.len()];
        for &p in &world.runways_outbound {
            if let Some(&vid) = pos_to_vid.get(&p) {
                is_runway_outbound[vid as usize] = true;
            }
        }

        let mut runways_inbound = Vec::with_capacity(world.runways_inbound.len());
        for &(p, rail_idx) in &world.runways_inbound {
            if let Some(&vid) = pos_to_vid.get(&p) {
                let angle = world.rails[rail_idx].get_start_angle(p);
                runways_inbound.push((vid, angle, rail_idx));
            }
        }

        Self {
            positions,
            pos_to_vid,
            edges,
            is_runway_outbound,
            runways_inbound,
        }
    }

    /// Find exact shortest-time rail path between two saved rails (platforms or sidings),
    /// returning MTR-compatible `PathData` segments ready for simulation.
    #[allow(clippy::too_many_arguments)]
    pub fn find_path_between_saved_rails(
        &self,
        world: &WorldData,
        start_pos1: Position,
        start_pos2: Position,
        end_pos1: Position,
        end_pos2: Position,
        end_saved_rail_id: i64,
        end_dwell_time: i64,
        stop_index: i64,
        transport_mode: TransportMode,
        cruising_altitude: i64,
        scratch: &mut PathfinderScratch,
    ) -> Option<FoundRailPath> {
        let &start_vid = self.pos_to_vid.get(&start_pos1)?;
        let &end_vid = self.pos_to_vid.get(&end_pos1)?;
        if start_vid == end_vid {
            return None;
        }

        let num_states = self.positions.len() * 17;
        scratch.reset(num_states);
        let ep = scratch.cur_epoch;

        let start_state = encode_state(start_vid, None);
        scratch.epoch[start_state as usize] = ep;
        scratch.dist[start_state as usize] = 0;
        scratch.hops[start_state as usize] = 0;
        scratch.parent[start_state as usize] = u32::MAX;
        scratch.heap.push(Reverse((0i64, 0u32, start_state)));

        let mut best_goal_state: Option<u32> = None;
        let mut best_goal_time = i64::MAX;
        let mut best_goal_hops = u32::MAX;

        while let Some(Reverse((d, h, state))) = scratch.heap.pop() {
            if d > best_goal_time || (d == best_goal_time && h > best_goal_hops) {
                break;
            }
            if scratch.epoch[state as usize] == ep
                && (d > scratch.dist[state as usize]
                    || (d == scratch.dist[state as usize] && h > scratch.hops[state as usize]))
            {
                continue;
            }

            let (vid, cur_angle) = decode_state(state);
            if vid == end_vid && d > 0 {
                if d < best_goal_time || (d == best_goal_time && h < best_goal_hops) {
                    best_goal_time = d;
                    best_goal_hops = h;
                    best_goal_state = Some(state);
                }
                continue;
            }

            let next_h = h + 1;
            for edge in &self.edges[vid as usize] {
                if cur_angle.is_none()
                    || cur_angle == Some(edge.start_angle)
                    || edge.can_turn_back
                {
                    let nd = d + edge.duration_ms;
                    if nd > best_goal_time {
                        continue;
                    }
                    let next_state = encode_state(edge.to_vid, Some(edge.arrival_angle));
                    let ns = next_state as usize;
                    let better = if scratch.epoch[ns] != ep {
                        true
                    } else {
                        nd < scratch.dist[ns] || (nd == scratch.dist[ns] && next_h < scratch.hops[ns])
                    };
                    if better {
                        scratch.epoch[ns] = ep;
                        scratch.dist[ns] = nd;
                        scratch.hops[ns] = next_h;
                        scratch.parent[ns] = state;
                        scratch.heap.push(Reverse((nd, next_h, next_state)));
                    }
                }
            }

            if transport_mode == TransportMode::Airplane && self.is_runway_outbound[vid as usize] {
                let nd = d + 1;
                if nd <= best_goal_time {
                    for &(in_vid, in_angle, _) in &self.runways_inbound {
                        let next_state = encode_state(in_vid, Some(in_angle));
                        let ns = next_state as usize;
                        let better = if scratch.epoch[ns] != ep {
                            true
                        } else {
                            nd < scratch.dist[ns]
                                || (nd == scratch.dist[ns] && next_h < scratch.hops[ns])
                        };
                        if better {
                            scratch.epoch[ns] = ep;
                            scratch.dist[ns] = nd;
                            scratch.hops[ns] = next_h;
                            scratch.parent[ns] = state;
                            scratch.heap.push(Reverse((nd, next_h, next_state)));
                        }
                    }
                }
            }
        }

        let goal_state = best_goal_state?;
        // Reconstruct (Position, Option<Angle>) sequence
        let mut nodes: Vec<(Position, Option<Angle>)> = Vec::new();
        let mut cur = goal_state;
        while cur != u32::MAX {
            let (v, a) = decode_state(cur);
            nodes.push((self.positions[v as usize], a));
            if cur == start_state {
                break;
            }
            cur = scratch.parent[cur as usize];
        }
        nodes.reverse();

        // Pad start and end saved rail endpoints identically to SidingPathFinder.padConnectionDetailsList
        pad_connection_details(&mut nodes, world, start_pos1, start_pos2, false);
        pad_connection_details(&mut nodes, world, end_pos1, end_pos2, true);

        let mut segments = Vec::with_capacity(nodes.len());
        for i in 1..nodes.len() {
            let p1 = nodes[i - 1].0;
            let p2 = nodes[i].0;
            if let Some(&rail_idx) = world.positions_to_rail.get(&(p1, p2)) {
                let rail = &world.rails[rail_idx];
                let a1 = rail.get_start_angle(p1);
                let a2 = rail.get_start_angle(p2);
                let len = rail.rail_math.get_length();
                let (saved_id, dwell, s_idx) = if i == nodes.len() - 1 {
                    (end_saved_rail_id, end_dwell_time, stop_index + 1)
                } else if rail.can_turn_back && i + 1 < nodes.len() && nodes[i + 1].0 == p1 {
                    (0, 1, stop_index)
                } else {
                    (0, 0, stop_index)
                };
                segments.push(PathData::new(
                    saved_id,
                    dwell,
                    s_idx,
                    0.0,
                    len,
                    p1,
                    a1,
                    p2,
                    a2,
                    Some(rail_idx),
                    len,
                    rail.get_speed_limit_kmh_rev(p1 > p2),
                ));
            } else if transport_mode == TransportMode::Airplane {
                if let (Some(angle1), Some(angle2)) = (nodes[i - 1].1, nodes[i].1) {
                    build_airplane_arc(
                        p1,
                        angle1,
                        p2,
                        angle2,
                        cruising_altitude,
                        stop_index,
                        &mut segments,
                    );
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }

        if segments.len() < 2 {
            return None;
        }

        Some(FoundRailPath {
            total_time_ms: best_goal_time,
            segments,
        })
    }

    /// Generate the full main-route path for a depot (chaining all `platforms_in_route`).
    pub fn find_depot_main_path(
        &self,
        world: &WorldData,
        depot_idx: usize,
        scratch: &mut PathfinderScratch,
    ) -> Option<(i64, Vec<PathData>)> {
        let depot = &world.depots[depot_idx];
        let plat_indices = &world.depot_platforms_in_route[depot_idx];
        if plat_indices.len() < 2 {
            return None;
        }
        let mut full_path: Vec<PathData> = Vec::new();
        let mut total_time = 0i64;

        for i in 0..(plat_indices.len() - 1) {
            let p_start = &world.platforms[plat_indices[i]];
            let p_end = &world.platforms[plat_indices[i + 1]];
            let found = self.find_path_between_saved_rails(
                world,
                p_start.position1,
                p_start.position2,
                p_end.position1,
                p_end.position2,
                p_end.id,
                p_end.effective_dwell_time(),
                i as i64,
                depot.transport_mode,
                depot.cruising_altitude,
                scratch,
            )?;
            total_time += found.total_time_ms;
            let mut segs = found.segments;
            if overlapping_paths(&full_path, &segs) {
                segs.remove(0);
            }
            full_path.extend(segs);
        }

        Some((total_time, full_path))
    }
}

#[inline]
pub fn overlapping_paths(path: &[PathData], new_path: &[PathData]) -> bool {
    match (path.last(), new_path.first()) {
        (Some(a), Some(b)) => a.is_same_rail(b),
        _ => false,
    }
}

fn pad_connection_details(
    nodes: &mut Vec<(Position, Option<Angle>)>,
    world: &WorldData,
    saved_p1: Position,
    saved_p2: Position,
    is_end: bool,
) {
    if nodes.is_empty() {
        return;
    }
    let contains = |p: Position| p == saved_p1 || p == saved_p2;
    let other = |p: Position| if p == saved_p1 { saved_p2 } else { saved_p1 };

    let last_pos = if is_end {
        nodes.last().unwrap().0
    } else {
        nodes[0].0
    };

    if !contains(last_pos) {
        if let Some(adj) = world.pos_adjacency.get(&last_pos) {
            if let Some(&(new_pos, _)) = adj.iter().find(|&&(p, _)| contains(p)) {
                if is_end {
                    nodes.push((new_pos, None));
                    nodes.push((other(new_pos), None));
                } else {
                    nodes.insert(0, (new_pos, None));
                    nodes.insert(0, (other(new_pos), None));
                }
            }
        }
    } else if nodes.len() > 1 {
        let neighbor_pos = if is_end {
            nodes[nodes.len() - 2].0
        } else {
            nodes[1].0
        };
        if !contains(neighbor_pos) {
            if is_end {
                nodes.push((other(last_pos), None));
            } else {
                nodes.insert(0, (other(last_pos), None));
            }
        }
    }
}

fn build_airplane_arc(
    p1: Position,
    angle1: Angle,
    p2: Position,
    angle2: Angle,
    cruising_altitude: i64,
    stop_index: i64,
    out: &mut Vec<PathData>,
) {
    let hd1 = cruising_altitude - p1.y;
    let hd2 = cruising_altitude - p2.y;
    let cp1 = p1.offset(
        java_round_f64(angle1.cos() * (hd1.abs() as f64) * 4.0),
        hd1,
        java_round_f64(angle1.sin() * (hd1.abs() as f64) * 4.0),
    );
    let cp4 = p2.offset(
        java_round_f64(-angle2.cos() * (hd2.abs() as f64) * 4.0),
        hd2,
        java_round_f64(-angle2.sin() * (hd2.abs() as f64) * 4.0),
    );
    let turn_arc = MAX_AIRPLANE_TURN_ARC.min(cp1.manhattan_distance(cp4) / 8);

    out.push(make_airplane_path_data(
        p1,
        angle1,
        cp1,
        angle1.opposite(),
        stop_index,
    ));

    let expected_angle = Angle::from_angle(
        ((cp4.z - cp1.z) as f64)
            .atan2((cp4.x - cp1.x) as f64)
            .to_degrees() as f32,
    );
    let cp2 = add_airplane_turn(angle1, cp1, expected_angle, turn_arc, out, stop_index, false);
    let mut temp = Vec::new();
    let cp3 = add_airplane_turn(
        angle2.opposite(),
        cp4,
        expected_angle.opposite(),
        turn_arc,
        &mut temp,
        stop_index,
        true,
    );

    out.push(make_airplane_path_data(
        cp2,
        expected_angle,
        cp3,
        expected_angle.opposite(),
        stop_index,
    ));
    out.extend(temp);
    out.push(make_airplane_path_data(
        cp4,
        angle2,
        p2,
        angle2.opposite(),
        stop_index,
    ));
}

fn add_airplane_turn(
    start_angle: Angle,
    start_pos: Position,
    expected_angle: Angle,
    turn_arc: i64,
    out: &mut Vec<PathData>,
    stop_index: i64,
    reverse: bool,
) -> Position {
    let diff = expected_angle.sub(start_angle);
    let turn_right = diff.angle_radians() > 0.0;
    let mut temp_angle = start_angle;
    let mut temp_pos = start_pos;

    for _ in 0..16 {
        if temp_angle == expected_angle {
            break;
        }
        let old_angle = temp_angle;
        let old_pos = temp_pos;
        let rot = if turn_right { Angle::SEE } else { Angle::NEE };
        temp_angle = temp_angle.add(rot);
        let offset = Vector::new(turn_arc as f64, 0.0, 0.0)
            .rotate_y(-old_angle.angle_radians() - rot.angle_radians() / 2.0);
        temp_pos = old_pos.offset(
            java_round_f64(offset.x),
            java_round_f64(offset.y),
            java_round_f64(offset.z),
        );
        if reverse {
            out.insert(
                0,
                make_airplane_path_data(
                    temp_pos,
                    temp_angle.opposite(),
                    old_pos,
                    old_angle,
                    stop_index,
                ),
            );
        } else {
            out.push(make_airplane_path_data(
                old_pos,
                old_angle,
                temp_pos,
                temp_angle.opposite(),
                stop_index,
            ));
        }
    }
    temp_pos
}

fn make_airplane_path_data(
    p1: Position,
    a1: Angle,
    p2: Position,
    a2: Angle,
    stop_index: i64,
) -> PathData {
    let rail = Rail::build(
        p1,
        a1,
        p2,
        a2,
        crate::types::RailShape::Quadratic,
        0.0,
        Vec::new(),
        AIRPLANE_SPEED,
        0,
        false,
        false,
        true,
        false,
        false,
        false,
        smallvec::SmallVec::new(),
        TransportMode::Airplane,
        true,
    );
    let len = rail.rail_math.get_length();
    PathData::new(0, 0, stop_index, 0.0, len, p1, a1, p2, a2, None, len, AIRPLANE_SPEED)
}
