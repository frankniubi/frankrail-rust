//! Fast Dense-ID Directed Rail-Graph Dijkstra Pathfinder for MTR Depot / Siding Pathfinding.
//!
//! Mirrors `frankrail-tsc`'s verified exact rail-graph Dijkstra (`49/49` exact rail-hex match,
//! solving all MTR Java 500k-step dense-hub timeouts in microseconds) using:
//! - Flat CSR adjacency storage (`adj_offsets` + 16-byte `DirectedEdge` records)
//! - `(node_id, arrival_angle)` state space (`17` slots per node: `0..15` compass angles + `16` = unconstrained start)
//! - Exact MTR travel-time cost `round(len * 3600.0 / speed_kmh).max(1)` ms with `(time_ms, hops)` lexicographical tie-break
//! - Thread-local epoch-stamped scratch buffers (O(1) reset, zero heap allocation on repeated queries!)
//! - Support for one-way rules (`EDGE_FLAG_ONE_WAY = 0x01`), MTR per-rail turnback flags
//!   (`EDGE_FLAG_CAN_TURN_BACK = 0x02`), and query-level 180° turnback (`allow_turnback = true`).

use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

pub static STAT_PF_SYNCS: AtomicU64 = AtomicU64::new(0);
pub static STAT_PF_QUERIES: AtomicU64 = AtomicU64::new(0);
pub static STAT_PF_FOUND: AtomicU64 = AtomicU64::new(0);

/// `edgeOneWay` bit 0: when set, edge is strictly one-way (`from -> to` only).
/// When clear (`0`), edge is bidirectional (`from -> to` AND reverse `to -> from` with opposite angles).
pub const EDGE_FLAG_ONE_WAY: u8 = 0x01;

/// `edgeOneWay` bit 1: when set, marks an MTR turnback rail (`rail.canTurnBack()`), allowing
/// direction reversal onto this edge just like MTR `SidingPathFinder` / `frankrail-tsc`.
pub const EDGE_FLAG_CAN_TURN_BACK: u8 = 0x02;

const STATES_PER_NODE: usize = 17;
const ANGLE_NONE_SLOT: u32 = 16;

/// Small penalty (1 second) applied when reversing 180° via query-level `allow_turnback = true`
/// on a normal (non-`CAN_TURN_BACK`) rail, ensuring smooth forward paths always beat unnecessary reversals.
const QUERY_TURNBACK_PENALTY_MS: i64 = 1_000;

/// Exact Java `Math.round(double)` semantics (`floor(x + 0.5)`).
#[inline(always)]
fn java_round_f64(x: f64) -> i64 {
    if x.is_nan() {
        0
    } else {
        (x + 0.5).floor() as i64
    }
}

#[inline(always)]
fn opposite_angle(a: u8) -> u8 {
    (a + 8) & 15
}

#[inline(always)]
fn encode_state(node: u32, angle: Option<u8>) -> u32 {
    let slot = match angle {
        None => ANGLE_NONE_SLOT,
        Some(a) => (a & 15) as u32,
    };
    node * (STATES_PER_NODE as u32) + slot
}

#[inline(always)]
fn decode_state(state: u32) -> (u32, Option<u8>) {
    let node = state / (STATES_PER_NODE as u32);
    let slot = state % (STATES_PER_NODE as u32);
    if slot >= 16 {
        (node, None)
    } else {
        (node, Some(slot as u8))
    }
}

/// Compact 16-byte CSR directed transition record (4 transitions per 64-byte cache line).
#[derive(Clone, Copy, Debug)]
pub struct DirectedEdge {
    pub to_node: u32,
    pub edge_idx: i32,
    pub duration_ms: u32,
    pub from_angle: u8,
    pub to_angle: u8,
    pub can_turn_back: bool,
    pub _pad: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindPathResult {
    Found(usize),
    NotFound,
    Overflow(usize),
}

#[derive(Default)]
struct PathfinderScratch {
    dist: Vec<i64>,
    hops: Vec<u32>,
    parent_state: Vec<u32>,
    parent_edge: Vec<i32>,
    epoch: Vec<u32>,
    cur_epoch: u32,
    heap: BinaryHeap<Reverse<(i64, u32, u32)>>,
    reconstructed: Vec<i32>,
}

impl PathfinderScratch {
    #[inline]
    fn reset(&mut self, num_states: usize) {
        if self.epoch.len() < num_states {
            self.dist.resize(num_states, i64::MAX);
            self.hops.resize(num_states, u32::MAX);
            self.parent_state.resize(num_states, u32::MAX);
            self.parent_edge.resize(num_states, -1);
            self.epoch.resize(num_states, 0);
        }
        self.cur_epoch = self.cur_epoch.wrapping_add(1);
        if self.cur_epoch == 0 {
            self.epoch.fill(0);
            self.cur_epoch = 1;
        }
        self.heap.clear();
        self.reconstructed.clear();
    }
}

thread_local! {
    static PF_SCRATCH: RefCell<PathfinderScratch> = RefCell::new(PathfinderScratch::default());
}

/// CSR-indexed dense-ID directed rail graph.
#[derive(Default)]
pub struct PathfinderGraph {
    pub node_x: Vec<i64>,
    pub node_y: Vec<i64>,
    pub node_z: Vec<i64>,
    pub num_nodes: usize,
    pub num_input_edges: usize,
    pub adj_offsets: Vec<u32>,
    pub adj_edges: Vec<DirectedEdge>,
}

impl PathfinderGraph {
    pub fn new() -> Self {
        Self {
            node_x: Vec::new(),
            node_y: Vec::new(),
            node_z: Vec::new(),
            num_nodes: 0,
            num_input_edges: 0,
            adj_offsets: vec![0],
            adj_edges: Vec::new(),
        }
    }

