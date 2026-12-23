//! Server-side Native Rail / Signal-Block Occupancy, Spatial-Grid Client Filter,
//! Visibility Delta Tracking, Batch Tick & Vehicle Interval Overlap Solver.
//!
//! 0.2.0 Upgrades:
//! - 2D XZ CSR spatial grid (`128×128` block cells) + compact `i32` SoA AABB bounds for
//!   `filter_rails_for_clients_all` (eliminates O(clients × all_rails) scan while preserving
//!   exact `rail_idx` grouping and 100% parity for 1, 4, 64, 500+ concurrent clients!).
//! - Optional native dirty-flag & per-client visibility delta tracking (`sync_rail_dirty_flags`
//!   + `filter_rails_for_clients_delta`) emitting only `ADDED` / `DIRTY` / `REMOVED` events to
//!   slash Java `Client.update` dispatch churn on stationary/steady-state ticks.

use crate::rail_math::is_between_pos;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::RwLock;

pub static STAT_SERVER_TICKS: AtomicU64 = AtomicU64::new(0);
pub static STAT_SERVER_RAILS_SCANNED: AtomicU64 = AtomicU64::new(0);
pub static STAT_SERVER_VISIBLE_EVENTS: AtomicU64 = AtomicU64::new(0);
pub static STAT_SERVER_OVERLAP_QUERIES: AtomicU64 = AtomicU64::new(0);
pub static STAT_SERVER_SIGNAL_RESERVES: AtomicU64 = AtomicU64::new(0);
pub static STAT_SERVER_DELTA_TICKS: AtomicU64 = AtomicU64::new(0);
pub static STAT_SERVER_DELTA_EVENTS: AtomicU64 = AtomicU64::new(0);

/// Event operation codes stored in bits `30..=31` (`(packed >>> 30) & 3` in Java) of
/// `filter_rails_for_clients_delta` output events. Lower 30 bits (`packed & 0x3FFF_FFFF`) = `client_idx`.
pub const DELTA_OP_ADDED: u32 = 0;
pub const DELTA_OP_DIRTY: u32 = 1;
pub const DELTA_OP_REMOVED: u32 = 2;

/// 2D XZ spatial grid cell shift (`1 << 7 = 128` blocks per cell).
const GRID_SHIFT: i32 = 7;
/// Maximum XZ cells a single rail may populate before going into `overflow_rails`.
const MAX_CELLS_PER_RAIL: i64 = 64;
/// Maximum XZ cells a single client query probes via grid before falling back to tight SoA linear scan.
const MAX_CELLS_PER_CLIENT: i64 = 256;
/// Safe coordinate bound for `i32` SoA fast path (well beyond Minecraft's +/-30M border).
const I32_COORD_LIMIT: i64 = 500_000_000;

#[inline(always)]
fn pack_xz(cx: i32, cz: i32) -> u64 {
    ((cx as u32 as u64) << 32) | (cz as u32 as u64)
}

#[inline(always)]
pub fn pack_delta_client_op(client_idx: usize, op: u32) -> i32 {
    (((op & 3) << 30) | ((client_idx as u32) & 0x3FFF_FFFF)) as i32
}

#[derive(Clone, Copy, Debug, Default)]
struct RailAabb {
    min_x: i64,
    min_y: i64,
    min_z: i64,
    max_x: i64,
    max_y: i64,
    max_z: i64,
}

#[derive(Clone, Debug, Default)]
struct RailSignalState {
    signal_colors: Vec<i64>,
    pre_blocked: Vec<(i64, i64)>, // (color, vehicle_id)
    pre_blocked_old: Vec<(i64, i64)>,
    cur_blocked: Vec<(i64, i64)>,
    cur_blocked_old: Vec<(i64, i64)>,
    manual_cooldown_ms: i64,
    manual_colors: Vec<i64>,
    blocked_dirty: bool,
    manual_dirty: bool,
}

impl RailSignalState {
    #[inline]
    fn put_color(vec: &mut Vec<(i64, i64)>, color: i64, vehicle_id: i64) {
        for kv in vec.iter_mut() {
            if kv.0 == color {
                kv.1 = vehicle_id;
                return;
            }
        }
        vec.push((color, vehicle_id));
    }

    #[inline]
    fn same_keys(a: &[(i64, i64)], b: &[(i64, i64)]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        for (k, _) in a {
            if !b.iter().any(|(bk, _)| bk == k) {
                return false;
            }
        }
        true
    }

    #[inline]
    fn is_not_blocked(vec: &[(i64, i64)], vehicle_id: i64) -> bool {
        vec.iter().all(|&(_, vid)| vid == vehicle_id)
    }

    #[inline]
    fn has_color(&self, color: i64) -> bool {
        self.signal_colors.contains(&color)
    }
}

#[derive(Clone, Copy, Debug)]
struct BlockedSegment {
    start: f64,
    end: f64,
    vehicle_id: i64,
}

/// Exact match to `org.mtr.core.tool.Utilities.isIntersecting(a1, a2, b1, b2)`.
#[inline(always)]
fn is_between_f64(val: f64, a: f64, b: f64) -> bool {
    let lo = a.min(b);
    let hi = a.max(b);
    val >= lo && val <= hi
}

#[inline(always)]
fn is_intersecting(a1: f64, a2: f64, b1: f64, b2: f64) -> bool {
    is_between_f64(b1, a1, a2)
        || is_between_f64(b2, a1, a2)
        || is_between_f64(a1, b1, b2)
        || is_between_f64(a2, b1, b2)
}

