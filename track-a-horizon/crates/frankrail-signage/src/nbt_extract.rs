//! Real Minecraft 1.20.1 Anvil (`.mca`) Chunk BlockEntity & BlockState extractor for
//! MTR 4.0.5/4.0.6, JCM (Joban Client Mod), `mtrsignage`, and `clicksigns` signage blocks.
//!
//! Uses `frankrail_world_codec::nbt` for zero-dependency big-endian NBT decoding, extracting
//! BOTH full BlockEntity NBT fields AND exact co-located blockstate properties (`facing`,
//! `half`, `third`, `color`, `metal`, `Name`) from the chunk's bit-packed section palettes.

use ahash::AHashMap;
use flate2::read::{GzDecoder, ZlibDecoder};
use frankrail_world_codec::nbt::{
    NbtError, NbtReader, NbtTag, TAG_BYTE, TAG_COMPOUND, TAG_END, TAG_LIST, TAG_LONG_ARRAY,
    TAG_STRING,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;
use thiserror::Error;

const SECTOR_BYTES: usize = 4096;
const CHUNKS_PER_REGION: usize = 1024;

#[derive(Debug, Error)]
pub enum ExtractError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("NBT decode error: {0}")]
    Nbt(#[from] NbtError),
    #[error("region file too small ({0} bytes)")]
    FileTooSmall(usize),
    #[error("chunk {chunk_idx} out of bounds (offset={offset}, len={len}, file_len={file_len})")]
    ChunkOutOfBounds {
        chunk_idx: usize,
        offset: usize,
        len: usize,
        file_len: usize,
    },
    #[error("unsupported chunk compression type {0}")]
    UnsupportedCompression(u8),
}

/// Horizontal cardinal facing from Minecraft blockstates (`facing=north|east|south|west`).
///
/// For MTR railway signs & route signs, `facing` is the direction the viewer is LOOKING
/// (standing on the `opposite()` side looking toward `facing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CardinalFacing {
    #[default]
    North,
    East,
    South,
    West,
}

impl CardinalFacing {
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "north" => Some(Self::North),
            "east" => Some(Self::East),
            "south" => Some(Self::South),
            "west" => Some(Self::West),
            _ => None,
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::East => Self::West,
            Self::South => Self::North,
            Self::West => Self::East,
        }
    }

    /// Unit step `(dx, dz)` in the facing direction.
    pub fn step_xz(self) -> (i32, i32) {
        match self {
            Self::North => (0, -1),
            Self::East => (1, 0),
            Self::South => (0, 1),
            Self::West => (-1, 0),
        }
    }

    /// Unit step `(dx, dz)` pointing to the viewer's RIGHT when looking in `self`.
    pub fn right_xz(self) -> (i32, i32) {
        match self {
            Self::North => (1, 0),
            Self::East => (0, 1),
            Self::South => (-1, 0),
            Self::West => (0, -1),
        }
    }

    /// Yaw rotation in radians (0 = North, PI/2 = East, PI = South, -PI/2 = West).
    pub fn yaw_radians(self) -> f32 {
        match self {
            Self::North => 0.0,
            Self::East => std::f32::consts::FRAC_PI_2,
            Self::South => std::f32::consts::PI,
            Self::West => -std::f32::consts::FRAC_PI_2,
        }
    }
}

/// Vertical block part for 2-block-tall (`half=lower|upper`) or 3-block-tall (`third=lower|middle|upper`) signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum BlockHalf {
    #[default]
    Single,
    Lower,
    Middle,
    Upper,
}

impl BlockHalf {
    fn from_props(props: &BTreeMap<String, String>) -> Self {
        if let Some(h) = props.get("half") {
            return match h.as_str() {
                "lower" => Self::Lower,
                "upper" => Self::Upper,
                _ => Self::Single,
            };
        }
        if let Some(t) = props.get("third") {
            return match t.as_str() {
                "lower" => Self::Lower,
                "middle" => Self::Middle,
                "upper" => Self::Upper,
                _ => Self::Single,
            };
        }
        Self::Single
    }
}

/// Extracted `mtr:railway_sign_<2..7>_<even|odd>` BlockEntity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RailwaySignNbt {
    pub pos: [i32; 3],
    pub facing: CardinalFacing,
    pub block_id: String,
    /// Number of sign slots (`2..=7`), read from `sign_length0..N` and `custom_text_0..N`.
    pub slot_count: u8,
    /// Odd vs even centering parity.
    pub is_odd: bool,
    /// Exact horizontal physical block span (`1..=5` blocks).
    pub block_width: u8,
    /// Exact rendered sign face width in meters (`slot_count as f32 * 0.5`).
    pub face_width_blocks: f32,
    /// Raw slot IDs (`sign_length0..N`), e.g. `"line"`, `"platform"`, `"exit_letter"`, `"arrow_left"`, `"mtr_custom_sign_地铁0101"`.
    pub slots: Vec<String>,
    /// Per-slot free-text strings (`custom_text_0..N`), used when slot is `"free_text"` or `"free_text_flipped"`.
    pub custom_texts: Vec<String>,
    /// Selected IDs (`selected_ids` long array): route 24-bit colors, platform IDs, station IDs, big-endian ASCII exit letters.
    pub selected_ids: Vec<i64>,
}

