//! CLI binary scanning a Minecraft 1.20.1 `region/` folder and outputting exact palette,
//! BlockEntity inventory, and Horizon migration mapping schema JSON.

use frankrail_world_codec::scan_region_dir;
use std::env;
use std::fs;
use std::path::Path;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: frankrail-world-inventory <region_dir> [--json <out_report.json>] [--migration-schema <out_schema.json>]");
        std::process::exit(1);
    }
    let region_dir = Path::new(&args[1]);
    let mut json_out: Option<&str> = None;
    let mut schema_out: Option<&str> = None;

    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--json" if i + 1 < args.len() => {
                json_out = Some(&args[i + 1]);
                i += 2;
            }
            "--migration-schema" if i + 1 < args.len() => {
                schema_out = Some(&args[i + 1]);
                i += 2;
            }
            other => {
                eprintln!("Unknown argument: {}", other);
                std::process::exit(1);
            }
        }
    }

    let report = scan_region_dir(region_dir).expect("Failed to scan region directory");

    println!("=== FrankRail World Codec: 1.20.1 Anvil Inventory ===");
    println!("Region dir       : {}", report.region_dir);
    println!("MCA files scanned: {} ({:.2} MiB)", report.mca_files_scanned, report.total_mca_bytes as f64 / (1024.0 * 1024.0));
    println!("Chunks decoded   : {} / {}", report.total_chunks_decoded, report.total_chunks_present);
    println!("Sections decoded : {}", report.total_sections_decoded);
    println!("DataVersions     : {:?}", report.data_versions);
    println!("Total blocks     : {} (non-air: {})", report.total_blocks_counted, report.total_non_air_blocks);
    println!("  Vanilla blocks : {} (non-air: {})", report.vanilla_blocks_total, report.vanilla_non_air_blocks);
    println!("  Modded blocks  : {}", report.modded_blocks_total);
    println!("BlockEntities    : {} (vanilla: {}, modded: {})", report.total_block_entities, report.vanilla_block_entities, report.modded_block_entities);
    println!("Scan wall-clock  : {:.2} ms", report.scan_time_ms);
    println!();
    println!("--- Namespaces ---");
    for ns in &report.namespaces {
        println!(
            "  {:20} | block_ids={:4} states={:5} instances={:12} | be_ids={:3} be_instances={:7}",
            ns.namespace,
            ns.unique_block_ids,
            ns.unique_blockstates,
            ns.total_block_instances,
            ns.unique_block_entity_ids,
            ns.total_block_entity_instances
        );
    }
    println!();
    println!("--- Top 20 Modded Blocks ---");
    for b in report.top_modded_blocks.iter().take(20) {
        println!("  {:48} | instances={:9} | states={:4}", b.block_id, b.instances, b.unique_states);
    }
    println!();
    println!("--- Top 20 BlockEntities ---");
    for be in report.block_entities_by_id.iter().take(20) {
        println!(
            "  {:48} | instances={:7} | keys={}",
            be.entity_id,
            be.instances,
            be.observed_nbt_keys.len()
        );
    }

    if let Some(out) = json_out {
        fs::write(out, serde_json::to_string_pretty(&report).unwrap())
            .expect("write inventory json");
        println!("\nWrote full inventory JSON to {}", out);
    }
    if let Some(out) = schema_out {
        fs::write(
            out,
            serde_json::to_string_pretty(&report.migration_schema).unwrap(),
        )
        .expect("write migration schema json");
        println!("Wrote Horizon migration schema JSON to {}", out);
    }
}
