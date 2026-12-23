//! High-speed 2D XZ uniform spatial grid index for O(1) amortized platform & rail proximity queries.
//!
//! Replaces MTR's O(N) `platforms.stream().filter(closeTo).min(getApproximateClosestDistance)`
//! and O(N) `rails.forEach(closeTo)` scans with a zero-allocation, thread-safe spatial grid.

use crate::loader::WorldData;
use crate::types::{is_between_bounds, is_between_pos, Position};
use rustc_hash::FxHashMap;

const CELL_SHIFT: i64 = 5; // 32x32 block XZ cells

#[inline]
fn cell_coord(v: i64) -> i32 {
    (v >> CELL_SHIFT) as i32
}

#[inline]
fn cell_key(cx: i32, cz: i32) -> i64 {
    ((cx as i64) << 32) | ((cz as u32) as i64)
}

#[derive(Debug, Clone)]
struct PlatformEntry {
    idx: usize,
    id: i64,
    pos1: Position,
    pos2: Position,
    min_cx: i32,
    min_cz: i32,
    floor_points: Vec<Position>,
}

#[derive(Debug, Clone, Copy)]
struct RailBoundsEntry {
    idx: usize,
    min_x: i64,
    min_y: i64,
    min_z: i64,
    max_x: i64,
    max_y: i64,
    max_z: i64,
    min_cx: i32,
    min_cz: i32,
}

#[derive(Debug, Clone)]
pub struct SpatialIndex {
    platform_entries: Vec<PlatformEntry>,
    platform_grid: FxHashMap<i64, Vec<u32>>,

    rail_entries: Vec<RailBoundsEntry>,
    rail_grid: FxHashMap<i64, Vec<u32>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClosePlatformHit {
    pub platform_idx: usize,
    pub platform_id: i64,
    pub distance: f64,
}

impl SpatialIndex {
    /// Build spatial indexes for all platforms and rails in `world`.
    pub fn build(world: &WorldData) -> Self {
        let mut platform_entries = Vec::with_capacity(world.platforms.len());
        let mut platform_grid: FxHashMap<i64, Vec<u32>> = FxHashMap::default();

        for (idx, plat) in world.platforms.iter().enumerate() {
            let min_x = plat.position1.x.min(plat.position2.x);
            let max_x = plat.position1.x.max(plat.position2.x);
            let min_z = plat.position1.z.min(plat.position2.z);
            let max_z = plat.position1.z.max(plat.position2.z);
            let min_cx = cell_coord(min_x);
            let max_cx = cell_coord(max_x);
            let min_cz = cell_coord(min_z);
            let max_cz = cell_coord(max_z);

            let floor_points = plat
                .rail_idx
                .map(|ri| world.rails[ri].rail_math.sample_platform_floor_points())
                .unwrap_or_default();

            let entry_id = platform_entries.len() as u32;
            platform_entries.push(PlatformEntry {
                idx,
                id: plat.id,
                pos1: plat.position1,
                pos2: plat.position2,
                min_cx,
                min_cz,
                floor_points,
            });

            for cx in min_cx..=max_cx {
                for cz in min_cz..=max_cz {
                    platform_grid
                        .entry(cell_key(cx, cz))
                        .or_default()
                        .push(entry_id);
                }
            }
        }

        let mut rail_entries = Vec::with_capacity(world.rails.len());
        let mut rail_grid: FxHashMap<i64, Vec<u32>> = FxHashMap::default();

        for (idx, rail) in world.rails.iter().enumerate() {
            let rm = &rail.rail_math;
            let min_cx = cell_coord(rm.min_x);
            let max_cx = cell_coord(rm.max_x);
            let min_cz = cell_coord(rm.min_z);
            let max_cz = cell_coord(rm.max_z);

            let entry_id = rail_entries.len() as u32;
            rail_entries.push(RailBoundsEntry {
                idx,
                min_x: rm.min_x,
                min_y: rm.min_y,
                min_z: rm.min_z,
                max_x: rm.max_x,
                max_y: rm.max_y,
                max_z: rm.max_z,
                min_cx,
                min_cz,
            });

            for cx in min_cx..=max_cx {
                for cz in min_cz..=max_cz {
                    rail_grid
                        .entry(cell_key(cx, cz))
                        .or_default()
                        .push(entry_id);
                }
            }
        }

        Self {
            platform_entries,
            platform_grid,
            rail_entries,
            rail_grid,
        }
    }