impl RailwaySignNbt {
    /// Whether every slot and custom text is blank (unconfigured sign board).
    pub fn is_blank(&self) -> bool {
        self.slots.iter().all(|s| s.is_empty())
            && self.custom_texts.iter().all(|s| s.is_empty())
            && self.selected_ids.is_empty()
    }
}

/// Extracted `mtr:route_sign_<standing|wall>_<metal|light>` BlockEntity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteSignNbt {
    pub pos: [i32; 3],
    pub facing: CardinalFacing,
    pub half: BlockHalf,
    pub block_id: String,
    pub standing: bool,
    pub light_style: bool,
    pub platform_ids: Vec<i64>,
    pub custom_platform_header: String,
    pub route_sign_style: String,
}

/// Extracted `mtr:destination_station_sign` BlockEntity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DestinationSignNbt {
    pub pos: [i32; 3],
    pub facing: CardinalFacing,
    pub block_id: String,
    pub source_station_id: i64,
    pub destination_station_ids: Vec<i64>,
    pub custom_header: String,
    pub style: String,
    pub width: i32,
    pub height: i32,
    pub routes_per_block_height: i32,
    pub show_eta: bool,
}

/// Specific MTR or JCM PIDS hardware model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PidsVariant {
    MtrPids1,
    MtrPids2,
    MtrPids3,
    MtrPids4,
    MtrSingleArrival1,
    JcmPids1a,
    JcmLcdPids,
    JcmRvPids,
    JcmRvSil1,
    JcmRvSil2,
    JcmProjector,
}

impl PidsVariant {
    pub fn max_rows(self) -> usize {
        match self {
            Self::MtrPids1 | Self::MtrSingleArrival1 => 1,
            Self::MtrPids3 => 2,
            Self::MtrPids2 | Self::JcmPids1a => 3,
            Self::MtrPids4
            | Self::JcmLcdPids
            | Self::JcmRvPids
            | Self::JcmRvSil1
            | Self::JcmRvSil2
            | Self::JcmProjector => 4,
        }
    }

    pub fn world_size_blocks(self) -> (f32, f32) {
        match self {
            Self::MtrPids1 | Self::MtrPids2 | Self::MtrPids3 => (2.0, 0.85),
            Self::MtrPids4 | Self::MtrSingleArrival1 => (1.0, 1.85),
            Self::JcmPids1a => (2.0, 0.90),
            Self::JcmLcdPids | Self::JcmRvPids | Self::JcmRvSil1 | Self::JcmRvSil2 => (2.0, 1.0),
            Self::JcmProjector => (2.5, 1.25),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ProjectorTransform {
    pub offset: [f64; 3],
    pub rotate_deg: [f64; 3],
    pub scale: f64,
}

/// Extracted `mtr:pids_*` or `jsblock:pids_*` BlockEntity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PidsNbt {
    pub pos: [i32; 3],
    pub facing: CardinalFacing,
    pub half: BlockHalf,
    pub block_id: String,
    pub be_id: String,
    pub variant: PidsVariant,
    pub platform_ids: Vec<i64>,
    pub custom_messages: Vec<String>,
    pub hide_arrival: Vec<bool>,
    pub hide_platform_number: bool,
    pub preset_id: String,
    pub display_page: i32,
    pub projector: Option<ProjectorTransform>,
}

/// Visual hardware style of station nameplates (`mtr:station_name_*` / `jsblock:*name*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StationNameStyle {
    Entrance,
    Wall,
    WallGray,
    TallBlock,
    TallBlockDoubleSided,
    TallWall,
    TallStanding,
    JcmTallStand,
    JcmKcr,
    JcmKcrStationColor,
}

/// Extracted `mtr:station_name_*` or `jsblock:station_name_*` / `jsblock:kcr_name_sign*` BlockEntity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StationNameSignNbt {
    pub pos: [i32; 3],
    pub facing: CardinalFacing,
    pub half: BlockHalf,
    pub block_id: String,
    pub style: StationNameStyle,
    pub color_index: u8,
    pub metal: bool,
}

/// Extracted `mtrsignage:exit_board` BlockEntity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExitBoardNbt {
    pub pos: [i32; 3],
    pub facing: CardinalFacing,
    pub header_text: String,
    pub show_header: bool,
    pub all_exits: bool,
    pub selected_exits: Vec<String>,
    pub board_width: i32,
    pub board_height: i32,
}

/// Extracted `clicksigns:road_sign` BlockEntity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoadSignNbt {
    pub pos: [i32; 3],
    pub facing: CardinalFacing,
    pub template: String,
    pub alignment: i32,
    pub texture_index: i32,
    pub texts: Vec<String>,
}

