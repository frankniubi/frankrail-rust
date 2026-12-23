//! Zero-Allocation Native TTL Slot Table for MTR `DynamicTextureCache` Lookups.
//!
//! Eliminates per-frame `String.format`, canonical route-asset regex validation,
//! `Set<Long>` copy, and Java `MemoKeys` record object allocations by indexing a fixed
//! flat Java `DynamicResource[]` slot array via a 128-bit primitive key in Rust!

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub const DYN_TEX_SLOTS: usize = 16384; // Power of 2
const MASK: usize = DYN_TEX_SLOTS - 1;

pub static STAT_DYN_TEX_LOOKUPS: AtomicU64 = AtomicU64::new(0);
pub static STAT_DYN_TEX_HITS: AtomicU64 = AtomicU64::new(0);
pub static STAT_DYN_TEX_STORES: AtomicU64 = AtomicU64::new(0);
pub static STAT_DYN_TEX_INVALIDATIONS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Default)]
struct Entry {
    key_lo: u64,
    key_hi: u64,
    expires_at_ms: i64,
    gen: u32,
    slot: i32,
}

struct DynTexCache {
    generation: u32,
    next_slot: usize,
    table: Vec<Entry>,
}

impl DynTexCache {
    fn new() -> Self {
        Self {
            generation: 1,
            next_slot: 0,
            table: vec![Entry::default(); DYN_TEX_SLOTS],
        }
    }

    #[inline(always)]
    fn bucket(key_lo: u64, key_hi: u64) -> usize {
        let mut h = key_lo ^ key_hi.rotate_left(29);
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        (h as usize) & MASK
    }

    #[inline]
    fn lookup(&self, key_lo: u64, key_hi: u64, now_ms: i64) -> i32 {
        let mut idx = Self::bucket(key_lo, key_hi);
        let gen = self.generation;
        for _ in 0..8 {
            let e = unsafe { *self.table.get_unchecked(idx) };
            if e.gen != gen {
                return -1;
            }
            if e.key_lo == key_lo && e.key_hi == key_hi {
                if now_ms < e.expires_at_ms {
                    return e.slot;
                } else {
                    return -1;
                }
            }
            idx = (idx + 1) & MASK;
        }
        -1
    }

    #[inline]
    fn store(&mut self, key_lo: u64, key_hi: u64, now_ms: i64, ttl_ms: i64) -> i32 {
        let mut idx = Self::bucket(key_lo, key_hi);
        let gen = self.generation;
        let expires = now_ms.saturating_add(ttl_ms);

        // Reuse existing entry or first empty/expired slot in probe window
        for _ in 0..8 {
            let e = &mut self.table[idx];
            if e.gen != gen {
                let slot = self.next_slot as i32;
                self.next_slot = (self.next_slot + 1) & MASK;
                *e = Entry {
                    key_lo,
                    key_hi,
                    expires_at_ms: expires,
                    gen,
                    slot,
                };
                return slot;
            }
            if e.key_lo == key_lo && e.key_hi == key_hi {
                e.expires_at_ms = expires;
                return e.slot;
            }
            idx = (idx + 1) & MASK;
        }

        // Probe window full: evict primary bucket (safe because Java slot is overwritten atomically)
        let primary = Self::bucket(key_lo, key_hi);
        let slot = self.table[primary].slot;
        self.table[primary] = Entry {
            key_lo,
            key_hi,
            expires_at_ms: expires,
            gen,
            slot,
        };
        slot
    }

    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.next_slot = 0;
    }
}

static CACHE: std::sync::OnceLock<Mutex<DynTexCache>> = std::sync::OnceLock::new();

fn global_cache() -> &'static Mutex<DynTexCache> {
    CACHE.get_or_init(|| Mutex::new(DynTexCache::new()))
}

pub fn lookup(key_lo: u64, key_hi: u64, now_ms: i64) -> i32 {
    STAT_DYN_TEX_LOOKUPS.fetch_add(1, Ordering::Relaxed);
    let guard = global_cache().lock().unwrap_or_else(|e| e.into_inner());
    let slot = guard.lookup(key_lo, key_hi, now_ms);
    if slot >= 0 {
        STAT_DYN_TEX_HITS.fetch_add(1, Ordering::Relaxed);
    }
    slot
}

pub fn store(key_lo: u64, key_hi: u64, now_ms: i64, ttl_ms: i64) -> i32 {
    STAT_DYN_TEX_STORES.fetch_add(1, Ordering::Relaxed);
    let mut guard = global_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.store(key_lo, key_hi, now_ms, ttl_ms)
}

pub fn invalidate() {
    STAT_DYN_TEX_INVALIDATIONS.fetch_add(1, Ordering::Relaxed);
    let mut guard = global_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.invalidate();
}
