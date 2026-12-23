//! Signal-block reservation & rail occupancy tracker with O(dirty) tick rotation.
//!
//! Directly captures the algorithmic insight of `mtr-server-accel` (`SimulatorRailTracker` +
//! `RailMixin`) in zero-allocation flat arrays indexed by dense `rail_idx`.

use crate::loader::WorldData;
use smallvec::SmallVec;

pub const MANUAL_BLOCK_DURATION_MS: i64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockReservation {
    DoNotReserve,
    PreReserve,
    CurrentlyReserve,
}

/// Compact per-rail signal reservation state (replaces 4 Java `Long2LongAVLTreeMap`s per rail).
#[derive(Debug, Clone, Default)]
pub struct RailSignalState {
    /// `(color, vehicle_id)` pairs reserved for upcoming entry.
    pub pre_blocked: SmallVec<[(i64, i64); 2]>,
    pub currently_blocked: SmallVec<[(i64, i64); 2]>,
    pub pre_blocked_old: SmallVec<[(i64, i64); 2]>,
    pub currently_blocked_old: SmallVec<[(i64, i64); 2]>,
    pub manual_block_cooldown: i64,
    pub manual_block_colors: SmallVec<[i64; 2]>,
    pub blocked_dirty: bool,
    pub manual_dirty: bool,
}

impl RailSignalState {
    #[inline]
    fn put_color(map: &mut SmallVec<[(i64, i64); 2]>, color: i64, vehicle_id: i64) {
        for (c, vid) in map.iter_mut() {
            if *c == color {
                *vid = vehicle_id;
                return;
            }
        }
        map.push((color, vehicle_id));
    }

    #[inline]
    fn is_not_blocked_by_other(map: &[(i64, i64)], vehicle_id: i64) -> bool {
        for &(_, vid) in map {
            if vid != vehicle_id {
                return false;
            }
        }
        true
    }

    #[inline]
    pub fn is_free_for(&self, vehicle_id: i64) -> bool {
        Self::is_not_blocked_by_other(&self.pre_blocked, vehicle_id)
            && Self::is_not_blocked_by_other(&self.currently_blocked, vehicle_id)
            && Self::is_not_blocked_by_other(&self.pre_blocked_old, vehicle_id)
            && Self::is_not_blocked_by_other(&self.currently_blocked_old, vehicle_id)
    }
}

/// Tracks signal blocks across all rails in `WorldData` with O(active) tick cost.
#[derive(Debug, Clone)]
pub struct SignalTracker {
    pub states: Vec<RailSignalState>,
    pub dirty_blocked_rails: Vec<usize>,
    pub dirty_manual_rails: Vec<usize>,
    // Reusable flood-fill scratch to guarantee zero allocation during reserve_rail
    visited_epoch: Vec<u32>,
    cur_epoch: u32,
    dfs_stack: Vec<usize>,
}

impl SignalTracker {
    pub fn new(num_rails: usize) -> Self {
        Self {
            states: vec![RailSignalState::default(); num_rails],
            dirty_blocked_rails: Vec::with_capacity(256),
            dirty_manual_rails: Vec::with_capacity(16),
            visited_epoch: vec![0; num_rails],
            cur_epoch: 0,
            dfs_stack: Vec::with_capacity(64),
        }
    }

    #[inline]
    fn mark_blocked_dirty(&mut self, rail_idx: usize) {
        if !self.states[rail_idx].blocked_dirty {
            self.states[rail_idx].blocked_dirty = true;
            self.dirty_blocked_rails.push(rail_idx);
        }
    }

    #[inline]
    fn mark_manual_dirty(&mut self, rail_idx: usize) {
        if !self.states[rail_idx].manual_dirty {
            self.states[rail_idx].manual_dirty = true;
            self.dirty_manual_rails.push(rail_idx);
        }
    }

    /// Manually block a rail for 1000ms (matching `Rail.blockRail`).
    pub fn block_rail_manual(&mut self, rail_idx: usize, colors: &[i64], world: &WorldData) {
        let st = &mut self.states[rail_idx];
        st.manual_block_cooldown = MANUAL_BLOCK_DURATION_MS;
        st.manual_block_colors.clear();
        if colors.is_empty() {
            st.manual_block_colors
                .extend_from_slice(&world.rails[rail_idx].signal_colors);
        } else {
            st.manual_block_colors.extend_from_slice(colors);
        }
        self.mark_manual_dirty(rail_idx);
    }