/// Unified typed enum of every extracted signage BlockEntity in a Minecraft 1.20.1 world.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SignageBlockEntity {
    RailwaySign(RailwaySignNbt),
    RouteSign(RouteSignNbt),
    DestinationSign(DestinationSignNbt),
    Pids(PidsNbt),
    StationName(StationNameSignNbt),
    ExitBoard(ExitBoardNbt),
    RoadSign(RoadSignNbt),
}

impl SignageBlockEntity {
    pub fn pos(&self) -> [i32; 3] {
        match self {
            Self::RailwaySign(s) => s.pos,
            Self::RouteSign(s) => s.pos,
            Self::DestinationSign(s) => s.pos,
            Self::Pids(s) => s.pos,
            Self::StationName(s) => s.pos,
            Self::ExitBoard(s) => s.pos,
            Self::RoadSign(s) => s.pos,
        }
    }

    pub fn facing(&self) -> CardinalFacing {
        match self {
            Self::RailwaySign(s) => s.facing,
            Self::RouteSign(s) => s.facing,
            Self::DestinationSign(s) => s.facing,
            Self::Pids(s) => s.facing,
            Self::StationName(s) => s.facing,
            Self::ExitBoard(s) => s.facing,
            Self::RoadSign(s) => s.facing,
        }
    }

    pub fn category_name(&self) -> &'static str {
        match self {
            Self::RailwaySign(_) => "railway_sign",
            Self::RouteSign(_) => "route_sign",
            Self::DestinationSign(_) => "destination_sign",
            Self::Pids(_) => "pids",
            Self::StationName(_) => "station_name",
            Self::ExitBoard(_) => "exit_board",
            Self::RoadSign(_) => "road_sign",
        }
    }
}

/// Summary statistics from scanning a region directory or chunk set.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtractionStats {
    pub mca_files_scanned: usize,
    pub chunks_decoded: usize,
    pub total_signage_entities: usize,
    pub railway_signs: usize,
    pub railway_signs_non_blank: usize,
    pub route_signs: usize,
    pub destination_signs: usize,
    pub pids_mtr: usize,
    pub pids_jcm: usize,
    pub pids_with_explicit_platforms: usize,
    pub station_name_signs: usize,
    pub exit_boards: usize,
    pub road_signs: usize,
    pub counts_by_be_id: BTreeMap<String, usize>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone)]
pub struct ExtractionReport {
    pub entities: Vec<SignageBlockEntity>,
    pub stats: ExtractionStats,
}

/// Parse all signage BlockEntities from an entire Minecraft 1.20.1 `region/` directory in parallel.
pub fn extract_from_region_dir(region_dir: &Path) -> Result<ExtractionReport, ExtractError> {
    let t0 = Instant::now();
    let mut mca_paths: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(region_dir)? {
        let p = entry?.path();
        if p.extension().and_then(|s| s.to_str()) == Some("mca") {
            mca_paths.push(p);
        }
    }
    mca_paths.sort();

    let per_region: Vec<Result<(usize, Vec<(String, SignageBlockEntity)>), ExtractError>> =
        mca_paths
            .par_iter()
            .map(|path| extract_from_region_file(path))
            .collect();

    let mut entities = Vec::new();
    let mut stats = ExtractionStats {
        mca_files_scanned: mca_paths.len(),
        ..Default::default()
    };

    for res in per_region {
        let (chunks, region_ents) = res?;
        stats.chunks_decoded += chunks;
        for (be_id, ent) in region_ents {
            *stats.counts_by_be_id.entry(be_id).or_insert(0) += 1;
            match &ent {
                SignageBlockEntity::RailwaySign(rs) => {
                    stats.railway_signs += 1;
                    if !rs.is_blank() {
                        stats.railway_signs_non_blank += 1;
                    }
                }
                SignageBlockEntity::RouteSign(_) => stats.route_signs += 1,
                SignageBlockEntity::DestinationSign(_) => stats.destination_signs += 1,
                SignageBlockEntity::Pids(p) => {
                    if p.be_id.starts_with("jsblock:") {
                        stats.pids_jcm += 1;
                    } else {
                        stats.pids_mtr += 1;
                    }
                    if !p.platform_ids.is_empty() {
                        stats.pids_with_explicit_platforms += 1;
                    }
                }
                SignageBlockEntity::StationName(_) => stats.station_name_signs += 1,
                SignageBlockEntity::ExitBoard(_) => stats.exit_boards += 1,
                SignageBlockEntity::RoadSign(_) => stats.road_signs += 1,
            }
            entities.push(ent);
        }
    }

    // Deterministic spatial ordering by (x, y, z)
    entities.sort_by_key(|e| {
        let p = e.pos();
        (p[0], p[1], p[2])
    });

    stats.total_signage_entities = entities.len();
    stats.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    Ok(ExtractionReport { entities, stats })
}

