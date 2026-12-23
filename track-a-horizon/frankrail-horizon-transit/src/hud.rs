//! 1:1 Vanilla Minecraft 1.20.1 Pixel-Authentic HUD & Overlay Rasterizer.
//!
//! Renders into a premultiplied-alpha RGBA8 overlay texture (`1280×720`) composited over the 3D scene:
//! - Default View: Pure unobstructed 3D viewport + exact `icons.png` Crosshair + exact `widgets.png`
//!   9-slot Hotbar with real 3D isometric textured block icons + Survival Hearts/Hunger/XP bar (when
//!   walking) + classic sharp-cornered bottom-left Chat (`T`/`/`) + Vanilla floating nametags!
//! - `F3`: Authentic Vanilla Minecraft 1.20.1 `F3` Debug Screen (OFF by default!)
//! - `E`: Authentic Vanilla Creative Mode Inventory (`tab_items.png` & `tabs.png`) across all
//!   vanilla + 133 MTR/JCM blocks!
//! - `Esc`: Authentic Vanilla Game Pause Menu & Dirt-Backdrop Stone-Button Video/Audio Settings!
//! - `M` / `Tab`: Optional Interactive FrankRail 443-Station System Map & Fast-Travel Modal!

use crate::pids_atlas::{FontPair, load_font_pair};
use crate::player::{MovementMode, RaycastHit, StationProximity, TimeOfDay, TrainCameraView};
use crate::sim::TransitSimSnapshot;
use crate::ui_overlay::{
    ActiveOverlay, ChatState, GraphicsSettingsView, MultiplayerHudInfo, RemoteNameTag,
    SystemMapData, SystemMapState, draw_graphics_settings_modal, draw_system_map_modal,
};
use crate::vanilla_gui::{
    CreativeCatalog, CreativeInventoryState, HotbarItem, IsometricIconCache,
    draw_vanilla_creative_inventory, draw_vanilla_f3_overlay, draw_vanilla_hud,
    draw_vanilla_pause_menu, draw_vanilla_video_settings, load_shared_vanilla_pack,
};
use frankrail_block_models::AtlasData;
use frankrail_vanilla_assets::VanillaTexturePack;
use glam::DVec3;
use std::path::Path;
use std::sync::Arc;
use tiny_skia::Pixmap;

pub const HUD_WIDTH: u32 = 1280;
pub const HUD_HEIGHT: u32 = 720;

#[derive(Clone, Debug)]
pub struct HudState<'a> {
    pub fps: f32,
    pub gpu_ms: Option<f32>,
    pub backend: String,
    pub vanilla_mode: bool,
    pub f3_open: bool,
    pub pos: DVec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub mode: MovementMode,
    pub train_camera: TrainCameraView,
    pub on_escalator: bool,
    pub on_lift: bool,
    pub time_of_day: TimeOfDay,
    pub demo_flight: bool,
    pub cursor_captured: bool,
    pub cursor_hud: [f32; 2],
    pub nearest_station: Option<StationProximity>,
    pub raycast_hit: Option<RaycastHit>,
    pub rails_count: usize,
    pub vehicles_count: usize,
    pub cars_count: usize,
    pub lifts_count: usize,
    pub sim_mspt: f32,
    pub selected_hotbar_slot: usize,
    pub hotbar_items: Option<&'a [HotbarItem; 9]>,
    pub item_toast_alpha: f32,
    pub active_overlay: ActiveOverlay,
    pub multiplayer: Option<&'a MultiplayerHudInfo>,
    pub remote_nametags: &'a [RemoteNameTag],
    pub remote_map_positions: &'a [([f32; 2], [u8; 3])],
    pub chat: Option<&'a ChatState>,
    pub system_map_data: Option<&'a SystemMapData>,
    pub system_map_state: Option<&'a SystemMapState>,
    pub sim_snapshot: Option<&'a TransitSimSnapshot>,
    pub graphics_settings: Option<GraphicsSettingsView>,
    pub creative_catalog: Option<&'a CreativeCatalog>,
    pub creative_state: Option<&'a CreativeInventoryState>,
}

pub struct HudRasterizer {
    fonts: FontPair,
    pixmap: Pixmap,
    vanilla_pack: Option<Arc<VanillaTexturePack>>,
    iso_icons: Option<IsometricIconCache>,
    pub revision: u64,
}

impl HudRasterizer {
    pub fn new(horizon_root: Option<&Path>) -> Self {
        Self::new_with_atlas(horizon_root, None)
    }

    pub fn new_with_atlas(horizon_root: Option<&Path>, block_atlas: Option<&AtlasData>) -> Self {
        Self {
            fonts: load_font_pair(horizon_root),
            pixmap: Pixmap::new(HUD_WIDTH, HUD_HEIGHT).expect("allocate 1280x720 HUD pixmap"),
            vanilla_pack: load_shared_vanilla_pack(),
            iso_icons: block_atlas.map(IsometricIconCache::from_atlas),
            revision: 0,
        }
    }

