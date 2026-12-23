//! Client Native O(1) 3D Spatial Hash Grid + L1 Open-Addressed Query Cache
//! for MTR/JCM `InitClient.findClosePlatform(BlockPos, int radius, Consumer<Platform>)`.
//!
//! Guarantees 100.00% bit-exact parity with MTR 4.0.5 `InitClient.findClosePlatform`:
//! - Exact `SavedRailBase.closeTo(pos, radius)` AABB filter
//! - Exact `SavedRailBase.getApproximateClosestDistance(pos, data)` Manhattan min over
//!   sampled `RailMath.render(1.0, 0, 0)` floor points (or `f64::MAX` if no rail)
//! - Exact tie-breaking: first platform in `MinecraftClientData.platforms` order wins
//!   (matching `Stream.min(Comparator.comparingDouble(...))` / `Double.compare`).

use crate::rail_math::{is_between_pos, RailMathDesc};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

const CELL_SHIFT: i32 = 5; // 32x32x32 block spatial cells
const L1_SIZE: usize = 16384; // Power of two
const L1_MASK: usize = L1_SIZE - 1;
const EMPTY_KEY: u64 = u64::MAX;

#[derive(Clone, Debug)]
struct PlatformEntry {
    /// Original index in Java `Platform[]` array (also exact tie-break order).
    index: i32,
    min_x: i64,
    min_y: i64,
    min_z: i64,
    max_x: i64,
    max_y: i64,
    max_z: i64,
    has_rail: bool,
    /// Pre-sampled `(floor(x), floor(y), floor(z))` rail points along `RailMath.render(1.0, 0, 0)`.
    sample_points: Vec<[i64; 3]>,
}

#[derive(Clone, Copy)]
struct L1Slot {
    key: u64,
    gen: u32,
    result_idx: i32,
}

impl Default for L1Slot {
    fn default() -> Self {
        Self {
            key: EMPTY_KEY,
            gen: 0,
            result_idx: -1,
        }
    }
}

pub struct PlatformSpatialIndex {
    generation: u32,
    platforms: Vec<PlatformEntry>,
    /// Maps packed 3D cell coordinate `(cx, cy, cz)` -> sorted list of platform indices.
    grid: FxHashMap<i64, Vec<u32>>,
    /// Direct-mapped L1 query cache (lock-free-style fast path guarded by RwLock/inner cache).
    /// Key packs (x, y, z, radius) when in standard Minecraft coordinates.
    l1_slots: Vec<L1Slot>,
}

impl PlatformSpatialIndex {
    fn new() -> Self {
        Self {
            generation: 1,
            platforms: Vec::new(),
            grid: FxHashMap::default(),
            l1_slots: vec![L1Slot::default(); L1_SIZE],
        }
    }

    #[inline(always)]
    fn pack_cell(cx: i64, cy: i64, cz: i64) -> i64 {
        // 24 bits X, 16 bits Y, 24 bits Z (covers +/- 268 million blocks horizontally, +/- 1M vertically)
        ((cx & 0xFF_FFFF) << 40) | ((cy & 0xFFFF) << 24) | (cz & 0xFF_FFFF)
    }

    #[inline(always)]
    fn pack_query_key(x: i32, y: i32, z: i32, radius: i32) -> Option<u64> {
        // Pack x (22 bits signed), z (22 bits signed), y (12 bits signed), radius (8 bits unsigned) = 64 bits
        if (-2_097_152..2_097_152).contains(&x)
            && (-2_097_152..2_097_152).contains(&z)
            && (-2048..2048).contains(&y)
            && (0..256).contains(&radius)
        {
            let ux = (x as i64 & 0x3F_FFFF) as u64;
            let uz = (z as i64 & 0x3F_FFFF) as u64;
            let uy = (y as i64 & 0xFFF) as u64;
            let ur = (radius as u64) & 0xFF;
            let key = (ux << 42) | (uz << 20) | (uy << 8) | ur;
            if key != EMPTY_KEY {
                return Some(key);
            }
        }
        None
    }

    #[inline(always)]
    fn hash_key(k: u64) -> usize {
        let mut h = k;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        h ^= h >> 33;
        (h as usize) & L1_MASK
    }