/// Exact match to `org.mtr.core.data.VehiclePosition.getClosestOverlap`.
#[inline]
fn closest_overlap_for_rail(
    segs: &[BlockedSegment],
    start_pos: f64,
    end_pos: f64,
    reverse_positions: bool,
    vehicle_id: i64,
) -> f64 {
    let mut min_overlap = f64::MAX;
    let mut found = false;
    for s in segs {
        if vehicle_id != s.vehicle_id && is_intersecting(start_pos, end_pos, s.start, s.end) {
            let ov = if reverse_positions {
                (end_pos - s.end).max(0.0)
            } else {
                (s.start - start_pos).max(0.0)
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

/// Thread-local zero-allocation scratch buffers for spatial-grid deduplication & rail-grouped emission.
#[derive(Default)]
struct FilterScratch {
    seen_epoch: Vec<u32>,
    cur_seen_epoch: u32,
    head_epoch: Vec<u32>,
    cur_head_epoch: u32,
    head: Vec<u32>,
    tail: Vec<u32>,
    hit_rails: Vec<u32>,
    /// Linked-list nodes `(client_idx, next_node_idx)` preserving ascending `client_idx` per `rail_idx`.
    nodes: Vec<(u32, u32)>,
}

impl FilterScratch {
    #[inline]
    fn ensure_rails(&mut self, n: usize) {
        if self.seen_epoch.len() < n {
            self.seen_epoch.resize(n, 0);
        }
        if self.head_epoch.len() < n {
            self.head_epoch.resize(n, 0);
            self.head.resize(n, u32::MAX);
            self.tail.resize(n, u32::MAX);
        }
    }

    #[inline]
    fn next_seen_epoch(&mut self) -> u32 {
        self.cur_seen_epoch = self.cur_seen_epoch.wrapping_add(1);
        if self.cur_seen_epoch == 0 {
            self.seen_epoch.fill(0);
            self.cur_seen_epoch = 1;
        }
        self.cur_seen_epoch
    }

    #[inline]
    fn begin_multi_client(&mut self, n: usize) -> u32 {
        self.ensure_rails(n);
        self.cur_head_epoch = self.cur_head_epoch.wrapping_add(1);
        if self.cur_head_epoch == 0 {
            self.head_epoch.fill(0);
            self.cur_head_epoch = 1;
        }
        self.hit_rails.clear();
        self.nodes.clear();
        self.cur_head_epoch
    }

    /// Appends `(ridx, ci)` to `ridx`'s FIFO list in O(1), preserving ascending `ci` order within each rail!
    #[inline(always)]
    fn push_pair(&mut self, ridx: u32, ci: u32, head_ep: u32) {
        let node_idx = self.nodes.len() as u32;
        self.nodes.push((ci, u32::MAX));
        let ri = ridx as usize;
        if self.head_epoch[ri] != head_ep {
            self.head_epoch[ri] = head_ep;
            self.head[ri] = node_idx;
            self.tail[ri] = node_idx;
            self.hit_rails.push(ridx);
        } else {
            let prev_tail = self.tail[ri] as usize;
            self.nodes[prev_tail].1 = node_idx;
            self.tail[ri] = node_idx;
        }
    }
}

thread_local! {
    static FILTER_SCRATCH: RefCell<FilterScratch> = RefCell::new(FilterScratch::default());
}

pub struct ServerSimState {
    aabbs: Vec<RailAabb>,
    /// Compact SoA `i32` bounds for SIMD-friendly proximity checks when all rails fit inside `I32_COORD_LIMIT`.
    use_i32_grid: bool,
    min_x32: Vec<i32>,
    min_y32: Vec<i32>,
    min_z32: Vec<i32>,
    max_x32: Vec<i32>,
    max_y32: Vec<i32>,
    max_z32: Vec<i32>,
    /// Flat CSR 2D XZ spatial grid (`128×128` block cells): `pack_xz(cx, cz) -> (offset, len)` into `grid_rails`.
    grid_cells: FxHashMap<u64, (u32, u32)>,
    grid_rails: Vec<u32>,
    /// Rails spanning > `MAX_CELLS_PER_RAIL` XZ cells (checked separately for every client).
    overflow_rails: Vec<u32>,
    signals: Vec<RailSignalState>,
    /// CSR adjacency list of connected rails (connectedRails1 U connectedRails2) for signal blocks
    adj_offsets: Vec<u32>,
    adj_targets: Vec<u32>,
    dirty_blocked: Vec<u32>,
    dirty_manual: Vec<u32>,
    /// Contiguous blocked-segment storage keyed by rail index (cleared in O(touched_rails) per tick!)
    vehicle_segments: Vec<Vec<BlockedSegment>>,
    touched_segment_rails: Vec<u32>,
    /// Reusable scratch bitset for non-recursive signal-block flood reservation
    visited_gen: Vec<u32>,
    cur_visit_gen: u32,
    /// Per-rail dirty flags (`0` = clean, `1` = signal/state changed) for visibility delta dispatch.
    rail_dirty_flags: Vec<u8>,
    /// Per-client previous tick's sorted visible rail indices for delta tracking (`client_id -> sorted Vec<u32>`).
    client_prev_visible: FxHashMap<i64, Vec<u32>>,
}

impl ServerSimState {
    fn new() -> Self {
        Self {
            aabbs: Vec::new(),
            use_i32_grid: false,
            min_x32: Vec::new(),
            min_y32: Vec::new(),
            min_z32: Vec::new(),
            max_x32: Vec::new(),
            max_y32: Vec::new(),
            max_z32: Vec::new(),
            grid_cells: FxHashMap::default(),
            grid_rails: Vec::new(),
            overflow_rails: Vec::new(),
            signals: Vec::new(),
            adj_offsets: vec![0],
            adj_targets: Vec::new(),
            dirty_blocked: Vec::new(),
            dirty_manual: Vec::new(),
            vehicle_segments: Vec::new(),
            touched_segment_rails: Vec::new(),
            visited_gen: Vec::new(),
            cur_visit_gen: 1,
            rail_dirty_flags: Vec::new(),
            client_prev_visible: FxHashMap::default(),
        }
    }

    pub fn sync_rails(
        &mut self,
        bounds: &[[i64; 6]],
        sig_offsets: &[i32],
        sig_colors: &[i64],
        adj_offsets: &[i32],
        adj_targets: &[i32],
    ) -> usize {
        let n = bounds.len();
        self.aabbs.clear();
        self.aabbs.reserve(n);
        let mut all_fit_i32 = true;
        for b in bounds {
            let min_x = b[0].min(b[3]);
            let min_y = b[1].min(b[4]);
            let min_z = b[2].min(b[5]);
            let max_x = b[0].max(b[3]);
            let max_y = b[1].max(b[4]);
            let max_z = b[2].max(b[5]);
            if min_x < -I32_COORD_LIMIT
                || max_x > I32_COORD_LIMIT
                || min_y < -I32_COORD_LIMIT
                || max_y > I32_COORD_LIMIT
                || min_z < -I32_COORD_LIMIT
                || max_z > I32_COORD_LIMIT
            {
                all_fit_i32 = false;
            }
            self.aabbs.push(RailAabb {
                min_x,
                min_y,
                min_z,
                max_x,
                max_y,
                max_z,
            });
        }

        // Build compact SoA i32 arrays + CSR 2D XZ spatial grid
        self.use_i32_grid = all_fit_i32 && n > 0;
        self.min_x32.clear();
        self.min_y32.clear();
        self.min_z32.clear();
        self.max_x32.clear();
        self.max_y32.clear();
        self.max_z32.clear();
        self.grid_cells.clear();
        self.grid_rails.clear();
        self.overflow_rails.clear();

        if self.use_i32_grid {
            self.min_x32.reserve(n);
            self.min_y32.reserve(n);
            self.min_z32.reserve(n);
            self.max_x32.reserve(n);
            self.max_y32.reserve(n);
            self.max_z32.reserve(n);

            let mut pairs: Vec<(u64, u32)> = Vec::with_capacity(n * 2);
            for (idx, a) in self.aabbs.iter().enumerate() {
                let x0 = a.min_x as i32;
                let y0 = a.min_y as i32;
                let z0 = a.min_z as i32;
                let x1 = a.max_x as i32;
                let y1 = a.max_y as i32;
                let z1 = a.max_z as i32;
                self.min_x32.push(x0);
                self.min_y32.push(y0);
                self.min_z32.push(z0);
                self.max_x32.push(x1);
                self.max_y32.push(y1);
                self.max_z32.push(z1);

                let cx0 = x0 >> GRID_SHIFT;
                let cx1 = x1 >> GRID_SHIFT;
                let cz0 = z0 >> GRID_SHIFT;
                let cz1 = z1 >> GRID_SHIFT;
                let span = ((cx1 as i64) - (cx0 as i64) + 1) * ((cz1 as i64) - (cz0 as i64) + 1);
                if span > MAX_CELLS_PER_RAIL {
                    self.overflow_rails.push(idx as u32);
                } else {
                    for cx in cx0..=cx1 {
                        for cz in cz0..=cz1 {
                            pairs.push((pack_xz(cx, cz), idx as u32));
                        }
                    }
                }
            }

            // Single contiguous sort -> zero per-bucket Vec heap allocations!
            pairs.sort_unstable();
            self.grid_rails.reserve(pairs.len());
            let mut i = 0usize;
            while i < pairs.len() {
                let key = pairs[i].0;
                let start = self.grid_rails.len() as u32;
                while i < pairs.len() && pairs[i].0 == key {
                    self.grid_rails.push(pairs[i].1);
                    i += 1;
                }
                let len = (self.grid_rails.len() as u32) - start;
                self.grid_cells.insert(key, (start, len));
            }
        }

        self.signals.clear();
        self.signals.resize_with(n, RailSignalState::default);
        if sig_offsets.len() == n + 1 {
            for i in 0..n {
                let s = sig_offsets[i].max(0) as usize;
                let e = (sig_offsets[i + 1].max(0) as usize).min(sig_colors.len());
                if s < e {
                    self.signals[i].signal_colors.extend_from_slice(&sig_colors[s..e]);
                }
            }
        }

        self.adj_offsets.clear();
        self.adj_targets.clear();
        if adj_offsets.len() == n + 1 {
            self.adj_offsets.extend(adj_offsets.iter().map(|&v| v.max(0) as u32));
            self.adj_targets.extend(adj_targets.iter().map(|&v| v.max(0) as u32));
        } else {
            self.adj_offsets.resize(n + 1, 0);
        }

        self.dirty_blocked.clear();
        self.dirty_manual.clear();
        self.vehicle_segments.clear();
        self.vehicle_segments.resize_with(n, Vec::new);
        self.touched_segment_rails.clear();
        self.visited_gen.clear();
        self.visited_gen.resize(n, 0);
        self.cur_visit_gen = 1;
        self.rail_dirty_flags.clear();
        self.rail_dirty_flags.resize(n, 0);
        self.client_prev_visible.clear();
        n
    }

    /// Fast `i32` SoA AABB test for a single rail against precomputed client query box `[qmin..qmax]`.
    #[inline(always)]
    fn hit_i32(
        &self,
        ridx: usize,
        qmin_x: i32,
        qmax_x: i32,
        qmin_y: i32,
        qmax_y: i32,
        qmin_z: i32,
        qmax_z: i32,
    ) -> bool {
        // Safety: callers only pass valid rail indices `< self.aabbs.len()` when `use_i32_grid == true`.
        unsafe {
            *self.min_x32.get_unchecked(ridx) <= qmax_x
                && *self.max_x32.get_unchecked(ridx) >= qmin_x
                && *self.min_z32.get_unchecked(ridx) <= qmax_z
                && *self.max_z32.get_unchecked(ridx) >= qmin_z
                && *self.min_y32.get_unchecked(ridx) <= qmax_y
                && *self.max_y32.get_unchecked(ridx) >= qmin_y
        }
    }

    /// Collects all visible rail indices for one client `[cx, cy, cz, r]` into `emit(ridx)`.
    /// Uses the O(local_cells) XZ spatial grid when applicable, seamlessly falling back to
    /// exact linear scan for huge radii, negative radii, or coordinates beyond `I32_COORD_LIMIT`.
    #[inline]
    fn query_single_client<F>(&self, c: [i64; 4], scratch: &mut FilterScratch, mut emit: F)
    where
        F: FnMut(u32),
    {
        let n = self.aabbs.len();
        let cx = c[0];
        let cy = c[1];
        let cz = c[2];
        let r = c[3];

        if self.use_i32_grid
            && r >= 0
            && r <= I32_COORD_LIMIT
            && cx >= -I32_COORD_LIMIT
            && cx <= I32_COORD_LIMIT
            && cy >= -I32_COORD_LIMIT
            && cy <= I32_COORD_LIMIT
            && cz >= -I32_COORD_LIMIT
            && cz <= I32_COORD_LIMIT
        {
            let qmin_x = (cx - r) as i32;
            let qmax_x = (cx + r) as i32;
            let qmin_y = (cy - r) as i32;
            let qmax_y = (cy + r) as i32;
            let qmin_z = (cz - r) as i32;
            let qmax_z = (cz + r) as i32;

            let cell_x0 = qmin_x >> GRID_SHIFT;
            let cell_x1 = qmax_x >> GRID_SHIFT;
            let cell_z0 = qmin_z >> GRID_SHIFT;
            let cell_z1 = qmax_z >> GRID_SHIFT;
            let cell_count =
                ((cell_x1 as i64) - (cell_x0 as i64) + 1) * ((cell_z1 as i64) - (cell_z0 as i64) + 1);

            if n > 128 && cell_count <= MAX_CELLS_PER_CLIENT {
                let seen_ep = scratch.next_seen_epoch();
                for gx in cell_x0..=cell_x1 {
                    for gz in cell_z0..=cell_z1 {
                        if let Some(&(off, len)) = self.grid_cells.get(&pack_xz(gx, gz)) {
                            let start = off as usize;
                            let end = start + (len as usize);
                            for &ridx in &self.grid_rails[start..end] {
                                let ri = ridx as usize;
                                if unsafe { *scratch.seen_epoch.get_unchecked(ri) } == seen_ep {
                                    continue;
                                }
                                unsafe {
                                    *scratch.seen_epoch.get_unchecked_mut(ri) = seen_ep;
                                }
                                if self.hit_i32(ri, qmin_x, qmax_x, qmin_y, qmax_y, qmin_z, qmax_z) {
                                    emit(ridx);
                                }
                            }
                        }
                    }
                }
                for &ridx in &self.overflow_rails {
                    let ri = ridx as usize;
                    if self.hit_i32(ri, qmin_x, qmax_x, qmin_y, qmax_y, qmin_z, qmax_z) {
                        emit(ridx);
                    }
                }
                return;
            }

            // Tight SIMD-friendly SoA i32 linear scan for small rail sets or very large query radius
            for ri in 0..n {
                if self.hit_i32(ri, qmin_x, qmax_x, qmin_y, qmax_y, qmin_z, qmax_z) {
                    emit(ri as u32);
                }
            }
            return;
        }

        // Exact i64 fallback for extreme coordinates or negative radius
        for (idx, a) in self.aabbs.iter().enumerate() {
            if is_between_pos(cx, cy, cz, a.min_x, a.min_y, a.min_z, a.max_x, a.max_y, a.max_z, r) {
                emit(idx as u32);
            }
        }
    }

    /// Fast client proximity filter using 2D XZ CSR spatial grid + SoA bounds for arbitrary
    /// client counts (0..N, no 31-player cap!).
    ///
    /// Emits flat `(rail_idx, client_idx)` pairs grouped by `rail_idx` into `out_pairs` (2 `i32`s per pair).
    /// Returns `Ok(pair_count)` if all pairs fit, or `Err(required_pair_count)` on output buffer overflow
    /// (never silently truncates!).
    pub fn filter_rails_for_clients_all(
        &self,
        clients: &[[i64; 4]],
        out_pairs: &mut [i32],
    ) -> Result<usize, usize> {
        STAT_SERVER_TICKS.fetch_add(1, Ordering::Relaxed);
        let n = self.aabbs.len();
        STAT_SERVER_RAILS_SCANNED.fetch_add(n as u64, Ordering::Relaxed);
        if clients.is_empty() || n == 0 {
            return Ok(0);
        }
        let max_out = out_pairs.len() / 2;

        // Specialized 1-client fast path: direct emit with zero rail-grouping overhead
        if clients.len() == 1 {
            let mut count = 0usize;
            let mut overflow = false;
            FILTER_SCRATCH.with(|cell| {
                let mut scratch = cell.borrow_mut();
                scratch.ensure_rails(n);
                self.query_single_client(clients[0], &mut scratch, |ridx| {
                    if count < max_out {
                        out_pairs[count * 2] = ridx as i32;
                        out_pairs[count * 2 + 1] = 0;
                    } else {
                        overflow = true;
                    }
                    count += 1;
                });
            });
            if overflow {
                return Err(count);
            }
            STAT_SERVER_VISIBLE_EVENTS.fetch_add(count as u64, Ordering::Relaxed);
            return Ok(count);
        }

        // Arbitrary multiplayer fast path (2, 4, 32, 64, 500+ clients) with exact rail_idx grouping!
        let res = FILTER_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let head_ep = scratch.begin_multi_client(n);

            for (ci, &c) in clients.iter().enumerate() {
                self.query_single_client_grouped(c, ci as u32, head_ep, &mut scratch);
            }

            let total = scratch.nodes.len();
            if total > max_out {
                return Err(total);
            }

            let mut out_idx = 0usize;
            for &ridx in &scratch.hit_rails {
                let r_i32 = ridx as i32;
                let mut node = scratch.head[ridx as usize];
                while node != u32::MAX {
                    let (ci, next) = scratch.nodes[node as usize];
                    out_pairs[out_idx * 2] = r_i32;
                    out_pairs[out_idx * 2 + 1] = ci as i32;
                    out_idx += 1;
                    node = next;
                }
            }
            Ok(out_idx)
        });

        if let Ok(count) = res {
            STAT_SERVER_VISIBLE_EVENTS.fetch_add(count as u64, Ordering::Relaxed);
        }
        res
    }

    #[inline]
    fn query_single_client_grouped(
        &self,
        c: [i64; 4],
        ci: u32,
        head_ep: u32,
        scratch: &mut FilterScratch,
    ) {
        let n = self.aabbs.len();
        let cx = c[0];
        let cy = c[1];
        let cz = c[2];
        let r = c[3];

        if self.use_i32_grid
            && r >= 0
            && r <= I32_COORD_LIMIT
            && cx >= -I32_COORD_LIMIT
            && cx <= I32_COORD_LIMIT
            && cy >= -I32_COORD_LIMIT
            && cy <= I32_COORD_LIMIT
            && cz >= -I32_COORD_LIMIT
            && cz <= I32_COORD_LIMIT
        {
            let qmin_x = (cx - r) as i32;
            let qmax_x = (cx + r) as i32;
            let qmin_y = (cy - r) as i32;
            let qmax_y = (cy + r) as i32;
            let qmin_z = (cz - r) as i32;
            let qmax_z = (cz + r) as i32;

            let cell_x0 = qmin_x >> GRID_SHIFT;
            let cell_x1 = qmax_x >> GRID_SHIFT;
            let cell_z0 = qmin_z >> GRID_SHIFT;
            let cell_z1 = qmax_z >> GRID_SHIFT;
            let cell_count =
                ((cell_x1 as i64) - (cell_x0 as i64) + 1) * ((cell_z1 as i64) - (cell_z0 as i64) + 1);

            if n > 128 && cell_count <= MAX_CELLS_PER_CLIENT {
                let seen_ep = scratch.next_seen_epoch();
                for gx in cell_x0..=cell_x1 {
                    for gz in cell_z0..=cell_z1 {
                        if let Some(&(off, len)) = self.grid_cells.get(&pack_xz(gx, gz)) {
                            let start = off as usize;
                            let end = start + (len as usize);
                            for &ridx in &self.grid_rails[start..end] {
                                let ri = ridx as usize;
                                if unsafe { *scratch.seen_epoch.get_unchecked(ri) } == seen_ep {
                                    continue;
                                }
                                unsafe {
                                    *scratch.seen_epoch.get_unchecked_mut(ri) = seen_ep;
                                }
                                if self.hit_i32(ri, qmin_x, qmax_x, qmin_y, qmax_y, qmin_z, qmax_z) {
                                    scratch.push_pair(ridx, ci, head_ep);
                                }
                            }
                        }
                    }
                }
                for &ridx in &self.overflow_rails {
                    let ri = ridx as usize;
                    if self.hit_i32(ri, qmin_x, qmax_x, qmin_y, qmax_y, qmin_z, qmax_z) {
                        scratch.push_pair(ridx, ci, head_ep);
                    }
                }
                return;
            }

            for ri in 0..n {
                if self.hit_i32(ri, qmin_x, qmax_x, qmin_y, qmax_y, qmin_z, qmax_z) {
                    scratch.push_pair(ri as u32, ci, head_ep);
                }
            }
            return;
        }

        for (idx, a) in self.aabbs.iter().enumerate() {
            if is_between_pos(cx, cy, cz, a.min_x, a.min_y, a.min_z, a.max_x, a.max_y, a.max_z, r) {
                scratch.push_pair(idx as u32, ci, head_ep);
            }
        }
    }

    /// Synchronizes per-rail dirty flags (`0` = clean, non-zero = signal/state dirty) for delta dispatch.
    /// Returns the number of rails currently marked dirty.
    pub fn sync_rail_dirty_flags(&mut self, flags: &[u8]) -> usize {
        let n = self.aabbs.len();
        if self.rail_dirty_flags.len() != n {
            self.rail_dirty_flags.resize(n, 0);
        }
        let copy_len = flags.len().min(n);
        let mut dirty_count = 0usize;
        for i in 0..copy_len {
            let v = if flags[i] != 0 { 1u8 } else { 0u8 };
            self.rail_dirty_flags[i] = v;
            dirty_count += v as usize;
        }
        if copy_len < n {
            self.rail_dirty_flags[copy_len..n].fill(0);
        }
        dirty_count
    }

    /// Per-client rail-visibility delta tracker (`ADDED` / `DIRTY` / `REMOVED`).
    ///
    /// Emits `(rail_idx, packed_client_and_op)` pairs into `out_events`:
    /// - `client_idx = packed & 0x3FFF_FFFF`
    /// - `op = (packed >>> 30) & 3`: `0 = ADDED`, `1 = DIRTY`, `2 = REMOVED`.
    /// Rails that remained visible with `dirty_flag == 0` emit **ZERO** events!
    ///
    /// Overflow-safe & idempotent: if `out_events` is too small, returns `Err(required_events)`
    /// WITHOUT mutating `client_prev_visible` so retrying with a larger buffer returns the exact delta.
    pub fn filter_rails_for_clients_delta(
        &mut self,
        client_ids: &[i64],
        clients: &[[i64; 4]],
        out_events: &mut [i32],
    ) -> Result<usize, usize> {
        STAT_SERVER_DELTA_TICKS.fetch_add(1, Ordering::Relaxed);
        let n = self.aabbs.len();
        let cc = client_ids.len().min(clients.len());
        if cc == 0 {
            self.client_prev_visible.clear();
            return Ok(0);
        }
        if n == 0 {
            // Emit REMOVED for any previously cached rails if rails were cleared
            let max_out = out_events.len() / 2;
            let mut count = 0usize;
            let mut overflow = false;
            for (ci, &cid) in client_ids[..cc].iter().enumerate() {
                if let Some(prev) = self.client_prev_visible.get(&cid) {
                    let packed = pack_delta_client_op(ci, DELTA_OP_REMOVED);
                    for &ridx in prev {
                        if count < max_out {
                            out_events[count * 2] = ridx as i32;
                            out_events[count * 2 + 1] = packed;
                        } else {
                            overflow = true;
                        }
                        count += 1;
                    }
                }
            }
            if overflow {
                return Err(count);
            }
            self.client_prev_visible.clear();
            STAT_SERVER_DELTA_EVENTS.fetch_add(count as u64, Ordering::Relaxed);
            return Ok(count);
        }

        let max_out = out_events.len() / 2;
        let mut new_visible_per_client: Vec<Vec<u32>> = Vec::with_capacity(cc);
        let mut count = 0usize;
        let mut overflow = false;

        FILTER_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            scratch.ensure_rails(n);

            for ci in 0..cc {
                let cid = client_ids[ci];
                let mut cur_vis: Vec<u32> = Vec::with_capacity(
                    self.client_prev_visible
                        .get(&cid)
                        .map_or(64, |v| v.len().saturating_add(16)),
                );
                self.query_single_client(clients[ci], &mut scratch, |ridx| {
                    cur_vis.push(ridx);
                });
                cur_vis.sort_unstable();

                let prev_vis: &[u32] = self
                    .client_prev_visible
                    .get(&cid)
                    .map_or(&[], Vec::as_slice);

                let packed_added = pack_delta_client_op(ci, DELTA_OP_ADDED);
                let packed_dirty = pack_delta_client_op(ci, DELTA_OP_DIRTY);
                let packed_removed = pack_delta_client_op(ci, DELTA_OP_REMOVED);

                // Linear O(prev + cur) sorted merge diff
                let mut pi = 0usize;
                let mut qi = 0usize;
                while pi < prev_vis.len() && qi < cur_vis.len() {
                    let pr = prev_vis[pi];
                    let qr = cur_vis[qi];
                    if pr == qr {
                        if self.rail_dirty_flags.get(qr as usize).copied().unwrap_or(0) != 0 {
                            if count < max_out {
                                out_events[count * 2] = qr as i32;
                                out_events[count * 2 + 1] = packed_dirty;
                            } else {
                                overflow = true;
                            }
                            count += 1;
                        }
                        pi += 1;
                        qi += 1;
                    } else if qr < pr {
                        if count < max_out {
                            out_events[count * 2] = qr as i32;
                            out_events[count * 2 + 1] = packed_added;
                        } else {
                            overflow = true;
                        }
                        count += 1;
                        qi += 1;
                    } else {
                        if count < max_out {
                            out_events[count * 2] = pr as i32;
                            out_events[count * 2 + 1] = packed_removed;
                        } else {
                            overflow = true;
                        }
                        count += 1;
                        pi += 1;
                    }
                }
                while qi < cur_vis.len() {
                    let qr = cur_vis[qi];
                    if count < max_out {
                        out_events[count * 2] = qr as i32;
                        out_events[count * 2 + 1] = packed_added;
                    } else {
                        overflow = true;
                    }
                    count += 1;
                    qi += 1;
                }
                while pi < prev_vis.len() {
                    let pr = prev_vis[pi];
                    if count < max_out {
                        out_events[count * 2] = pr as i32;
                        out_events[count * 2 + 1] = packed_removed;
                    } else {
                        overflow = true;
                    }
                    count += 1;
                    pi += 1;
                }

                new_visible_per_client.push(cur_vis);
            }
        });

        if overflow {
            return Err(count);
        }

        // Commit updated visibility sets and prune disconnected clients
        let mut active_ids: FxHashSet<i64> = FxHashSet::with_capacity_and_hasher(cc, Default::default());
        for (ci, vis) in new_visible_per_client.into_iter().enumerate() {
            let cid = client_ids[ci];
            active_ids.insert(cid);
            self.client_prev_visible.insert(cid, vis);
        }
        if self.client_prev_visible.len() > active_ids.len() {
            self.client_prev_visible.retain(|cid, _| active_ids.contains(cid));
        }

        STAT_SERVER_DELTA_EVENTS.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }

    /// Legacy 31-client bitmask filter (for <= 31 clients); returns `Err(-3)` if `clients.len() > 31`
    /// or `Err(-required_pairs)` on buffer overflow — NEVER silently drops player #32+.
    pub fn filter_rails_for_clients(
        &self,
        clients: &[[i64; 4]],
        out_pairs: &mut [i32],
    ) -> Result<usize, isize> {
        if clients.len() > 31 {
            return Err(-3);
        }
        STAT_SERVER_TICKS.fetch_add(1, Ordering::Relaxed);
        let n = self.aabbs.len();
        STAT_SERVER_RAILS_SCANNED.fetch_add(n as u64, Ordering::Relaxed);
        if clients.is_empty() || n == 0 {
            return Ok(0);
        }
        let max_out = out_pairs.len() / 2;
        let mut count = 0usize;
        let mut overflow = false;

        if clients.len() == 1 {
            let c = clients[0];
            for (idx, a) in self.aabbs.iter().enumerate() {
                if is_between_pos(
                    c[0], c[1], c[2], a.min_x, a.min_y, a.min_z, a.max_x, a.max_y, a.max_z, c[3],
                ) {
                    if count < max_out {
                        out_pairs[count * 2] = idx as i32;
                        out_pairs[count * 2 + 1] = 1;
                    } else {
                        overflow = true;
                    }
                    count += 1;
                }
            }
        } else {
            for (idx, a) in self.aabbs.iter().enumerate() {
                let mut mask = 0i32;
                for (ci, c) in clients.iter().enumerate() {
                    if is_between_pos(
                        c[0], c[1], c[2], a.min_x, a.min_y, a.min_z, a.max_x, a.max_y, a.max_z, c[3],
                    ) {
                        mask |= 1 << ci;
                    }
                }
                if mask != 0 {
                    if count < max_out {
                        out_pairs[count * 2] = idx as i32;
                        out_pairs[count * 2 + 1] = mask;
                    } else {
                        overflow = true;
                    }
                    count += 1;
                }
            }
        }

        if overflow {
            return Err(-(count as isize));
        }
        STAT_SERVER_VISIBLE_EVENTS.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }

    /// Iterative non-recursive signal block flood reservation (zero recursion, zero HashSet alloc).
    pub fn reserve_signal_block(
        &mut self,
        start_rail: usize,
        vehicle_id: i64,
        color: i64,
        currently_blocked: bool,
    ) -> usize {
        STAT_SERVER_SIGNAL_RESERVES.fetch_add(1, Ordering::Relaxed);
        let n = self.signals.len();
        if start_rail >= n {
            return 0;
        }
        self.cur_visit_gen = self.cur_visit_gen.wrapping_add(1);
        if self.cur_visit_gen == 0 {
            self.visited_gen.fill(0);
            self.cur_visit_gen = 1;
        }
        let gen = self.cur_visit_gen;
        let mut stack = Vec::with_capacity(32);
        stack.push(start_rail as u32);
        let mut reserved = 0usize;

        while let Some(u) = stack.pop() {
            let ui = u as usize;
            if ui >= n || self.visited_gen[ui] == gen {
                continue;
            }
            if !self.signals[ui].has_color(color) {
                continue;
            }
            self.visited_gen[ui] = gen;
            let sig = &mut self.signals[ui];
            if currently_blocked {
                RailSignalState::put_color(&mut sig.cur_blocked, color, vehicle_id);
            } else {
                RailSignalState::put_color(&mut sig.pre_blocked, color, vehicle_id);
            }
            if !sig.blocked_dirty {
                sig.blocked_dirty = true;
                self.dirty_blocked.push(u);
            }
            reserved += 1;

            if ui + 1 < self.adj_offsets.len() {
                let s = self.adj_offsets[ui] as usize;
                let e = (self.adj_offsets[ui + 1] as usize).min(self.adj_targets.len());
                for &v in &self.adj_targets[s..e] {
                    let vi = v as usize;
                    if vi < n && self.visited_gen[vi] != gen {
                        stack.push(v);
                    }
                }
            }
        }
        reserved
    }

    /// Runs full native server rail tick1 + tick2 (O(dirty_rails) state swap + client visibility)
    /// and writes `(rail_idx, flags)` events where bit 0..29 = client_idx, bit 30 = needs_update.
    pub fn tick_batch(
        &mut self,
        millis_elapsed: i64,
        clients: &[[i64; 4]],
        out_events: &mut [i32],
    ) -> usize {
        STAT_SERVER_TICKS.fetch_add(1, Ordering::Relaxed);
        let n = self.signals.len();
        let mut event_count = 0usize;
        let max_events = out_events.len() / 2;

        // 1. Tick1: evaluate dirty blocked rails & swap pre/cur maps in O(dirty_blocked)
        let mut i = self.dirty_blocked.len();
        while i > 0 {
            i -= 1;
            let ridx = self.dirty_blocked[i] as usize;
            if ridx >= n {
                self.dirty_blocked.swap_remove(i);
                continue;
            }
            let sig = &mut self.signals[ridx];
            let needs_update = !RailSignalState::same_keys(&sig.pre_blocked, &sig.pre_blocked_old)
                || !RailSignalState::same_keys(&sig.cur_blocked, &sig.cur_blocked_old);

            if needs_update && !clients.is_empty() {
                let a = self.aabbs[ridx];
                // Emit one event `(rail_idx, client_idx | (1 << 30))` per visible client — NO 30-client cap!
                for (ci, c) in clients.iter().enumerate() {
                    if is_between_pos(
                        c[0], c[1], c[2], a.min_x, a.min_y, a.min_z, a.max_x, a.max_y, a.max_z, c[3],
                    ) {
                        if event_count < max_events {
                            out_events[event_count * 2] = ridx as i32;
                            out_events[event_count * 2 + 1] = (ci as i32) | (1 << 30);
                        }
                        event_count += 1;
                    }
                }
            }

            // Swap current -> old and clear current (zero heap deallocation!)
            std::mem::swap(&mut sig.pre_blocked_old, &mut sig.pre_blocked);
            sig.pre_blocked.clear();
            std::mem::swap(&mut sig.cur_blocked_old, &mut sig.cur_blocked);
            sig.cur_blocked.clear();

            let still_active = !sig.pre_blocked_old.is_empty() || !sig.cur_blocked_old.is_empty();
            sig.blocked_dirty = still_active;
            if !still_active {
                self.dirty_blocked.swap_remove(i);
            }
        }

        // 2. Tick2: O(dirty_manual) cooldown decrement + automatic re-reservation
        let mut to_reserve: Vec<(usize, i64)> = Vec::new();
        let mut j = self.dirty_manual.len();
        while j > 0 {
            j -= 1;
            let ridx = self.dirty_manual[j] as usize;
            if ridx >= n {
                self.dirty_manual.swap_remove(j);
                continue;
            }
            let sig = &mut self.signals[ridx];
            if sig.manual_cooldown_ms > 0 {
                if RailSignalState::is_not_blocked(&sig.pre_blocked, 0)
                    && RailSignalState::is_not_blocked(&sig.cur_blocked, 0)
                    && RailSignalState::is_not_blocked(&sig.pre_blocked_old, 0)
                    && RailSignalState::is_not_blocked(&sig.cur_blocked_old, 0)
                {
                    for &color in &sig.manual_colors {
                        to_reserve.push((ridx, color));
                    }
                }
                sig.manual_cooldown_ms = (sig.manual_cooldown_ms - millis_elapsed).max(0);
                if sig.manual_cooldown_ms == 0 {
                    sig.manual_dirty = false;
                    self.dirty_manual.swap_remove(j);
                }
            } else {
                sig.manual_dirty = false;
                self.dirty_manual.swap_remove(j);
            }
        }
        for (ridx, color) in to_reserve {
            self.reserve_signal_block(ridx, 0, color, true);
        }

        STAT_SERVER_RAILS_SCANNED.fetch_add(n as u64, Ordering::Relaxed);
        STAT_SERVER_VISIBLE_EVENTS.fetch_add(event_count as u64, Ordering::Relaxed);
        event_count
    }

    /// Resets active blocked vehicle segments in O(touched_rails) with zero deallocation.
    pub fn reset_vehicle_segments(&mut self) {
        for &ridx in &self.touched_segment_rails {
            if let Some(v) = self.vehicle_segments.get_mut(ridx as usize) {
                v.clear();
            }
        }
        self.touched_segment_rails.clear();
    }

    /// Adds a batch of vehicle blocked segments.
    pub fn add_vehicle_segments_batch(
        &mut self,
        rail_indices: &[i32],
        starts: &[f64],
        ends: &[f64],
        vehicle_ids: &[i64],
    ) -> usize {
        let count = rail_indices
            .len()
            .min(starts.len())
            .min(ends.len())
            .min(vehicle_ids.len());
        let n = self.vehicle_segments.len();
        for i in 0..count {
            let ridx = rail_indices[i] as usize;
            if ridx < n {
                let slot = &mut self.vehicle_segments[ridx];
                if slot.is_empty() {
                    self.touched_segment_rails.push(ridx as u32);
                }
                slot.push(BlockedSegment {
                    start: starts[i],
                    end: ends[i],
                    vehicle_id: vehicle_ids[i],
                });
            }
        }
        count
    }

    /// Solves `getClosestOverlap` for a batch of queries in one flat Rust pass.
    pub fn solve_vehicle_overlaps_batch(
        &self,
        rail_indices: &[i32],
        starts: &[f64],
        ends: &[f64],
        reverse_flags: &[u8],
        vehicle_ids: &[i64],
        out_overlaps: &mut [f64],
    ) -> usize {
        let count = rail_indices
            .len()
            .min(starts.len())
            .min(ends.len())
            .min(reverse_flags.len())
            .min(vehicle_ids.len())
            .min(out_overlaps.len());
        STAT_SERVER_OVERLAP_QUERIES.fetch_add(count as u64, Ordering::Relaxed);
        let n = self.vehicle_segments.len();
        for i in 0..count {
            let ridx = rail_indices[i] as usize;
            out_overlaps[i] = if ridx < n {
                closest_overlap_for_rail(
                    &self.vehicle_segments[ridx],
                    starts[i],
                    ends[i],
                    reverse_flags[i] != 0,
                    vehicle_ids[i],
                )
            } else {
                -1.0
            };
        }
        count
    }

    /// Test-only exact 0.1.1 brute-force reference oracle for differential verification & before/after timing.
    #[cfg(test)]
    pub(crate) fn filter_rails_for_clients_all_brute_ref(
        &self,
        clients: &[[i64; 4]],
        out_pairs: &mut [i32],
    ) -> Result<usize, usize> {
        let n = self.aabbs.len();
        if clients.is_empty() || n == 0 {
            return Ok(0);
        }
        let max_out = out_pairs.len() / 2;
        let mut count = 0usize;
        let mut overflow = false;
        for (idx, a) in self.aabbs.iter().enumerate() {
            for (ci, c) in clients.iter().enumerate() {
                if is_between_pos(
                    c[0], c[1], c[2], a.min_x, a.min_y, a.min_z, a.max_x, a.max_y, a.max_z, c[3],
                ) {
                    if count < max_out {
                        out_pairs[count * 2] = idx as i32;
                        out_pairs[count * 2 + 1] = ci as i32;
                    } else {
                        overflow = true;
                    }
                    count += 1;
                }
            }
        }
        if overflow {
            Err(count)
        } else {
            Ok(count)
        }
    }
}