    /// Synchronizes the dense-ID rail graph into compact CSR adjacency arrays.
    ///
    /// Angle convention (matching MTR traveling direction):
    /// - `edge_from_angle[e]` (`0..=15`): heading departing `edge_from[e]` along edge `e`.
    /// - `edge_to_angle[e]` (`0..=15`): arrival heading at `edge_to[e]` when traversing `edge_from -> edge_to`.
    ///   (Continuity at `edge_to[e]` matches outgoing edges whose `from_angle == edge_to_angle[e]`.)
    /// - When `(edge_one_way[e] & EDGE_FLAG_ONE_WAY) == 0`, the reverse transition
    ///   `(edge_to, opposite(edge_to_angle)) -> (edge_from, opposite(edge_from_angle))` is automatically added
    ///   with the same `edge_idx = e` and duration!
    /// - `edge_speed[e]` (`> 0`, km/h): duration is `round(edge_len * 3600.0 / edge_speed).max(1)` ms.
    ///   Edges with `edge_speed <= 0`, non-finite len/speed, or out-of-range node IDs are skipped.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_graph(
        &mut self,
        node_x: &[i64],
        node_y: &[i64],
        node_z: &[i64],
        edge_from: &[i32],
        edge_to: &[i32],
        edge_from_angle: &[i32],
        edge_to_angle: &[i32],
        edge_len: &[f64],
        edge_speed: &[f64],
        edge_one_way: &[u8],
    ) -> Result<usize, i32> {
        let num_nodes = node_x.len();
        if node_y.len() != num_nodes || node_z.len() != num_nodes {
            return Err(-1);
        }
        let num_edges = edge_from.len();
        if edge_to.len() != num_edges
            || edge_from_angle.len() != num_edges
            || edge_to_angle.len() != num_edges
            || edge_len.len() != num_edges
            || edge_speed.len() != num_edges
            || edge_one_way.len() != num_edges
        {
            return Err(-2);
        }
        if num_nodes > (u32::MAX as usize) / STATES_PER_NODE {
            return Err(-3);
        }

        self.node_x.clear();
        self.node_x.extend_from_slice(node_x);
        self.node_y.clear();
        self.node_y.extend_from_slice(node_y);
        self.node_z.clear();
        self.node_z.extend_from_slice(node_z);
        self.num_nodes = num_nodes;
        self.num_input_edges = num_edges;

        if num_nodes == 0 {
            self.adj_offsets.clear();
            self.adj_offsets.push(0);
            self.adj_edges.clear();
            return Ok(0);
        }

        // Pass 1: count outgoing directed edges per node for exact CSR offsets
        let mut counts = vec![0u32; num_nodes];
        let mut total_directed = 0usize;
        for e in 0..num_edges {
            let u = edge_from[e];
            let v = edge_to[e];
            if u < 0 || v < 0 || (u as usize) >= num_nodes || (v as usize) >= num_nodes {
                continue;
            }
            let len = edge_len[e];
            let spd = edge_speed[e];
            if !len.is_finite() || !spd.is_finite() || len < 0.0 || spd <= 0.0 {
                continue;
            }
            counts[u as usize] += 1;
            total_directed += 1;
            if (edge_one_way[e] & EDGE_FLAG_ONE_WAY) == 0 {
                counts[v as usize] += 1;
                total_directed += 1;
            }
        }

        self.adj_offsets.clear();
        self.adj_offsets.resize(num_nodes + 1, 0);
        let mut running = 0u32;
        for i in 0..num_nodes {
            self.adj_offsets[i] = running;
            running = running.saturating_add(counts[i]);
        }
        self.adj_offsets[num_nodes] = running;

        // Pass 2: scatter CSR directed edges
        let dummy = DirectedEdge {
            to_node: 0,
            edge_idx: -1,
            duration_ms: 1,
            from_angle: 0,
            to_angle: 0,
            can_turn_back: false,
            _pad: 0,
        };
        self.adj_edges.clear();
        self.adj_edges.resize(total_directed, dummy);

        let mut cursor = self.adj_offsets[..num_nodes].to_vec();
        for e in 0..num_edges {
            let u = edge_from[e];
            let v = edge_to[e];
            if u < 0 || v < 0 || (u as usize) >= num_nodes || (v as usize) >= num_nodes {
                continue;
            }
            let len = edge_len[e];
            let spd = edge_speed[e];
            if !len.is_finite() || !spd.is_finite() || len < 0.0 || spd <= 0.0 {
                continue;
            }
            let raw_ms = java_round_f64((len * 3600.0) / spd);
            let duration_ms = raw_ms.clamp(1, u32::MAX as i64) as u32;
            let a_from = edge_from_angle[e].rem_euclid(16) as u8;
            let a_to = edge_to_angle[e].rem_euclid(16) as u8;
            let flags = edge_one_way[e];
            let can_turn_back = (flags & EDGE_FLAG_CAN_TURN_BACK) != 0;

            let idx_fwd = cursor[u as usize] as usize;
            cursor[u as usize] += 1;
            self.adj_edges[idx_fwd] = DirectedEdge {
                to_node: v as u32,
                edge_idx: e as i32,
                duration_ms,
                from_angle: a_from,
                to_angle: a_to,
                can_turn_back,
                _pad: 0,
            };

            if (flags & EDGE_FLAG_ONE_WAY) == 0 {
                let idx_rev = cursor[v as usize] as usize;
                cursor[v as usize] += 1;
                self.adj_edges[idx_rev] = DirectedEdge {
                    to_node: u as u32,
                    edge_idx: e as i32,
                    duration_ms,
                    from_angle: opposite_angle(a_to),
                    to_angle: opposite_angle(a_from),
                    can_turn_back,
                    _pad: 0,
                };
            }
        }

        Ok(num_edges)
    }

