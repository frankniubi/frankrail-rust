//! Minecraft 1.20.1 Anvil `.mca` region reader (zlib/gzip/uncompressed + 1.16+ non-spanning palette bit-packing).

use crate::nbt::{NbtError, NbtReader, TAG_COMPOUND, TAG_END, TAG_INT, TAG_LIST, TAG_LONG_ARRAY, TAG_STRING};
use flate2::read::{GzDecoder, ZlibDecoder};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use thiserror::Error;

const SECTOR_BYTES: usize = 4096;
const CHUNKS_PER_REGION: usize = 1024;
pub const BLOCKS_PER_SECTION: usize = 4096;

#[derive(Debug, Error)]
pub enum AnvilError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("NBT parse error: {0}")]
    Nbt(#[from] NbtError),
    #[error("region file too small ({0} bytes)")]
    FileTooSmall(usize),
    #[error("chunk {chunk_idx} offset/length out of bounds (offset={offset}, len={len}, file_len={file_len})")]
    ChunkOutOfBounds {
        chunk_idx: usize,
        offset: usize,
        len: usize,
        file_len: usize,
    },
    #[error("unsupported chunk compression type {0}")]
    UnsupportedCompression(u8),
}

pub type Result<T> = std::result::Result<T, AnvilError>;

#[derive(Debug, Clone)]
pub struct PaletteEntry {
    pub name: String,
    pub properties: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ChunkSectionSummary {
    pub y: i8,
    pub palette: Vec<PaletteEntry>,
    /// Exact block count per palette entry in this 16×16×16 section (sum == 4096 when palette non-empty).
    pub palette_counts: Vec<u32>,
}

#[derive(Debug, Clone)]
pub struct BlockEntitySummary {
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub nbt_keys: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ChunkData {
    pub data_version: i32,
    pub x_pos: i32,
    pub z_pos: i32,
    pub status: String,
    pub compressed_bytes: usize,
    pub uncompressed_bytes: usize,
    pub compression_type: u8,
    pub sections: Vec<ChunkSectionSummary>,
    pub block_entities: Vec<BlockEntitySummary>,
}

#[derive(Debug, Clone)]
pub struct RegionParseResult {
    pub file_name: String,
    pub file_bytes: usize,
    pub chunks_present: usize,
    pub chunks: Vec<ChunkData>,
}

/// Parse an entire 1.20.1 `.mca` region file, decompressing and decoding every present chunk.
pub fn parse_region_file(path: &Path) -> Result<RegionParseResult> {
    let raw = fs::read(path)?;
    if raw.len() < SECTOR_BYTES * 2 {
        return Err(AnvilError::FileTooSmall(raw.len()));
    }
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();

    let mut chunks = Vec::new();
    let mut chunks_present = 0usize;
    let mut decomp_buf = Vec::with_capacity(64 * 1024);

    for idx in 0..CHUNKS_PER_REGION {
        let loc_off = idx * 4;
        let loc = u32::from_be_bytes([
            raw[loc_off],
            raw[loc_off + 1],
            raw[loc_off + 2],
            raw[loc_off + 3],
        ]);
        let sector_offset = (loc >> 8) as usize;
        let sector_count = (loc & 0xff) as usize;
        if sector_offset == 0 || sector_count == 0 {
            continue;
        }
        chunks_present += 1;

        let byte_offset = sector_offset * SECTOR_BYTES;
        if byte_offset + 5 > raw.len() {
            return Err(AnvilError::ChunkOutOfBounds {
                chunk_idx: idx,
                offset: byte_offset,
                len: 5,
                file_len: raw.len(),
            });
        }
        let chunk_len = u32::from_be_bytes([
            raw[byte_offset],
            raw[byte_offset + 1],
            raw[byte_offset + 2],
            raw[byte_offset + 3],
        ]) as usize;
        if chunk_len == 0 || byte_offset + 4 + chunk_len > raw.len() {
            return Err(AnvilError::ChunkOutOfBounds {
                chunk_idx: idx,
                offset: byte_offset + 4,
                len: chunk_len,
                file_len: raw.len(),
            });
        }

        let compression_type = raw[byte_offset + 4];
        let payload = &raw[byte_offset + 5..byte_offset + 4 + chunk_len];
        decomp_buf.clear();

        match compression_type {
            1 => {
                let mut dec = GzDecoder::new(payload);
                dec.read_to_end(&mut decomp_buf)?;
            }
            2 => {
                let mut dec = ZlibDecoder::new(payload);
                dec.read_to_end(&mut decomp_buf)?;
            }
            3 => {
                decomp_buf.extend_from_slice(payload);
            }
            other => return Err(AnvilError::UnsupportedCompression(other)),
        }

        let chunk = parse_chunk_nbt(&decomp_buf, chunk_len, compression_type)?;
        chunks.push(chunk);
    }

    Ok(RegionParseResult {
        file_name,
        file_bytes: raw.len(),
        chunks_present,
        chunks,
    })
}

/// Fast selective streaming NBT parser for a 1.20.1 chunk: skips heightmaps, lighting,
/// biomes, fluid ticks, structures, etc., while extracting 100% of `sections` block palettes
/// (with exact bit-unpacked block counts) and 100% of `block_entities`!
pub fn parse_chunk_nbt(
    buf: &[u8],
    compressed_bytes: usize,
    compression_type: u8,
) -> Result<ChunkData> {
    let mut r = NbtReader::new(buf);
    let root_tag = r.read_u8()?;
    if root_tag != TAG_COMPOUND {
        return Err(AnvilError::Nbt(NbtError::InvalidRoot(root_tag)));
    }
    let _root_name = r.read_str_ref()?;

    let mut data_version = 0i32;
    let mut x_pos = 0i32;
    let mut z_pos = 0i32;
    let mut status = String::new();
    let mut sections = Vec::new();
    let mut block_entities = Vec::new();

    loop {
        let tag_id = r.read_u8()?;
        if tag_id == TAG_END {
            break;
        }
        let key = r.read_str_ref()?;
        match (key, tag_id) {
            (b"DataVersion", TAG_INT) => data_version = r.read_i32()?,
            (b"xPos", TAG_INT) => x_pos = r.read_i32()?,
            (b"zPos", TAG_INT) => z_pos = r.read_i32()?,
            (b"Status", TAG_STRING) => status = r.read_string()?,
            (b"sections", TAG_LIST) => {
                let elem_type = r.read_u8()?;
                let len = r.read_i32()?;
                if elem_type == TAG_COMPOUND && len > 0 {
                    sections.reserve(len as usize);
                    for _ in 0..len {
                        if let Some(sec) = parse_section_compound(&mut r)? {
                            sections.push(sec);
                        }
                    }
                } else if len > 0 {
                    for _ in 0..len {
                        r.skip_payload(elem_type)?;
                    }
                }
            }
            (b"block_entities", TAG_LIST) => {
                let elem_type = r.read_u8()?;
                let len = r.read_i32()?;
                if elem_type == TAG_COMPOUND && len > 0 {
                    block_entities.reserve(len as usize);
                    for _ in 0..len {
                        block_entities.push(parse_block_entity_compound(&mut r)?);
                    }
                } else if len > 0 {
                    for _ in 0..len {
                        r.skip_payload(elem_type)?;
                    }
                }
            }
            _ => r.skip_payload(tag_id)?,
        }
    }

    Ok(ChunkData {
        data_version,
        x_pos,
        z_pos,
        status,
        compressed_bytes,
        uncompressed_bytes: buf.len(),
        compression_type,
        sections,
        block_entities,
    })
}

fn parse_section_compound(r: &mut NbtReader<'_>) -> Result<Option<ChunkSectionSummary>> {
    let mut sec_y = 0i8;
    let mut palette: Vec<PaletteEntry> = Vec::new();
    let mut data_longs: Vec<i64> = Vec::new();

    loop {
        let tag_id = r.read_u8()?;
        if tag_id == TAG_END {
            break;
        }
        let key = r.read_str_ref()?;
        match (key, tag_id) {
            (b"Y", crate::nbt::TAG_BYTE) => sec_y = r.read_u8()? as i8,
            (b"block_states", TAG_COMPOUND) => {
                parse_block_states_compound(r, &mut palette, &mut data_longs)?;
            }
            _ => r.skip_payload(tag_id)?,
        }
    }

    if palette.is_empty() {
        return Ok(None);
    }

    let mut palette_counts = vec![0u32; palette.len()];
    if palette.len() == 1 || data_longs.is_empty() {
        palette_counts[0] = BLOCKS_PER_SECTION as u32;
    } else {
        // Minecraft 1.16+ non-spanning bit-packed block states
        let bits = bits_per_entry(palette.len());
        let mask = (1u64 << bits) - 1;
        let values_per_long = 64 / bits;
        let mut block_idx = 0usize;

        'outer: for &word in &data_longs {
            let mut u = word as u64;
            for _ in 0..values_per_long {
                if block_idx >= BLOCKS_PER_SECTION {
                    break 'outer;
                }
                let p_idx = (u & mask) as usize;
                if p_idx < palette_counts.len() {
                    palette_counts[p_idx] += 1;
                }
                u >>= bits;
                block_idx += 1;
            }
        }
    }

