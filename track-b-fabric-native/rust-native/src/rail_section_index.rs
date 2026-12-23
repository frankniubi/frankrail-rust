//! Client/Render Native O(1) Light-Section Invalidation Index for `DefaultRailMeshCache`.
//!
//! Eliminates the linear O(all cached rails) scan in `DefaultRailMeshCache.invalidateLightSection`
//! -> `invalidateBounds` (2.4% Render Thread leaf in `cert011-on-1.jfr`) by indexing each cached
//! rail entry ID across its covered chunk-section AABB `[minSecX..=maxSecX, minSecY..=maxSecY, minSecZ..=maxSecZ]`.
//!
//! Hot queries perform **zero heap allocations**:
//! - Most 16×16×16 sections hold <= 6 rail entries stored inline inside `CompactIdList` (zero heap alloc even on register!).
//! - `with_query_slice` lends the bucket `&[i32]` directly to JNI `SetIntArrayRegion` with zero intermediate copy.

use rustc_hash::FxHashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

pub static STAT_RAIL_SECTION_REGISTERS: AtomicU64 = AtomicU64::new(0);
pub static STAT_RAIL_SECTION_UNREGISTERS: AtomicU64 = AtomicU64::new(0);
pub static STAT_RAIL_SECTION_QUERIES: AtomicU64 = AtomicU64::new(0);
pub static STAT_RAIL_SECTION_HITS: AtomicU64 = AtomicU64::new(0);

/// Defensive upper bound on section cells touched by a single rail entry (prevents accidental OOM on invalid i32::MIN..MAX spans).
const MAX_SECTIONS_PER_ENTRY: i128 = 262_144;

/// Exact 3D chunk-section coordinate key with fast two-word hashing and zero coordinate aliasing across full `i32` range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionKey {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl Hash for SectionKey {
    #[inline(always)]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let xz = ((self.x as u32 as u64) << 32) | (self.z as u32 as u64);
        state.write_u64(xz);
        state.write_u32(self.y as u32);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SectionBounds {
    min_x: i32,
    min_y: i32,
    min_z: i32,
    max_x: i32,
    max_y: i32,
    max_z: i32,
}

const INLINE_CAP: usize = 6;

/// Zero-dependency inline-or-heap compact ID list (32 bytes total).
/// Avoids heap allocations for the vast majority of 16×16×16 sections containing <= 6 rails.
#[derive(Clone, Debug)]
enum CompactIdList {
    Inline { len: u8, data: [i32; INLINE_CAP] },
    Heap(Vec<i32>),
}

impl CompactIdList {
    #[inline(always)]
    fn new_one(id: i32) -> Self {
        let mut data = [0i32; INLINE_CAP];
        data[0] = id;
        Self::Inline { len: 1, data }
    }

    #[inline(always)]
    fn as_slice(&self) -> &[i32] {
        match self {
            Self::Inline { len, data } => &data[..(*len as usize)],
            Self::Heap(v) => v.as_slice(),
        }
    }

    #[inline(always)]
    fn is_empty(&self) -> bool {
        match self {
            Self::Inline { len, .. } => *len == 0,
            Self::Heap(v) => v.is_empty(),
        }
    }

    #[inline]
    fn push_unique(&mut self, id: i32) {
        match self {
            Self::Inline { len, data } => {
                let l = *len as usize;
                if data[..l].contains(&id) {
                    return;
                }
                if l < INLINE_CAP {
                    data[l] = id;
                    *len = (l + 1) as u8;
                } else {
                    let mut v = Vec::with_capacity(INLINE_CAP * 2);
                    v.extend_from_slice(&data[..INLINE_CAP]);
                    v.push(id);
                    *self = Self::Heap(v);
                }
            }
            Self::Heap(v) => {
                if !v.contains(&id) {
                    v.push(id);
                }
            }
        }
    }

    #[inline]
    fn remove(&mut self, id: i32) -> bool {
        match self {
            Self::Inline { len, data } => {
                let l = *len as usize;
                for i in 0..l {
                    if data[i] == id {
                        let last = l - 1;
                        data[i] = data[last];
                        *len = last as u8;
                        return true;
                    }
                }
                false
            }
            Self::Heap(v) => {
                if let Some(pos) = v.iter().position(|&x| x == id) {
                    v.swap_remove(pos);
                    true
                } else {
                    false
                }
            }
        }
    }
}

/// O(1) spatial section index mapping `(secX, secY, secZ)` -> rail entry IDs.
#[derive(Default)]
pub struct RailSectionIndex {
    sections: FxHashMap<SectionKey, CompactIdList>,
    entries: FxHashMap<i32, SectionBounds>,
}

impl RailSectionIndex {
    pub fn new() -> Self {
        Self {
            sections: FxHashMap::with_capacity_and_hasher(1024, Default::default()),
            entries: FxHashMap::with_capacity_and_hasher(1024, Default::default()),
        }
    }