    /// Runs exact shortest-time Dijkstra over `(node_id, arrival_angle)` states using
    /// thread-local scratch buffers and invokes `emit` with the reconstructed `&[i32]` edge sequence.
    ///
    /// - `start_angle`: `0..=15` constrains initial departure heading; `< 0` allows any departure heading.
    /// - `end_angle`: `0..=15` constrains required arrival heading at `end_node`; `< 0` accepts any arrival heading.
    /// - `allow_turnback`: when `true`, allows 180° reversal (`edge.from_angle == opposite(cur_angle)`)
    ///   with a small `1000 ms` penalty in addition to any explicit `EDGE_FLAG_CAN_TURN_BACK` rails.
    #[allow(clippy::too_many_arguments)]
    pub fn find_path_with<F>(
        &self,
        start_node: i32,
        start_angle: i32,
        end_node: i32,
        end_angle: i32,
        allow_turnback: bool,
        emit: F,
    ) -> FindPathResult
    where
        F: FnOnce(&[i32]) -> Result<(), usize>,
    {
        if self.num_nodes == 0
            || start_node < 0
            || end_node < 0
            || (start_node as usize) >= self.num_nodes
            || (end_node as usize) >= self.num_nodes
        {
            return FindPathResult::NotFound;
        }

        let start_ang_opt = if start_angle < 0 {
            None
        } else {
            Some(start_angle.rem_euclid(16) as u8)
        };
        let end_ang_opt = if end_angle < 0 {
            None
        } else {
            Some(end_angle.rem_euclid(16) as u8)
        };

        if start_node == end_node
            && (start_ang_opt.is_none() || end_ang_opt.is_none() || start_ang_opt == end_ang_opt)
        {
            return match emit(&[]) {
                Ok(()) => FindPathResult::Found(0),
                Err(needed) => FindPathResult::Overflow(needed),
            };
        }

        let start_vid = start_node as u32;
        let end_vid = end_node as u32;
        let num_states = self.num_nodes * STATES_PER_NODE;

        PF_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            scratch.reset(num_states);
            let ep = scratch.cur_epoch;

            let start_state = encode_state(start_vid, start_ang_opt);
            let ss = start_state as usize;
            scratch.epoch[ss] = ep;
            scratch.dist[ss] = 0;
            scratch.hops[ss] = 0;
            scratch.parent_state[ss] = u32::MAX;
            scratch.parent_edge[ss] = -1;
            scratch.heap.push(Reverse((0i64, 0u32, start_state)));

            let mut best_goal_state: Option<u32> = None;
            let mut best_goal_time = i64::MAX;
            let mut best_goal_hops = u32::MAX;

            while let Some(Reverse((d, h, state))) = scratch.heap.pop() {
                if d > best_goal_time || (d == best_goal_time && h > best_goal_hops) {
                    break;
                }
                let st_idx = state as usize;
                if scratch.epoch[st_idx] == ep
                    && (d > scratch.dist[st_idx]
                        || (d == scratch.dist[st_idx] && h > scratch.hops[st_idx]))
                {
                    continue;
                }

                let (vid, cur_angle) = decode_state(state);
                if vid == end_vid && h > 0 {
                    let angle_ok = match end_ang_opt {
                        None => true,
                        Some(req) => cur_angle == Some(req),
                    };
                    if angle_ok {
                        if d < best_goal_time || (d == best_goal_time && h < best_goal_hops) {
                            best_goal_time = d;
                            best_goal_hops = h;
                            best_goal_state = Some(state);
                        }
                        continue;
                    }
                }

                let edge_start = self.adj_offsets[vid as usize] as usize;
                let edge_end = self.adj_offsets[vid as usize + 1] as usize;
                let next_h = h + 1;

                for edge in &self.adj_edges[edge_start..edge_end] {
                    let (allowed, penalty) = match cur_angle {
                        None => (true, 0i64),
                        Some(ca) if ca == edge.from_angle => (true, 0i64),
                        Some(_) if edge.can_turn_back => (true, 0i64),
                        Some(ca) if allow_turnback && edge.from_angle == opposite_angle(ca) => {
                            (true, QUERY_TURNBACK_PENALTY_MS)
                        }
                        _ => (false, 0i64),
                    };
                    if !allowed {
                        continue;
                    }

                    let nd = d
                        .saturating_add(edge.duration_ms as i64)
                        .saturating_add(penalty);
                    if nd > best_goal_time {
                        continue;
                    }

                    let next_state = encode_state(edge.to_node, Some(edge.to_angle));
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
                        scratch.parent_state[ns] = state;
                        scratch.parent_edge[ns] = edge.edge_idx;
                        scratch.heap.push(Reverse((nd, next_h, next_state)));
                    }
                }
            }