    /// Exact semantic equivalent of `InitClient.findClosePlatform(pos, radius)`:
    /// filters platforms by `closeTo(pos, radius)` and returns the one minimizing
    /// `getApproximateClosestDistance(pos)` (tie-breaking deterministically by smallest platform_id).
    #[inline]
    pub fn find_close_platform(&self, pos: Position, radius: i64) -> Option<ClosePlatformHit> {
        let r = radius.max(0);
        let rf = r as f64;
        let q_min_cx = cell_coord(pos.x - r);
        let q_max_cx = cell_coord(pos.x + r);
        let q_min_cz = cell_coord(pos.z - r);
        let q_max_cz = cell_coord(pos.z + r);

        let mut best: Option<ClosePlatformHit> = None;

        for cx in q_min_cx..=q_max_cx {
            for cz in q_min_cz..=q_max_cz {
                let Some(bucket) = self.platform_grid.get(&cell_key(cx, cz)) else {
                    continue;
                };
                for &eid in bucket {
                    let entry = &self.platform_entries[eid as usize];
                    // Zero-allocation exact deduplication across multi-cell entries
                    if entry.min_cx.max(q_min_cx) != cx || entry.min_cz.max(q_min_cz) != cz {
                        continue;
                    }
                    if !is_between_pos(pos, entry.pos1, entry.pos2, rf) {
                        continue;
                    }

                    let dist = if entry.floor_points.is_empty() {
                        f64::MAX
                    } else {
                        let mut min_d = i64::MAX;
                        for &fp in &entry.floor_points {
                            let d = fp.manhattan_distance(pos);
                            if d < min_d {
                                min_d = d;
                            }
                        }
                        if min_d == i64::MAX {
                            f64::MAX
                        } else {
                            min_d as f64
                        }
                    };

                    let replace = match best {
                        None => true,
                        Some(b) => {
                            dist < b.distance || (dist == b.distance && entry.id < b.platform_id)
                        }
                    };
                    if replace {
                        best = Some(ClosePlatformHit {
                            platform_idx: entry.idx,
                            platform_id: entry.id,
                            distance: dist,
                        });
                    }
                }
            }
        }

        best
    }

    /// Returns all rail indices where `rail.close_to(pos, radius)` is true.
    pub fn find_rails_in_radius(&self, pos: Position, radius: f64, out: &mut Vec<usize>) {
        out.clear();
        let r_ceil = radius.ceil().max(0.0) as i64;
        let q_min_cx = cell_coord(pos.x - r_ceil);
        let q_max_cx = cell_coord(pos.x + r_ceil);
        let q_min_cz = cell_coord(pos.z - r_ceil);
        let q_max_cz = cell_coord(pos.z + r_ceil);

        for cx in q_min_cx..=q_max_cx {
            for cz in q_min_cz..=q_max_cz {
                let Some(bucket) = self.rail_grid.get(&cell_key(cx, cz)) else {
                    continue;
                };
                for &eid in bucket {
                    let entry = &self.rail_entries[eid as usize];
                    if entry.min_cx.max(q_min_cx) != cx || entry.min_cz.max(q_min_cz) != cz {
                        continue;
                    }
                    if is_between_bounds(
                        pos,
                        entry.min_x,
                        entry.min_y,
                        entry.min_z,
                        entry.max_x,
                        entry.max_y,
                        entry.max_z,
                        radius,
                    ) {
                        out.push(entry.idx);
                    }
                }
            }
        }
    }

    /// Counts all rails where `rail.close_to(pos, radius)` is true with zero allocations.
    #[inline]
    pub fn count_rails_in_radius(&self, pos: Position, radius: f64) -> usize {
        let r_ceil = radius.ceil().max(0.0) as i64;
        let q_min_cx = cell_coord(pos.x - r_ceil);
        let q_max_cx = cell_coord(pos.x + r_ceil);
        let q_min_cz = cell_coord(pos.z - r_ceil);
        let q_max_cz = cell_coord(pos.z + r_ceil);

        let mut count = 0usize;
        for cx in q_min_cx..=q_max_cx {
            for cz in q_min_cz..=q_max_cz {
                let Some(bucket) = self.rail_grid.get(&cell_key(cx, cz)) else {
                    continue;
                };
                for &eid in bucket {
                    let entry = &self.rail_entries[eid as usize];
                    if entry.min_cx.max(q_min_cx) != cx || entry.min_cz.max(q_min_cz) != cz {
                        continue;
                    }
                    if is_between_bounds(
                        pos,
                        entry.min_x,
                        entry.min_y,
                        entry.min_z,
                        entry.max_x,
                        entry.max_y,
                        entry.max_z,
                        radius,
                    ) {
                        count += 1;
                    }
                }
            }
        }
        count
    }

    pub fn platform_cell_count(&self) -> usize {
        self.platform_grid.len()
    }

    pub fn rail_cell_count(&self) -> usize {
        self.rail_grid.len()
    }
}