    /// Mirrors `Rail.isBlocked(vehicleId, blockReservation)` + recursive `reserveRail`.
    #[inline]
    pub fn is_blocked_and_reserve(
        &mut self,
        rail_idx: usize,
        vehicle_id: i64,
        reservation: BlockReservation,
        world: &WorldData,
    ) -> bool {
        let colors = &world.rails[rail_idx].signal_colors;
        if colors.is_empty() || self.states[rail_idx].is_free_for(vehicle_id) {
            if reservation != BlockReservation::DoNotReserve && !colors.is_empty() {
                let currently = reservation == BlockReservation::CurrentlyReserve;
                for &color in colors {
                    self.reserve_rail_color(rail_idx, vehicle_id, color, currently, world);
                }
            }
            false
        } else {
            true
        }
    }

    /// Zero-allocation iterative DFS reserving every connected rail carrying `color`.
    fn reserve_rail_color(
        &mut self,
        start_rail: usize,
        vehicle_id: i64,
        color: i64,
        currently_blocked: bool,
        world: &WorldData,
    ) {
        self.cur_epoch = self.cur_epoch.wrapping_add(1);
        if self.cur_epoch == 0 {
            self.visited_epoch.fill(0);
            self.cur_epoch = 1;
        }
        let ep = self.cur_epoch;
        self.dfs_stack.clear();
        self.dfs_stack.push(start_rail);

        while let Some(ri) = self.dfs_stack.pop() {
            if self.visited_epoch[ri] == ep {
                continue;
            }
            if !world.rails[ri].signal_colors.contains(&color) {
                continue;
            }
            self.visited_epoch[ri] = ep;
            let st = &mut self.states[ri];
            if currently_blocked {
                RailSignalState::put_color(&mut st.currently_blocked, color, vehicle_id);
            } else {
                RailSignalState::put_color(&mut st.pre_blocked, color, vehicle_id);
            }
            self.mark_blocked_dirty(ri);

            for &neighbor in &world.rail_connected[ri] {
                if self.visited_epoch[neighbor] != ep {
                    self.dfs_stack.push(neighbor);
                }
            }
        }
    }

    /// Mirrors `Simulator` rail `tick1`: rotates current -> old in O(dirty_blocked_rails).
    pub fn tick1(&mut self) {
        let mut i = self.dirty_blocked_rails.len();
        while i > 0 {
            i -= 1;
            let ri = self.dirty_blocked_rails[i];
            let st = &mut self.states[ri];

            let pre_empty = st.pre_blocked.is_empty();
            let pre_old_empty = st.pre_blocked_old.is_empty();
            let cur_empty = st.currently_blocked.is_empty();
            let cur_old_empty = st.currently_blocked_old.is_empty();

            if pre_empty && pre_old_empty && cur_empty && cur_old_empty {
                st.blocked_dirty = false;
                self.dirty_blocked_rails.swap_remove(i);
                continue;
            }

            if !pre_empty || !pre_old_empty {
                st.pre_blocked_old.clear();
                std::mem::swap(&mut st.pre_blocked_old, &mut st.pre_blocked);
            }
            if !cur_empty || !cur_old_empty {
                st.currently_blocked_old.clear();
                std::mem::swap(&mut st.currently_blocked_old, &mut st.currently_blocked);
            }

            let still_active =
                !st.pre_blocked_old.is_empty() || !st.currently_blocked_old.is_empty();
            if !still_active {
                st.blocked_dirty = false;
                self.dirty_blocked_rails.swap_remove(i);
            }
        }
    }

    /// Mirrors `Simulator` rail `tick2`: decrements manual cooldowns in O(dirty_manual_rails).
    pub fn tick2(&mut self, millis_elapsed: i64, world: &WorldData) {
        let mut i = self.dirty_manual_rails.len();
        while i > 0 {
            i -= 1;
            let ri = self.dirty_manual_rails[i];
            let cooldown = self.states[ri].manual_block_cooldown;
            if cooldown > 0 {
                if self.states[ri].is_free_for(0) {
                    let colors = self.states[ri].manual_block_colors.clone();
                    for color in colors {
                        self.reserve_rail_color(ri, 0, color, true, world);
                    }
                }
                let new_cd = (cooldown - millis_elapsed).max(0);
                self.states[ri].manual_block_cooldown = new_cd;
                if new_cd > 0 {
                    continue;
                }
            }
            self.states[ri].manual_dirty = false;
            self.dirty_manual_rails.swap_remove(i);
        }
    }

    #[inline]
    pub fn active_blocked_rail_count(&self) -> usize {
        self.dirty_blocked_rails.len()
    }
}
