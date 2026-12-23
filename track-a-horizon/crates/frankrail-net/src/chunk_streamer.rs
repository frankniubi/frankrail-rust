//! 9-Region Minecraft 1.20.1 Anvil (`.mca`) Chunk Streamer, LRU Cache & AABB Block Scanner.
//!
//! Indexes every `.mca` region file inside `<world_dir>/region/` by reading only the 8 KiB sector
//! tables (<2 ms for all 9 regions / 9,216 slots of `jcmbench`), decompresses requested chunks
//! on demand into a thread-safe LRU cache, overlays active [`WorldDeltaStore`] block edits into
//! Zstd-compressed [`DecodedChunkBlob`] payloads, and decodes 1.20.1 NBT sections on demand for
//! `/api/v1/scan` AABB queries without ever mutating base `.mca` files.

use crate::error::{NetError, Result};
use crate::protocol::{DecodedChunkBlob, encode_chunk_blob};
use crate::world_delta::{WorldDeltaStore, block_to_chunk};
use ahash::AHashMap;
use flate2::read::{GzDecoder, ZlibDecoder};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const SECTOR_BYTES: u64 = 4096;
const CHUNKS_PER_REGION: usize = 1024;

// Minecraft Java NBT tag constants
const TAG_END: u8 = 0;
const TAG_BYTE: u8 = 1;
const TAG_SHORT: u8 = 2;
const TAG_INT: u8 = 3;
const TAG_LONG: u8 = 4;
const TAG_FLOAT: u8 = 5;
const TAG_DOUBLE: u8 = 6;
const TAG_BYTE_ARRAY: u8 = 7;
const TAG_STRING: u8 = 8;
const TAG_LIST: u8 = 9;
const TAG_COMPOUND: u8 = 10;
const TAG_INT_ARRAY: u8 = 11;
const TAG_LONG_ARRAY: u8 = 12;

#[derive(Debug, Clone)]
struct RegionFileEntry {
    rx: i32,
    rz: i32,
    file_name: String,
    path: PathBuf,
    file_len: u64,
}

#[derive(Debug, Clone, Copy)]
struct ChunkLocation {
    region_idx: usize,
    sector_offset: u32,
    sector_count: u8,
}