    /// Registers or updates a rail entry covering the inclusive chunk-section box
    /// `[min_sec_x..=max_sec_x, min_sec_y..=max_sec_y, min_sec_z..=max_sec_z]`.
    /// Unsorted bounds are normalized automatically; re-registering with identical bounds is O(1).
    #[allow(clippy::too_many_arguments)]
    pub fn register(
        &mut self,
        id: i32,
        min_sec_x: i32,
        min_sec_y: i32,
        min_sec_z: i32,
        max_sec_x: i32,
        max_sec_y: i32,
        max_sec_z: i32,
    ) {
        let bounds = SectionBounds {
            min_x: min_sec_x.min(max_sec_x),
            min_y: min_sec_y.min(max_sec_y),
            min_z: min_sec_z.min(max_sec_z),
            max_x: min_sec_x.max(max_sec_x),
            max_y: min_sec_y.max(max_sec_y),
            max_z: min_sec_z.max(max_sec_z),
        };

        let dx = (bounds.max_x as i128) - (bounds.min_x as i128) + 1;
        let dy = (bounds.max_y as i128) - (bounds.min_y as i128) + 1;
        let dz = (bounds.max_z as i128) - (bounds.min_z as i128) + 1;
        if dx <= 0 || dy <= 0 || dz <= 0 || dx.saturating_mul(dy).saturating_mul(dz) > MAX_SECTIONS_PER_ENTRY {
            return;
        }

        if let Some(&prev) = self.entries.get(&id) {
            if prev == bounds {
                return;
            }
            self.remove_id_from_bounds(id, prev);
        }

        self.entries.insert(id, bounds);
        for sx in bounds.min_x..=bounds.max_x {
            for sy in bounds.min_y..=bounds.max_y {
                for sz in bounds.min_z..=bounds.max_z {
                    let key = SectionKey { x: sx, y: sy, z: sz };
                    self.sections
                        .entry(key)
                        .and_modify(|list| list.push_unique(id))
                        .or_insert_with(|| CompactIdList::new_one(id));
                }
            }
        }
    }

    /// Removes a rail entry ID from all chunk sections it previously covered.
    pub fn unregister(&mut self, id: i32) -> bool {
        if let Some(bounds) = self.entries.remove(&id) {
            self.remove_id_from_bounds(id, bounds);
            true
        } else {
            false
        }
    }

    fn remove_id_from_bounds(&mut self, id: i32, bounds: SectionBounds) {
        for sx in bounds.min_x..=bounds.max_x {
            for sy in bounds.min_y..=bounds.max_y {
                for sz in bounds.min_z..=bounds.max_z {
                    let key = SectionKey { x: sx, y: sy, z: sz };
                    let remove_bucket = match self.sections.get_mut(&key) {
                        Some(list) => {
                            list.remove(id);
                            list.is_empty()
                        }
                        None => false,
                    };
                    if remove_bucket {
                        self.sections.remove(&key);
                    }
                }
            }
        }
    }

    /// Clears all registered entries and section buckets while retaining allocated hash table capacity.
    pub fn clear(&mut self) {
        self.sections.clear();
        self.entries.clear();
    }

    /// Zero-allocation O(1) lookup returning the slice of rail entry IDs touching `(sec_x, sec_y, sec_z)`.
    #[inline]
    pub fn query_slice(&self, sec_x: i32, sec_y: i32, sec_z: i32) -> &[i32] {
        let key = SectionKey {
            x: sec_x,
            y: sec_y,
            z: sec_z,
        };
        match self.sections.get(&key) {
            Some(list) => list.as_slice(),
            None => &[],
        }
    }

    /// Copies affected rail IDs into `out_ids`, returning `Ok(count)` on success or `Err(needed)` on overflow.
    #[inline]
    pub fn query_into(&self, sec_x: i32, sec_y: i32, sec_z: i32, out_ids: &mut [i32]) -> Result<usize, usize> {
        let ids = self.query_slice(sec_x, sec_y, sec_z);
        if ids.len() > out_ids.len() {
            return Err(ids.len());
        }
        out_ids[..ids.len()].copy_from_slice(ids);
        Ok(ids.len())
    }

    #[inline]
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }
}

static GLOBAL_INDEX: OnceLock<RwLock<RailSectionIndex>> = OnceLock::new();

#[inline]
fn global_index() -> &'static RwLock<RailSectionIndex> {
    GLOBAL_INDEX.get_or_init(|| RwLock::new(RailSectionIndex::new()))
}

#[allow(clippy::too_many_arguments)]
pub fn register(
    id: i32,
    min_sec_x: i32,
    min_sec_y: i32,
    min_sec_z: i32,
    max_sec_x: i32,
    max_sec_y: i32,
    max_sec_z: i32,
) {
    STAT_RAIL_SECTION_REGISTERS.fetch_add(1, Ordering::Relaxed);
    let mut guard = global_index().write().unwrap_or_else(|e| e.into_inner());
    guard.register(id, min_sec_x, min_sec_y, min_sec_z, max_sec_x, max_sec_y, max_sec_z);
}

pub fn unregister(id: i32) {
    STAT_RAIL_SECTION_UNREGISTERS.fetch_add(1, Ordering::Relaxed);
    let mut guard = global_index().write().unwrap_or_else(|e| e.into_inner());
    guard.unregister(id);
}

pub fn clear() {
    let mut guard = global_index().write().unwrap_or_else(|e| e.into_inner());
    guard.clear();
}

/// Zero-allocation query closure: invokes `f` with the exact `&[i32]` slice of affected rail IDs under a shared read lock.
#[inline]
pub fn with_query_slice<R>(sec_x: i32, sec_y: i32, sec_z: i32, f: impl FnOnce(&[i32]) -> R) -> R {
    STAT_RAIL_SECTION_QUERIES.fetch_add(1, Ordering::Relaxed);
    let guard = global_index().read().unwrap_or_else(|e| e.into_inner());
    let ids = guard.query_slice(sec_x, sec_y, sec_z);
    if !ids.is_empty() {
        STAT_RAIL_SECTION_HITS.fetch_add(1, Ordering::Relaxed);
    }
    f(ids)
}
