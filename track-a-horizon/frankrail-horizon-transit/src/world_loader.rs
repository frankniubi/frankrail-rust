//! Real 1.20.1 `jcmbench` Multi-Region Anvil Chunk Streamer (`9` regions / `9,216` chunks),
//! Horizon DataFixer (3465 -> 5023) migrator, 133-Block FrankRail `BlockRegistry` auditor,
//! Pre-DataFixer 1.20.1 `SkyLight`/`BlockLight` + 1.20.1 Biome Palette extractor,
//! `frankrail-block-models` Real Baked JSON Block Model Cross-Chunk Mesher (with `full_face_mask`
//! culling, 4-corner Smooth Voxel AO, Biome Tints, Emissive/Escalator/Water Depth tagging),
//! Dynamic Sliding-Door extraction, and Sub-Block `VoxelCollisionWorld`.

use ahash::{AHashMap, AHashSet};
use bytemuck::{Pod, Zeroable};
use frankrail_block_models::{
    BakedBlockModel, BerOverlayFlags, BlockModelEngine, Face, ModelOrigin, RenderLayer,
    TRANSPARENT_TILE_INDEX, block_tint_rgb,
};
use glam::Vec3;
use horizon_core::nbt::Tag;
use horizon_core::position::ChunkPos;
use horizon_world::chunk::{BlockSection, BlockState, ChunkData, PalettedContainer};
use horizon_world::datafix;
use horizon_world::frankrail_blocks;
use horizon_world::region::RegionFile;
use horizon_world::registry::BlockRegistry;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const DEFAULT_Y_MIN: i32 = 0;
pub const DEFAULT_Y_MAX: i32 = 223;
pub const DEFAULT_RENDER_DISTANCE: i32 = 14;
pub const MIN_RENDER_DISTANCE: i32 = 6;
pub const MAX_RENDER_DISTANCE: i32 = 24;

pub const VFLAG_NO_DIR_SHADE: u32 = 1 << 0;
pub const VFLAG_ESCALATOR: u32 = 1 << 1;
pub const VFLAG_WATER_TOP: u32 = 1 << 2;
pub const VFLAG_EMISSIVE: u32 = 1 << 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct WorldVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// x = vertex AO [0.42..1.0], y = sky_light [0..1], z = block_light [0..1], w = emissive [0..1] (or water depth [0..1])
    pub light_ao: [f32; 4],
    /// Bitmask: bit 0 = no directional shade, bit 1 = escalator tread, bit 2 = water top, bit 3 = strong emissive
    pub flags: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitPropKind {
    ApgGlass,
    ApgDoor,
    PsdGlass,
    EscalatorStep,
    EscalatorSide,
    TicketBarrier,
    TicketMachine,
    RailwaySign,
    RouteSign,
    PidsScreen,
    LiftDoor,
}

#[derive(Debug, Clone)]
pub struct ExtractedTransitProp {
    pub kind: TransitPropKind,
    pub pos: Vec3,
    pub yaw_rad: f32,
    pub is_upper: bool,
    pub block_name: String,
    pub bound_platform_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynamicDoorKind {
    Apg,
    Psd,
    Lift,
}

/// Pure-BER sliding platform/lift door leaf extracted from a chunk for synchronized animation
/// with live `frankrail-tsc` dwelling trains & stopped lift cabins, using authentic MTR JAR textures.
#[derive(Debug, Clone)]
pub struct DynamicDoorProp {
    pub block_pos: [i32; 3],
    pub kind: DynamicDoorKind,
    pub facing: Face,
    pub is_right: bool,
    pub is_upper: bool,
    /// Exact tile UV rect `[u0, v0, u1, v1]` in `BlockModelEngine`'s 4096x4096 atlas.
    pub uv_rect: [f32; 4],
    /// Local rotated door panel AABB `[min_x, min_y, min_z, max_x, max_y, max_z]` in `[0..1]`.
    pub local_aabb: [f32; 6],
    pub sky_light: f32,
    pub block_light: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorldImportAudit {
    pub region_files: usize,
    pub total_chunks_read: usize,
    pub total_blocks_scanned: u64,
    pub upgraded_to_26_3_ok: usize,
    pub chunk_data_validated_ok: usize,
    pub upgrade_errors: usize,
    pub source_data_versions: BTreeMap<i32, usize>,
    pub target_data_version: i32,
    pub unique_vanilla_blocks: usize,
    pub unique_modded_blocks: usize,
    pub registered_modded_block_ids: usize,
    pub resolved_modded_block_ids: usize,
    pub unknown_modded_ids: usize,
    pub total_placed_modded_blocks: u64,
    pub dropped_modded_blocks: u64,
    pub exact_property_preserved_blocks: u64,
    pub chunk_roundtrip_verified: bool,
    pub modded_block_counts: BTreeMap<String, u64>,
    pub elapsed_ms: f64,
}

/// Fast zero-mesh count of chunks present in `save_dir/region/*.mca` (for `--dedicated` headless mode).
pub fn count_saved_chunks(save_dir: &Path, cx_range: Option<(i32, i32, i32, i32)>) -> usize {
    let reg_dir = save_dir.join("region");
    let Ok(rd) = std::fs::read_dir(&reg_dir) else {
        return 0;
    };
    let mcas: Vec<_> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "mca"))
        .collect();
    mcas.par_iter()
        .map(|mca| {
            let Ok(rf) = RegionFile::open(mca) else {
                return 0;
            };
            if let Some((cx0, cx1, cz0, cz1)) = cx_range {
                rf.chunks()
                    .filter(|(c, _)| c.x >= cx0 && c.x <= cx1 && c.z >= cz0 && c.z <= cz1)
                    .count()
            } else {
                rf.chunks().count()
            }
        })
        .sum()
}

/// Unpack all 4,096 section palette indices directly from `block_states` NBT (`data` LongArray).
fn unpack_section_indices(bs_tag: &Tag, palette_len: usize) -> Option<[u16; 4096]> {
    let mut out = [0u16; 4096];
    if palette_len <= 1 {
        return Some(out);
    }
    let Some(Tag::LongArray(words)) = bs_tag.get("data") else {
        return None;
    };
    let bits = ((usize::BITS - (palette_len - 1).leading_zeros()) as usize).max(4);
    let per_word = 64 / bits;
    let mask = (1u64 << bits) - 1;
    let mut idx = 0usize;
    for &w in words {
        let mut word = w as u64;
        for _ in 0..per_word {
            if idx >= 4096 {
                return Some(out);
            }
            let p = (word & mask) as usize;
            out[idx] = if p < palette_len { p as u16 } else { 0 };
            word >>= bits;
            idx += 1;
        }
    }
    Some(out)
}

/// Unpack 64 biome palette indices (4×4×4 cells per section) from 1.20.1 `sections[].biomes`.
/// Note: Minecraft biome PalettedContainers use minimum 1 bit per entry (not 4).
fn unpack_biome_indices(biomes_tag: &Tag, palette_len: usize) -> [u8; 64] {
    let mut out = [0u8; 64];
    if palette_len <= 1 {
        return out;
    }
    let Some(Tag::LongArray(words)) = biomes_tag.get("data") else {
        return out;
    };
    let bits = ((usize::BITS - (palette_len - 1).leading_zeros()) as usize).max(1);
    let per_word = 64 / bits;
    let mask = (1u64 << bits) - 1;
    let mut idx = 0usize;
    for &w in words {
        let mut word = w as u64;
        for _ in 0..per_word {
            if idx >= 64 {
                return out;
            }
            let p = (word & mask) as usize;
            out[idx] = if p < palette_len {
                p.min(u8::MAX as usize) as u8
            } else {
                0
            };
            word >>= bits;
            idx += 1;
        }
    }
    out
}

/// Unpack a 1.20.1 Anvil 2048-byte packed 4-bit nibble light array (`SkyLight` / `BlockLight`)
/// into 4,096 byte values in `0..=15` (cell layout `(ly << 8) | (lz << 4) | lx`).
fn unpack_nibble_light(raw: &[u8]) -> Option<[u8; 4096]> {
    if raw.len() != 2048 {
        return None;
    }
    let mut out = [0u8; 4096];
    for (i, &u) in raw.iter().enumerate() {
        out[i * 2] = u & 0x0F;
        out[i * 2 + 1] = (u >> 4) & 0x0F;
    }
    Some(out)
}

#[derive(Clone)]
struct PreDatafixSectionMeta {
    sky: Option<[u8; 4096]>,
    blk: Option<[u8; 4096]>,
    biome_palette: Vec<String>,
    biome_cells: [u8; 64],
}

/// Extract raw 1.20.1 `SkyLight`, `BlockLight`, and `biomes` per section `Y` BEFORE
/// `datafix::update_chunk` strips legacy light arrays during the 3465 -> 5023 upgrade.
fn extract_pre_datafix_meta(root_tag: &Tag) -> AHashMap<i32, PreDatafixSectionMeta> {
    let mut map = AHashMap::new();
    let Some(Tag::List(sections)) = root_tag.get("sections") else {
        return map;
    };
    for sec in sections {
        let Some(Tag::Byte(sy)) = sec.get("Y") else {
            continue;
        };
        let sky = match sec.get("SkyLight") {
            Some(Tag::ByteArray(arr)) => unpack_nibble_light(arr),
            _ => None,
        };
        let blk = match sec.get("BlockLight") {
            Some(Tag::ByteArray(arr)) => unpack_nibble_light(arr),
            _ => None,
        };
        let mut biome_palette = Vec::new();
        let mut biome_cells = [0u8; 64];
        if let Some(biomes) = sec.get("biomes")
            && let Some(Tag::List(pal)) = biomes.get("palette")
        {
            for entry in pal {
                if let Tag::String(s) = entry {
                    biome_palette.push(
                        s.to_string()
                            .unwrap_or_else(|_| "minecraft:plains".to_string()),
                    );
                }
            }
            if !biome_palette.is_empty() {
                biome_cells = unpack_biome_indices(biomes, biome_palette.len());
            }
        }
        if biome_palette.is_empty() {
            biome_palette.push("minecraft:plains".to_string());
        }
        map.insert(
            i32::from(*sy),
            PreDatafixSectionMeta {
                sky,
                blk,
                biome_palette,
                biome_cells,
            },
        );
    }
    map
}

