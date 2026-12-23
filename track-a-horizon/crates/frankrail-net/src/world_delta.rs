//! Persistent world block delta journal (`WorldDeltaStore`) with atomic snapshots and instant rollback.
//!
//! Never mutates read-only `.mca` region files. Every player block edit or HTTP `/api/v1/apply`
//! batch is recorded in an overlay directory (`frankrail_edits.json`) with a unique `snapshot_id`
//! and exact prior overlay state so `/api/v1/rollback` cleanly restores the world 1:1 with
//! `frankrailai`'s snapshot/undo workflow.

use crate::error::{NetError, Result};
use crate::protocol::{BlockEditEntry, now_unix_ms};
use ahash::{AHashMap, AHashSet};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const JOURNAL_FILENAME: &str = "frankrail_edits.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub snapshot_id: String,
    pub label: String,
    pub created_ms: u64,
    pub actor: String,
    pub edits: Vec<BlockEditEntry>,
    /// Prior overlay state for each unique `(x, y, z)` touched by `edits` (`None` = revert to `.mca` base).
    pub previous_overlay: Vec<((i32, i32, i32), Option<BlockEditEntry>)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotSummary {
    pub snapshot_id: String,
    pub label: String,
    pub created_ms: u64,
    pub actor: String,
    pub edit_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyBatchResult {
    pub snapshot_id: String,
    pub label: String,
    pub applied_count: usize,
}

#[derive(Debug, Clone)]
pub struct RollbackResult {
    pub rolled_back_snapshots: Vec<String>,
    /// Unique coordinates reverted, mapped to their restored overlay state (`None` = base `.mca` block).
    pub reverted_positions: Vec<((i32, i32, i32), Option<BlockEditEntry>)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeltaStats {
    pub active_edits: usize,
    pub affected_chunks: usize,
    pub snapshots: usize,
    pub version: u64,
    pub journal_path: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedJournal {
    format_version: u32,
    next_seq: u64,
    blocks: Vec<BlockEditEntry>,
    snapshots: Vec<SnapshotRecord>,
}

type ChunkBlockMap = AHashMap<(i32, i32, i32), BlockEditEntry>;
type ByChunkMap = AHashMap<(i32, i32), ChunkBlockMap>;

struct DeltaInner {
    blocks: ChunkBlockMap,
    by_chunk: ByChunkMap,
    chunk_versions: AHashMap<(i32, i32), u64>,
    snapshots: Vec<SnapshotRecord>,
    global_version: u64,
}

pub struct WorldDeltaStore {
    overlay_dir: PathBuf,
    journal_path: PathBuf,
    inner: RwLock<DeltaInner>,
    next_seq: AtomicU64,
}

#[inline]
pub fn block_to_chunk(x: i32, z: i32) -> (i32, i32) {
    (x.div_euclid(16), z.div_euclid(16))
}

impl WorldDeltaStore {
    /// Open (or create) a persistent `WorldDeltaStore` inside `overlay_dir`.
    /// Reloads existing edits and snapshots cleanly from `frankrail_edits.json` if present.
    pub fn open(overlay_dir: impl AsRef<Path>) -> Result<Self> {
        let overlay_dir = overlay_dir.as_ref().to_path_buf();
        fs::create_dir_all(&overlay_dir)?;
        let journal_path = overlay_dir.join(JOURNAL_FILENAME);

        let mut blocks = ChunkBlockMap::new();
        let mut by_chunk = ByChunkMap::new();
        let mut chunk_versions: AHashMap<(i32, i32), u64> = AHashMap::new();
        let mut snapshots = Vec::new();
        let mut next_seq = 1u64;

        if journal_path.exists() {
            let raw = fs::read(&journal_path)?;
            if !raw.is_empty() {
                let persisted: PersistedJournal = serde_json::from_slice(&raw)?;
                next_seq = persisted.next_seq.max(1);
                snapshots = persisted.snapshots;
                for entry in persisted.blocks {
                    let pos = (entry.x, entry.y, entry.z);
                    let chunk = block_to_chunk(entry.x, entry.z);
                    blocks.insert(pos, entry.clone());
                    by_chunk.entry(chunk).or_default().insert(pos, entry);
                    chunk_versions.insert(chunk, 1);
                }
            }
        }

        Ok(Self {
            overlay_dir,
            journal_path,
            inner: RwLock::new(DeltaInner {
                blocks,
                by_chunk,
                chunk_versions,
                snapshots,
                global_version: 1,
            }),
            next_seq: AtomicU64::new(next_seq),
        })
    }

    pub fn journal_path(&self) -> &Path {
        &self.journal_path
    }

    pub fn overlay_dir(&self) -> &Path {
        &self.overlay_dir
    }

    /// Atomically apply a batch of block edits, record a labelled rollback snapshot, and persist
    /// to disk.
    pub fn apply_batch(
        &self,
        label: impl Into<String>,
        actor: impl Into<String>,
        edits: Vec<BlockEditEntry>,
    ) -> Result<ApplyBatchResult> {
        let label = label.into();
        let actor = actor.into();
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let created_ms = now_unix_ms();
        let snapshot_id = format!("snap-{created_ms}-{seq:04}");
        let applied_count = edits.len();

        let mut guard = self.inner.write();
        guard.global_version += 1;
        let ver = guard.global_version;

        let mut previous_overlay = Vec::with_capacity(edits.len());
        let mut seen = AHashSet::with_capacity(edits.len());

        for edit in &edits {
            let pos = (edit.x, edit.y, edit.z);
            if seen.insert(pos) {
                previous_overlay.push((pos, guard.blocks.get(&pos).cloned()));
            }
            let chunk = block_to_chunk(edit.x, edit.z);
            guard.blocks.insert(pos, edit.clone());
            guard
                .by_chunk
                .entry(chunk)
                .or_default()
                .insert(pos, edit.clone());
            guard.chunk_versions.insert(chunk, ver);
        }

        guard.snapshots.push(SnapshotRecord {
            snapshot_id: snapshot_id.clone(),
            label: label.clone(),
            created_ms,
            actor,
            edits,
            previous_overlay,
        });

        self.persist_locked(&guard)?;

        Ok(ApplyBatchResult {
            snapshot_id,
            label,
            applied_count,
        })
    }

    /// Roll back `snapshot_id` (and any newer snapshots stacked on top of it) in reverse order,
    /// restoring every affected coordinate to its pre-snapshot state and persisting atomically.
    pub fn rollback(&self, snapshot_id: &str) -> Result<RollbackResult> {
        let mut guard = self.inner.write();
        let Some(target_idx) = guard
            .snapshots
            .iter()
            .position(|s| s.snapshot_id == snapshot_id)
        else {
            return Err(NetError::SnapshotNotFound(snapshot_id.to_string()));
        };

        guard.global_version += 1;
        let ver = guard.global_version;

        let to_undo: Vec<SnapshotRecord> = guard.snapshots.drain(target_idx..).collect();
        let mut rolled_back_snapshots = Vec::with_capacity(to_undo.len());
        let mut final_states: AHashMap<(i32, i32, i32), Option<BlockEditEntry>> = AHashMap::new();

        for snap in to_undo.into_iter().rev() {
            rolled_back_snapshots.push(snap.snapshot_id);
            for (pos, prev) in snap.previous_overlay {
                let chunk = block_to_chunk(pos.0, pos.2);
                match prev {
                    Some(entry) => {
                        guard.blocks.insert(pos, entry.clone());
                        guard
                            .by_chunk
                            .entry(chunk)
                            .or_default()
                            .insert(pos, entry.clone());
                        final_states.insert(pos, Some(entry));
                    }
                    None => {
                        guard.blocks.remove(&pos);
                        if let Some(cmap) = guard.by_chunk.get_mut(&chunk) {
                            cmap.remove(&pos);
                            if cmap.is_empty() {
                                guard.by_chunk.remove(&chunk);
                            }
                        }
                        final_states.insert(pos, None);
                    }
                }
                guard.chunk_versions.insert(chunk, ver);
            }
        }

        self.persist_locked(&guard)?;

        let mut reverted_positions: Vec<_> = final_states.into_iter().collect();
        reverted_positions.sort_by_key(|(pos, _)| *pos);

        Ok(RollbackResult {
            rolled_back_snapshots,
            reverted_positions,
        })
    }

    /// Force an explicit atomic flush of the delta journal to disk.
    pub fn save_now(&self) -> Result<DeltaStats> {
        let guard = self.inner.read();
        self.persist_locked(&guard)?;
        Ok(self.stats_from_locked(&guard))
    }

    /// Query a single block coordinate in the overlay.
    pub fn get_block(&self, x: i32, y: i32, z: i32) -> Option<BlockEditEntry> {
        self.inner.read().blocks.get(&(x, y, z)).cloned()
    }

    /// Return `(chunk_delta_version, edits_in_chunk)` in O(edits_in_chunk) time.
    pub fn chunk_edits(&self, cx: i32, cz: i32) -> (u64, Vec<BlockEditEntry>) {
        let guard = self.inner.read();
        let ver = guard.chunk_versions.get(&(cx, cz)).copied().unwrap_or(0);
        let edits = match guard.by_chunk.get(&(cx, cz)) {
            Some(cmap) => {
                let mut v: Vec<BlockEditEntry> = cmap.values().cloned().collect();
                v.sort_by_key(|e| (e.y, e.z, e.x));
                v
            }
            None => Vec::new(),
        };
        (ver, edits)
    }

    pub fn list_snapshots(&self) -> Vec<SnapshotSummary> {
        self.inner
            .read()
            .snapshots
            .iter()
            .map(|s| SnapshotSummary {
                snapshot_id: s.snapshot_id.clone(),
                label: s.label.clone(),
                created_ms: s.created_ms,
                actor: s.actor.clone(),
                edit_count: s.edits.len(),
            })
            .collect()
    }

    pub fn latest_snapshot_id(&self) -> Option<String> {
        self.inner
            .read()
            .snapshots
            .last()
            .map(|s| s.snapshot_id.clone())
    }

    pub fn stats(&self) -> DeltaStats {
        let guard = self.inner.read();
        self.stats_from_locked(&guard)
    }

    fn stats_from_locked(&self, guard: &DeltaInner) -> DeltaStats {
        DeltaStats {
            active_edits: guard.blocks.len(),
            affected_chunks: guard.by_chunk.len(),
            snapshots: guard.snapshots.len(),
            version: guard.global_version,
            journal_path: self.journal_path.display().to_string(),
        }
    }

    fn persist_locked(&self, guard: &DeltaInner) -> Result<()> {
        let mut blocks: Vec<BlockEditEntry> = guard.blocks.values().cloned().collect();
        blocks.sort_by_key(|e| (e.x, e.y, e.z));
        let persisted = PersistedJournal {
            format_version: 1,
            next_seq: self.next_seq.load(Ordering::Relaxed),
            blocks,
            snapshots: guard.snapshots.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&persisted)?;
        let tmp_path = self.overlay_dir.join(format!("{JOURNAL_FILENAME}.tmp"));
        fs::write(&tmp_path, &bytes)?;
        if let Err(rename_err) = fs::rename(&tmp_path, &self.journal_path) {
            // Windows fallback if an antivirus/indexer briefly held the target handle
            let _ = fs::remove_file(&self.journal_path);
            fs::rename(&tmp_path, &self.journal_path).map_err(|_| NetError::Io(rename_err))?;
        }
        Ok(())
    }
}
