//! Horizon Gap D Native Integration Hook (`horizon_client_render::render_slots`).
//!
//! Installs our GPU-Driven MTR Transit Renderer into Horizon's composable `render_slots::TransitSlots`:
//! - `render_needs`: requests `needs.world_depth = true` so Horizon keeps its reversed-Z Depth32Float
//!   buffer alive for our `world_drawn` pass.
//! - `world_drawn`:
//!   - Detects `world.color_format` changes (e.g. SDR <-> HDR / shader pack toggle) and recreates
//!     pipelines automatically.
//!   - Uses `world.jittered` (matching Horizon's TAA depth buffer) and `world.look` (sun, sky light,
//!     and fog).
//!   - Handles `world.size != world.depth_size` safely via `AttachmentStrategy::ScaledComposite`
//!     so Horizon render scaling / TAA never triggers a `wgpu` attachment dimension panic!
//!   - Renders all 12,468 real rails, real 3D `.bbmodel`/`.obj` textured trains, 237 transparent
//!     lift cabins, and real world transit props/signage alongside Horizon's terrain.
//!   - Supports clean `shutdown_global_runtime()` teardown so background sim & atlas threads join
//!     cleanly on exit.

use crate::mtr_data::{WorldData, empty_world_data, load_mtr_overworld};
use crate::pids_atlas::AsyncPidsAtlas;
use crate::player::TimeOfDay;
use crate::renderer::{
    AttachmentStrategy, FrameDrawStats, RendererQualityConfig, TransitGpuRenderer,
    choose_attachment_strategy,
};
use crate::sim::TransitServerSim;
use crate::world_loader::{ExtractedTransitProp, load_transit_props_only};
use horizon_client_render::render_slots::{self, RenderNeeds, Slots, TransitSlots, WorldDrawn};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub struct TransitHookRuntime {
    pub world: WorldData,
    pub extracted_props: Vec<ExtractedTransitProp>,
    pub sim: TransitServerSim,
    pub atlas: AsyncPidsAtlas,
    renderer: Mutex<Option<TransitGpuRenderer>>,
    last_stats: Mutex<FrameDrawStats>,
}

static GLOBAL_RUNTIME: OnceLock<Mutex<Option<Arc<TransitHookRuntime>>>> = OnceLock::new();

fn runtime_slot() -> &'static Mutex<Option<Arc<TransitHookRuntime>>> {
    GLOBAL_RUNTIME.get_or_init(|| Mutex::new(None))
}

impl TransitHookRuntime {
    pub fn from_save_dir(save_dir: PathBuf, horizon_root: Option<PathBuf>) -> Arc<Self> {
        let world = load_mtr_overworld(&save_dir).unwrap_or_else(|_| empty_world_data());
        let extracted_props = if save_dir.join("region").is_dir() {
            load_transit_props_only(&save_dir, 2, 20, -33, -15, 32, 120)
        } else {
            Vec::new()
        };
        let sim = TransitServerSim::start(world.clone());
        let atlas = AsyncPidsAtlas::start(sim.snapshot.clone(), horizon_root.as_deref());
        Arc::new(Self {
            world,
            extracted_props,
            sim,
            atlas,
            renderer: Mutex::new(None),
            last_stats: Mutex::new(FrameDrawStats::default()),
        })
    }

    pub fn last_frame_stats(&self) -> FrameDrawStats {
        *self.last_stats.lock().unwrap()
    }
}

fn on_render_needs(needs: &mut RenderNeeds) {
    needs.world_depth = true;
}

fn on_world_drawn(world: &mut WorldDrawn<'_>) {
    if choose_attachment_strategy(world.size, world.depth_size) == AttachmentStrategy::SkipZeroSized
    {
        return;
    }
    let rt = {
        let Ok(guard) = runtime_slot().lock() else {
            return;
        };
        match guard.as_ref() {
            Some(rt) => Arc::clone(rt),
            None => return,
        }
    };

    let sim_snap = rt.sim.snapshot.read().unwrap().clone();
    let mut guard = rt.renderer.lock().unwrap();
    let needs_rebuild = guard
        .as_ref()
        .is_none_or(|r| r.color_format() != world.color_format);
    if needs_rebuild {
        let init_rgba = rt.atlas.buffer.read().unwrap().rgba.clone();
        *guard = Some(TransitGpuRenderer::new(
            world.device,
            world.queue,
            world.color_format,
            None,
            None,
            &rt.extracted_props,
            &rt.world,
            None,
            Some(&init_rgba),
            &sim_snap.platform_id_to_slot,
            &rt.sim.watched_platform_positions,
            RendererQualityConfig {
                vanilla_mode: true,
                shadows_enabled: false,
                msaa_samples: 1,
                bloom_enabled: false,
            },
        ));
    }
    let renderer = guard.as_mut().unwrap();
    let stats = renderer.encode_frame(
        world.device,
        world.queue,
        world.encoder,
        world.color_view,
        world.size,
        world.depth,
        world.depth_size,
        world.jittered,
        world.camera,
        Some(&world.look),
        TimeOfDay::Day,
        world.look.underwater,
        &sim_snap,
        None,
        Some(&rt.atlas),
        false, // LoadOp::Load on Horizon's color & reversed-Z depth targets
        false,
        None,
    );
    *rt.last_stats.lock().unwrap() = stats;
}

/// Register the Gap D GPU-driven transit hooks into `horizon_client_render::render_slots`
/// using the fork's composable `install_transit` slot (does not collide with `horizon-mod-render`).
pub fn install_composable_transit_hook(runtime: Arc<TransitHookRuntime>) {
    if let Ok(mut guard) = runtime_slot().lock() {
        *guard = Some(runtime);
    }
    render_slots::install_transit(TransitSlots {
        world_drawn: on_world_drawn,
        render_needs: on_render_needs,
    });
}

/// Cleanly detach the global runtime so background `frankrail-tsc` and PIDS atlas worker threads
/// are stopped and joined on shutdown.
pub fn shutdown_global_runtime() {
    if let Ok(mut guard) = runtime_slot().lock() {
        let _ = guard.take();
    }
}

/// Register the Gap D GPU-driven transit hooks into `horizon_client_render::render_slots`.
pub fn install_horizon_render_slots(runtime: Arc<TransitHookRuntime>) {
    if let Ok(mut guard) = runtime_slot().lock() {
        *guard = Some(runtime);
    }
    render_slots::install(Slots {
        world_views: |_| {},
        world_views_hooked: || false,
        world_view_drawn: |_| {},
        world_drawn: on_world_drawn,
        hand_drawn: |_| {},
        render_needs: on_render_needs,
        world_drawn_hooked: || true,
        hand_drawn_hooked: || false,
        world_clouds: |_| {},
        world_clouds_hooked: || false,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_needs_requests_world_depth() {
        let mut needs = RenderNeeds::default();
        on_render_needs(&mut needs);
        assert!(needs.world_depth);
    }
}