/// Parse all signage BlockEntities from a single `.mca` region file.
fn extract_from_region_file(
    path: &Path,
) -> Result<(usize, Vec<(String, SignageBlockEntity)>), ExtractError> {
    let raw = fs::read(path)?;
    if raw.len() < SECTOR_BYTES * 2 {
        return Err(ExtractError::FileTooSmall(raw.len()));
    }

    let mut chunks_decoded = 0usize;
    let mut out = Vec::new();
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
        let byte_offset = sector_offset * SECTOR_BYTES;
        if byte_offset + 5 > raw.len() {
            return Err(ExtractError::ChunkOutOfBounds {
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
            return Err(ExtractError::ChunkOutOfBounds {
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
            3 => decomp_buf.extend_from_slice(payload),
            other => return Err(ExtractError::UnsupportedCompression(other)),
        }

        chunks_decoded += 1;
        extract_from_chunk_nbt_inner(&decomp_buf, &mut out)?;
    }

    Ok((chunks_decoded, out))
}

/// Extract all signage BlockEntities (with exact blockstates) from one uncompressed 1.20.1 chunk NBT payload.
pub fn extract_from_chunk_nbt(buf: &[u8]) -> Result<Vec<SignageBlockEntity>, ExtractError> {
    let mut pairs = Vec::new();
    extract_from_chunk_nbt_inner(buf, &mut pairs)?;
    Ok(pairs.into_iter().map(|(_, e)| e).collect())
}

#[derive(Debug, Clone)]
struct RawSection {
    y: i8,
    palette: Vec<(String, BTreeMap<String, String>)>,
    data_longs: Vec<i64>,
}

impl RawSection {
    fn block_state_at(&self, wx: i32, wy: i32, wz: i32) -> Option<&(String, BTreeMap<String, String>)> {
        if self.palette.is_empty() {
            return None;
        }
        if self.palette.len() == 1 || self.data_longs.is_empty() {
            return self.palette.first();
        }
        let bits = ((usize::BITS - (self.palette.len().saturating_sub(1)).leading_zeros()) as usize)
            .max(4);
        let values_per_long = 64 / bits;
        let idx = (((wy & 15) as usize) << 8) | (((wz & 15) as usize) << 4) | ((wx & 15) as usize);
        let word_idx = idx / values_per_long;
        let bit_off = (idx % values_per_long) * bits;
        let word = *self.data_longs.get(word_idx)? as u64;
        let mask = (1u64 << bits) - 1;
        let pal_idx = ((word >> bit_off) & mask) as usize;
        self.palette.get(pal_idx)
    }
}

fn is_signage_be_id(id: &str) -> bool {
    id.starts_with("mtr:railway_sign_")
        || id.starts_with("mtr:route_sign_")
        || id == "mtr:destination_station_sign"
        || id.starts_with("mtr:pids_")
        || id.starts_with("mtr:station_name_")
        || id.starts_with("jsblock:pids_")
        || id.starts_with("jsblock:station_name_")
        || id.starts_with("jsblock:kcr_name_sign")
        || id == "mtrsignage:exit_board"
        || id == "clicksigns:road_sign"
}

fn extract_from_chunk_nbt_inner(
    buf: &[u8],
    out: &mut Vec<(String, SignageBlockEntity)>,
) -> Result<(), ExtractError> {
    // Fast-path byte scan: if chunk contains none of the signage mod namespaces, skip NBT entirely!
    let has_candidate = find_subslice(buf, b"mtr:")
        || find_subslice(buf, b"jsblock:")
        || find_subslice(buf, b"mtrsignage:")
        || find_subslice(buf, b"clicksigns:");
    if !has_candidate {
        return Ok(());
    }

    let mut r = NbtReader::new(buf);
    let root_tag = r.read_u8()?;
    if root_tag != TAG_COMPOUND {
        return Err(ExtractError::Nbt(NbtError::InvalidRoot(root_tag)));
    }
    let _root_name = r.read_str_ref()?;

    let mut raw_bes: Vec<NbtTag> = Vec::new();
    let mut raw_sections: Vec<RawSection> = Vec::new();

    loop {
        let tag_id = r.read_u8()?;
        if tag_id == TAG_END {
            break;
        }
        let key = r.read_str_ref()?;
        match (key, tag_id) {
            (b"block_entities", TAG_LIST) => {
                let elem_type = r.read_u8()?;
                let len = r.read_i32()?;
                if elem_type == TAG_COMPOUND && len > 0 {
                    for _ in 0..len {
                        let tag = r.read_payload(TAG_COMPOUND)?;
                        if let Some(id) = tag.get("id").and_then(NbtTag::as_str)
                            && is_signage_be_id(id)
                        {
                            raw_bes.push(tag);
                        }
                    }
                } else if len > 0 {
                    for _ in 0..len {
                        r.skip_payload(elem_type)?;
                    }
                }
            }
            (b"sections", TAG_LIST) => {
                let elem_type = r.read_u8()?;
                let len = r.read_i32()?;
                if elem_type == TAG_COMPOUND && len > 0 {
                    for _ in 0..len {
                        if let Some(sec) = read_raw_section_if_relevant(&mut r)? {
                            raw_sections.push(sec);
                        }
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

    if raw_bes.is_empty() {
        return Ok(());
    }

    let sec_by_y: AHashMap<i8, &RawSection> = raw_sections.iter().map(|s| (s.y, s)).collect();

    for tag in &raw_bes {
        let Some(be_id) = tag.get("id").and_then(NbtTag::as_str) else {
            continue;
        };
        let x = tag.get("x").and_then(NbtTag::as_i32).unwrap_or(0);
        let y = tag.get("y").and_then(NbtTag::as_i32).unwrap_or(0);
        let z = tag.get("z").and_then(NbtTag::as_i32).unwrap_or(0);

        let sec_y = (y >> 4) as i8;
        let state_opt = sec_by_y
            .get(&sec_y)
            .and_then(|sec| sec.block_state_at(x, y, z));

        let (block_name, props) = match state_opt {
            Some((name, p)) => (name.as_str(), Some(p)),
            None => (be_id, None),
        };

        if let Some(entity) = parse_signage_be(be_id, [x, y, z], block_name, props, tag) {
            out.push((be_id.to_owned(), entity));
        }
    }

    Ok(())
}

/// Only keep sections whose palette contains at least one signage block (avoids allocating
/// `data` long arrays for solid stone/air sections!).
fn read_raw_section_if_relevant(r: &mut NbtReader<'_>) -> Result<Option<RawSection>, ExtractError> {
    let mut sec_y = 0i8;
    let mut palette: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    let mut data_longs: Vec<i64> = Vec::new();
    let mut relevant = false;

    loop {
        let tag_id = r.read_u8()?;
        if tag_id == TAG_END {
            break;
        }
        let key = r.read_str_ref()?;
        match (key, tag_id) {
            (b"Y", TAG_BYTE) => sec_y = r.read_u8()? as i8,
            (b"block_states", TAG_COMPOUND) => loop {
                let ctag = r.read_u8()?;
                if ctag == TAG_END {
                    break;
                }
                let ckey = r.read_str_ref()?;
                match (ckey, ctag) {
                    (b"palette", TAG_LIST) => {
                        let et = r.read_u8()?;
                        let len = r.read_i32()?;
                        if et == TAG_COMPOUND && len > 0 {
                            palette.reserve(len as usize);
                            for _ in 0..len {
                                let (name, props) = read_palette_entry(r)?;
                                if is_signage_block_name(&name) {
                                    relevant = true;
                                }
                                palette.push((name, props));
                            }
                        } else if len > 0 {
                            for _ in 0..len {
                                r.skip_payload(et)?;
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
                    _ => r.skip_payload(ctag)?,
                }
            },
            _ => r.skip_payload(tag_id)?,
        }
    }

    if relevant {
        Ok(Some(RawSection {
            y: sec_y,
            palette,
            data_longs,
        }))
    } else {
        Ok(None)
    }
}

fn is_signage_block_name(name: &str) -> bool {
    is_signage_be_id(name)
        || name == "jsblock:pids_1a"
        || name == "jsblock:lcd_pids"
        || name == "jsblock:rv_pids"
        || name.starts_with("jsblock:rv_pids_sil_")
        || name == "jsblock:station_name_standing"
}

fn read_palette_entry(
    r: &mut NbtReader<'_>,
) -> Result<(String, BTreeMap<String, String>), ExtractError> {
    let mut name = String::new();
    let mut props = BTreeMap::new();
    loop {
        let tid = r.read_u8()?;
        if tid == TAG_END {
            break;
        }
        let key = r.read_str_ref()?;
        match (key, tid) {
            (b"Name", TAG_STRING) => name = r.read_string()?,
            (b"Properties", TAG_COMPOUND) => loop {
                let pt = r.read_u8()?;
                if pt == TAG_END {
                    break;
                }
                let pk = r.read_string()?;
                if pt == TAG_STRING {
                    props.insert(pk, r.read_string()?);
                } else {
                    r.skip_payload(pt)?;
                }
            },
            _ => r.skip_payload(tid)?,
        }
    }
    Ok((name, props))
}

/// Parse a single signage BlockEntity NBT compound (`NbtTag::Compound`) into a typed `SignageBlockEntity`.
pub fn parse_signage_be(
    be_id: &str,
    pos: [i32; 3],
    block_name: &str,
    props: Option<&BTreeMap<String, String>>,
    tag: &NbtTag,
) -> Option<SignageBlockEntity> {
    let facing = props
        .and_then(|p| p.get("facing"))
        .and_then(|s| CardinalFacing::from_str_opt(s))
        .unwrap_or(CardinalFacing::North);
    let half = props.map(BlockHalf::from_props).unwrap_or(BlockHalf::Single);

    if let Some(rest) = be_id.strip_prefix("mtr:railway_sign_") {
        return parse_railway_sign(be_id, rest, pos, facing, block_name, tag)
            .map(SignageBlockEntity::RailwaySign);
    }

    if be_id.starts_with("mtr:route_sign_") {
        return Some(SignageBlockEntity::RouteSign(parse_route_sign(
            be_id, pos, facing, half, block_name, tag,
        )));
    }

    if be_id == "mtr:destination_station_sign" {
        return Some(SignageBlockEntity::DestinationSign(parse_destination_sign(
            pos, facing, block_name, tag,
        )));
    }

    if be_id.starts_with("mtr:pids_") || be_id.starts_with("jsblock:pids_") {
        return parse_pids(be_id, pos, facing, half, block_name, tag)
            .map(SignageBlockEntity::Pids);
    }

    if be_id.starts_with("mtr:station_name_")
        || be_id.starts_with("jsblock:station_name_")
        || be_id.starts_with("jsblock:kcr_name_sign")
    {
        return parse_station_name(be_id, pos, facing, half, block_name, props)
            .map(SignageBlockEntity::StationName);
    }

    if be_id == "mtrsignage:exit_board" {
        return Some(SignageBlockEntity::ExitBoard(parse_exit_board(
            pos, facing, tag,
        )));
    }

    if be_id == "clicksigns:road_sign" {
        return Some(SignageBlockEntity::RoadSign(parse_road_sign(
            pos, facing, tag,
        )));
    }

    None
}

/// Compute exact MTR physical block span (`1..=5`) for `railway_sign_<slot_count>_<even|odd>`.
pub fn railway_sign_block_width(slot_count: u8, is_odd: bool) -> u8 {
    let base = slot_count.div_ceil(2);
    if is_odd {
        if base % 2 == 0 { base + 1 } else { base }
    } else if base % 2 == 1 {
        base + 1
    } else {
        base
    }
}

fn parse_railway_sign(
    _be_id: &str,
    suffix: &str,
    pos: [i32; 3],
    facing: CardinalFacing,
    block_name: &str,
    tag: &NbtTag,
) -> Option<RailwaySignNbt> {
    // Suffix examples: "3_even", "5_odd", "7_even", "7_odd", "2_even", "4_odd", "6_even"
    let mut parts = suffix.split('_');
    let slot_count: u8 = parts.next()?.parse().ok()?;
    let is_odd = matches!(parts.next(), Some("odd"));
    let block_width = railway_sign_block_width(slot_count, is_odd);

    let mut slots = Vec::with_capacity(slot_count as usize);
    let mut custom_texts = Vec::with_capacity(slot_count as usize);
    for i in 0..slot_count {
        // Real MTR 4.0.5 NBT stores slot IDs under `sign_length{i}` (fallback `sign_id_{i}`)
        let slot_id = tag
            .get(&format!("sign_length{i}"))
            .or_else(|| tag.get(&format!("sign_id_{i}")))
            .and_then(NbtTag::as_str)
            .unwrap_or("")
            .to_owned();
        let ctext = tag
            .get(&format!("custom_text_{i}"))
            .and_then(NbtTag::as_str)
            .unwrap_or("")
            .to_owned();
        slots.push(slot_id);
        custom_texts.push(ctext);
    }

    let selected_ids = tag
        .get("selected_ids")
        .and_then(NbtTag::as_long_array)
        .map(|s| s.to_vec())
        .unwrap_or_default();

    Some(RailwaySignNbt {
        pos,
        facing,
        block_id: block_name.to_owned(),
        slot_count,
        is_odd,
        block_width,
        face_width_blocks: (slot_count as f32) * 0.5,
        slots,
        custom_texts,
        selected_ids,
    })
}

fn nbt_as_i64(tag: &NbtTag) -> Option<i64> {
    match tag {
        NbtTag::Long(v) => Some(*v),
        NbtTag::Int(v) => Some(*v as i64),
        NbtTag::Short(v) => Some(*v as i64),
        NbtTag::Byte(v) => Some(*v as i64),
        _ => None,
    }
}

fn nbt_as_f64(tag: &NbtTag) -> Option<f64> {
    match tag {
        NbtTag::Double(v) => Some(*v),
        NbtTag::Float(v) => Some(*v as f64),
        _ => nbt_as_i64(tag).map(|v| v as f64),
    }
}

fn nbt_as_bool(tag: &NbtTag) -> bool {
    match tag {
        NbtTag::Byte(v) => *v != 0,
        NbtTag::Int(v) => *v != 0,
        NbtTag::Long(v) => *v != 0,
        _ => false,
    }
}

fn parse_route_sign(
    be_id: &str,
    pos: [i32; 3],
    facing: CardinalFacing,
    half: BlockHalf,
    block_name: &str,
    tag: &NbtTag,
) -> RouteSignNbt {
    let mut platform_ids = Vec::new();
    let count = tag
        .get("platform_ids_count")
        .and_then(nbt_as_i64)
        .unwrap_or(0)
        .clamp(0, 32) as usize;
    for i in 0..count {
        if let Some(pid) = tag.get(&format!("platform_id_{i}")).and_then(nbt_as_i64)
            && pid != 0
            && !platform_ids.contains(&pid)
        {
            platform_ids.push(pid);
        }
    }
    if let Some(pid) = tag.get("platform_id").and_then(nbt_as_i64)
        && pid != 0
        && !platform_ids.contains(&pid)
    {
        platform_ids.push(pid);
    }

    let custom_platform_header = tag
        .get("custom_platform_header")
        .and_then(NbtTag::as_str)
        .unwrap_or("")
        .to_owned();
    let route_sign_style = tag
        .get("route_sign_style")
        .and_then(NbtTag::as_str)
        .unwrap_or("")
        .to_owned();

    RouteSignNbt {
        pos,
        facing,
        half,
        block_id: block_name.to_owned(),
        standing: be_id.contains("standing"),
        light_style: be_id.contains("light"),
        platform_ids,
        custom_platform_header,
        route_sign_style,
    }
}

fn parse_destination_sign(
    pos: [i32; 3],
    facing: CardinalFacing,
    block_name: &str,
    tag: &NbtTag,
) -> DestinationSignNbt {
    let source_station_id = tag
        .get("source_station_id")
        .and_then(nbt_as_i64)
        .unwrap_or(0);
    let mut destination_station_ids = Vec::new();
    let count = tag
        .get("destination_station_ids_count")
        .and_then(nbt_as_i64)
        .unwrap_or(0)
        .clamp(0, 64) as usize;
    for i in 0..count {
        if let Some(sid) = tag
            .get(&format!("destination_station_id_{i}"))
            .and_then(nbt_as_i64)
            && sid != 0
            && !destination_station_ids.contains(&sid)
        {
            destination_station_ids.push(sid);
        }
    }
    if let Some(sid) = tag.get("destination_station_id").and_then(nbt_as_i64)
        && sid != 0
        && !destination_station_ids.contains(&sid)
    {
        destination_station_ids.push(sid);
    }

    DestinationSignNbt {
        pos,
        facing,
        block_id: block_name.to_owned(),
        source_station_id,
        destination_station_ids,
        custom_header: tag
            .get("custom_header")
            .and_then(NbtTag::as_str)
            .unwrap_or("")
            .to_owned(),
        style: tag
            .get("style")
            .and_then(NbtTag::as_str)
            .unwrap_or("")
            .to_owned(),
        width: tag.get("width").and_then(nbt_as_i64).unwrap_or(2) as i32,
        height: tag.get("height").and_then(nbt_as_i64).unwrap_or(2) as i32,
        routes_per_block_height: tag
            .get("routes_per_block_height")
            .and_then(nbt_as_i64)
            .unwrap_or(3) as i32,
        show_eta: tag.get("show_eta").map(nbt_as_bool).unwrap_or(false),
    }
}

fn parse_pids(
    be_id: &str,
    pos: [i32; 3],
    facing: CardinalFacing,
    half: BlockHalf,
    block_name: &str,
    tag: &NbtTag,
) -> Option<PidsNbt> {
    let variant = match be_id {
        "mtr:pids_1" => PidsVariant::MtrPids1,
        "mtr:pids_2" => PidsVariant::MtrPids2,
        "mtr:pids_3" => PidsVariant::MtrPids3,
        "mtr:pids_4" => PidsVariant::MtrPids4,
        "mtr:pids_single_arrival_1" => PidsVariant::MtrSingleArrival1,
        "jsblock:pids_4" => PidsVariant::JcmPids1a,
        "jsblock:pids_4a" => PidsVariant::JcmLcdPids,
        "jsblock:pids_5" => PidsVariant::JcmRvPids,
        "jsblock:pids_rv_sil" => PidsVariant::JcmRvSil1,
        "jsblock:pids_rv_sil_2" => PidsVariant::JcmRvSil2,
        "jsblock:pids_projector" => PidsVariant::JcmProjector,
        _ => return None,
    };

    let platform_ids = tag
        .get("platform_ids")
        .and_then(NbtTag::as_long_array)
        .map(|arr| arr.iter().copied().filter(|&v| v != 0).collect())
        .unwrap_or_default();

    let mut custom_messages = Vec::new();
    let mut hide_arrival = Vec::new();
    for i in 0..16 {
        let mkey = format!("message{i}");
        let hkey = format!("hide_arrival{i}");
        let m_opt = tag.get(&mkey).and_then(NbtTag::as_str);
        let h_opt = tag.get(&hkey).map(nbt_as_bool);
        if m_opt.is_none() && h_opt.is_none() {
            if i >= 4 {
                break;
            }
            continue;
        }
        custom_messages.push(m_opt.unwrap_or("").to_owned());
        hide_arrival.push(h_opt.unwrap_or(false));
    }

    let hide_platform_number = tag
        .get("hide_platform_number")
        .map(nbt_as_bool)
        .unwrap_or(false);
    let preset_id = tag
        .get("preset_id")
        .and_then(NbtTag::as_str)
        .unwrap_or("")
        .to_owned();
    let display_page = tag
        .get("display_page")
        .and_then(nbt_as_i64)
        .unwrap_or(0) as i32;

    let projector = if variant == PidsVariant::JcmProjector {
        Some(ProjectorTransform {
            offset: [
                tag.get("x1").and_then(nbt_as_f64).unwrap_or(0.0),
                tag.get("y1").and_then(nbt_as_f64).unwrap_or(0.0),
                tag.get("z1").and_then(nbt_as_f64).unwrap_or(0.0),
            ],
            rotate_deg: [
                tag.get("rotateX").and_then(nbt_as_f64).unwrap_or(0.0),
                tag.get("rotateY").and_then(nbt_as_f64).unwrap_or(0.0),
                tag.get("rotateZ").and_then(nbt_as_f64).unwrap_or(0.0),
            ],
            scale: tag.get("scale").and_then(nbt_as_f64).unwrap_or(1.0),
        })
    } else {
        None
    };

    Some(PidsNbt {
        pos,
        facing,
        half,
        block_id: block_name.to_owned(),
        be_id: be_id.to_owned(),
        variant,
        platform_ids,
        custom_messages,
        hide_arrival,
        hide_platform_number,
        preset_id,
        display_page,
        projector,
    })
}

fn parse_station_name(
    be_id: &str,
    pos: [i32; 3],
    facing: CardinalFacing,
    half: BlockHalf,
    block_name: &str,
    props: Option<&BTreeMap<String, String>>,
) -> Option<StationNameSignNbt> {
    let style = match be_id {
        "mtr:station_name_entrance" => StationNameStyle::Entrance,
        "mtr:station_name_wall" => StationNameStyle::Wall,
        "mtr:station_name_wall_gray" => StationNameStyle::WallGray,
        "mtr:station_name_tall_block" => StationNameStyle::TallBlock,
        "mtr:station_name_tall_block_double_sided" => StationNameStyle::TallBlockDoubleSided,
        "mtr:station_name_tall_wall" => StationNameStyle::TallWall,
        "mtr:station_name_tall_standing" => StationNameStyle::TallStanding,
        "jsblock:station_name_tall_stand" => StationNameStyle::JcmTallStand,
        "jsblock:kcr_name_sign" => StationNameStyle::JcmKcr,
        "jsblock:kcr_name_sign_station_color" => StationNameStyle::JcmKcrStationColor,
        _ => return None,
    };

    let color_index = props
        .and_then(|p| p.get("color"))
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(0);
    let metal = props
        .and_then(|p| p.get("metal"))
        .map(|s| s == "true")
        .unwrap_or(false);

    Some(StationNameSignNbt {
        pos,
        facing,
        half,
        block_id: block_name.to_owned(),
        style,
        color_index,
        metal,
    })
}

fn parse_exit_board(pos: [i32; 3], facing: CardinalFacing, tag: &NbtTag) -> ExitBoardNbt {
    let count = tag
        .get("selected_exit_count")
        .and_then(nbt_as_i64)
        .unwrap_or(0)
        .clamp(0, 32) as usize;
    let mut selected_exits = Vec::with_capacity(count);
    for i in 0..count {
        if let Some(ex) = tag.get(&format!("selected_exit_{i}")).and_then(NbtTag::as_str)
            && !ex.is_empty()
        {
            selected_exits.push(ex.to_owned());
        }
    }
    ExitBoardNbt {
        pos,
        facing,
        header_text: tag
            .get("header_text")
            .and_then(NbtTag::as_str)
            .unwrap_or("出口|Exit")
            .to_owned(),
        show_header: tag.get("show_header").map(nbt_as_bool).unwrap_or(true),
        all_exits: tag.get("all_exits").map(nbt_as_bool).unwrap_or(false),
        selected_exits,
        board_width: tag.get("board_width").and_then(nbt_as_i64).unwrap_or(4) as i32,
        board_height: tag.get("board_height").and_then(nbt_as_i64).unwrap_or(2) as i32,
    }
}

fn parse_road_sign(pos: [i32; 3], facing: CardinalFacing, tag: &NbtTag) -> RoadSignNbt {
    let texts = tag
        .get("texts")
        .and_then(NbtTag::as_list)
        .map(|items| {
            items
                .iter()
                .filter_map(NbtTag::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    RoadSignNbt {
        pos,
        facing,
        template: tag
            .get("template")
            .and_then(NbtTag::as_str)
            .unwrap_or("")
            .to_owned(),
        alignment: tag.get("alignment").and_then(nbt_as_i64).unwrap_or(1) as i32,
        texture_index: tag
            .get("textureIndex")
            .and_then(nbt_as_i64)
            .unwrap_or(0) as i32,
        texts,
    }
}

#[inline]
fn find_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len() + 1;
    let mut i = 0;
    while i < limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return true;
        }
        i += 1;
    }
    false
}