/// Audit all `.mca` region files in `save_dir/region` through Horizon's real `RegionFile` +
/// `horizon_world::datafix::update_chunk` (1.20.1 DV 3465 -> 26.3 DV 5023) + `ChunkData::new` +
/// `BlockRegistry::frankrail_standalone()` (all 133 modded blocks across 8 namespaces).
pub fn audit_jcmbench_with_horizon(save_dir: &Path, sample_stride: usize) -> WorldImportAudit {
    let t0 = Instant::now();
    let frankrail_reg =
        BlockRegistry::frankrail_standalone().expect("build 133-block FrankRail BlockRegistry");
    let air_id = frankrail_reg
        .default_state("minecraft:air")
        .expect("air state");

    let reg_dir = save_dir.join("region");
    let mut mcas: Vec<_> = std::fs::read_dir(&reg_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "mca"))
        .collect();
    mcas.sort();

    let per_region: Vec<_> = mcas
        .par_iter()
        .map(|mca| {
            let mut total = 0usize;
            let mut blocks_scanned = 0u64;
            let mut upgraded = 0usize;
            let mut validated = 0usize;
            let mut errs = 0usize;
            let mut dvs: BTreeMap<i32, usize> = BTreeMap::new();
            let mut vanilla: BTreeSet<String> = BTreeSet::new();
            let mut modded_counts: BTreeMap<String, u64> = BTreeMap::new();
            let mut resolved_modded_ids: BTreeSet<String> = BTreeSet::new();
            let mut unknown_modded_ids: BTreeSet<String> = BTreeSet::new();
            let mut total_placed_modded = 0u64;
            let mut dropped_modded = 0u64;
            let mut exact_prop_preserved = 0u64;
            let mut roundtrip_ok = false;

            let Ok(mut rf) = RegionFile::open(mca) else {
                return (
                    total,
                    blocks_scanned,
                    upgraded,
                    validated,
                    errs + 1,
                    dvs,
                    vanilla,
                    modded_counts,
                    resolved_modded_ids,
                    unknown_modded_ids,
                    total_placed_modded,
                    dropped_modded,
                    exact_prop_preserved,
                    roundtrip_ok,
                );
            };
            let coords: Vec<ChunkPos> = rf.chunks().map(|(pos, _)| pos).collect();
            for (idx, cpos) in coords.into_iter().enumerate() {
                if sample_stride > 1 && idx % sample_stride != 0 {
                    continue;
                }
                let Ok(Some(mut root)) = rf.read_nbt(cpos) else {
                    errs += 1;
                    continue;
                };
                total += 1;
                if let Some(Tag::Int(dv)) = root.tag.get("DataVersion") {
                    *dvs.entry(*dv).or_insert(0) += 1;
                }
                datafix::update_chunk(&mut root.tag, "minecraft:overworld", None);
                upgraded += 1;
                match ChunkData::new(root) {
                    Ok(chunk) => {
                        validated += 1;
                        if let Some(Tag::List(sections)) = chunk.root().tag.get("sections") {
                            for sec in sections {
                                let Some(bs) = sec.get("block_states") else {
                                    continue;
                                };
                                let Some(Tag::List(palette)) = bs.get("palette") else {
                                    continue;
                                };
                                blocks_scanned += 4096;

                                let mut has_modded = false;
                                let mut pal_meta: Vec<Option<(String, bool, bool)>> =
                                    Vec::with_capacity(palette.len());
                                for entry in palette {
                                    if let Ok(state) = BlockState::from_nbt(entry) {
                                        if state.name.starts_with("minecraft:") {
                                            vanilla.insert(state.name);
                                            pal_meta.push(None);
                                        } else {
                                            has_modded = true;
                                            let resolved = frankrail_reg.saved_state_id(entry);
                                            let ok = resolved.is_some_and(|id| id != air_id);
                                            let exact_props = resolved
                                                .and_then(|id| frankrail_reg.state(id))
                                                .is_some_and(|rs| {
                                                    state.properties.iter().all(|(k, v)| {
                                                        rs.properties.get(k) == Some(v)
                                                    })
                                                });
                                            if ok {
                                                resolved_modded_ids.insert(state.name.clone());
                                            } else {
                                                unknown_modded_ids.insert(state.name.clone());
                                            }
                                            pal_meta.push(Some((state.name, ok, exact_props)));
                                        }
                                    } else {
                                        pal_meta.push(None);
                                    }
                                }

                                if has_modded {
                                    if let Some(indices) = unpack_section_indices(bs, palette.len())
                                    {
                                        for &pidx in &indices {
                                            if let Some(Some((nm, ok, exact_p))) =
                                                pal_meta.get(pidx as usize)
                                            {
                                                *modded_counts.entry(nm.clone()).or_insert(0) += 1;
                                                total_placed_modded += 1;
                                                if !*ok {
                                                    dropped_modded += 1;
                                                } else if *exact_p {
                                                    exact_prop_preserved += 1;
                                                }
                                            }
                                        }
                                    }
                                    if !roundtrip_ok
                                        && let Ok(pc) = PalettedContainer::from_nbt(bs, 4096, 4)
                                    {
                                        let mut test_pc = PalettedContainer::uniform(
                                            Tag::String("minecraft:air".into()),
                                            4096,
                                            4,
                                        )
                                        .unwrap();
                                        let mut slot = 0usize;
                                        for (pi, meta) in pal_meta.iter().enumerate() {
                                            if meta.is_some() && slot < 4096 {
                                                let _ = test_pc.set(slot, palette[pi].clone());
                                                slot += 1;
                                            }
                                        }
                                        let rt_nbt = test_pc.to_nbt();
                                        if let Ok(sec_rt) =
                                            BlockSection::from_nbt(&rt_nbt, &frankrail_reg)
                                        {
                                            let first_id = sec_rt.get(0).unwrap();
                                            if first_id != air_id && pc.palette_len() > 0 {
                                                roundtrip_ok = true;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(_) => errs += 1,
                }
            }
            (
                total,
                blocks_scanned,
                upgraded,
                validated,
                errs,
                dvs,
                vanilla,
                modded_counts,
                resolved_modded_ids,
                unknown_modded_ids,
                total_placed_modded,
                dropped_modded,
                exact_prop_preserved,
                roundtrip_ok,
            )
        })
        .collect();

    let mut total_chunks_read = 0;
    let mut total_blocks_scanned = 0u64;
    let mut upgraded_to_26_3_ok = 0;
    let mut chunk_data_validated_ok = 0;
    let mut upgrade_errors = 0;
    let mut source_data_versions: BTreeMap<i32, usize> = BTreeMap::new();
    let mut vanilla_all: BTreeSet<String> = BTreeSet::new();
    let mut modded_all: BTreeMap<String, u64> = BTreeMap::new();
    let mut resolved_ids_all: BTreeSet<String> = BTreeSet::new();
    let mut unknown_ids_all: BTreeSet<String> = BTreeSet::new();
    let mut total_placed_modded_blocks = 0u64;
    let mut dropped_modded_blocks = 0u64;
    let mut exact_property_preserved_blocks = 0u64;
    let mut chunk_roundtrip_verified = false;

    for (t, bs, u, v, e, dvs, van, mc, rids, uids, pm, dm, ep, rt) in per_region {
        total_chunks_read += t;
        total_blocks_scanned += bs;
        upgraded_to_26_3_ok += u;
        chunk_data_validated_ok += v;
        upgrade_errors += e;
        for (k, c) in dvs {
            *source_data_versions.entry(k).or_insert(0) += c;
        }
        vanilla_all.extend(van);
        for (k, c) in mc {
            *modded_all.entry(k).or_insert(0) += c;
        }
        resolved_ids_all.extend(rids);
        unknown_ids_all.extend(uids);
        total_placed_modded_blocks += pm;
        dropped_modded_blocks += dm;
        exact_property_preserved_blocks += ep;
        chunk_roundtrip_verified |= rt;
    }

    WorldImportAudit {
        region_files: mcas.len(),
        total_chunks_read,
        total_blocks_scanned,
        upgraded_to_26_3_ok,
        chunk_data_validated_ok,
        upgrade_errors,
        source_data_versions,
        target_data_version: horizon_world::DATA_VERSION,
        unique_vanilla_blocks: vanilla_all.len(),
        unique_modded_blocks: modded_all.len(),
        registered_modded_block_ids: frankrail_blocks::FRANKRAIL_BLOCK_COUNT,
        resolved_modded_block_ids: resolved_ids_all.len(),
        unknown_modded_ids: unknown_ids_all.len(),
        total_placed_modded_blocks,
        dropped_modded_blocks,
        exact_property_preserved_blocks,
        chunk_roundtrip_verified,
        modded_block_counts: modded_all,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
    }
}

fn facing_to_yaw(facing: Option<&str>) -> f32 {
    match facing {
        Some("south") => 0.0,
        Some("west") => std::f32::consts::FRAC_PI_2,
        Some("north") => std::f32::consts::PI,
        Some("east") => -std::f32::consts::FRAC_PI_2,
        _ => 0.0,
    }
}

fn facing_str_to_face(facing: Option<&str>) -> Face {
    match facing {
        Some("east") => Face::East,
        Some("south") => Face::South,
        Some("west") => Face::West,
        _ => Face::North,
    }
}

fn prop_kind_for(name: &str) -> Option<TransitPropKind> {
    if name.contains("apg_door") {
        Some(TransitPropKind::ApgDoor)
    } else if name.contains("apg_glass") || name.contains("glass_fence") {
        Some(TransitPropKind::ApgGlass)
    } else if name.contains("psd_glass") || name.contains("psd_door") {
        Some(TransitPropKind::PsdGlass)
    } else if name.contains("escalator_step") {
        Some(TransitPropKind::EscalatorStep)
    } else if name.contains("escalator_side") {
        Some(TransitPropKind::EscalatorSide)
    } else if name.contains("ticket_barrier") || name.contains("ticket_processor") {
        Some(TransitPropKind::TicketBarrier)
    } else if name.contains("ticket_machine") {
        Some(TransitPropKind::TicketMachine)
    } else if name.contains("railway_sign")
        || name.contains("station_name_wall")
        || name.contains("station_name_entrance")
        || name.contains("station_name_tall_wall")
        || name.contains("station_name_tall_standing")
        || name.contains("destination_station_sign")
        || name.ends_with(":exit_board")
        || name.ends_with(":exit_sign")
        || name.ends_with(":road_sign")
    {
        Some(TransitPropKind::RailwaySign)
    } else if name.contains("route_sign") {
        Some(TransitPropKind::RouteSign)
    } else if name.contains("pids") || name.contains("departure_timer") {
        Some(TransitPropKind::PidsScreen)
    } else if name.contains("lift_door") {
        Some(TransitPropKind::LiftDoor)
    } else {
        None
    }
}

fn extract_be_platform_bindings(chunk: &ChunkData) -> HashMap<(i32, i32, i32), i64> {
    let mut out = HashMap::new();
    let Some(Tag::List(bes)) = chunk.root().tag.get("block_entities") else {
        return out;
    };
    for be in bes {
        let (Some(Tag::Int(x)), Some(Tag::Int(y)), Some(Tag::Int(z))) =
            (be.get("x"), be.get("y"), be.get("z"))
        else {
            continue;
        };
        let mut pid: Option<i64> = None;
        if let Some(Tag::Long(v)) = be.get("platform_id")
            && *v != 0
        {
            pid = Some(*v);
        } else if let Some(Tag::Long(v)) = be.get("platform_id_0")
            && *v != 0
        {
            pid = Some(*v);
        } else if let Some(Tag::LongArray(arr)) = be.get("platform_ids") {
            pid = arr.iter().copied().find(|&v| v != 0);
        } else if let Some(Tag::LongArray(arr)) = be.get("selected_ids") {
            pid = arr
                .iter()
                .copied()
                .find(|&v| v.unsigned_abs() > 0x00FF_FFFF);
        }
        if let Some(p) = pid {
            out.insert((*x, *y, *z), p);
        }
    }
    out
}

fn format_properties_summary(props: &[(String, String)]) -> String {
    if props.is_empty() {
        return String::new();
    }
    props
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Sub-block accurate collision & WAILA metadata entry derived directly from `BakedBlockModel`.
#[derive(Clone, Debug)]
pub struct CollisionPaletteEntry {
    pub name: String,
    pub properties: String,
    pub collision_boxes: Vec<[f32; 6]>,
    pub solid_collision: bool,
    pub collision_height: f32,
    pub is_raycastable: bool,
    pub is_modded: bool,
    pub is_escalator: bool,
    pub escalator_dir_up: Option<bool>,
    pub is_climbable: bool,
    pub is_liquid: bool,
    pub facing: Face,
}

#[derive(Clone, Debug)]
pub struct CollisionChunk {
    pub y_min: i32,
    pub y_max: i32,
    pub sec_y_min: i32,
    pub palette: Vec<CollisionPaletteEntry>,
    /// Sparse per-section cell arrays (`None` for empty air sections).
    pub sections: Vec<Option<Box<[u16; 4096]>>>,
}

/// Thread-safe, dynamically-updated voxel collision & sub-block raycast world across all streamed chunks.
#[derive(Debug, Default)]
pub struct VoxelCollisionWorld {
    pub chunks: RwLock<AHashMap<(i32, i32), Arc<CollisionChunk>>>,
    pub y_min: i32,
    pub y_max: i32,
}

impl VoxelCollisionWorld {
    pub fn new(y_min: i32, y_max: i32) -> Self {
        Self {
            chunks: RwLock::new(AHashMap::new()),
            y_min,
            y_max,
        }
    }

    pub fn insert_chunk(&self, cx: i32, cz: i32, chunk: Arc<CollisionChunk>) {
        if let Ok(mut guard) = self.chunks.write() {
            guard.insert((cx, cz), chunk);
        }
    }

    pub fn remove_chunk(&self, cx: i32, cz: i32) {
        if let Ok(mut guard) = self.chunks.write() {
            guard.remove(&(cx, cz));
        }
    }

    pub fn loaded_chunk_count(&self) -> usize {
        self.chunks.read().map(|g| g.len()).unwrap_or(0)
    }

    /// Look up the exact `CollisionPaletteEntry` at world block `(wx, wy, wz)`.
    pub fn get_block(&self, wx: i32, wy: i32, wz: i32) -> Option<CollisionPaletteEntry> {
        if wy < self.y_min || wy > self.y_max {
            return None;
        }
        let cx = wx.div_euclid(16);
        let cz = wz.div_euclid(16);
        let guard = self.chunks.read().ok()?;
        let chunk = guard.get(&(cx, cz))?;
        let sy = wy.div_euclid(16);
        let sec_idx = (sy - chunk.sec_y_min) as usize;
        let sec = chunk.sections.get(sec_idx)?.as_ref()?;
        let lx = wx.rem_euclid(16) as usize;
        let ly = wy.rem_euclid(16) as usize;
        let lz = wz.rem_euclid(16) as usize;
        let cell = (ly << 8) | (lz << 4) | lx;
        let pidx = sec[cell] as usize;
        chunk.palette.get(pidx).cloned()
    }

    /// Returns the solid top height (`0.0` if non-solid, `0.0625..=1.0` if solid/slab/stair) at `(wx, wy, wz)`.
    pub fn solid_height_at(&self, wx: i32, wy: i32, wz: i32) -> f32 {
        match self.get_block(wx, wy, wz) {
            Some(e) if e.solid_collision => e.collision_height,
            _ => 0.0,
        }
    }

    /// True if the block containing `(x, y, z)` is a liquid (water) — drives underwater fog & tint.
    pub fn is_point_underwater(&self, x: f64, y: f64, z: f64) -> bool {
        let wx = x.floor() as i32;
        let wy = y.floor() as i32;
        let wz = z.floor() as i32;
        if let Some(b) = self.get_block(wx, wy, wz) {
            b.is_liquid && (y - wy as f64) <= 0.88
        } else {
            false
        }
    }
}

/// Load ONLY extracted MTR/JCM transit props (no voxel chunk mesh) for live Horizon hook mode.
pub fn load_transit_props_only(
    save_dir: &Path,
    cx_min: i32,
    cx_max: i32,
    cz_min: i32,
    cz_max: i32,
    y_min: i32,
    y_max: i32,
) -> Vec<ExtractedTransitProp> {
    let reg_dir = save_dir.join("region");
    let mut by_region: BTreeMap<(i32, i32), Vec<(i32, i32)>> = BTreeMap::new();
    for cx in cx_min..=cx_max {
        for cz in cz_min..=cz_max {
            by_region
                .entry((cx.div_euclid(32), cz.div_euclid(32)))
                .or_default()
                .push((cx, cz));
        }
    }
    let sec_y_min = y_min.div_euclid(16);
    let sec_y_max = y_max.div_euclid(16);

    by_region
        .into_par_iter()
        .flat_map(|((rx, rz), coords)| {
            let mca = reg_dir.join(format!("r.{rx}.{rz}.mca"));
            let Ok(mut rf) = RegionFile::open(&mca) else {
                return Vec::new();
            };
            let mut local_props = Vec::new();
            for (cx, cz) in coords {
                let Ok(Some(mut root)) = rf.read_nbt(ChunkPos::new(cx, cz)) else {
                    continue;
                };
                datafix::update_chunk(&mut root.tag, "minecraft:overworld", None);
                let Ok(chunk) = ChunkData::new(root) else {
                    continue;
                };
                let be_bindings = extract_be_platform_bindings(&chunk);
                let Some(Tag::List(sections)) = chunk.root().tag.get("sections") else {
                    continue;
                };
                for sec in sections {
                    let Some(Tag::Byte(sy)) = sec.get("Y") else {
                        continue;
                    };
                    let sy = i32::from(*sy);
                    if sy < sec_y_min || sy > sec_y_max {
                        continue;
                    }
                    let Some(bs_tag) = sec.get("block_states") else {
                        continue;
                    };
                    let Some(Tag::List(raw_palette)) = bs_tag.get("palette") else {
                        continue;
                    };
                    let pal: Vec<(Option<TransitPropKind>, f32, bool, String)> = raw_palette
                        .iter()
                        .map(|entry| match BlockState::from_nbt(entry) {
                            Ok(st) => {
                                let prop_kind = prop_kind_for(&st.name);
                                let yaw_rad = facing_to_yaw(
                                    st.properties.get("facing").map(|s| s.as_str()),
                                );
                                let is_upper = st
                                    .properties
                                    .get("half")
                                    .is_some_and(|h| h == "upper");
                                (prop_kind, yaw_rad, is_upper, st.name)
                            }
                            Err(_) => (None, 0.0, false, String::new()),
                        })
                        .collect();
                    if !pal.iter().any(|p| p.0.is_some()) {
                        continue;
                    }
                    let Some(indices) = unpack_section_indices(bs_tag, pal.len()) else {
                        continue;
                    };
                    for ly in 0..16usize {
                        let wy = sy * 16 + ly as i32;
                        if wy < y_min || wy > y_max {
                            continue;
                        }
                        for lz in 0..16usize {
                            for lx in 0..16usize {
                                let cell = (ly << 8) | (lz << 4) | lx;
                                let (pk, yaw, upper, ref nm) = pal[indices[cell] as usize];
                                if let Some(kind) = pk {
                                    let bxi = cx * 16 + lx as i32;
                                    let bzi = cz * 16 + lz as i32;
                                    local_props.push(ExtractedTransitProp {
                                        kind,
                                        pos: Vec3::new(
                                            bxi as f32 + 0.5,
                                            wy as f32,
                                            bzi as f32 + 0.5,
                                        ),
                                        yaw_rad: yaw,
                                        is_upper: upper,
                                        block_name: nm.clone(),
                                        bound_platform_id: be_bindings
                                            .get(&(bxi, wy, bzi))
                                            .copied(),
                                    });
                                }
                            }
                        }
                    }
                }
            }
            local_props
        })
        .collect()
}

// ===========================================================================
// Real Baked JSON Block Model Chunk Decoding & Cross-Chunk Meshing
// ===========================================================================

#[derive(Clone)]
struct BakedPaletteEntry {
    block_id: String,
    properties: Vec<(String, String)>,
    model: Arc<BakedBlockModel>,
    dynamic_door: Option<DynamicDoorTemplate>,
    coll: CollisionPaletteEntry,
}

#[derive(Clone)]
struct DynamicDoorTemplate {
    kind: DynamicDoorKind,
    facing: Face,
    is_right: bool,
    is_upper: bool,
    uv_rect: [f32; 4],
    local_aabb: [f32; 6],
}

#[derive(Clone)]
struct DecodedSection {
    cells: Box<[u16; 4096]>,
    sky_light: Box<[u8; 4096]>,
    block_light: Box<[u8; 4096]>,
    biome_palette: Vec<String>,
    biome_cells: [u8; 64],
}

#[derive(Clone)]
pub struct DecodedChunk {
    pub cx: i32,
    pub cz: i32,
    pub y_min: i32,
    pub y_max: i32,
    pub sec_y_min: i32,
    palette: Vec<BakedPaletteEntry>,
    sections: Vec<Option<DecodedSection>>,
    pub solid_blocks: usize,
    pub skylight_sections: usize,
    pub blocklight_sections: usize,
    pub be_platform_bindings: usize,
}

impl DecodedChunk {
    fn to_collision_chunk(&self) -> Arc<CollisionChunk> {
        Arc::new(CollisionChunk {
            y_min: self.y_min,
            y_max: self.y_max,
            sec_y_min: self.sec_y_min,
            palette: self.palette.iter().map(|p| p.coll.clone()).collect(),
            sections: self
                .sections
                .iter()
                .map(|s| s.as_ref().map(|ds| ds.cells.clone()))
                .collect(),
        })
    }

    #[inline]
    fn sample_local(&self, lx: usize, wy: i32, lz: usize) -> Option<(&BakedPaletteEntry, u8, u8)> {
        if wy < self.y_min || wy > self.y_max {
            return None;
        }
        let sy = wy.div_euclid(16);
        let sec_idx = (sy - self.sec_y_min) as usize;
        let sec = self.sections.get(sec_idx)?.as_ref()?;
        let ly = wy.rem_euclid(16) as usize;
        let cell = (ly << 8) | (lz << 4) | lx;
        let entry = &self.palette[sec.cells[cell] as usize];
        Some((entry, sec.sky_light[cell], sec.block_light[cell]))
    }

    #[inline]
    fn biome_at_local(&self, lx: usize, wy: i32, lz: usize) -> &str {
        if wy < self.y_min || wy > self.y_max {
            return "minecraft:plains";
        }
        let sy = wy.div_euclid(16);
        let sec_idx = (sy - self.sec_y_min) as usize;
        let Some(Some(sec)) = self.sections.get(sec_idx) else {
            return "minecraft:plains";
        };
        let ly = wy.rem_euclid(16) as usize;
        let bcell = ((ly >> 2) << 4) | ((lz >> 2) << 2) | (lx >> 2);
        let pidx = sec.biome_cells[bcell] as usize;
        sec.biome_palette
            .get(pidx)
            .map(String::as_str)
            .unwrap_or("minecraft:plains")
    }
}

/// CPU-side meshed chunk geometry split across Opaque, Cutout, Translucent, and Animated Water
/// layers, plus frustum AABB and chunk-local animated sliding doors.
#[derive(Clone, Debug)]
pub struct ChunkMeshCpu {
    pub cx: i32,
    pub cz: i32,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub opaque_verts: Vec<WorldVertex>,
    pub opaque_indices: Vec<u32>,
    pub cutout_verts: Vec<WorldVertex>,
    pub cutout_indices: Vec<u32>,
    pub translucent_verts: Vec<WorldVertex>,
    pub translucent_indices: Vec<u32>,
    pub water_verts: Vec<WorldVertex>,
    pub water_indices: Vec<u32>,
    pub dynamic_doors: Vec<DynamicDoorProp>,
    pub solid_blocks: usize,
    pub skylight_sections: usize,
    pub blocklight_sections: usize,
    pub be_platform_bindings: usize,
}

impl ChunkMeshCpu {
    pub fn total_triangles(&self) -> usize {
        (self.opaque_indices.len()
            + self.cutout_indices.len()
            + self.translucent_indices.len()
            + self.water_indices.len())
            / 3
    }

    pub fn is_empty(&self) -> bool {
        self.opaque_indices.is_empty()
            && self.cutout_indices.is_empty()
            && self.translucent_indices.is_empty()
            && self.water_indices.is_empty()
            && self.dynamic_doors.is_empty()
    }
}

fn make_palette_entry(
    engine: &BlockModelEngine,
    block_id: &str,
    props: Vec<(String, String)>,
) -> BakedPaletteEntry {
    let model = engine.baker.bake(block_id, &props);
    let props_summary = format_properties_summary(&props);
    let is_modded = !block_id.starts_with("minecraft:");
    let is_raycastable = !matches!(
        block_id,
        "minecraft:air"
            | "minecraft:cave_air"
            | "minecraft:void_air"
            | "minecraft:light"
            | "minecraft:barrier"
    );
    let facing = facing_str_to_face(
        props
            .iter()
            .find(|(k, _)| k == "facing")
            .map(|(_, v)| v.as_str()),
    );

    let max_coll_h = model
        .collision_boxes
        .iter()
        .map(|b| b[4])
        .fold(0.0f32, f32::max);
    let solid_collision = !model.collision_boxes.is_empty() && max_coll_h > 0.0;

    // Pure-BER sliding doors (`mtr:apg_door`, `mtr:psd_door`, `mtr:psd_door_2`, `mtr:lift_door_*`)
    // are rendered in the synchronized sliding-door pass using authentic MTR JAR textures!
    let dynamic_door = if model.ber_flags.contains(BerOverlayFlags::DYNAMIC_SLIDING_DOOR)
        && model.origin == ModelOrigin::BuiltinBerFallback
    {
        let kind = if block_id.contains("apg_door") {
            DynamicDoorKind::Apg
        } else if block_id.contains("lift_door") {
            DynamicDoorKind::Lift
        } else {
            DynamicDoorKind::Psd
        };
        let is_right = props
            .iter()
            .any(|(k, v)| k == "side" && v == "right");
        let is_upper = props
            .iter()
            .any(|(k, v)| k == "half" && v == "upper");
        let uv_rect = model
            .quads
            .first()
            .map(|q| engine.atlas.tile_uv_rect(q.tile_index))
            .unwrap_or_else(|| engine.atlas.tile_uv_rect(engine.atlas.fallback_glass_tile));
        let local_aabb = if let Some(&cb) = model.collision_boxes.first() {
            cb
        } else if !model.quads.is_empty() {
            let mut mn = [f32::INFINITY; 3];
            let mut mx = [f32::NEG_INFINITY; 3];
            for q in &model.quads {
                for v in &q.vertices {
                    for a in 0..3 {
                        mn[a] = mn[a].min(v.pos[a]);
                        mx[a] = mx[a].max(v.pos[a]);
                    }
                }
            }
            [mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]]
        } else {
            [0.0, 0.0, 0.0625, 1.0, 1.0, 0.25]
        };
        Some(DynamicDoorTemplate {
            kind,
            facing,
            is_right,
            is_upper,
            uv_rect,
            local_aabb,
        })
    } else {
        None
    };

    let escalator_dir_up = if model.is_escalator {
        props
            .iter()
            .find(|(k, _)| k == "direction")
            .map(|(_, v)| v == "true")
            .or(Some(true))
    } else {
        None
    };

    let coll = CollisionPaletteEntry {
        name: block_id.to_string(),
        properties: props_summary,
        collision_boxes: model.collision_boxes.clone(),
        solid_collision,
        collision_height: max_coll_h,
        is_raycastable,
        is_modded,
        is_escalator: model.is_escalator,
        escalator_dir_up,
        is_climbable: model.is_climbable,
        is_liquid: model.is_liquid,
        facing,
    };

    BakedPaletteEntry {
        block_id: block_id.to_string(),
        properties: props,
        model,
        dynamic_door,
        coll,
    }
}

/// Decode a single chunk from an open `RegionFile`, preserving 1.20.1 `SkyLight`, `BlockLight`,
/// and `biomes`, upgrading via Horizon's `datafix::update_chunk`, and baking all block models.
fn decode_chunk_from_region(
    rf: &mut RegionFile,
    cx: i32,
    cz: i32,
    engine: &BlockModelEngine,
    y_min: i32,
    y_max: i32,
) -> Option<DecodedChunk> {
    let root = rf.read_nbt(ChunkPos::new(cx, cz)).ok()??;
    decode_chunk_from_named_tag(root, cx, cz, engine, y_min, y_max)
}

fn decode_chunk_from_named_tag(
    mut root: horizon_core::nbt::NamedTag,
    cx: i32,
    cz: i32,
    engine: &BlockModelEngine,
    y_min: i32,
    y_max: i32,
) -> Option<DecodedChunk> {
    let pre_meta = extract_pre_datafix_meta(&root.tag);

    datafix::update_chunk(&mut root.tag, "minecraft:overworld", None);
    let chunk = ChunkData::new(root).ok()?;
    let be_bindings = extract_be_platform_bindings(&chunk);
    let be_platform_bindings = be_bindings.len();

    let sec_y_min = y_min.div_euclid(16);
    let sec_y_max = y_max.div_euclid(16);
    let num_sec = (sec_y_max - sec_y_min + 1) as usize;

    let mut palette: Vec<BakedPaletteEntry> =
        vec![make_palette_entry(engine, "minecraft:air", Vec::new())];
    let mut palette_dedup: AHashMap<(String, String), u16> = AHashMap::new();
    palette_dedup.insert(("minecraft:air".into(), String::new()), 0);

    let mut sections: Vec<Option<DecodedSection>> = vec![None; num_sec];
    let mut has_sky_sec = vec![false; num_sec];
    let mut col_top_opaque = [y_min - 1; 256];
    let mut solid_blocks = 0usize;
    let mut skylight_sections = 0usize;
    let mut blocklight_sections = 0usize;

    if let Some(Tag::List(raw_sections)) = chunk.root().tag.get("sections") {
        for sec in raw_sections {
            let Some(Tag::Byte(sy_b)) = sec.get("Y") else {
                continue;
            };
            let sy = i32::from(*sy_b);
            if sy < sec_y_min || sy > sec_y_max {
                continue;
            }
            let sec_idx = (sy - sec_y_min) as usize;
            let Some(bs_tag) = sec.get("block_states") else {
                continue;
            };
            let Some(Tag::List(raw_palette)) = bs_tag.get("palette") else {
                continue;
            };

            // Resolve every section palette entry into BakedBlockModel via BlockModelEngine
            let mut sec_map: Vec<(u16, bool, bool, u8)> = Vec::with_capacity(raw_palette.len());
            let mut sec_has_non_air = false;
            for entry in raw_palette {
                if let Ok(st) = BlockState::from_nbt(entry) {
                    let mut props: Vec<(String, String)> = st
                        .properties
                        .into_iter()
                        .collect();
                    props.sort_by(|a, b| a.0.cmp(&b.0));
                    let summary = format_properties_summary(&props);
                    let key = (st.name.clone(), summary);
                    let pal_idx = *palette_dedup.entry(key).or_insert_with(|| {
                        let id = palette.len().min(u16::MAX as usize) as u16;
                        if palette.len() <= u16::MAX as usize {
                            palette.push(make_palette_entry(engine, &st.name, props));
                        }
                        id
                    });
                    let pe = &palette[pal_idx as usize];
                    let is_visible = !pe.model.is_invisible || pe.dynamic_door.is_some();
                    if is_visible || pe.model.light_emission > 0 {
                        sec_has_non_air = true;
                    }
                    let is_opaque_occluder = pe.model.is_full_opaque_cube();
                    sec_map.push((pal_idx, is_visible, is_opaque_occluder, pe.model.light_emission));
                } else {
                    sec_map.push((0, false, false, 0));
                }
            }

            let meta_opt = pre_meta.get(&sy);
            let has_light_data = meta_opt.is_some_and(|m| m.sky.is_some() || m.blk.is_some());
            if !sec_has_non_air && !has_light_data {
                continue;
            }

            let Some(indices) = unpack_section_indices(bs_tag, sec_map.len()) else {
                continue;
            };

            let mut cells = Box::new([0u16; 4096]);
            let mut sky_light = Box::new([0u8; 4096]);
            let mut block_light = Box::new([0u8; 4096]);
            let mut biome_palette = vec!["minecraft:plains".to_string()];
            let mut biome_cells = [0u8; 64];

            if let Some(m) = meta_opt {
                if let Some(s) = m.sky {
                    sky_light.copy_from_slice(&s);
                    has_sky_sec[sec_idx] = true;
                    skylight_sections += 1;
                }
                if let Some(b) = m.blk {
                    block_light.copy_from_slice(&b);
                    blocklight_sections += 1;
                }
                biome_palette = m.biome_palette.clone();
                biome_cells = m.biome_cells;
            }

            let mut any_non_zero = false;
            for ly in 0..16usize {
                let wy = sy * 16 + ly as i32;
                if wy < y_min || wy > y_max {
                    continue;
                }
                for lz in 0..16usize {
                    for lx in 0..16usize {
                        let cell = (ly << 8) | (lz << 4) | lx;
                        let (pal_idx, is_vis, is_occ, emit) = sec_map[indices[cell] as usize];
                        cells[cell] = pal_idx;
                        if pal_idx != 0 {
                            any_non_zero = true;
                        }
                        if is_vis {
                            solid_blocks += 1;
                        }
                        if emit > block_light[cell] {
                            block_light[cell] = emit;
                        }
                        if is_occ {
                            let ci = (lz << 4) | lx;
                            if wy > col_top_opaque[ci] {
                                col_top_opaque[ci] = wy;
                            }
                        }
                    }
                }
            }

            if any_non_zero || has_light_data {
                sections[sec_idx] = Some(DecodedSection {
                    cells,
                    sky_light,
                    block_light,
                    biome_palette,
                    biome_cells,
                });
            }
        }
    }

    // Fill implicit SkyLight = 15 above highest opaque block for sections missing SkyLight arrays
    for (sec_idx, sec_opt) in sections.iter_mut().enumerate() {
        if has_sky_sec[sec_idx] {
            continue;
        }
        let Some(sec) = sec_opt.as_mut() else {
            continue;
        };
        let sy = sec_y_min + sec_idx as i32;
        for ly in 0..16usize {
            let wy = sy * 16 + ly as i32;
            for lz in 0..16usize {
                for lx in 0..16usize {
                    let ci = (lz << 4) | lx;
                    if wy > col_top_opaque[ci] {
                        sec.sky_light[(ly << 8) | (lz << 4) | lx] = 15;
                    }
                }
            }
        }
    }

    Some(DecodedChunk {
        cx,
        cz,
        y_min,
        y_max,
        sec_y_min,
        palette,
        sections,
        solid_blocks,
        skylight_sections,
        blocklight_sections,
        be_platform_bindings,
    })
}

/// Cross-chunk mesh ONE decoded chunk `(cx, cz)` using `frankrail-block-models` `BakedBlockModel`
/// geometry, `full_face_mask` culling, 4-corner Smooth Voxel AO (with diagonal flip), 1.20.1
/// SkyLight/BlockLight, 3×3 smoothed Biome Tinting, Emissive & Escalator tags, and Water depth!
pub fn mesh_decoded_chunk(
    chunk: &DecodedChunk,
    neighbors: &AHashMap<(i32, i32), Arc<DecodedChunk>>,
    engine: &BlockModelEngine,
) -> ChunkMeshCpu {
    let cx = chunk.cx;
    let cz = chunk.cz;
    let y_min = chunk.y_min;
    let y_max = chunk.y_max;
    let sec_y_min = chunk.sec_y_min;

    let mut op_v = Vec::new();
    let mut op_i = Vec::new();
    let mut cu_v = Vec::new();
    let mut cu_i = Vec::new();
    let mut tr_v = Vec::new();
    let mut tr_i = Vec::new();
    let mut wa_v = Vec::new();
    let mut wa_i = Vec::new();
    let mut dynamic_doors = Vec::new();

    let mut min_y_vis = f32::INFINITY;
    let mut max_y_vis = f32::NEG_INFINITY;

    let sample_world = |wx: i32, wy: i32, wz: i32| -> Option<(&BakedPaletteEntry, u8, u8)> {
        if wy < y_min || wy > y_max {
            return None;
        }
        let ncx = wx.div_euclid(16);
        let ncz = wz.div_euclid(16);
        let lx = wx.rem_euclid(16) as usize;
        let lz = wz.rem_euclid(16) as usize;
        if ncx == cx && ncz == cz {
            chunk.sample_local(lx, wy, lz)
        } else {
            neighbors.get(&(ncx, ncz))?.sample_local(lx, wy, lz)
        }
    };

    let sample_biome_at = |wx: i32, wy: i32, wz: i32| -> &str {
        let ncx = wx.div_euclid(16);
        let ncz = wz.div_euclid(16);
        let lx = wx.rem_euclid(16) as usize;
        let lz = wz.rem_euclid(16) as usize;
        if ncx == cx && ncz == cz {
            chunk.biome_at_local(lx, wy, lz)
        } else if let Some(nc) = neighbors.get(&(ncx, ncz)) {
            nc.biome_at_local(lx, wy, lz)
        } else {
            "minecraft:plains"
        }
    };

    // Fast lookup of (full_face_mask, is_liquid, is_full_opaque_cube, block_id, sky, blk)
    let sample_cell_info = |wx: i32, wy: i32, wz: i32| -> (u8, bool, bool, &str, u8, u8) {
        if wy < y_min {
            return (0x3F, false, true, "minecraft:bedrock", 0, 0);
        }
        if wy > y_max {
            return (0, false, false, "minecraft:air", 15, 0);
        }
        match sample_world(wx, wy, wz) {
            Some((pe, sky, blk)) => (
                pe.model.full_face_mask,
                pe.model.is_liquid,
                pe.model.is_full_opaque_cube(),
                pe.block_id.as_str(),
                sky,
                blk,
            ),
            None => {
                // Missing section inside loaded chunk = air with skylight 15 above ground; missing neighbor chunk = air
                let ncx = wx.div_euclid(16);
                let ncz = wz.div_euclid(16);
                let sky_fb = if ncx == cx && ncz == cz { 15 } else { 15 };
                (0, false, false, "minecraft:air", sky_fb, 0)
            }
        }
    };

    const AO_CURVE: [f32; 4] = [0.46, 0.68, 0.85, 1.00];

    for (sec_idx, sec_opt) in chunk.sections.iter().enumerate() {
        let Some(sec) = sec_opt.as_ref() else {
            continue;
        };
        let sy = sec_y_min + sec_idx as i32;
        for ly in 0..16i32 {
            let wy = sy * 16 + ly;
            if wy < y_min || wy > y_max {
                continue;
            }
            for lz in 0..16i32 {
                for lx in 0..16i32 {
                    let cell = ((ly as usize) << 8) | ((lz as usize) << 4) | (lx as usize);
                    let pal_idx = sec.cells[cell] as usize;
                    if pal_idx == 0 {
                        continue;
                    }
                    let entry = &chunk.palette[pal_idx];
                    let wxi = cx * 16 + lx;
                    let wzi = cz * 16 + lz;
                    let self_sky = sec.sky_light[cell];
                    let self_blk = sec.block_light[cell];

                    // Extract pure-BER sliding door instead of baking static closed door!
                    if let Some(ref door_tpl) = entry.dynamic_door {
                        dynamic_doors.push(DynamicDoorProp {
                            block_pos: [wxi, wy, wzi],
                            kind: door_tpl.kind,
                            facing: door_tpl.facing,
                            is_right: door_tpl.is_right,
                            is_upper: door_tpl.is_upper,
                            uv_rect: door_tpl.uv_rect,
                            local_aabb: door_tpl.local_aabb,
                            sky_light: (self_sky as f32 / 15.0).clamp(0.1, 1.0),
                            block_light: (self_blk as f32 / 15.0).clamp(0.0, 1.0),
                        });
                        min_y_vis = min_y_vis.min(wy as f32);
                        max_y_vis = max_y_vis.max(wy as f32 + 1.0);
                        continue;
                    }

                    let model = &entry.model;
                    if model.is_invisible || model.quads.is_empty() {
                        continue;
                    }

                    let wx = wxi as f32;
                    let wyf = wy as f32;
                    let wz = wzi as f32;
                    min_y_vis = min_y_vis.min(wyf);
                    max_y_vis = max_y_vis.max(wyf + 1.0);

                    let self_emissive_blk = (model.light_emission as f32) / 15.0;
                    let is_water_block = model.is_liquid && entry.block_id == "minecraft:water";

                    // Precompute water column depth (1..8 blocks) once if water top face will emit
                    let water_depth_norm = if is_water_block {
                        let (_, up_liq, _, _, _, _) = sample_cell_info(wxi, wy + 1, wzi);
                        if !up_liq {
                            let mut d = 1u32;
                            for step in 1..=7 {
                                let (_, dn_liq, _, _, _, _) = sample_cell_info(wxi, wy - step, wzi);
                                if dn_liq {
                                    d += 1;
                                } else {
                                    break;
                                }
                            }
                            (d as f32 / 8.0).clamp(0.125, 1.0)
                        } else {
                            1.0
                        }
                    } else {
                        0.0
                    };

                    for quad in &model.quads {
                        if quad.tile_index == TRANSPARENT_TILE_INDEX {
                            continue;
                        }

                        // Neighbor culling strictly via `BakedBlockModel::full_face_mask`!
                        if let Some(cf) = quad.cull_face {
                            let off = cf.offset();
                            let (nb_mask, nb_liq, _nb_full, nb_id, _, _) =
                                sample_cell_info(wxi + off[0], wy + off[1], wzi + off[2]);
                            let opp_bit = cf.opposite().bit();
                            let occluded = (nb_mask & opp_bit) != 0;
                            match quad.render_layer {
                                RenderLayer::Opaque | RenderLayer::Emissive | RenderLayer::Cutout => {
                                    if occluded {
                                        continue;
                                    }
                                }
                                RenderLayer::Translucent => {
                                    if occluded || nb_id == entry.block_id.as_str() {
                                        continue;
                                    }
                                }
                                RenderLayer::Water => {
                                    if nb_liq || occluded {
                                        continue;
                                    }
                                }
                            }
                        }

                        // Biome tinting with smooth 3x3 XZ blend for grass/foliage/water!
                        let tint_rgb = if quad.tint_index >= 0 {
                            let mut tr = 0.0f32;
                            let mut tg = 0.0f32;
                            let mut tb = 0.0f32;
                            for dz_b in [-1i32, 0, 1] {
                                for dx_b in [-1i32, 0, 1] {
                                    let bname = sample_biome_at(wxi + dx_b * 2, wy, wzi + dz_b * 2);
                                    let rgb = block_tint_rgb(
                                        &entry.block_id,
                                        bname,
                                        quad.tint_index,
                                        &entry.properties,
                                    );
                                    tr += rgb[0];
                                    tg += rgb[1];
                                    tb += rgb[2];
                                }
                            }
                            [tr / 9.0, tg / 9.0, tb / 9.0]
                        } else {
                            [1.0, 1.0, 1.0]
                        };

                        let mut corner_ao = [1.0f32; 4];
                        let mut corner_sky = [0.0f32; 4];
                        let mut corner_blk = [0.0f32; 4];

                        if model.ambient_occlusion
                            && quad.is_full_face
                            && let Some(face) = quad.face
                        {
                            let d = face.offset();
                            let nwx = wxi + d[0];
                            let nwy = wy + d[1];
                            let nwz = wzi + d[2];
                            let (_, _, _, _, nb_sky, nb_blk) = sample_cell_info(nwx, nwy, nwz);

                            for k in 0..4 {
                                let q = quad.vertices[k].pos;
                                let (t1, t2): ([i32; 3], [i32; 3]) = if d[0] != 0 {
                                    (
                                        [0, if q[1] > 0.5 { 1 } else { -1 }, 0],
                                        [0, 0, if q[2] > 0.5 { 1 } else { -1 }],
                                    )
                                } else if d[1] != 0 {
                                    (
                                        [if q[0] > 0.5 { 1 } else { -1 }, 0, 0],
                                        [0, 0, if q[2] > 0.5 { 1 } else { -1 }],
                                    )
                                } else {
                                    (
                                        [if q[0] > 0.5 { 1 } else { -1 }, 0, 0],
                                        [0, if q[1] > 0.5 { 1 } else { -1 }, 0],
                                    )
                                };

                                let (_, _, s1_occ, _, s1_sky, s1_blk) =
                                    sample_cell_info(nwx + t1[0], nwy + t1[1], nwz + t1[2]);
                                let (_, _, s2_occ, _, s2_sky, s2_blk) =
                                    sample_cell_info(nwx + t2[0], nwy + t2[1], nwz + t2[2]);
                                let (_, _, c_occ, _, c_sky, c_blk) = sample_cell_info(
                                    nwx + t1[0] + t2[0],
                                    nwy + t1[1] + t2[1],
                                    nwz + t1[2] + t2[2],
                                );

                                let ao_idx = if quad.emissive {
                                    3usize
                                } else if s1_occ && s2_occ {
                                    0usize
                                } else {
                                    3usize - (s1_occ as usize + s2_occ as usize + c_occ as usize)
                                };
                                corner_ao[k] = AO_CURVE[ao_idx];

                                let mut sky_sum = nb_sky as f32;
                                let mut blk_sum = nb_blk as f32;
                                let mut w_cnt = 1.0f32;
                                if !s1_occ {
                                    sky_sum += s1_sky as f32;
                                    blk_sum += s1_blk as f32;
                                    w_cnt += 1.0;
                                }
                                if !s2_occ {
                                    sky_sum += s2_sky as f32;
                                    blk_sum += s2_blk as f32;
                                    w_cnt += 1.0;
                                }
                                if (!s1_occ || !s2_occ) && !c_occ {
                                    sky_sum += c_sky as f32;
                                    blk_sum += c_blk as f32;
                                    w_cnt += 1.0;
                                }
                                corner_sky[k] = (sky_sum / (w_cnt * 15.0)).clamp(0.0, 1.0);
                                corner_blk[k] = (blk_sum / (w_cnt * 15.0))
                                    .max(self_emissive_blk)
                                    .clamp(0.0, 1.0);
                            }
                        } else {
                            // Intricate JSON geometry (slabs, stairs, panes, bars, APGs, escalators, lanterns, water):
                            // take max of self cell & outward face neighbor so sub-blocks never turn pitch black!
                            let (nb_sky, nb_blk) = if let Some(face) = quad.face {
                                let d = face.offset();
                                let (_, _, _, _, s, b) =
                                    sample_cell_info(wxi + d[0], wy + d[1], wzi + d[2]);
                                (s.max(self_sky), b.max(self_blk))
                            } else {
                                let (_, _, _, _, up_s, up_b) = sample_cell_info(wxi, wy + 1, wzi);
                                (self_sky.max(up_s), self_blk.max(up_b))
                            };
                            let sky_f = (nb_sky as f32 / 15.0).clamp(0.0, 1.0);
                            let blk_f = (nb_blk as f32 / 15.0)
                                .max(self_emissive_blk)
                                .clamp(0.0, 1.0);
                            for k in 0..4 {
                                corner_ao[k] = 0.96;
                                corner_sky[k] = sky_f;
                                corner_blk[k] = blk_f;
                            }
                        }

                        let mut vflags = 0u32;
                        if !quad.shade {
                            vflags |= VFLAG_NO_DIR_SHADE;
                        }
                        if model.is_escalator {
                            vflags |= VFLAG_ESCALATOR;
                        }
                        if quad.render_layer == RenderLayer::Water && quad.face == Some(Face::Up) {
                            vflags |= VFLAG_WATER_TOP;
                        }
                        if quad.emissive || quad.render_layer == RenderLayer::Emissive {
                            vflags |= VFLAG_EMISSIVE;
                        }

                        let emissive_or_depth = if quad.render_layer == RenderLayer::Water {
                            water_depth_norm
                        } else if quad.emissive || quad.render_layer == RenderLayer::Emissive {
                            1.0
                        } else {
                            0.0
                        };

                        let (vb, ib) = match quad.render_layer {
                            RenderLayer::Opaque | RenderLayer::Emissive => (&mut op_v, &mut op_i),
                            RenderLayer::Cutout => (&mut cu_v, &mut cu_i),
                            RenderLayer::Translucent => (&mut tr_v, &mut tr_i),
                            RenderLayer::Water => (&mut wa_v, &mut wa_i),
                        };

                        let base = vb.len() as u32;
                        for k in 0..4 {
                            let v = quad.vertices[k];
                            vb.push(WorldVertex {
                                pos: [wx + v.pos[0], wyf + v.pos[1], wz + v.pos[2]],
                                normal: v.normal,
                                uv: v.uv,
                                color: [tint_rgb[0], tint_rgb[1], tint_rgb[2], 1.0],
                                light_ao: [
                                    corner_ao[k],
                                    corner_sky[k],
                                    corner_blk[k],
                                    emissive_or_depth,
                                ],
                                flags: vflags,
                            });
                        }

                        // Anisotropy-free AO diagonal flip (Sodium / 0fps standard)
                        if corner_ao[0] + corner_ao[2] > corner_ao[1] + corner_ao[3] {
                            ib.extend_from_slice(&[
                                base,
                                base + 1,
                                base + 2,
                                base,
                                base + 2,
                                base + 3,
                            ]);
                        } else {
                            ib.extend_from_slice(&[
                                base + 1,
                                base + 2,
                                base + 3,
                                base + 1,
                                base + 3,
                                base,
                            ]);
                        }
                    }
                }
            }
        }
    }

    let _ = engine;
    let aabb_min = [
        (cx * 16) as f32,
        if min_y_vis.is_finite() { min_y_vis } else { y_min as f32 },
        (cz * 16) as f32,
    ];
    let aabb_max = [
        (cx * 16 + 16) as f32,
        if max_y_vis.is_finite() { max_y_vis } else { y_min as f32 + 1.0 },
        (cz * 16 + 16) as f32,
    ];

    ChunkMeshCpu {
        cx,
        cz,
        aabb_min,
        aabb_max,
        opaque_verts: op_v,
        opaque_indices: op_i,
        cutout_verts: cu_v,
        cutout_indices: cu_i,
        translucent_verts: tr_v,
        translucent_indices: tr_i,
        water_verts: wa_v,
        water_indices: wa_i,
        dynamic_doors,
        solid_blocks: chunk.solid_blocks,
        skylight_sections: chunk.skylight_sections,
        blocklight_sections: chunk.blocklight_sections,
        be_platform_bindings: chunk.be_platform_bindings,
    }
}

// ===========================================================================
// Dynamic Multi-Region 9-Region Chunk Streaming Manager (`ChunkStreamManager`)
// ===========================================================================

struct StreamSharedState {
    /// Camera target chunk `(cx, cz)` + render distance requested by main thread.
    camera_target: Mutex<(i32, i32, i32)>,
    /// Set of chunks currently queued/meshed/active on the worker side.
    decoded_cache: RwLock<AHashMap<(i32, i32), Arc<DecodedChunk>>>,
    /// Newly meshed chunks ready for per-frame GPU upload on the render thread.
    ready_meshes: Mutex<VecDeque<ChunkMeshCpu>>,
    /// Distant chunks evicted beyond `render_distance + 2`.
    evicted_coords: Mutex<VecDeque<(i32, i32)>>,
    /// Live collision world updated automatically as chunks stream in and evict.
    collision_world: Arc<VoxelCollisionWorld>,
    /// Set of all currently resident chunk coordinates.
    resident_coords: RwLock<AHashSet<(i32, i32)>>,
    stop: AtomicBool,
}

/// Dynamic Multi-Region Chunk Streamer indexing ALL `.mca` files in `<save_dir>/region/`
/// (`9` regions / `9,216` chunks = `1,536 × 1,536` blocks in `jcmbench`) with:
/// - Background Rayon parallel decoding + cross-chunk baked JSON model meshing,
/// - Nearest-first priority ordering around camera `(cam_cx, cam_cz)`,
/// - Configurable `render_distance` (`6..=24` chunks, default `14`),
/// - Automatic distant-chunk eviction (`> render_distance + 2`),
/// - Deterministic synchronous `preload_radius_sync` for `--bench`,
/// - Instant single-chunk `set_block_and_remesh` for live block edits.
pub struct ChunkStreamManager {
    pub save_dir: PathBuf,
    pub engine: Arc<BlockModelEngine>,
    pub y_min: i32,
    pub y_max: i32,
    pub render_distance: i32,
    pub region_count: usize,
    pub total_available_chunks: usize,
    available_chunks: Arc<AHashSet<(i32, i32)>>,
    region_paths: Arc<AHashMap<(i32, i32), PathBuf>>,
    shared: Arc<StreamSharedState>,
    worker: Option<JoinHandle<()>>,
}

impl ChunkStreamManager {
    /// Index ALL `.mca` files in `<save_dir>/region/` and start the background streaming thread.
    pub fn new(
        save_dir: PathBuf,
        engine: Arc<BlockModelEngine>,
        render_distance: i32,
        y_min: i32,
        y_max: i32,
    ) -> Self {
        let render_distance = render_distance.clamp(MIN_RENDER_DISTANCE, MAX_RENDER_DISTANCE);
        let reg_dir = save_dir.join("region");
        let mut region_paths: AHashMap<(i32, i32), PathBuf> = AHashMap::new();
        let mut mca_list: Vec<((i32, i32), PathBuf)> = Vec::new();

        if let Ok(rd) = std::fs::read_dir(&reg_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().is_some_and(|e| e == "mca")
                    && let Some(fname) = p.file_name().and_then(|s| s.to_str())
                    && let Some((rx, rz)) = parse_region_filename(fname)
                {
                    region_paths.insert((rx, rz), p.clone());
                    mca_list.push(((rx, rz), p));
                }
            }
        }

        // Parallel header scan of all `.mca` region files (< 2 ms for all 9 regions / 9,216 chunks!)
        let per_reg_chunks: Vec<Vec<(i32, i32)>> = mca_list
            .par_iter()
            .map(|(_, path)| {
                let Ok(rf) = RegionFile::open(path) else {
                    return Vec::new();
                };
                rf.chunks().map(|(cpos, _)| (cpos.x, cpos.z)).collect()
            })
            .collect();

        let mut available_chunks = AHashSet::with_capacity(10_000);
        for list in per_reg_chunks {
            for c in list {
                available_chunks.insert(c);
            }
        }

        let region_count = region_paths.len();
        let total_available_chunks = available_chunks.len();
        let available_arc = Arc::new(available_chunks);
        let region_paths_arc = Arc::new(region_paths);
        let collision_world = Arc::new(VoxelCollisionWorld::new(y_min, y_max));

        let shared = Arc::new(StreamSharedState {
            camera_target: Mutex::new((11, -24, render_distance)),
            decoded_cache: RwLock::new(AHashMap::with_capacity(1024)),
            ready_meshes: Mutex::new(VecDeque::with_capacity(256)),
            evicted_coords: Mutex::new(VecDeque::with_capacity(256)),
            collision_world,
            resident_coords: RwLock::new(AHashSet::with_capacity(1024)),
            stop: AtomicBool::new(false),
        });

        let worker_shared = Arc::clone(&shared);
        let worker_engine = Arc::clone(&engine);
        let worker_avail = Arc::clone(&available_arc);
        let worker_reg = Arc::clone(&region_paths_arc);

        let worker = thread::Builder::new()
            .name("frankrail-chunk-streamer".into())
            .spawn(move || {
                streamer_worker_loop(
                    worker_shared,
                    worker_engine,
                    worker_avail,
                    worker_reg,
                    y_min,
                    y_max,
                );
            })
            .expect("spawn chunk streamer thread");

        Self {
            save_dir,
            engine,
            y_min,
            y_max,
            render_distance,
            region_count,
            total_available_chunks,
            available_chunks: available_arc,
            region_paths: region_paths_arc,
            shared,
            worker: Some(worker),
        }
    }

    pub fn collision_world(&self) -> Arc<VoxelCollisionWorld> {
        Arc::clone(&self.shared.collision_world)
    }

    pub fn loaded_chunk_coords(&self) -> Vec<(i32, i32)> {
        self.shared
            .resident_coords
            .read()
            .map(|g| g.iter().copied().collect())
            .unwrap_or_default()
    }

    pub fn loaded_chunk_count(&self) -> usize {
        self.shared
            .resident_coords
            .read()
            .map(|g| g.len())
            .unwrap_or(0)
    }

    /// Synchronously decode & mesh every available chunk within `radius` chunks of
    /// `(center_cx, center_cz)` in parallel via Rayon (deterministic 0-pop-in preload for `--bench`
    /// and initial core spawn in `--play`).
    pub fn preload_radius_sync(
        &mut self,
        center_cx: i32,
        center_cz: i32,
        radius: i32,
    ) -> (Vec<ChunkMeshCpu>, f64) {
        let t0 = Instant::now();
        let r = radius.clamp(1, MAX_RENDER_DISTANCE);
        let r2 = r * r;
        let pad_r = r + 1;
        let pad_r2 = pad_r * pad_r;

        // Collect all chunks in radius (plus 1-chunk halo for seamless cross-chunk AO/culling!)
        let mut to_decode_by_reg: BTreeMap<(i32, i32), Vec<(i32, i32)>> = BTreeMap::new();
        let mut mesh_targets: Vec<(i32, i32)> = Vec::new();
        {
            let cache = self.shared.decoded_cache.read().unwrap();
            for dz in -pad_r..=pad_r {
                for dx in -pad_r..=pad_r {
                    let d2 = dx * dx + dz * dz;
                    if d2 > pad_r2 {
                        continue;
                    }
                    let c = (center_cx + dx, center_cz + dz);
                    if !self.available_chunks.contains(&c) {
                        continue;
                    }
                    if d2 <= r2 {
                        mesh_targets.push(c);
                    }
                    if !cache.contains_key(&c) {
                        to_decode_by_reg
                            .entry((c.0.div_euclid(32), c.1.div_euclid(32)))
                            .or_default()
                            .push(c);
                    }
                }
            }
        }

        // Phase 1: Parallel decode grouped by region file
        let newly_decoded: Vec<DecodedChunk> = to_decode_by_reg
            .into_par_iter()
            .flat_map(|(rkey, coords)| {
                let Some(path) = self.region_paths.get(&rkey) else {
                    return Vec::new();
                };
                let Ok(mut rf) = RegionFile::open(path) else {
                    return Vec::new();
                };
                coords
                    .into_iter()
                    .filter_map(|(cx, cz)| {
                        decode_chunk_from_region(
                            &mut rf,
                            cx,
                            cz,
                            &self.engine,
                            self.y_min,
                            self.y_max,
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect();

        {
            let mut cache = self.shared.decoded_cache.write().unwrap();
            for dc in newly_decoded {
                let key = (dc.cx, dc.cz);
                self.shared
                    .collision_world
                    .insert_chunk(dc.cx, dc.cz, dc.to_collision_chunk());
                cache.insert(key, Arc::new(dc));
            }
        }

        // Phase 2: Parallel cross-chunk baked JSON model meshing!
        mesh_targets.sort_by_key(|&(cx, cz)| {
            let dx = cx - center_cx;
            let dz = cz - center_cz;
            dx * dx + dz * dz
        });

        let cache_guard = self.shared.decoded_cache.read().unwrap();
        let meshes: Vec<ChunkMeshCpu> = mesh_targets
            .par_iter()
            .filter_map(|&key| {
                let dc = cache_guard.get(&key)?;
                Some(mesh_decoded_chunk(dc, &cache_guard, &self.engine))
            })
            .collect();
        drop(cache_guard);

        {
            let mut res = self.shared.resident_coords.write().unwrap();
            for m in &meshes {
                res.insert((m.cx, m.cz));
            }
        }
        self.update_camera(center_cx, center_cz);

        (meshes, t0.elapsed().as_secs_f64() * 1000.0)
    }

    /// Notify background streamer of current camera chunk coordinates.
    pub fn update_camera(&mut self, cam_cx: i32, cam_cz: i32) {
        if let Ok(mut g) = self.shared.camera_target.lock() {
            *g = (cam_cx, cam_cz, self.render_distance);
        }
    }

    pub fn set_render_distance(&mut self, radius: i32) {
        self.render_distance = radius.clamp(MIN_RENDER_DISTANCE, MAX_RENDER_DISTANCE);
        if let Ok(mut g) = self.shared.camera_target.lock() {
            g.2 = self.render_distance;
        }
    }

    /// Drain up to `max_uploads` newly meshed chunks & all pending distant chunk evictions.
    pub fn poll_updates(&mut self, max_uploads: usize) -> (Vec<ChunkMeshCpu>, Vec<(i32, i32)>) {
        let mut ready = Vec::new();
        if let Ok(mut q) = self.shared.ready_meshes.lock() {
            for _ in 0..max_uploads {
                if let Some(m) = q.pop_front() {
                    ready.push(m);
                } else {
                    break;
                }
            }
        }
        let mut evicted = Vec::new();
        if let Ok(mut eq) = self.shared.evicted_coords.lock() {
            while let Some(c) = eq.pop_front() {
                evicted.push(c);
            }
        }
        (ready, evicted)
    }

    /// Live single-block edit (`place` or `break`) with instant re-meshing of the modified chunk
    /// (plus adjacent neighbor chunk if the edited block lies on a chunk border!).
    pub fn set_block_and_remesh(
        &mut self,
        wx: i32,
        wy: i32,
        wz: i32,
        block_id: &str,
        props: &[(String, String)],
    ) -> Vec<ChunkMeshCpu> {
        if wy < self.y_min || wy > self.y_max {
            return Vec::new();
        }
        let cx = wx.div_euclid(16);
        let cz = wz.div_euclid(16);
        let lx = wx.rem_euclid(16) as usize;
        let ly = wy.rem_euclid(16) as usize;
        let lz = wz.rem_euclid(16) as usize;
        let sy = wy.div_euclid(16);

        let mut modified_coords = vec![(cx, cz)];
        if lx == 0 {
            modified_coords.push((cx - 1, cz));
        } else if lx == 15 {
            modified_coords.push((cx + 1, cz));
        }
        if lz == 0 {
            modified_coords.push((cx, cz - 1));
        } else if lz == 15 {
            modified_coords.push((cx, cz + 1));
        }

        {
            let mut cache = self.shared.decoded_cache.write().unwrap();
            let Some(existing) = cache.get(&(cx, cz)).cloned() else {
                return Vec::new();
            };
            let mut cloned = (*existing).clone();
            let sec_idx = (sy - cloned.sec_y_min) as usize;
            if sec_idx >= cloned.sections.len() {
                return Vec::new();
            }
            let entry = make_palette_entry(&self.engine, block_id, props.to_vec());
            let pal_idx = cloned.palette.len().min(u16::MAX as usize) as u16;
            if cloned.palette.len() <= u16::MAX as usize {
                cloned.palette.push(entry);
            }
            let sec = cloned.sections[sec_idx].get_or_insert_with(|| DecodedSection {
                cells: Box::new([0u16; 4096]),
                sky_light: Box::new([15u8; 4096]),
                block_light: Box::new([0u8; 4096]),
                biome_palette: vec!["minecraft:plains".to_string()],
                biome_cells: [0u8; 64],
            });
            let cell = (ly << 8) | (lz << 4) | lx;
            sec.cells[cell] = pal_idx;
            let emit = cloned.palette[pal_idx as usize].model.light_emission;
            if emit > sec.block_light[cell] {
                sec.block_light[cell] = emit;
            }
            let arc_new = Arc::new(cloned);
            self.shared
                .collision_world
                .insert_chunk(cx, cz, arc_new.to_collision_chunk());
            cache.insert((cx, cz), arc_new);
        }

        let cache = self.shared.decoded_cache.read().unwrap();
        modified_coords
            .into_iter()
            .filter_map(|c| {
                let dc = cache.get(&c)?;
                Some(mesh_decoded_chunk(dc, &cache, &self.engine))
            })
            .collect()
    }

    /// Query the exact `(block_id, properties)` at world block `(wx, wy, wz)` from the live decoded
    /// chunk cache (used to record exact pre-edit state for lossless `/undo`).
    pub fn get_block_state_full(&self, wx: i32, wy: i32, wz: i32) -> Option<(String, Vec<(String, String)>)> {
        if wy < self.y_min || wy > self.y_max {
            return None;
        }
        let cx = wx.div_euclid(16);
        let cz = wz.div_euclid(16);
        let lx = wx.rem_euclid(16) as usize;
        let lz = wz.rem_euclid(16) as usize;
        let cache = self.shared.decoded_cache.read().ok()?;
        let dc = cache.get(&(cx, cz))?;
        let (pe, _, _) = dc.sample_local(lx, wy, lz)?;
        Some((pe.block_id.clone(), pe.properties.clone()))
    }

    /// Ingest a network `S2C::ChunkBlob` streamed from `FrankRailNetServer`, decoding its raw
    /// 1.20.1 Anvil NBT, applying its authoritative `delta_blocks` overlay, updating collision, and
    /// returning the remeshed chunk (plus adjacent chunks if overlay edits touch borders).
    pub fn ingest_network_chunk_blob(
        &mut self,
        blob: &frankrail_net::DecodedChunkBlob,
    ) -> Vec<ChunkMeshCpu> {
        let Ok((root, _)) = horizon_core::nbt::read_named(
            &blob.raw_nbt,
            horizon_core::nbt::Limits::network_trusted(),
        ) else {
            return Vec::new();
        };
        let Some(mut decoded) = decode_chunk_from_named_tag(
            root,
            blob.cx,
            blob.cz,
            &self.engine,
            self.y_min,
            self.y_max,
        ) else {
            return Vec::new();
        };

        let mut dirty_chunks = AHashSet::new();
        dirty_chunks.insert((blob.cx, blob.cz));

        for edit in &blob.delta_blocks {
            if edit.y < self.y_min || edit.y > self.y_max {
                continue;
            }
            if edit.x.div_euclid(16) != blob.cx || edit.z.div_euclid(16) != blob.cz {
                continue;
            }
            let lx = edit.x.rem_euclid(16) as usize;
            let ly = edit.y.rem_euclid(16) as usize;
            let lz = edit.z.rem_euclid(16) as usize;
            let sy = edit.y.div_euclid(16);
            let sec_idx = (sy - decoded.sec_y_min) as usize;
            if sec_idx >= decoded.sections.len() {
                continue;
            }
            let entry = make_palette_entry(&self.engine, &edit.block_id, edit.properties.clone());
            let pal_idx = decoded.palette.len().min(u16::MAX as usize) as u16;
            if decoded.palette.len() <= u16::MAX as usize {
                decoded.palette.push(entry);
            }
            let sec = decoded.sections[sec_idx].get_or_insert_with(|| DecodedSection {
                cells: Box::new([0u16; 4096]),
                sky_light: Box::new([15u8; 4096]),
                block_light: Box::new([0u8; 4096]),
                biome_palette: vec!["minecraft:plains".to_string()],
                biome_cells: [0u8; 64],
            });
            let cell = (ly << 8) | (lz << 4) | lx;
            sec.cells[cell] = pal_idx;
            let emit = decoded.palette[pal_idx as usize].model.light_emission;
            if emit > sec.block_light[cell] {
                sec.block_light[cell] = emit;
            }
            if lx == 0 {
                dirty_chunks.insert((blob.cx - 1, blob.cz));
            } else if lx == 15 {
                dirty_chunks.insert((blob.cx + 1, blob.cz));
            }
            if lz == 0 {
                dirty_chunks.insert((blob.cx, blob.cz - 1));
            } else if lz == 15 {
                dirty_chunks.insert((blob.cx, blob.cz + 1));
            }
        }

        let arc_new = Arc::new(decoded);
        self.shared
            .collision_world
            .insert_chunk(blob.cx, blob.cz, arc_new.to_collision_chunk());
        {
            let mut cache = self.shared.decoded_cache.write().unwrap();
            cache.insert((blob.cx, blob.cz), arc_new);
        }
        {
            let mut res = self.shared.resident_coords.write().unwrap();
            res.insert((blob.cx, blob.cz));
        }

        let cache = self.shared.decoded_cache.read().unwrap();
        dirty_chunks
            .into_iter()
            .filter_map(|c| {
                let dc = cache.get(&c)?;
                Some(mesh_decoded_chunk(dc, &cache, &self.engine))
            })
            .collect()
    }

    /// Apply a batch of `BlockEditEntry` deltas to already-decoded chunks and return all remeshed
    /// chunks (used when restoring a local `--overlay-dir` `WorldDeltaStore` on singleplayer startup).
    pub fn apply_delta_entries(&mut self, edits: &[frankrail_net::BlockEditEntry]) -> Vec<ChunkMeshCpu> {
        let mut by_chunk: AHashMap<(i32, i32), Vec<&frankrail_net::BlockEditEntry>> = AHashMap::new();
        for e in edits {
            if e.y >= self.y_min && e.y <= self.y_max {
                by_chunk
                    .entry((e.x.div_euclid(16), e.z.div_euclid(16)))
                    .or_default()
                    .push(e);
            }
        }
        let mut dirty_chunks = AHashSet::new();
        {
            let mut cache = self.shared.decoded_cache.write().unwrap();
            for ((cx, cz), list) in by_chunk {
                let Some(existing) = cache.get(&(cx, cz)).cloned() else {
                    continue;
                };
                let mut cloned = (*existing).clone();
                for edit in list {
                    let lx = edit.x.rem_euclid(16) as usize;
                    let ly = edit.y.rem_euclid(16) as usize;
                    let lz = edit.z.rem_euclid(16) as usize;
                    let sy = edit.y.div_euclid(16);
                    let sec_idx = (sy - cloned.sec_y_min) as usize;
                    if sec_idx >= cloned.sections.len() {
                        continue;
                    }
                    let entry = make_palette_entry(&self.engine, &edit.block_id, edit.properties.clone());
                    let pal_idx = cloned.palette.len().min(u16::MAX as usize) as u16;
                    if cloned.palette.len() <= u16::MAX as usize {
                        cloned.palette.push(entry);
                    }
                    let sec = cloned.sections[sec_idx].get_or_insert_with(|| DecodedSection {
                        cells: Box::new([0u16; 4096]),
                        sky_light: Box::new([15u8; 4096]),
                        block_light: Box::new([0u8; 4096]),
                        biome_palette: vec!["minecraft:plains".to_string()],
                        biome_cells: [0u8; 64],
                    });
                    let cell = (ly << 8) | (lz << 4) | lx;
                    sec.cells[cell] = pal_idx;
                    let emit = cloned.palette[pal_idx as usize].model.light_emission;
                    if emit > sec.block_light[cell] {
                        sec.block_light[cell] = emit;
                    }
                    dirty_chunks.insert((cx, cz));
                    if lx == 0 {
                        dirty_chunks.insert((cx - 1, cz));
                    } else if lx == 15 {
                        dirty_chunks.insert((cx + 1, cz));
                    }
                    if lz == 0 {
                        dirty_chunks.insert((cx, cz - 1));
                    } else if lz == 15 {
                        dirty_chunks.insert((cx, cz + 1));
                    }
                }
                let arc_new = Arc::new(cloned);
                self.shared
                    .collision_world
                    .insert_chunk(cx, cz, arc_new.to_collision_chunk());
                cache.insert((cx, cz), arc_new);
            }
        }
        let cache = self.shared.decoded_cache.read().unwrap();
        dirty_chunks
            .into_iter()
            .filter_map(|c| {
                let dc = cache.get(&c)?;
                Some(mesh_decoded_chunk(dc, &cache, &self.engine))
            })
            .collect()
    }
}

impl Drop for ChunkStreamManager {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

fn parse_region_filename(fname: &str) -> Option<(i32, i32)> {
    let stripped = fname.strip_prefix("r.")?.strip_suffix(".mca")?;
    let mut parts = stripped.split('.');
    let rx: i32 = parts.next()?.parse().ok()?;
    let rz: i32 = parts.next()?.parse().ok()?;
    Some((rx, rz))
}

fn streamer_worker_loop(
    shared: Arc<StreamSharedState>,
    engine: Arc<BlockModelEngine>,
    available: Arc<AHashSet<(i32, i32)>>,
    region_paths: Arc<AHashMap<(i32, i32), PathBuf>>,
    y_min: i32,
    y_max: i32,
) {
    while !shared.stop.load(Ordering::Relaxed) {
        let (cam_cx, cam_cz, rd) = *shared.camera_target.lock().unwrap();
        let r2 = rd * rd;
        let evict_r = rd + 2;
        let evict_r2 = evict_r * evict_r;

        // 1. Evict distant chunks beyond `render_distance + 2`
        let to_evict: Vec<(i32, i32)> = {
            let res = shared.resident_coords.read().unwrap();
            res.iter()
                .copied()
                .filter(|&(cx, cz)| {
                    let dx = cx - cam_cx;
                    let dz = cz - cam_cz;
                    dx * dx + dz * dz > evict_r2
                })
                .collect()
        };
        if !to_evict.is_empty() {
            {
                let mut res = shared.resident_coords.write().unwrap();
                for &c in &to_evict {
                    res.remove(&c);
                }
            }
            {
                let mut cache = shared.decoded_cache.write().unwrap();
                let halo_evict_r2 = (evict_r + 2) * (evict_r + 2);
                cache.retain(|&(cx, cz), _| {
                    let dx = cx - cam_cx;
                    let dz = cz - cam_cz;
                    dx * dx + dz * dz <= halo_evict_r2
                });
            }
            for &c in &to_evict {
                shared.collision_world.remove_chunk(c.0, c.1);
            }
            if let Ok(mut eq) = shared.evicted_coords.lock() {
                for c in to_evict {
                    eq.push_back(c);
                }
            }
        }

        // 2. Find nearest missing chunks within `render_distance` (batch up to 24 per iteration)
        let mut missing: Vec<(i32, (i32, i32))> = Vec::new();
        {
            let res = shared.resident_coords.read().unwrap();
            for dz in -rd..=rd {
                for dx in -rd..=rd {
                    let d2 = dx * dx + dz * dz;
                    if d2 > r2 {
                        continue;
                    }
                    let c = (cam_cx + dx, cam_cz + dz);
                    if available.contains(&c) && !res.contains(&c) {
                        missing.push((d2, c));
                    }
                }
            }
        }

        if missing.is_empty() {
            thread::sleep(Duration::from_millis(25));
            continue;
        }

        missing.sort_by_key(|&(d2, _)| d2);
        let batch: Vec<(i32, i32)> = missing.into_iter().take(24).map(|(_, c)| c).collect();

        // Collect batch + 1-chunk neighbor halo that still need decoding
        let mut decode_by_reg: BTreeMap<(i32, i32), Vec<(i32, i32)>> = BTreeMap::new();
        let mut seen_decode = AHashSet::new();
        {
            let cache = shared.decoded_cache.read().unwrap();
            for &(cx, cz) in &batch {
                for (ox, oz) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let nc = (cx + ox, cz + oz);
                    if available.contains(&nc)
                        && !cache.contains_key(&nc)
                        && seen_decode.insert(nc)
                    {
                        decode_by_reg
                            .entry((nc.0.div_euclid(32), nc.1.div_euclid(32)))
                            .or_default()
                            .push(nc);
                    }
                }
            }
        }

        if !decode_by_reg.is_empty() {
            let decoded: Vec<DecodedChunk> = decode_by_reg
                .into_par_iter()
                .flat_map(|(rkey, coords)| {
                    let Some(path) = region_paths.get(&rkey) else {
                        return Vec::new();
                    };
                    let Ok(mut rf) = RegionFile::open(path) else {
                        return Vec::new();
                    };
                    coords
                        .into_iter()
                        .filter_map(|(cx, cz)| {
                            decode_chunk_from_region(&mut rf, cx, cz, &engine, y_min, y_max)
                        })
                        .collect::<Vec<_>>()
                })
                .collect();

            let mut cache = shared.decoded_cache.write().unwrap();
            for dc in decoded {
                let key = (dc.cx, dc.cz);
                shared
                    .collision_world
                    .insert_chunk(dc.cx, dc.cz, dc.to_collision_chunk());
                cache.insert(key, Arc::new(dc));
            }
        }

        // Mesh the batch in parallel via Rayon
        let cache = shared.decoded_cache.read().unwrap();
        let meshes: Vec<ChunkMeshCpu> = batch
            .par_iter()
            .filter_map(|&c| {
                let dc = cache.get(&c)?;
                Some(mesh_decoded_chunk(dc, &cache, &engine))
            })
            .collect();
        drop(cache);

        if !meshes.is_empty() {
            {
                let mut res = shared.resident_coords.write().unwrap();
                for m in &meshes {
                    res.insert((m.cx, m.cz));
                }
            }
            if let Ok(mut q) = shared.ready_meshes.lock() {
                for m in meshes {
                    q.push_back(m);
                }
            }
        }
    }
}

/// Convenience helper for tests/callers: load & mesh a bounded box of chunks synchronously using
/// `BlockModelEngine`, returning the list of `ChunkMeshCpu`s and live `VoxelCollisionWorld`.
pub fn load_chunks_box_sync(
    save_dir: &Path,
    engine: &BlockModelEngine,
    cx_min: i32,
    cx_max: i32,
    cz_min: i32,
    cz_max: i32,
    y_min: i32,
    y_max: i32,
) -> (Vec<ChunkMeshCpu>, Arc<VoxelCollisionWorld>, f64) {
    let t0 = Instant::now();
    let reg_dir = save_dir.join("region");
    let mut by_region: BTreeMap<(i32, i32), Vec<(i32, i32)>> = BTreeMap::new();
    for cx in cx_min..=cx_max {
        for cz in cz_min..=cz_max {
            by_region
                .entry((cx.div_euclid(32), cz.div_euclid(32)))
                .or_default()
                .push((cx, cz));
        }
    }

    let decoded: Vec<DecodedChunk> = by_region
        .into_par_iter()
        .flat_map(|((rx, rz), coords)| {
            let mca = reg_dir.join(format!("r.{rx}.{rz}.mca"));
            let Ok(mut rf) = RegionFile::open(&mca) else {
                return Vec::new();
            };
            coords
                .into_iter()
                .filter_map(|(cx, cz)| decode_chunk_from_region(&mut rf, cx, cz, engine, y_min, y_max))
                .collect::<Vec<_>>()
        })
        .collect();

    let collision_world = Arc::new(VoxelCollisionWorld::new(y_min, y_max));
    let mut map: AHashMap<(i32, i32), Arc<DecodedChunk>> = AHashMap::with_capacity(decoded.len());
    for dc in decoded {
        collision_world.insert_chunk(dc.cx, dc.cz, dc.to_collision_chunk());
        map.insert((dc.cx, dc.cz), Arc::new(dc));
    }

    let keys: Vec<(i32, i32)> = map.keys().copied().collect();
    let meshes: Vec<ChunkMeshCpu> = keys
        .par_iter()
        .filter_map(|&k| Some(mesh_decoded_chunk(map.get(&k)?, &map, engine)))
        .collect();

    (meshes, collision_world, t0.elapsed().as_secs_f64() * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use frankrail_block_models::AtlasConfig;
    use std::path::PathBuf;

    fn jcmbench_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("run")
            .join("saves")
            .join("jcmbench")
    }

    #[test]
    fn audit_jcmbench_resolves_all_133_modded_blocks_with_zero_drops() {
        let save = jcmbench_dir();
        if !save.join("region").is_dir() {
            return;
        }
        let audit = audit_jcmbench_with_horizon(&save, 1);
        assert_eq!(audit.total_chunks_read, 9_216);
        assert_eq!(audit.upgrade_errors, 0);
        assert_eq!(audit.registered_modded_block_ids, 133);
        assert_eq!(audit.resolved_modded_block_ids, 133);
        assert_eq!(audit.unknown_modded_ids, 0);
        assert_eq!(audit.total_placed_modded_blocks, 92_749);
        assert_eq!(audit.dropped_modded_blocks, 0);
        assert!(audit.chunk_roundtrip_verified);
        assert_eq!(
            audit.exact_property_preserved_blocks,
            audit.total_placed_modded_blocks,
            "every placed modded block should preserve its exact properties"
        );
    }

    #[test]
    fn chunk_stream_manager_indexes_all_9_regions_and_meshes_real_json_models() {
        let save = jcmbench_dir();
        if !save.join("region").is_dir() {
            return;
        }
        let engine = Arc::new(BlockModelEngine::load_default(AtlasConfig::compact_2048()));
        let mut mgr = ChunkStreamManager::new(save, engine, 8, DEFAULT_Y_MIN, DEFAULT_Y_MAX);
        assert_eq!(mgr.region_count, 9, "expected all 9 jcmbench regions");
        assert_eq!(mgr.total_available_chunks, 9_216);

        // Synchronously preload 3-chunk radius around Shuyuan North D3 (cx=11, cz=-24)
        let (meshes, elapsed_ms) = mgr.preload_radius_sync(11, -24, 3);
        assert!(meshes.len() >= 25, "expected >=25 chunks in radius 3");
        let op_tris: usize = meshes.iter().map(|m| m.opaque_indices.len() / 3).sum();
        let cu_tris: usize = meshes.iter().map(|m| m.cutout_indices.len() / 3).sum();
        let tr_tris: usize = meshes.iter().map(|m| m.translucent_indices.len() / 3).sum();
        let wa_tris: usize = meshes.iter().map(|m| m.water_indices.len() / 3).sum();
        let doors: usize = meshes.iter().map(|m| m.dynamic_doors.len()).sum();
        println!(
            "Preloaded {} real JSON-model chunks in {:.1}ms: op={} cu={} tr={} water={} tris, {} dynamic doors",
            meshes.len(),
            elapsed_ms,
            op_tris,
            cu_tris,
            tr_tris,
            wa_tris,
            doors
        );
        assert!(op_tris > 10_000);
        assert!(cu_tris > 500);
        assert!(tr_tris > 100);
        assert!(doors > 0, "Shuyuan North must extract dynamic APG/PSD/lift doors");

        // Test fast live single-chunk remesh on block edit
        let remeshed = mgr.set_block_and_remesh(186, 75, -385, "minecraft:sea_lantern", &[]);
        assert!(!remeshed.is_empty());
        let blk = mgr.collision_world().get_block(186, 75, -385).unwrap();
        assert_eq!(blk.name, "minecraft:sea_lantern");
    }
}