    /// Rebuilds the spatial hash index from synced Java platform arrays + RailMath descriptors.
    /// Uses Rayon to sample rail points in parallel across all CPU cores.
    pub fn rebuild(
        &mut self,
        bounds: &[[i64; 6]],      // [p1x, p1y, p1z, p2x, p2y, p2z]
        has_rail: &[u8],          // 1 if platform has a live Rail, 0 otherwise
        rail_descs: &[RailMathDesc],
    ) {
        let n = bounds.len();
        let entries: Vec<PlatformEntry> = (0..n)
            .into_par_iter()
            .map(|i| {
                let b = bounds[i];
                let min_x = b[0].min(b[3]);
                let min_y = b[1].min(b[4]);
                let min_z = b[2].min(b[5]);
                let max_x = b[0].max(b[3]);
                let max_y = b[1].max(b[4]);
                let max_z = b[2].max(b[5]);
                let hr = has_rail[i] != 0;
                let sample_points = if hr {
                    rail_descs[i].sample_platform_floor_points()
                } else {
                    Vec::new()
                };
                PlatformEntry {
                    index: i as i32,
                    min_x,
                    min_y,
                    min_z,
                    max_x,
                    max_y,
                    max_z,
                    has_rail: hr,
                    sample_points,
                }
            })
            .collect();

        let mut grid: FxHashMap<i64, Vec<u32>> = FxHashMap::with_capacity_and_hasher(n * 4, Default::default());
        for (idx, p) in entries.iter().enumerate() {
            let cx0 = p.min_x >> CELL_SHIFT;
            let cx1 = p.max_x >> CELL_SHIFT;
            let cy0 = p.min_y >> CELL_SHIFT;
            let cy1 = p.max_y >> CELL_SHIFT;
            let cz0 = p.min_z >> CELL_SHIFT;
            let cz1 = p.max_z >> CELL_SHIFT;
            for cx in cx0..=cx1 {
                for cy in cy0..=cy1 {
                    for cz in cz0..=cz1 {
                        grid.entry(Self::pack_cell(cx, cy, cz))
                            .or_default()
                            .push(idx as u32);
                    }
                }
            }
        }

        self.generation = self.generation.wrapping_add(1).max(1);
        self.platforms = entries;
        self.grid = grid;
    }

    /// Exact spatial-hash lookup (no L1 mutation, usable under read lock or parallel batch).
    #[inline]
    pub fn query_spatial(&self, x: i32, y: i32, z: i32, radius: i32) -> i32 {
        if self.platforms.is_empty() || radius < 0 {
            return -1;
        }
        let px = x as i64;
        let py = y as i64;
        let pz = z as i64;
        let r = radius as i64;

        let cx0 = (px - r) >> CELL_SHIFT;
        let cx1 = (px + r) >> CELL_SHIFT;
        let cy0 = (py - r) >> CELL_SHIFT;
        let cy1 = (py + r) >> CELL_SHIFT;
        let cz0 = (pz - r) >> CELL_SHIFT;
        let cz1 = (pz + r) >> CELL_SHIFT;

        let mut best_idx: i32 = -1;
        let mut best_dist: f64 = f64::MAX;

        // Fast stack deduplication for multi-cell spans
        let mut seen_stack = [u32::MAX; 32];
        let mut seen_len = 0usize;

        for cx in cx0..=cx1 {
            for cy in cy0..=cy1 {
                for cz in cz0..=cz1 {
                    if let Some(bucket) = self.grid.get(&Self::pack_cell(cx, cy, cz)) {
                        for &p_idx in bucket {
                            // Deduplicate if platform spans multiple queried cells
                            if seen_len > 0 && seen_stack[..seen_len].contains(&p_idx) {
                                continue;
                            }
                            if seen_len < seen_stack.len() {
                                seen_stack[seen_len] = p_idx;
                                seen_len += 1;
                            }

                            let p = unsafe { self.platforms.get_unchecked(p_idx as usize) };
                            if !is_between_pos(
                                px, py, pz, p.min_x, p.min_y, p.min_z, p.max_x, p.max_y, p.max_z, r,
                            ) {
                                continue;
                            }

                            let dist = if !p.has_rail {
                                f64::MAX
                            } else {
                                let mut min_m = i64::MAX;
                                for pt in &p.sample_points {
                                    let d = (pt[0] - px).abs()
                                        + (pt[1] - py).abs()
                                        + (pt[2] - pz).abs();
                                    if d < min_m {
                                        min_m = d;
                                    }
                                }
                                if min_m == i64::MAX {
                                    f64::MAX
                                } else {
                                    min_m as f64
                                }
                            };

                            // Exact tie-breaking: strict smaller distance OR equal distance with smaller original index
                            let cmp = dist.total_cmp(&best_dist);
                            if best_idx == -1
                                || cmp.is_lt()
                                || (cmp.is_eq() && p.index < best_idx)
                            {
                                best_idx = p.index;
                                best_dist = dist;
                            }
                        }
                    }
                }
            }
        }
        best_idx
    }

    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.platforms.clear();
        self.grid.clear();
    }
}

