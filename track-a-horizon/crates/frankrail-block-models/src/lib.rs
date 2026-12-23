//! `frankrail-block-models` — Production Minecraft 1.20.1 + MTR/JCM/LU/RU/mtrsignage
//! Blockstate & JSON Model Compiler, Exact Sub-Block Collision Shape Builder, and
//! Bleeding-Free Mipmapped Texture Atlas.

pub mod atlas;
pub mod baker;
pub mod model_loader;
pub mod types;

pub use atlas::{
    AtlasBuildStats, AtlasConfig, AtlasData, TRANSPARENT_TILE_INDEX, biome_foliage_tint,
    biome_tint, biome_water_tint, block_emissive_info, block_tint_rgb, is_emissive_texture,
};
pub use baker::{BlockModelBaker, classify_ber_flags};
pub use model_loader::{
    AssetRegistry, AssetRegistryStats, AssetSource, BlockStateDef, MultipartCase, MultipartWhen,
    RawBlockModel, RawElement, RawElementRotation, RawFace, RawTextureEntry, ResolvedModel,
    VariantSpec, canonicalize_id, canonicalize_texture_id, split_ns,
};
pub use types::{
    BakedBlockModel, BakedQuad, BakedVertex, BerOverlayFlags, Face, ModelOrigin, RenderLayer,
    TextureAlphaClass, variant_rotation_matrix,
};

use std::path::PathBuf;
use std::sync::Arc;

/// Convenience all-in-one bundle combining `AssetRegistry`, packed `AtlasData`, and `BlockModelBaker`.
pub struct BlockModelEngine {
    pub registry: Arc<AssetRegistry>,
    pub atlas: Arc<AtlasData>,
    pub baker: BlockModelBaker,
}

impl BlockModelEngine {
    /// Discover local Minecraft 1.20.1 + MTR/JCM/LU/RU/mtrsignage JARs & resource packs,
    /// pack all model-referenced textures into a bleeding-free mipmapped atlas, and build the baker.
    pub fn load_default(atlas_config: AtlasConfig) -> Self {
        let registry = Arc::new(AssetRegistry::load_default());
        let atlas = Arc::new(AtlasData::build_from_registry(&registry, atlas_config));
        let baker = BlockModelBaker::new(Arc::clone(&registry), Arc::clone(&atlas));
        Self {
            registry,
            atlas,
            baker,
        }
    }

    /// Load default local sources plus caller-specified extra JARs or resource pack directories.
    pub fn load_with_extra(extra_paths: &[PathBuf], atlas_config: AtlasConfig) -> Self {
        let sources = AssetSource::discover_with_extra(extra_paths);
        let registry = Arc::new(AssetRegistry::load_from_sources(&sources));
        let atlas = Arc::new(AtlasData::build_from_registry(&registry, atlas_config));
        let baker = BlockModelBaker::new(Arc::clone(&registry), Arc::clone(&atlas));
        Self {
            registry,
            atlas,
            baker,
        }
    }
}
