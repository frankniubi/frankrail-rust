//! Track A (Horizon Fork + wgpu 31.0.1) AAA GPU-Driven MTR Transit Engine:
//! - Real Baked JSON Block Models (`frankrail-block-models` 4096×4096 5-mip bleeding-free atlas)
//! - Dynamic 9-Region (`9,216` Chunks) Multi-Region Streaming + Exact Sub-Block Collision
//! - Real 3D `.bbmodel`/`.obj` Textured Trains (`frankrail-vehicle-models` unified livery atlas + animated doors)
//! - Real Dynamic MTR/JCM Signage (`frankrail-signage` D2Array incremental Rayon atlas)
//! - 2048×2048 PCF Soft Shadows + Procedural Sky Dome/Clouds/Stars + Animated Fresnel Water
//!   + 4× MSAA HDR + Bloom + ACES Filmic Tonemapping + Horizon Composable `render_slots` Bridge

pub mod dedicated_engine;
pub mod horizon_hook;
pub mod hud;
pub mod mtr_data;
pub mod pids_atlas;
pub mod play;
pub mod player;
pub mod renderer;
pub mod shaders;
pub mod signage_gpu;
pub mod sim;
pub mod texture_atlas;
pub mod ui_overlay;
pub mod vanilla_gui;
pub mod vanilla_passes;
pub mod world_loader;