// Global singleton + L1 fast-path telemetry
static INDEX: std::sync::OnceLock<RwLock<PlatformSpatialIndex>> = std::sync::OnceLock::new();
pub static STAT_PLATFORM_QUERIES: AtomicU64 = AtomicU64::new(0);
pub static STAT_PLATFORM_L1_HITS: AtomicU64 = AtomicU64::new(0);
pub static STAT_PLATFORM_SYNCS: AtomicU64 = AtomicU64::new(0);

fn global_index() -> &'static RwLock<PlatformSpatialIndex> {
    INDEX.get_or_init(|| RwLock::new(PlatformSpatialIndex::new()))
}

pub fn sync_platforms(bounds: &[[i64; 6]], has_rail: &[u8], rail_descs: &[RailMathDesc]) -> usize {
    let mut guard = global_index().write().unwrap_or_else(|e| e.into_inner());
    guard.rebuild(bounds, has_rail, rail_descs);
    STAT_PLATFORM_SYNCS.fetch_add(1, Ordering::Relaxed);
    guard.platforms.len()
}

pub fn invalidate_platforms() {
    let mut guard = global_index().write().unwrap_or_else(|e| e.into_inner());
    guard.invalidate();
}

/// Single query with L1 cache + O(1) spatial hash fallback.
pub fn find_close_platform(x: i32, y: i32, z: i32, radius: i32) -> i32 {
    STAT_PLATFORM_QUERIES.fetch_add(1, Ordering::Relaxed);

    let key_opt = PlatformSpatialIndex::pack_query_key(x, y, z, radius);
    if let Some(key) = key_opt {
        let slot_idx = PlatformSpatialIndex::hash_key(key);
        // Fast read-lock probe of L1 cache; capture read_gen to prevent lock-gap stale writes
        let (read_gen, res) = {
            let guard = global_index().read().unwrap_or_else(|e| e.into_inner());
            let g = guard.generation;
            let slot = unsafe { *guard.l1_slots.get_unchecked(slot_idx) };
            if slot.gen == g && slot.key == key {
                STAT_PLATFORM_L1_HITS.fetch_add(1, Ordering::Relaxed);
                return slot.result_idx;
            }
            (g, guard.query_spatial(x, y, z, radius))
        };
        // Re-verify generation under write lock before populating L1 cache!
        if let Ok(mut wguard) = global_index().try_write() {
            if wguard.generation == read_gen {
                wguard.l1_slots[slot_idx] = L1Slot {
                    key,
                    gen: read_gen,
                    result_idx: res,
                };
            }
        }
        return res;
    }

    let guard = global_index().read().unwrap_or_else(|e| e.into_inner());
    guard.query_spatial(x, y, z, radius)
}

/// Batch spatial-hash lookup (zero L1 caching, pure cold spatial hash throughput test).
/// Input `queries` is `[x, y, z, radius]` per query; writes exact platform indices to `out`.
pub fn find_close_platform_batch(queries: &[[i32; 4]], out: &mut [i32]) {
    let guard = global_index().read().unwrap_or_else(|e| e.into_inner());
    STAT_PLATFORM_QUERIES.fetch_add(queries.len() as u64, Ordering::Relaxed);
    if queries.len() >= 256 {
        out.par_iter_mut()
            .zip(queries.par_iter())
            .for_each(|(res, q)| {
                *res = guard.query_spatial(q[0], q[1], q[2], q[3]);
            });
    } else {
        for (res, q) in out.iter_mut().zip(queries.iter()) {
            *res = guard.query_spatial(q[0], q[1], q[2], q[3]);
        }
    }
}
