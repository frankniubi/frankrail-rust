//! Full 1.20.1 world palette & BlockEntity inventory + Horizon migration mapping schema.

use crate::anvil::{parse_region_file, RegionParseResult};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamespaceSummary {
    pub namespace: String,
    pub unique_block_ids: usize,
    pub unique_blockstates: usize,
    pub total_block_instances: u64,
    pub unique_block_entity_ids: usize,
    pub total_block_entity_instances: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockCountEntry {
    pub block_id: String,
    pub namespace: String,
    pub instances: u64,
    pub unique_states: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockEntityCountEntry {
    pub entity_id: String,
    pub namespace: String,
    pub instances: u64,
    pub observed_nbt_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HorizonMigrationRule {
    pub source_id: String,
    pub namespace: String,
    pub kind: String, // "block" | "block_entity"
    pub observed_instances: u64,
    pub category: String,
    pub horizon_strategy: String,
    pub vanilla_visual_fallback: String,
    pub preserve_nbt_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HorizonMigrationSchema {
    pub schema_version: String,
    pub source_mc_version: String,
    pub source_data_versions: Vec<i32>,
    pub target_engine: String,
    pub total_modded_block_ids: usize,
    pub total_modded_block_entity_ids: usize,
    pub rules: Vec<HorizonMigrationRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldInventoryReport {
    pub region_dir: String,
    pub mca_files_scanned: usize,
    pub total_mca_bytes: u64,
    pub total_chunks_present: usize,
    pub total_chunks_decoded: usize,
    pub total_sections_decoded: usize,
    pub total_blocks_counted: u64,
    pub total_non_air_blocks: u64,
    pub vanilla_blocks_total: u64,
    pub vanilla_non_air_blocks: u64,
    pub modded_blocks_total: u64,
    pub total_block_entities: u64,
    pub vanilla_block_entities: u64,
    pub modded_block_entities: u64,
    pub data_versions: Vec<i32>,
    pub scan_time_ms: f64,
    pub namespaces: Vec<NamespaceSummary>,
    pub top_modded_blocks: Vec<BlockCountEntry>,
    pub all_modded_blocks: Vec<BlockCountEntry>,
    pub block_entities_by_id: Vec<BlockEntityCountEntry>,
    pub migration_schema: HorizonMigrationSchema,
}

fn split_namespace(id: &str) -> (&str, &str) {
    match id.split_once(':') {
        Some((ns, path)) => (ns, path),
        None => ("minecraft", id),
    }
}

fn is_air(block_id: &str) -> bool {
    matches!(
        block_id,
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
    )
}

/// Scan every `.mca` file in `region_dir` in parallel and produce complete inventory + migration mapping.
pub fn scan_region_dir(region_dir: &Path) -> std::result::Result<WorldInventoryReport, String> {
    let t0 = Instant::now();
    let mut mca_paths: Vec<PathBuf> = fs::read_dir(region_dir)
        .map_err(|e| format!("read_dir {}: {}", region_dir.display(), e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("mca"))
        .collect();
    mca_paths.sort();

    let parsed: Vec<std::result::Result<RegionParseResult, String>> = mca_paths
        .par_iter()
        .map(|p| {
            parse_region_file(p).map_err(|e| format!("{}: {}", p.display(), e))
        })
        .collect();

    let mut regions = Vec::with_capacity(parsed.len());
    for res in parsed {
        regions.push(res?);
    }

    let mut total_mca_bytes = 0u64;
    let mut total_chunks_present = 0usize;
    let mut total_chunks_decoded = 0usize;
    let mut total_sections_decoded = 0usize;
    let mut total_blocks_counted = 0u64;
    let mut total_non_air_blocks = 0u64;
    let mut vanilla_blocks_total = 0u64;
    let mut vanilla_non_air_blocks = 0u64;
    let mut modded_blocks_total = 0u64;
    let mut total_block_entities = 0u64;
    let mut vanilla_block_entities = 0u64;
    let mut modded_block_entities = 0u64;

    let mut data_versions: BTreeSet<i32> = BTreeSet::new();
    let mut block_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut block_unique_states: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut be_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut be_keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for reg in &regions {
        total_mca_bytes += reg.file_bytes as u64;
        total_chunks_present += reg.chunks_present;
        total_chunks_decoded += reg.chunks.len();

        for ch in &reg.chunks {
            data_versions.insert(ch.data_version);
            total_sections_decoded += ch.sections.len();

            for sec in &ch.sections {
                for (entry, &cnt) in sec.palette.iter().zip(sec.palette_counts.iter()) {
                    if cnt == 0 {
                        continue;
                    }
                    let c = cnt as u64;
                    total_blocks_counted += c;
                    let (ns, _) = split_namespace(&entry.name);
                    let air = is_air(&entry.name);
                    if !air {
                        total_non_air_blocks += c;
                    }
                    if ns == "minecraft" {
                        vanilla_blocks_total += c;
                        if !air {
                            vanilla_non_air_blocks += c;
                        }
                    } else {
                        modded_blocks_total += c;
                    }
                    *block_counts.entry(entry.name.clone()).or_insert(0) += c;

                    let state_sig = if entry.properties.is_empty() {
                        String::new()
                    } else {
                        entry
                            .properties
                            .iter()
                            .map(|(k, v)| format!("{}={}", k, v))
                            .collect::<Vec<_>>()
                            .join(",")
                    };
                    block_unique_states
                        .entry(entry.name.clone())
                        .or_default()
                        .insert(state_sig);
                }
            }

            for be in &ch.block_entities {
                total_block_entities += 1;
                let (ns, _) = split_namespace(&be.id);
                if ns == "minecraft" {
                    vanilla_block_entities += 1;
                } else {
                    modded_block_entities += 1;
                }
                *be_counts.entry(be.id.clone()).or_insert(0) += 1;
                let ks = be_keys.entry(be.id.clone()).or_default();
                for k in &be.nbt_keys {
                    ks.insert(k.clone());
                }
            }
        }
    }

    // Build namespace summaries
    let mut ns_map: BTreeMap<String, NamespaceSummary> = BTreeMap::new();
    for (bid, &cnt) in &block_counts {
        let (ns, _) = split_namespace(bid);
        let st_cnt = block_unique_states.get(bid).map_or(0, BTreeSet::len);
        let e = ns_map.entry(ns.to_owned()).or_insert_with(|| NamespaceSummary {
            namespace: ns.to_owned(),
            unique_block_ids: 0,
            unique_blockstates: 0,
            total_block_instances: 0,
            unique_block_entity_ids: 0,
            total_block_entity_instances: 0,
        });
        e.unique_block_ids += 1;
        e.unique_blockstates += st_cnt;
        e.total_block_instances += cnt;
    }
    for (eid, &cnt) in &be_counts {
        let (ns, _) = split_namespace(eid);
        let e = ns_map.entry(ns.to_owned()).or_insert_with(|| NamespaceSummary {
            namespace: ns.to_owned(),
            unique_block_ids: 0,
            unique_blockstates: 0,
            total_block_instances: 0,
            unique_block_entity_ids: 0,
            total_block_entity_instances: 0,
        });
        e.unique_block_entity_ids += 1;
        e.total_block_entity_instances += cnt;
    }

    let mut namespaces: Vec<NamespaceSummary> = ns_map.into_values().collect();
    namespaces.sort_by(|a, b| b.total_block_instances.cmp(&a.total_block_instances));

    let mut all_modded_blocks: Vec<BlockCountEntry> = block_counts
        .iter()
        .filter(|(bid, _)| split_namespace(bid).0 != "minecraft")
        .map(|(bid, &cnt)| BlockCountEntry {
            block_id: bid.clone(),
            namespace: split_namespace(bid).0.to_owned(),
            instances: cnt,
            unique_states: block_unique_states.get(bid).map_or(0, BTreeSet::len),
        })
        .collect();
    all_modded_blocks.sort_by(|a, b| b.instances.cmp(&a.instances));

    let top_modded_blocks = all_modded_blocks.iter().take(40).cloned().collect();

    let mut block_entities_by_id: Vec<BlockEntityCountEntry> = be_counts
        .iter()
        .map(|(eid, &cnt)| BlockEntityCountEntry {
            entity_id: eid.clone(),
            namespace: split_namespace(eid).0.to_owned(),
            instances: cnt,
            observed_nbt_keys: be_keys
                .get(eid)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default(),
        })
        .collect();
    block_entities_by_id.sort_by(|a, b| b.instances.cmp(&a.instances));

    // Build Horizon Migration Mapping Table Schema for every observed modded block & BlockEntity
    let mut rules = Vec::new();
    for b in &all_modded_blocks {
        let (category, strategy, fallback) = classify_modded_block(&b.block_id);
        rules.push(HorizonMigrationRule {
            source_id: b.block_id.clone(),
            namespace: b.namespace.clone(),
            kind: "block".to_owned(),
            observed_instances: b.instances,
            category: category.to_owned(),
            horizon_strategy: strategy.to_owned(),
            vanilla_visual_fallback: fallback.to_owned(),
            preserve_nbt_keys: Vec::new(),
        });
    }
    let mut modded_be_count_ids = 0usize;
    for be in &block_entities_by_id {
        if be.namespace == "minecraft" {
            continue;
        }
        modded_be_count_ids += 1;
        let (category, strategy, fallback) = classify_modded_be(&be.entity_id);
        let keep_keys: Vec<String> = be
            .observed_nbt_keys
            .iter()
            .filter(|k| !matches!(k.as_str(), "id" | "x" | "y" | "z" | "keepPacked"))
            .cloned()
            .collect();
        rules.push(HorizonMigrationRule {
            source_id: be.entity_id.clone(),
            namespace: be.namespace.clone(),
            kind: "block_entity".to_owned(),
            observed_instances: be.instances,
            category: category.to_owned(),
            horizon_strategy: strategy.to_owned(),
            vanilla_visual_fallback: fallback.to_owned(),
            preserve_nbt_keys: keep_keys,
        });
    }

    let dvs: Vec<i32> = data_versions.into_iter().collect();
    let migration_schema = HorizonMigrationSchema {
        schema_version: "1.0.0".to_owned(),
        source_mc_version: "1.20.1".to_owned(),
        source_data_versions: dvs.clone(),
        target_engine: "Horizon (FrankRail Rust)".to_owned(),
        total_modded_block_ids: all_modded_blocks.len(),
        total_modded_block_entity_ids: modded_be_count_ids,
        rules,
    };

    let scan_time_ms = t0.elapsed().as_secs_f64() * 1000.0;

    Ok(WorldInventoryReport {
        region_dir: region_dir.display().to_string(),
        mca_files_scanned: regions.len(),
        total_mca_bytes,
        total_chunks_present,
        total_chunks_decoded,
        total_sections_decoded,
        total_blocks_counted,
        total_non_air_blocks,
        vanilla_blocks_total,
        vanilla_non_air_blocks,
        modded_blocks_total,
        total_block_entities,
        vanilla_block_entities,
        modded_block_entities,
        data_versions: dvs,
        scan_time_ms,
        namespaces,
        top_modded_blocks,
        all_modded_blocks,
        block_entities_by_id,
        migration_schema,
    })
}

fn classify_modded_block(id: &str) -> (&'static str, &'static str, &'static str) {
    let (ns, path) = split_namespace(id);
    match ns {
        "mtr" => {
            if path.contains("rail") {
                ("mtr_rail_node", "tsc_native_rail_node", "minecraft:rail")
            } else if path.contains("apg") || path.contains("psd") {
                (
                    "mtr_platform_screen_door",
                    "tsc_animated_door_block",
                    "minecraft:light_gray_stained_glass_pane",
                )
            } else if path.contains("platform") {
                (
                    "mtr_platform_edge",
                    "custom_horizon_block_with_fallback",
                    "minecraft:smooth_stone_slab",
                )
            } else if path.contains("escalator") {
                (
                    "mtr_escalator",
                    "tsc_kinematic_escalator",
                    "minecraft:smooth_stone_stairs",
                )
            } else if path.contains("lift") {
                (
                    "mtr_lift",
                    "tsc_native_lift_component",
                    "minecraft:iron_block",
                )
            } else if path.contains("pids")
                || path.contains("sign")
                || path.contains("route_sign")
                || path.contains("arrival")
            {
                (
                    "mtr_pids_or_signage",
                    "tsc_display_nbt_sidecar",
                    "minecraft:black_concrete",
                )
            } else if path.contains("ticket") {
                (
                    "mtr_fare_gate",
                    "tsc_interactive_gate",
                    "minecraft:iron_bars",
                )
            } else if path.contains("signal") {
                (
                    "mtr_signal_aspect",
                    "tsc_signal_display",
                    "minecraft:redstone_lamp",
                )
            } else if path.contains("ceiling") || path.contains("light") || path.contains("clock") {
                (
                    "mtr_station_lighting",
                    "custom_horizon_block_with_fallback",
                    "minecraft:sea_lantern",
                )
            } else if path.contains("glass") {
                (
                    "mtr_architectural_glass",
                    "custom_horizon_block_with_fallback",
                    "minecraft:glass_pane",
                )
            } else {
                (
                    "mtr_architectural_deco",
                    "custom_horizon_block_with_fallback",
                    "minecraft:smooth_stone",
                )
            }
        }
        "jsblock" => {
            if path.contains("pids") || path.contains("lcd") || path.contains("rv_pids") {
                (
                    "jcm_pids_display",
                    "tsc_display_nbt_sidecar",
                    "minecraft:black_concrete",
                )
            } else if path.contains("fare") || path.contains("ticket") || path.contains("subsidy") {
                (
                    "jcm_fare_equipment",
                    "tsc_interactive_gate",
                    "minecraft:iron_bars",
                )
            } else if path.contains("light") || path.contains("ceiling") || path.contains("spot") {
                (
                    "jcm_lighting",
                    "custom_horizon_block_with_fallback",
                    "minecraft:sea_lantern",
                )
            } else {
                (
                    "jcm_station_prop",
                    "custom_horizon_block_with_fallback",
                    "minecraft:polished_andesite",
                )
            }
        }
        "msd" => {
            if path.contains("catenary") || path.contains("electric") {
                (
                    "msd_catenary_system",
                    "preserve_nbt_sidecar",
                    "minecraft:iron_bars",
                )
            } else if path.contains("pids") || path.contains("sign") || path.contains("yamanote") {
                (
                    "msd_signage_or_pids",
                    "tsc_display_nbt_sidecar",
                    "minecraft:black_concrete",
                )
            } else {
                (
                    "msd_station_deco",
                    "custom_horizon_block_with_fallback",
                    "minecraft:smooth_stone",
                )
            }
        }
        "londonunderground" => (
            "london_underground_deco",
            "custom_horizon_block_with_fallback",
            "minecraft:white_concrete",
        ),
        _ => (
            "other_modded_block",
            "custom_horizon_block_with_fallback",
            "minecraft:stone",
        ),
    }
}

fn classify_modded_be(id: &str) -> (&'static str, &'static str, &'static str) {
    let (ns, path) = split_namespace(id);
    if ns == "mtr" && path.contains("lift") {
        (
            "mtr_lift_block_entity",
            "tsc_native_lift_binding",
            "minecraft:iron_block",
        )
    } else if path.contains("pids") || path.contains("sign") || path.contains("arrival") {
        (
            "transit_display_block_entity",
            "tsc_display_nbt_sidecar",
            "minecraft:black_concrete",
        )
    } else if path.contains("catenary") || path.contains("node") {
        (
            "catenary_graph_block_entity",
            "preserve_nbt_sidecar",
            "minecraft:iron_bars",
        )
    } else {
        (
            "modded_block_entity",
            "preserve_nbt_sidecar",
            "minecraft:smooth_stone",
        )
    }
}