#[derive(Debug, Clone)]
pub struct CachedRawChunk {
    pub cx: i32,
    pub cz: i32,
    pub region_file: String,
    pub data_version: i32,
    pub raw_nbt_crc32: u32,
    pub raw_nbt: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkCacheStats {
    pub region_files: usize,
    pub indexed_chunks: usize,
    pub cached_raw_chunks: usize,
    pub cached_blobs: usize,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub bytes_served: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedBlock {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub block_id: String,
    pub properties: Vec<(String, String)>,
    pub from_overlay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AabbScanResult {
    pub min: [i32; 3],
    pub max: [i32; 3],
    pub total_volume: usize,
    pub returned: usize,
    pub overlay_hits: usize,
    pub blocks: Vec<ScannedBlock>,
}

/// Simple bounded LRU cache backed by `AHashMap` + touch queue (zero external crate dependency).
struct BoundedLru<K: Eq + std::hash::Hash + Copy, V: Clone> {
    capacity: usize,
    tick: u64,
    map: AHashMap<K, (V, u64)>,
    order: VecDeque<(K, u64)>,
}

impl<K: Eq + std::hash::Hash + Copy, V: Clone> BoundedLru<K, V> {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(16),
            tick: 0,
            map: AHashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    fn get(&mut self, key: &K) -> Option<V> {
        if let Some((val, stamp)) = self.map.get_mut(key) {
            self.tick += 1;
            *stamp = self.tick;
            self.order.push_back((*key, self.tick));
            return Some(val.clone());
        }
        None
    }

    fn insert(&mut self, key: K, val: V) {
        self.tick += 1;
        let stamp = self.tick;
        self.map.insert(key, (val, stamp));
        self.order.push_back((key, stamp));

        while self.map.len() > self.capacity {
            let Some((old_k, old_stamp)) = self.order.pop_front() else {
                break;
            };
            if self
                .map
                .get(&old_k)
                .is_some_and(|(_, cur_stamp)| *cur_stamp == old_stamp)
            {
                self.map.remove(&old_k);
            }
        }
        // Periodically prune stale queue entries if order grows much larger than map
        if self.order.len() > self.capacity * 4 {
            let map = &self.map;
            self.order
                .retain(|(k, s)| map.get(k).is_some_and(|(_, cur)| *cur == *s));
        }
    }
}

type RawChunkCache = BoundedLru<(i32, i32), Arc<CachedRawChunk>>;
type BlobCache = BoundedLru<(i32, i32, u64), Arc<Vec<u8>>>;

pub struct RegionChunkStore {
    regions: Vec<RegionFileEntry>,
    index: AHashMap<(i32, i32), ChunkLocation>,
    raw_cache: Mutex<RawChunkCache>,
    blob_cache: Mutex<BlobCache>,
    cache_hits: AtomicU64,
    cache_misses: AtomicU64,
    bytes_served: AtomicU64,
}

fn parse_mca_coords(file_name: &str) -> Option<(i32, i32)> {
    let stripped = file_name.strip_prefix("r.")?.strip_suffix(".mca")?;
    let mut parts = stripped.split('.');
    let rx = parts.next()?.parse::<i32>().ok()?;
    let rz = parts.next()?.parse::<i32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((rx, rz))
}

impl RegionChunkStore {
    /// Index all `.mca` region files under `<world_dir>/region/`.
    /// If `<world_dir>/region` does not exist, returns an empty store without error.
    pub fn open(world_dir: impl AsRef<Path>, cache_capacity: usize) -> Result<Self> {
        let reg_dir = world_dir.as_ref().join("region");
        let mut regions = Vec::new();
        let mut index = AHashMap::new();

        if reg_dir.is_dir() {
            let mut entries: Vec<(i32, i32, String, PathBuf)> = Vec::new();
            for entry in fs::read_dir(&reg_dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "mca")
                    && let Some(fname) = path.file_name().and_then(|s| s.to_str())
                    && let Some((rx, rz)) = parse_mca_coords(fname)
                {
                    entries.push((rx, rz, fname.to_string(), path));
                }
            }
            entries.sort_by_key(|(rx, rz, _, _)| (*rx, *rz));

            let mut header = [0u8; 4096];
            for (rx, rz, file_name, path) in entries {
                let mut f = File::open(&path)?;
                let file_len = f.metadata()?.len();
                if file_len < SECTOR_BYTES * 2 {
                    continue;
                }
                f.read_exact(&mut header)?;
                let region_idx = regions.len();
                regions.push(RegionFileEntry {
                    rx,
                    rz,
                    file_name,
                    path,
                    file_len,
                });

                for slot in 0..CHUNKS_PER_REGION {
                    let off = slot * 4;
                    let loc = u32::from_be_bytes([
                        header[off],
                        header[off + 1],
                        header[off + 2],
                        header[off + 3],
                    ]);
                    let sector_offset = loc >> 8;
                    let sector_count = (loc & 0xFF) as u8;
                    if sector_offset == 0 || sector_count == 0 {
                        continue;
                    }
                    let lx = (slot & 31) as i32;
                    let lz = (slot >> 5) as i32;
                    let cx = rx * 32 + lx;
                    let cz = rz * 32 + lz;
                    index.insert(
                        (cx, cz),
                        ChunkLocation {
                            region_idx,
                            sector_offset,
                            sector_count,
                        },
                    );
                }
            }
        }

        Ok(Self {
            regions,
            index,
            raw_cache: Mutex::new(BoundedLru::new(cache_capacity)),
            blob_cache: Mutex::new(BoundedLru::new(cache_capacity)),
            cache_hits: AtomicU64::new(0),
            cache_misses: AtomicU64::new(0),
            bytes_served: AtomicU64::new(0),
        })
    }

    pub fn region_count(&self) -> usize {
        self.regions.len()
    }

    pub fn indexed_chunk_count(&self) -> usize {
        self.index.len()
    }

    pub fn region_names(&self) -> Vec<String> {
        self.regions.iter().map(|r| r.file_name.clone()).collect()
    }

    pub fn has_chunk(&self, cx: i32, cz: i32) -> bool {
        self.index.contains_key(&(cx, cz))
    }

    /// Return all populated `(cx, cz)` chunk coordinates belonging to region `(rx, rz)`.
    pub fn list_region_chunks(&self, rx: i32, rz: i32) -> Vec<(i32, i32)> {
        let Some(ridx) = self
            .regions
            .iter()
            .position(|r| r.rx == rx && r.rz == rz)
        else {
            return Vec::new();
        };
        let mut out: Vec<(i32, i32)> = self
            .index
            .iter()
            .filter_map(|(&coord, loc)| (loc.region_idx == ridx).then_some(coord))
            .collect();
        out.sort_unstable();
        out
    }

    /// Fetch raw decompressed Minecraft 1.20.1 chunk NBT from LRU cache or disk `.mca`.
    pub fn get_raw_chunk_nbt(&self, cx: i32, cz: i32) -> Result<Option<Arc<CachedRawChunk>>> {
        if let Some(hit) = self.raw_cache.lock().get(&(cx, cz)) {
            self.cache_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(Some(hit));
        }

        let Some(&loc) = self.index.get(&(cx, cz)) else {
            return Ok(None);
        };
        self.cache_misses.fetch_add(1, Ordering::Relaxed);

        let reg = &self.regions[loc.region_idx];
        let byte_offset = (loc.sector_offset as u64) * SECTOR_BYTES;
        if byte_offset + 5 > reg.file_len {
            return Err(NetError::Anvil(format!(
                "chunk ({cx},{cz}) offset {byte_offset} out of bounds for {}",
                reg.file_name
            )));
        }

        let mut f = File::open(&reg.path)?;
        f.seek(SeekFrom::Start(byte_offset))?;
        let mut hdr = [0u8; 5];
        f.read_exact(&mut hdr)?;
        let chunk_len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        let compression = hdr[4];
        let max_sector_bytes = (loc.sector_count as usize) * (SECTOR_BYTES as usize);
        if chunk_len == 0
            || chunk_len + 4 > max_sector_bytes
            || byte_offset + 4 + chunk_len as u64 > reg.file_len
        {
            return Err(NetError::Anvil(format!(
                "chunk ({cx},{cz}) length {chunk_len} invalid in {} (sectors={})",
                reg.file_name, loc.sector_count
            )));
        }

        let payload_len = chunk_len - 1;
        let mut compressed = vec![0u8; payload_len];
        f.read_exact(&mut compressed)?;

        let mut raw_nbt = Vec::with_capacity(payload_len.saturating_mul(4).max(16_384));
        match compression {
            1 => {
                let mut dec = GzDecoder::new(compressed.as_slice());
                dec.read_to_end(&mut raw_nbt)?;
            }
            2 => {
                let mut dec = ZlibDecoder::new(compressed.as_slice());
                dec.read_to_end(&mut raw_nbt)?;
            }
            3 => {
                raw_nbt = compressed;
            }
            other => {
                return Err(NetError::Anvil(format!(
                    "unsupported compression {other} for chunk ({cx},{cz})"
                )));
            }
        }

        let data_version = peek_data_version(&raw_nbt).unwrap_or(0);
        let raw_nbt_crc32 = crc32fast::hash(&raw_nbt);
        let cached = Arc::new(CachedRawChunk {
            cx,
            cz,
            region_file: reg.file_name.clone(),
            data_version,
            raw_nbt_crc32,
            raw_nbt,
        });

        self.raw_cache.lock().insert((cx, cz), cached.clone());
        Ok(Some(cached))
    }

    /// Build (or fetch from blob LRU cache) a Zstd-compressed `ChunkBlob` payload for `(cx, cz)`
    /// with active [`WorldDeltaStore`] block edits overlaid!
    pub fn get_chunk_blob(
        &self,
        cx: i32,
        cz: i32,
        delta: &WorldDeltaStore,
    ) -> Result<Option<Vec<u8>>> {
        let (delta_ver, delta_blocks) = delta.chunk_edits(cx, cz);
        let blob_key = (cx, cz, delta_ver);
        if let Some(hit) = self.blob_cache.lock().get(&blob_key) {
            self.cache_hits.fetch_add(1, Ordering::Relaxed);
            self.bytes_served
                .fetch_add(hit.len() as u64, Ordering::Relaxed);
            return Ok(Some((*hit).clone()));
        }

        let Some(raw) = self.get_raw_chunk_nbt(cx, cz)? else {
            return Ok(None);
        };

        let decoded = DecodedChunkBlob {
            cx,
            cz,
            data_version: raw.data_version,
            raw_nbt_crc32: raw.raw_nbt_crc32,
            region_file: raw.region_file.clone(),
            raw_nbt: raw.raw_nbt.clone(),
            delta_blocks,
        };
        let zstd_bytes = encode_chunk_blob(&decoded)?;
        self.bytes_served
            .fetch_add(zstd_bytes.len() as u64, Ordering::Relaxed);
        let arc_bytes = Arc::new(zstd_bytes.clone());
        self.blob_cache.lock().insert(blob_key, arc_bytes);
        Ok(Some(zstd_bytes))
    }

    /// Query a single block `(x, y, z)` from base `.mca` NBT with active [`WorldDeltaStore`] overlay.
    pub fn get_block(
        &self,
        x: i32,
        y: i32,
        z: i32,
        delta: &WorldDeltaStore,
    ) -> Result<ScannedBlock> {
        if let Some(edit) = delta.get_block(x, y, z) {
            return Ok(ScannedBlock {
                x,
                y,
                z,
                block_id: edit.block_id,
                properties: edit.properties,
                from_overlay: true,
            });
        }
        let (cx, cz) = block_to_chunk(x, z);
        if let Some(raw) = self.get_raw_chunk_nbt(cx, cz)? {
            let sections = decode_chunk_sections(&raw.raw_nbt)?;
            if let Some((block_id, properties)) = lookup_block_in_sections(&sections, x, y, z) {
                return Ok(ScannedBlock {
                    x,
                    y,
                    z,
                    block_id,
                    properties,
                    from_overlay: false,
                });
            }
        }
        Ok(ScannedBlock {
            x,
            y,
            z,
            block_id: "minecraft:air".to_string(),
            properties: Vec::new(),
            from_overlay: false,
        })
    }

    /// Query all blocks in an inclusive AABB with [`WorldDeltaStore`] overlay applied on top of
    /// base `.mca` chunks.
    pub fn scan_aabb(
        &self,
        corner1: [i32; 3],
        corner2: [i32; 3],
        delta: &WorldDeltaStore,
        non_air_only: bool,
        max_results: usize,
    ) -> Result<AabbScanResult> {
        let min_x = corner1[0].min(corner2[0]);
        let max_x = corner1[0].max(corner2[0]);
        let min_y = corner1[1].min(corner2[1]);
        let max_y = corner1[1].max(corner2[1]);
        let min_z = corner1[2].min(corner2[2]);
        let max_z = corner1[2].max(corner2[2]);

        let dx = (max_x - min_x + 1).max(0) as usize;
        let dy = (max_y - min_y + 1).max(0) as usize;
        let dz = (max_z - min_z + 1).max(0) as usize;
        let total_volume = dx.saturating_mul(dy).saturating_mul(dz);
        if total_volume > 65_536 {
            return Err(NetError::Protocol(format!(
                "scan AABB volume {total_volume} exceeds 65,536 block limit"
            )));
        }

        let mut decoded_chunks: AHashMap<(i32, i32), Option<DecodedChunkSections>> = AHashMap::new();
        let mut blocks = Vec::new();
        let mut overlay_hits = 0usize;

        'outer: for y in min_y..=max_y {
            for z in min_z..=max_z {
                for x in min_x..=max_x {
                    let scanned = if let Some(edit) = delta.get_block(x, y, z) {
                        overlay_hits += 1;
                        ScannedBlock {
                            x,
                            y,
                            z,
                            block_id: edit.block_id,
                            properties: edit.properties,
                            from_overlay: true,
                        }
                    } else {
                        let (cx, cz) = block_to_chunk(x, z);
                        let entry = decoded_chunks.entry((cx, cz)).or_insert_with(|| {
                            self.get_raw_chunk_nbt(cx, cz)
                                .ok()
                                .flatten()
                                .and_then(|c| decode_chunk_sections(&c.raw_nbt).ok())
                        });
                        let (block_id, properties) = entry
                            .as_ref()
                            .and_then(|s| lookup_block_in_sections(s, x, y, z))
                            .unwrap_or_else(|| ("minecraft:air".to_string(), Vec::new()));
                        ScannedBlock {
                            x,
                            y,
                            z,
                            block_id,
                            properties,
                            from_overlay: false,
                        }
                    };

                    let is_air = scanned.block_id == "minecraft:air"
                        || scanned.block_id == "minecraft:cave_air"
                        || scanned.block_id == "minecraft:void_air";
                    if !non_air_only || !is_air {
                        blocks.push(scanned);
                        if blocks.len() >= max_results {
                            break 'outer;
                        }
                    }
                }
            }
        }

        Ok(AabbScanResult {
            min: [min_x, min_y, min_z],
            max: [max_x, max_y, max_z],
            total_volume,
            returned: blocks.len(),
            overlay_hits,
            blocks,
        })
    }

    pub fn stats(&self) -> ChunkCacheStats {
        ChunkCacheStats {
            region_files: self.regions.len(),
            indexed_chunks: self.index.len(),
            cached_raw_chunks: self.raw_cache.lock().len(),
            cached_blobs: self.blob_cache.lock().len(),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            cache_misses: self.cache_misses.load(Ordering::Relaxed),
            bytes_served: self.bytes_served.load(Ordering::Relaxed),
        }
    }
}

// ============================================================================
// Lightweight streaming Minecraft 1.20.1 NBT reader for DataVersion & blocks
// ============================================================================

struct NbtCursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> NbtCursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    #[inline]
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| NetError::Anvil("NBT offset overflow".into()))?;
        if end > self.buf.len() {
            return Err(NetError::Anvil(format!("NBT EOF at {}", self.pos)));
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    #[inline]
    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    #[inline]
    fn read_u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    #[inline]
    fn read_i32(&mut self) -> Result<i32> {
        let b = self.take(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    fn read_i64(&mut self) -> Result<i64> {
        let b = self.take(8)?;
        Ok(i64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    #[inline]
    fn read_str_bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.read_u16()? as usize;
        self.take(len)
    }

    #[inline]
    fn read_string(&mut self) -> Result<String> {
        Ok(String::from_utf8_lossy(self.read_str_bytes()?).into_owned())
    }

    fn skip_payload(&mut self, tag_id: u8) -> Result<()> {
        match tag_id {
            TAG_END => Ok(()),
            TAG_BYTE => {
                self.take(1)?;
                Ok(())
            }
            TAG_SHORT => {
                self.take(2)?;
                Ok(())
            }
            TAG_INT | TAG_FLOAT => {
                self.take(4)?;
                Ok(())
            }
            TAG_LONG | TAG_DOUBLE => {
                self.take(8)?;
                Ok(())
            }
            TAG_BYTE_ARRAY => {
                let n = self.read_i32()?;
                if n > 0 {
                    self.take(n as usize)?;
                }
                Ok(())
            }
            TAG_STRING => {
                let _ = self.read_str_bytes()?;
                Ok(())
            }
            TAG_LIST => {
                let elem = self.read_u8()?;
                let n = self.read_i32()?;
                for _ in 0..n.max(0) {
                    self.skip_payload(elem)?;
                }
                Ok(())
            }
            TAG_COMPOUND => {
                loop {
                    let tid = self.read_u8()?;
                    if tid == TAG_END {
                        return Ok(());
                    }
                    let _ = self.read_str_bytes()?;
                    self.skip_payload(tid)?;
                }
            }
            TAG_INT_ARRAY => {
                let n = self.read_i32()?;
                if n > 0 {
                    self.take((n as usize) * 4)?;
                }
                Ok(())
            }
            TAG_LONG_ARRAY => {
                let n = self.read_i32()?;
                if n > 0 {
                    self.take((n as usize) * 8)?;
                }
                Ok(())
            }
            other => Err(NetError::Anvil(format!("unknown NBT tag {other}"))),
        }
    }
}

fn peek_data_version(raw_nbt: &[u8]) -> Result<i32> {
    let mut r = NbtCursor::new(raw_nbt);
    if r.read_u8()? != TAG_COMPOUND {
        return Err(NetError::Anvil("chunk NBT root is not compound".into()));
    }
    let _ = r.read_str_bytes()?;
    loop {
        let tid = r.read_u8()?;
        if tid == TAG_END {
            return Ok(0);
        }
        let key = r.read_str_bytes()?;
        if key == b"DataVersion" && tid == TAG_INT {
            return r.read_i32();
        }
        r.skip_payload(tid)?;
    }
}

struct PaletteBlock {
    name: String,
    properties: Vec<(String, String)>,
}

struct DecodedSection {
    palette: Vec<PaletteBlock>,
    data: Vec<i64>,
}

struct DecodedChunkSections {
    sections: AHashMap<i32, DecodedSection>,
}

fn decode_chunk_sections(raw_nbt: &[u8]) -> Result<DecodedChunkSections> {
    let mut r = NbtCursor::new(raw_nbt);
    if r.read_u8()? != TAG_COMPOUND {
        return Err(NetError::Anvil("chunk NBT root is not compound".into()));
    }
    let _ = r.read_str_bytes()?;
    let mut sections = AHashMap::new();

    loop {
        let tid = r.read_u8()?;
        if tid == TAG_END {
            break;
        }
        let key = r.read_str_bytes()?;
        if key == b"sections" && tid == TAG_LIST {
            let elem = r.read_u8()?;
            let len = r.read_i32()?;
            if elem == TAG_COMPOUND && len > 0 {
                for _ in 0..len {
                    if let Some((sy, sec)) = parse_section(&mut r)? {
                        sections.insert(sy, sec);
                    }
                }
            } else if len > 0 {
                for _ in 0..len {
                    r.skip_payload(elem)?;
                }
            }
        } else {
            r.skip_payload(tid)?;
        }
    }

    Ok(DecodedChunkSections { sections })
}

fn parse_section(r: &mut NbtCursor<'_>) -> Result<Option<(i32, DecodedSection)>> {
    let mut sy: Option<i32> = None;
    let mut palette = Vec::new();
    let mut data = Vec::new();

    loop {
        let tid = r.read_u8()?;
        if tid == TAG_END {
            break;
        }
        let key = r.read_str_bytes()?;
        match (key, tid) {
            (b"Y", TAG_BYTE) => sy = Some(i32::from(r.read_u8()? as i8)),
            (b"block_states", TAG_COMPOUND) => {
                parse_block_states(r, &mut palette, &mut data)?;
            }
            _ => r.skip_payload(tid)?,
        }
    }

    if let Some(y) = sy
        && !palette.is_empty()
    {
        Ok(Some((y, DecodedSection { palette, data })))
    } else {
        Ok(None)
    }
}

fn parse_block_states(
    r: &mut NbtCursor<'_>,
    palette: &mut Vec<PaletteBlock>,
    data: &mut Vec<i64>,
) -> Result<()> {
    loop {
        let tid = r.read_u8()?;
        if tid == TAG_END {
            break;
        }
        let key = r.read_str_bytes()?;
        match (key, tid) {
            (b"palette", TAG_LIST) => {
                let elem = r.read_u8()?;
                let len = r.read_i32()?;
                if elem == TAG_COMPOUND && len > 0 {
                    palette.reserve(len as usize);
                    for _ in 0..len {
                        palette.push(parse_palette_entry(r)?);
                    }
                } else if len > 0 {
                    for _ in 0..len {
                        r.skip_payload(elem)?;
                    }
                }
            }
            (b"data", TAG_LONG_ARRAY) => {
                let len = r.read_i32()?;
                if len > 0 {
                    data.reserve(len as usize);
                    for _ in 0..len {
                        data.push(r.read_i64()?);
                    }
                }
            }
            _ => r.skip_payload(tid)?,
        }
    }
    Ok(())
}

fn parse_palette_entry(r: &mut NbtCursor<'_>) -> Result<PaletteBlock> {
    let mut name = String::new();
    let mut properties = Vec::new();
    loop {
        let tid = r.read_u8()?;
        if tid == TAG_END {
            break;
        }
        let key = r.read_str_bytes()?;
        match (key, tid) {
            (b"Name", TAG_STRING) => name = r.read_string()?,
            (b"Properties", TAG_COMPOUND) => {
                loop {
                    let ptid = r.read_u8()?;
                    if ptid == TAG_END {
                        break;
                    }
                    let pk = r.read_string()?;
                    if ptid == TAG_STRING {
                        let pv = r.read_string()?;
                        properties.push((pk, pv));
                    } else {
                        r.skip_payload(ptid)?;
                    }
                }
                properties.sort_by(|a, b| a.0.cmp(&b.0));
            }
            _ => r.skip_payload(tid)?,
        }
    }
    Ok(PaletteBlock { name, properties })
}

fn lookup_block_in_sections(
    decoded: &DecodedChunkSections,
    x: i32,
    y: i32,
    z: i32,
) -> Option<(String, Vec<(String, String)>)> {
    let sy = y.div_euclid(16);
    let sec = decoded.sections.get(&sy)?;
    if sec.palette.is_empty() {
        return None;
    }
    let pidx = if sec.palette.len() == 1 || sec.data.is_empty() {
        0usize
    } else {
        let lx = x.rem_euclid(16) as usize;
        let ly = y.rem_euclid(16) as usize;
        let lz = z.rem_euclid(16) as usize;
        let idx = (ly << 8) | (lz << 4) | lx;
        let bits = ((usize::BITS - (sec.palette.len() - 1).leading_zeros()) as usize).max(4);
        let per_long = 64 / bits;
        let word_idx = idx / per_long;
        let bit_off = (idx % per_long) * bits;
        let word = *sec.data.get(word_idx)? as u64;
        let mask = (1u64 << bits) - 1;
        ((word >> bit_off) & mask) as usize
    };
    let entry = sec.palette.get(pidx)?;
    Some((entry.name.clone(), entry.properties.clone()))
}