            let goal_state = match best_goal_state {
                Some(s) => s,
                None => return FindPathResult::NotFound,
            };

            let mut cur = goal_state;
            while cur != start_state && cur != u32::MAX {
                let ci = cur as usize;
                let pe = scratch.parent_edge[ci];
                if pe < 0 {
                    return FindPathResult::NotFound;
                }
                scratch.reconstructed.push(pe);
                cur = scratch.parent_state[ci];
            }
            if cur != start_state {
                return FindPathResult::NotFound;
            }
            scratch.reconstructed.reverse();

            let len = scratch.reconstructed.len();
            match emit(&scratch.reconstructed) {
                Ok(()) => FindPathResult::Found(len),
                Err(needed) => FindPathResult::Overflow(needed),
            }
        })
    }

    /// Convenience helper copying the path into `out_edges`.
    #[allow(clippy::too_many_arguments)]
    pub fn find_path(
        &self,
        start_node: i32,
        start_angle: i32,
        end_node: i32,
        end_angle: i32,
        allow_turnback: bool,
        out_edges: &mut [i32],
    ) -> FindPathResult {
        self.find_path_with(
            start_node,
            start_angle,
            end_node,
            end_angle,
            allow_turnback,
            |path| {
                if path.len() > out_edges.len() {
                    Err(path.len())
                } else {
                    out_edges[..path.len()].copy_from_slice(path);
                    Ok(())
                }
            },
        )
    }
}

static NEXT_PF_ID: AtomicI64 = AtomicI64::new(1);
static PATHFINDERS: OnceLock<RwLock<FxHashMap<i64, PathfinderGraph>>> = OnceLock::new();

#[inline]
fn pathfinders() -> &'static RwLock<FxHashMap<i64, PathfinderGraph>> {
    PATHFINDERS.get_or_init(|| RwLock::new(FxHashMap::default()))
}

pub fn create_pathfinder() -> i64 {
    let id = NEXT_PF_ID.fetch_add(1, Ordering::Relaxed);
    let mut guard = pathfinders().write().unwrap_or_else(|e| e.into_inner());
    guard.insert(id, PathfinderGraph::new());
    id
}

pub fn destroy_pathfinder(handle: i64) {
    let mut guard = pathfinders().write().unwrap_or_else(|e| e.into_inner());
    guard.remove(&handle);
}

pub fn with_pf_read<R>(handle: i64, f: impl FnOnce(&PathfinderGraph) -> R) -> Option<R> {
    let guard = pathfinders().read().unwrap_or_else(|e| e.into_inner());
    guard.get(&handle).map(f)
}

pub fn with_pf_write<R>(handle: i64, f: impl FnOnce(&mut PathfinderGraph) -> R) -> Option<R> {
    let mut guard = pathfinders().write().unwrap_or_else(|e| e.into_inner());
    guard.get_mut(&handle).map(f)
}