static NEXT_SIM_ID: AtomicI64 = AtomicI64::new(1);
static SIMULATORS: std::sync::OnceLock<RwLock<FxHashMap<i64, ServerSimState>>> =
    std::sync::OnceLock::new();

fn sims() -> &'static RwLock<FxHashMap<i64, ServerSimState>> {
    SIMULATORS.get_or_init(|| RwLock::new(FxHashMap::default()))
}

pub fn create_simulator() -> i64 {
    let id = NEXT_SIM_ID.fetch_add(1, Ordering::Relaxed);
    let mut guard = sims().write().unwrap_or_else(|e| e.into_inner());
    guard.insert(id, ServerSimState::new());
    id
}

pub fn destroy_simulator(sim_id: i64) {
    let mut guard = sims().write().unwrap_or_else(|e| e.into_inner());
    guard.remove(&sim_id);
}

pub fn with_sim_read<R>(sim_id: i64, f: impl FnOnce(&ServerSimState) -> R) -> Option<R> {
    let guard = sims().read().unwrap_or_else(|e| e.into_inner());
    guard.get(&sim_id).map(f)
}

pub fn with_sim_write<R>(sim_id: i64, f: impl FnOnce(&mut ServerSimState) -> R) -> Option<R> {
    let mut guard = sims().write().unwrap_or_else(|e| e.into_inner());
    guard.get_mut(&sim_id).map(f)
}