    pub fn attach_block_atlas(&mut self, block_atlas: &AtlasData) {
        self.iso_icons = Some(IsometricIconCache::from_atlas(block_atlas));
    }

    /// Rasterize `state` into the internal premultiplied-alpha `1280×720` RGBA8 buffer.
    pub fn rasterize(&mut self, state: &HudState<'_>) -> &[u8] {
        self.pixmap.fill(tiny_skia::Color::TRANSPARENT);
        let pm = &mut self.pixmap;

        let modal_open = matches!(
            state.active_overlay,
            ActiveOverlay::SystemMap
                | ActiveOverlay::GraphicsSettings
                | ActiveOverlay::CreativeInventory
                | ActiveOverlay::PauseMenu
        );

        if let Some(ref pack) = self.vanilla_pack {
            // 1. Base In-Game Vanilla 1.20.1 Pixel HUD (Crosshair + Hotbar + Survival Bars + Chat + Nametags)
            if !modal_open
                && let (Some(icons), Some(hotbar)) = (&mut self.iso_icons, state.hotbar_items)
            {
                draw_vanilla_hud(
                    pm,
                    pack,
                    &self.fonts,
                    icons,
                    hotbar,
                    state.selected_hotbar_slot,
                    state.item_toast_alpha,
                    state.mode,
                    state.train_camera,
                    state.active_overlay == ActiveOverlay::None,
                    state.chat,
                    state.active_overlay == ActiveOverlay::Chat,
                    state.remote_nametags,
                );
            }

            // 2. Optional Authentic Vanilla F3 Debug Screen (ONLY shown when user presses F3!)
            if !modal_open && state.f3_open {
                draw_vanilla_f3_overlay(
                    pm,
                    pack,
                    &self.fonts,
                    state.fps,
                    state.gpu_ms,
                    &state.backend,
                    state.vanilla_mode,
                    state.pos,
                    state.yaw_deg,
                    state.pitch_deg,
                    state.time_of_day,
                    state.nearest_station.as_ref(),
                    state.raycast_hit.as_ref(),
                    state.rails_count,
                    state.vehicles_count,
                    state.cars_count,
                    state.lifts_count,
                    state.sim_mspt,
                    state.multiplayer,
                );
            }

            // 3. Full-Screen / Centered Interactive Modals (`E` Creative, `Esc` Pause, Options, `Tab`/`M` Map)
            match state.active_overlay {
                ActiveOverlay::CreativeInventory => {
                    if let (Some(icons), Some(cat), Some(cst), Some(hotbar)) = (
                        &mut self.iso_icons,
                        state.creative_catalog,
                        state.creative_state,
                        state.hotbar_items,
                    ) {
                        draw_vanilla_creative_inventory(
                            pm,
                            pack,
                            &self.fonts,
                            icons,
                            cat,
                            cst,
                            hotbar,
                            state.selected_hotbar_slot,
                        );
                    }
                }
                ActiveOverlay::PauseMenu => {
                    draw_vanilla_pause_menu(pm, pack, &self.fonts, state.cursor_hud);
                }
                ActiveOverlay::GraphicsSettings => {
                    if let Some(gs) = state.graphics_settings {
                        draw_vanilla_video_settings(pm, pack, &self.fonts, gs, state.cursor_hud);
                    }
                }
                ActiveOverlay::SystemMap => {
                    if let (Some(mdata), Some(mstate), Some(sim)) = (
                        state.system_map_data,
                        state.system_map_state,
                        state.sim_snapshot,
                    ) {
                        draw_system_map_modal(
                            pm,
                            &self.fonts,
                            mdata,
                            mstate,
                            sim,
                            state.pos,
                            state.yaw_deg,
                            state.remote_map_positions,
                        );
                    }
                }
                ActiveOverlay::None | ActiveOverlay::Chat => {}
            }
        } else {
            // Headless / zero-JAR fallback
            match state.active_overlay {
                ActiveOverlay::SystemMap => {
                    if let (Some(mdata), Some(mstate), Some(sim)) = (
                        state.system_map_data,
                        state.system_map_state,
                        state.sim_snapshot,
                    ) {
                        draw_system_map_modal(
                            pm,
                            &self.fonts,
                            mdata,
                            mstate,
                            sim,
                            state.pos,
                            state.yaw_deg,
                            state.remote_map_positions,
                        );
                    }
                }
                ActiveOverlay::GraphicsSettings => {
                    if let Some(gs) = state.graphics_settings {
                        draw_graphics_settings_modal(pm, &self.fonts, gs);
                    }
                }
                _ => {}
            }
        }

        self.revision += 1;
        self.pixmap.data()
    }
}
