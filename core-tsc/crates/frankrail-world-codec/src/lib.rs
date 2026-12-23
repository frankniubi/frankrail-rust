//! `frankrail-world-codec`: Minecraft 1.20.1 Anvil `.mca` & NBT codec, modded palette/BlockEntity
//! inventory tool, and 1.20.1 -> Horizon migration mapping schema generator.

pub mod anvil;
pub mod inventory;
pub mod nbt;

pub use anvil::{
    parse_chunk_nbt, parse_region_file, AnvilError, BlockEntitySummary, ChunkData,
    ChunkSectionSummary, PaletteEntry, RegionParseResult,
};
pub use inventory::{
    scan_region_dir, BlockCountEntry, BlockEntityCountEntry, HorizonMigrationRule,
    HorizonMigrationSchema, NamespaceSummary, WorldInventoryReport,
};
pub use nbt::{NbtError, NbtReader, NbtTag};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn jcmbench_region_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("run")
            .join("saves")
            .join("jcmbench")
            .join("region")
    }

    #[test]
    fn test_scan_all_jcmbench_mca_regions() {
        let dir = jcmbench_region_dir();
        if !dir.exists() {
            return;
        }
        let report = scan_region_dir(&dir).expect("scan all 9 jcmbench region files");
        assert_eq!(report.mca_files_scanned, 9);
        assert_eq!(report.total_chunks_present, report.total_chunks_decoded);
        assert!(report.total_chunks_decoded > 5000);
        assert!(report.total_blocks_counted > 100_000_000);
        assert!(report.modded_blocks_total > 0);
        assert!(report.modded_block_entities > 0);
        assert!(report.migration_schema.total_modded_block_ids > 0);
        assert!(report.migration_schema.total_modded_block_entity_ids > 0);
        // Every section has exactly 4096 blocks
        assert_eq!(
            report.total_blocks_counted,
            (report.total_sections_decoded as u64) * 4096
        );
    }
}