    Ok(Some(ChunkSectionSummary {
        y: sec_y,
        palette,
        palette_counts,
    }))
}

#[inline]
fn bits_per_entry(palette_len: usize) -> usize {
    let needed = (usize::BITS - (palette_len.saturating_sub(1)).leading_zeros()) as usize;
    needed.max(4)
}

fn parse_block_states_compound(
    r: &mut NbtReader<'_>,
    palette: &mut Vec<PaletteEntry>,
    data_longs: &mut Vec<i64>,
) -> Result<()> {
    loop {
        let tag_id = r.read_u8()?;
        if tag_id == TAG_END {
            break;
        }
        let key = r.read_str_ref()?;
        match (key, tag_id) {
            (b"palette", TAG_LIST) => {
                let elem_type = r.read_u8()?;
                let len = r.read_i32()?;
                if elem_type == TAG_COMPOUND && len > 0 {
                    palette.reserve(len as usize);
                    for _ in 0..len {
                        palette.push(parse_palette_entry(r)?);
                    }
                } else if len > 0 {
                    for _ in 0..len {
                        r.skip_payload(elem_type)?;
                    }
                }
            }
            (b"data", TAG_LONG_ARRAY) => {
                let len = r.read_i32()?;
                if len > 0 {
                    data_longs.reserve(len as usize);
                    for _ in 0..len {
                        data_longs.push(r.read_i64()?);
                    }
                }
            }
            _ => r.skip_payload(tag_id)?,
        }
    }
    Ok(())
}

fn parse_palette_entry(r: &mut NbtReader<'_>) -> Result<PaletteEntry> {
    let mut name = String::new();
    let mut properties = BTreeMap::new();
    loop {
        let tag_id = r.read_u8()?;
        if tag_id == TAG_END {
            break;
        }
        let key = r.read_str_ref()?;
        match (key, tag_id) {
            (b"Name", TAG_STRING) => name = r.read_string()?,
            (b"Properties", TAG_COMPOUND) => loop {
                let ptag = r.read_u8()?;
                if ptag == TAG_END {
                    break;
                }
                let pk = r.read_string()?;
                if ptag == TAG_STRING {
                    let pv = r.read_string()?;
                    properties.insert(pk, pv);
                } else {
                    r.skip_payload(ptag)?;
                }
            },
            _ => r.skip_payload(tag_id)?,
        }
    }
    Ok(PaletteEntry { name, properties })
}

fn parse_block_entity_compound(r: &mut NbtReader<'_>) -> Result<BlockEntitySummary> {
    let mut id = String::new();
    let mut x = 0i32;
    let mut y = 0i32;
    let mut z = 0i32;
    let mut nbt_keys = Vec::new();

    loop {
        let tag_id = r.read_u8()?;
        if tag_id == TAG_END {
            break;
        }
        let key = r.read_string()?;
        nbt_keys.push(key.clone());
        match (key.as_str(), tag_id) {
            ("id", TAG_STRING) => id = r.read_string()?,
            ("x", TAG_INT) => x = r.read_i32()?,
            ("y", TAG_INT) => y = r.read_i32()?,
            ("z", TAG_INT) => z = r.read_i32()?,
            _ => r.skip_payload(tag_id)?,
        }
    }
    Ok(BlockEntitySummary {
        id,
        x,
        y,
        z,
        nbt_keys,
    })
}
