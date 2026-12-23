//! Interactive Playable Desktop Window Mode (`--play`) using `winit 0.30.13` + `wgpu 31.0.1`
//! with Full-Stack Singleplayer + Multiplayer (`--connect host:port`), Real Baked JSON Block
//! Models, Dynamic 9-Region Streaming, Real 3D `.bbmodel`/`.obj` Trains, Synchronized Sliding
//! Doors, Live `frankrail-signage` Boards, 3D Block Selection Wireframe + Place/Break Editing,
//! Articulated 3D Remote Player Avatars, Interactive System Map (`Tab`), Chat/Slash Commands
//! (`Enter`/`/`), and Live Graphics Settings (`G`)!
//!
//! Controls:
//!   W/A/S/D             Move horizontally
//!   Space / Shift       Jump / Up & Crouch / Down
//!   Ctrl                Sprint (smooth FOV boost 70° -> 78°)
//!   Left-Click          Capture mouse (or Break targeted block when captured)
//!   Right-Click         Place selected 9-slot Hotbar block
//!   1..9 / Scroll       Select Hotbar Slot
//!   F                   Toggle Free-Fly vs Walk-with-SubBlock-Collision (stairs/slabs/escalators/lifts!)
//!   R                   Toggle Ride Nearest Live `frankrail-tsc` Train (persistent key!)
//!   [ / ]               Cycle between active moving trains
//!   C                   Toggle Cab Driver View vs Third-Person Follow View (while riding!)
//!   Tab                 Toggle Interactive FrankRail System Map & Station Fast-Travel
//!   Enter / /           Open In-Game Chat & Slash Command Bar
//!   G                   Toggle Graphics Settings Menu (Shadows, MSAA 4×, Bloom, Render Dist, VSync)
//!   - / =               Decrease / Increase Streaming Render Distance (6..24 chunks)
//!   T                   Teleport through Shuyuan North / Doowei / FrankRail HQ landmarks
//!   V                   Cycle Time of Day (Day / Sunset / Night)
//!   P                   Toggle Demo Flight vs Free-Roam
//!   H                   Toggle Bilingual CJK+EN HUD Overlay
//!   Esc                 Close Overlay -> Release Cursor -> Exit

use crate::hud::{HUD_HEIGHT, HUD_WIDTH, HudRasterizer, HudState};
use crate::mtr_data::{WorldData, load_mtr_overworld};
use crate::player::{
    InputState, MovementMode, PlayerController, RaycastHit, TimeOfDay, cardinal_facing_from_yaw,
    nearest_station_and_platform, player_intersects_block, raycast_voxel, target_block_world_aabb,
};
use crate::renderer::{
    RemoteAvatarPose, RendererQualityConfig, TransitGpuRenderer, project_world_to_hud,
    reversed_z_view_proj,
};
use crate::signage_gpu::SignageGpuManager;
use crate::sim::{
    SimTickStats, TransitServerSim, TransitSimSnapshot, build_siding_car_model_map,
    snapshot_from_network,
};
use crate::ui_overlay::{
    ActiveOverlay, ChatState, GraphicsSettingsView, MAP_VISIBLE_ROWS, MultiplayerHudInfo,
    RemoteNameTag, SystemMapData, SystemMapState, system_map_click_station,
};
use crate::vanilla_gui::{
    CreativeCatalog, CreativeInventoryState, CreativeTab, HotbarItem, PauseAction,
    VanillaSettingsAction, build_creative_catalog, creative_filtered_items,
    creative_inventory_hit_test, default_hotbar_items, held_block_visual_for_item,
    pause_menu_click, resolve_block_item_visual, vanilla_settings_click,
};
use crate::vanilla_passes::{BlockParticle, BreakCrackState, FirstPersonHandState};
use crate::world_loader::{
    ChunkStreamManager, DEFAULT_RENDER_DISTANCE, DEFAULT_Y_MAX, DEFAULT_Y_MIN, VoxelCollisionWorld,
};
use ahash::{AHashMap, AHashSet};
use frankrail_audio::{AudioConfig, VanillaAudioEngine, material_for_block};
use frankrail_block_models::{AtlasConfig, BlockModelEngine};
use frankrail_net::{
    BlockEditEntry, FrankRailNetClient, PlayerMoveMode, RemotePlayerState, S2C, WorldDeltaStore,
    decode_chunk_blob,
};
use frankrail_vanilla_assets::extract_all_jcmbench_block_entities;
use glam::{DVec3, Vec3};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{
    DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

#[derive(Clone, Debug)]
pub struct PlayConfig {
    pub save_dir: PathBuf,
    pub backend: String,
    pub horizon_root: Option<PathBuf>,
    pub assets_dir: Option<PathBuf>,
    pub initial_time: TimeOfDay,
    pub render_distance: i32,
    pub quality: RendererQualityConfig,
    pub vsync: bool,
    pub connect_addr: Option<String>,
    pub username: String,
    pub overlay_dir: Option<PathBuf>,
    pub smoke_frames: Option<usize>,
}

impl Default for PlayConfig {
    fn default() -> Self {
        Self {
            save_dir: PathBuf::new(),
            backend: "vulkan".into(),
            horizon_root: None,
            assets_dir: None,
            initial_time: TimeOfDay::Day,
            render_distance: DEFAULT_RENDER_DISTANCE,
            quality: RendererQualityConfig::default(),
            vsync: false,
            connect_addr: None,
            username: "TransitEngineer".into(),
            overlay_dir: None,
            smoke_frames: None,
        }
    }
}

#[derive(Serialize)]
struct PlaySmokeSummary {
    backend: String,
    adapter: String,
    surface_format: String,
    resolution: [u32; 2],
    frames_rendered: usize,
    mean_fps: f64,
    regions_indexed: usize,
    total_available_chunks: usize,
    loaded_chunks: usize,
    atlas_total_tiles: usize,
    vehicle_models_authentic: usize,
    signage_quads_active: usize,
    walk_collision_grounded: bool,
    train_ride_attached: bool,
    train_camera_toggled: bool,
    block_edit_remeshed: bool,
    system_map_rendered: bool,
    raycast_hits: usize,
    modded_raycast_hit: Option<String>,
    nearest_station: Option<String>,
    multiplayer_mode: bool,
    multiplayer_connected: bool,
    mp_rtt_ms: Option<f64>,
    remote_players_seen: usize,
    mp_block_deltas_received: usize,
    mp_transit_snapshots_received: usize,
}

#[derive(Clone, Debug)]
struct RemotePlayerEntry {
    player_id: u32,
    username: String,
    pos: Vec3,
    target_pos: Vec3,
    yaw_deg: f32,
    pitch_deg: f32,
    walk_phase: f32,
    accent_rgb: [f32; 3],
}

#[derive(Clone, Debug)]
struct UndoRecord {
    x: i32,
    y: i32,
    z: i32,
    prev_block_id: String,
    prev_properties: Vec<(String, String)>,
    sp_snapshot_id: Option<String>,
}

fn avatar_accent_color(player_id: u32) -> [f32; 3] {
    const PALETTE: &[[f32; 3]] = &[
        [0.18, 0.78, 0.58], // FrankRail emerald
        [0.24, 0.66, 0.94], // Sky blue
        [0.95, 0.66, 0.20], // Hi-vis amber
        [0.86, 0.36, 0.56], // Rose magenta
        [0.58, 0.46, 0.94], // Indigo
    ];
    PALETTE[(player_id as usize) % PALETTE.len()]
}

fn remote_entry_from_state(st: &RemotePlayerState) -> RemotePlayerEntry {
    let p = Vec3::new(st.x as f32, st.y as f32, st.z as f32);
    RemotePlayerEntry {
        player_id: st.player_id,
        username: st.username.clone(),
        pos: p,
        target_pos: p,
        yaw_deg: st.yaw,
        pitch_deg: st.pitch,
        walk_phase: 0.0,
        accent_rgb: avatar_accent_color(st.player_id),
    }
}

struct GpuSurfaceState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    caps_present_modes: Vec<wgpu::PresentMode>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    depth_tex: wgpu::Texture,
    depth_view: wgpu::TextureView,
    renderer: TransitGpuRenderer,
    signage: Option<SignageGpuManager>,
    backend_name: String,
    adapter_name: String,
}

fn create_depth(device: &wgpu::Device, width: u32, height: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("frankrail-play-depth-revz"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

fn choose_present_mode(modes: &[wgpu::PresentMode], vsync: bool) -> wgpu::PresentMode {
    if vsync {
        wgpu::PresentMode::Fifo
    } else if modes.contains(&wgpu::PresentMode::Mailbox) {
        wgpu::PresentMode::Mailbox
    } else if modes.contains(&wgpu::PresentMode::Immediate) {
        wgpu::PresentMode::Immediate
    } else {
        wgpu::PresentMode::Fifo
    }
}

struct PlayApp {
    cfg: PlayConfig,
    world: WorldData,
    block_engine: Arc<BlockModelEngine>,
    streamer: ChunkStreamManager,
    collision_world: Arc<VoxelCollisionWorld>,
    sim: Option<TransitServerSim>,
    hud: HudRasterizer,
    player: PlayerController,
    gpu: Option<GpuSurfaceState>,

    // Multiplayer & Local Persistence
    net_client: Option<FrankRailNetClient>,
    siding_car_models: AHashMap<(i64, u8), String>,
    remote_players: HashMap<u32, RemotePlayerEntry>,
    mp_sim_snapshot: TransitSimSnapshot,
    mp_server_tps: Option<f32>,
    mp_server_mspt: f32,
    mp_snapshot_tick: u64,
    requested_mp_chunks: AHashSet<(i32, i32)>,
    last_move_sent: Instant,
    local_delta_store: Option<WorldDeltaStore>,
    undo_stack: Vec<UndoRecord>,

    // Interactive Gameplay, Audio, Vanilla GUI & Overlays
    audio: VanillaAudioEngine,
    hotbar_items: [HotbarItem; 9],
    creative_catalog: CreativeCatalog,
    creative_state: CreativeInventoryState,
    f3_open: bool,
    item_toast_timer: f32,
    hand_swing_progress: f32,
    hand_equip_progress: f32,
    particles: Vec<BlockParticle>,
    break_crack: Option<BreakCrackState>,
    selected_hotbar_slot: usize,
    active_overlay: ActiveOverlay,
    system_map_data: SystemMapData,
    system_map_state: SystemMapState,
    chat_state: ChatState,
    vsync_enabled: bool,
    cursor_pos_phys: (f64, f64),
    last_raycast_hit: Option<RaycastHit>,

    cursor_captured: bool,
    last_frame_instant: Instant,
    last_hud_instant: Instant,
    last_pids_check: Instant,
    smoothed_fps: f32,
    frames_rendered: usize,
    fps_accum: f64,

    // Smoke test telemetry
    smoke_walk_grounded: bool,
    smoke_train_attached: bool,
    smoke_train_cam_toggled: bool,
    smoke_block_edit_remeshed: bool,
    smoke_system_map_rendered: bool,
    smoke_raycast_hits: usize,
    smoke_modded_hit: Option<String>,
    smoke_station: Option<String>,
    smoke_remote_seen: usize,
    smoke_mp_deltas: usize,
    smoke_mp_snaps: usize,
}

impl PlayApp {
    fn new(cfg: PlayConfig) -> Self {
        println!("=== FrankRail Horizon v4 — Playable AAA Transit Engine (--play) ===");
        let t_eng = Instant::now();
        let block_engine = if let Some(ref extra) = cfg.assets_dir {
            Arc::new(BlockModelEngine::load_with_extra(
                std::slice::from_ref(extra),
                AtlasConfig::default(),
            ))
        } else {
            Arc::new(BlockModelEngine::load_default(AtlasConfig::default()))
        };
        println!(
            "BlockModelEngine ready in {:.1} ms: {}x{} ({} tiles, {} mips)",
            t_eng.elapsed().as_secs_f64() * 1000.0,
            block_engine.atlas.atlas_size,
            block_engine.atlas.atlas_size,
            block_engine.atlas.stats.total_tiles_packed,
            block_engine.atlas.stats.mip_levels
        );

        let world = load_mtr_overworld(&cfg.save_dir).expect("load MTR overworld for --play");
        println!(
            "Loaded MTR network: {} rails, {} stations, {} platforms, {} routes, {} lifts",
            world.rails.len(),
            world.stations.len(),
            world.platforms.len(),
            world.routes.len(),
            world.lifts.len()
        );

        let siding_car_models = build_siding_car_model_map(&world);
        let system_map_data = SystemMapData::build(&world);
        println!(
            "SystemMapData ready: {} colored rail segments, {} searchable bilingual stations",
            system_map_data.rails.len(),
            system_map_data.stations.len()
        );

        let streamer = ChunkStreamManager::new(
            cfg.save_dir.clone(),
            Arc::clone(&block_engine),
            cfg.render_distance,
            DEFAULT_Y_MIN,
            DEFAULT_Y_MAX,
        );
        println!(
            "ChunkStreamManager indexed {} regions / {} chunks (render distance = {} chunks)",
            streamer.region_count, streamer.total_available_chunks, streamer.render_distance
        );
        let collision_world = streamer.collision_world();

        let hud = HudRasterizer::new_with_atlas(
            cfg.horizon_root.as_deref(),
            Some(&block_engine.atlas),
        );
        let audio = VanillaAudioEngine::new(if cfg.smoke_frames.is_some() {
            AudioConfig::headless()
        } else {
            AudioConfig::default()
        });
        let a_st = audio.stats();
        println!(
            "VanillaAudioEngine ready (live_audio={}, vanilla_oggs={}, mtr_oggs={}, cached={})",
            a_st.backend_active,
            a_st.vanilla_sounds_indexed,
            a_st.mtr_sounds_indexed,
            a_st.decoded_clips_cached
        );
        let hotbar_items = default_hotbar_items(&block_engine);
        let creative_catalog = build_creative_catalog(&block_engine);
        println!(
            "Vanilla Creative Inventory ready: {} total blocks ({} MTR/JCM transit blocks)",
            creative_catalog.all_items.len(),
            creative_catalog.by_tab[CreativeTab::MtrTransit as usize].len()
        );

        let mut player = PlayerController::default();
        player.time_of_day = cfg.initial_time;
        if cfg.smoke_frames.is_none() {
            player.mode = MovementMode::WalkCollision;
        }

        let mut chat_state = ChatState::default();
        let mut net_client: Option<FrankRailNetClient> = None;
        let mut remote_players: HashMap<u32, RemotePlayerEntry> = HashMap::new();
        let mut local_delta_store: Option<WorldDeltaStore> = None;

        if let Some(ref addr) = cfg.connect_addr {
            println!("Connecting to FrankRail multiplayer server at {addr} as '{}' ...", cfg.username);
            match FrankRailNetClient::connect_with_view_distance(
                addr.as_str(),
                cfg.username.clone(),
                cfg.render_distance.clamp(6, 24) as u8,
            ) {
                Ok(client) => {
                    let w = client.welcome().clone();
                    println!(
                        "Connected! player_id={}, spawn=({:.1},{:.1},{:.1}), existing_players={}, rails={}",
                        w.player_id,
                        w.spawn[0],
                        w.spawn[1],
                        w.spawn[2],
                        w.existing_players.len(),
                        w.world_info.rails
                    );
                    player.eye_pos = DVec3::new(w.spawn[0], w.spawn[1], w.spawn[2]);
                    player.time_of_day = TimeOfDay::from_normalized(w.time_of_day);
                    for rp in &w.existing_players {
                        if rp.player_id != w.player_id {
                            remote_players.insert(rp.player_id, remote_entry_from_state(rp));
                        }
                    }
                    let _ = client.send_ping();
                    chat_state.push(
                        "System",
                        format!(
                            "已连接服务器 {addr} · 玩家 {} (在线 {} 人)",
                            cfg.username,
                            remote_players.len() + 1
                        ),
                        true,
                    );
                    net_client = Some(client);
                }
                Err(e) => {
                    eprintln!("Failed to connect to {addr}: {e}");
                    chat_state.push(
                        "System",
                        format!("连接服务器失败 ({addr}): {e}，已回退本地模式"),
                        true,
                    );
                }
            }
        } else {
            if let Some(ref odir) = cfg.overlay_dir {
                match WorldDeltaStore::open(odir) {
                    Ok(store) => {
                        let st = store.stats();
                        println!(
                            "Local WorldDeltaStore ready at {} ({} active edits, {} snapshots)",
                            odir.display(),
                            st.active_edits,
                            st.snapshots
                        );
                        local_delta_store = Some(store);
                    }
                    Err(e) => eprintln!("Local overlay open warning: {e}"),
                }
            }
            chat_state.push(
                "System",
                "已进入 1.20.1 原版模式 | E 创造背包 · F3 调试信息 · T 聊天 · M/Tab 线路图 · Esc 菜单",
                true,
            );
        }

        let vsync_enabled = cfg.vsync;
        let smoke_remote_seen = remote_players.len();
        let now = Instant::now();
        Self {
            cfg,
            world,
            block_engine,
            streamer,
            collision_world,
            sim: None,
            hud,
            player,
            gpu: None,
            net_client,
            siding_car_models,
            remote_players,
            mp_sim_snapshot: TransitSimSnapshot::default(),
            mp_server_tps: None,
            mp_server_mspt: 0.0,
            mp_snapshot_tick: 0,
            requested_mp_chunks: AHashSet::with_capacity(512),
            last_move_sent: now - Duration::from_secs(1),
            local_delta_store,
            undo_stack: Vec::new(),
            audio,
            hotbar_items,
            creative_catalog,
            creative_state: CreativeInventoryState::default(),
            f3_open: false,
            item_toast_timer: 2.4,
            hand_swing_progress: 0.0,
            hand_equip_progress: 1.0,
            particles: Vec::with_capacity(64),
            break_crack: None,
            selected_hotbar_slot: 0,
            active_overlay: ActiveOverlay::None,
            system_map_data,
            system_map_state: SystemMapState::default(),
            chat_state,
            vsync_enabled,
            cursor_pos_phys: (0.0, 0.0),
            last_raycast_hit: None,
            cursor_captured: false,
            last_frame_instant: now,
            last_hud_instant: now - Duration::from_secs(1),
            last_pids_check: now - Duration::from_secs(1),
            smoothed_fps: 60.0,
            frames_rendered: 0,
            fps_accum: 0.0,
            smoke_walk_grounded: false,
            smoke_train_attached: false,
            smoke_train_cam_toggled: false,
            smoke_block_edit_remeshed: false,
            smoke_system_map_rendered: false,
            smoke_raycast_hits: 0,
            smoke_modded_hit: None,
            smoke_station: None,
            smoke_remote_seen,
            smoke_mp_deltas: 0,
            smoke_mp_snaps: 0,
        }
    }

    fn set_cursor_capture(&mut self, capture: bool) {
        let Some(gpu) = &self.gpu else { return };
        if capture {
            let ok = gpu
                .window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| gpu.window.set_cursor_grab(CursorGrabMode::Confined))
                .is_ok();
            gpu.window.set_cursor_visible(!ok);
            self.cursor_captured = ok;
        } else {
            let _ = gpu.window.set_cursor_grab(CursorGrabMode::None);
            gpu.window.set_cursor_visible(true);
            self.cursor_captured = false;
        }
    }

    fn open_overlay(&mut self, overlay: ActiveOverlay) {
        self.active_overlay = overlay;
        self.player.input = InputState::default();
        if overlay != ActiveOverlay::None {
            self.set_cursor_capture(false);
        }
        if overlay == ActiveOverlay::Chat {
            self.chat_state.opened_at = Instant::now();
        }
        self.force_hud_refresh();
    }

    fn force_hud_refresh(&mut self) {
        self.last_hud_instant = Instant::now() - Duration::from_secs(1);
    }

    fn apply_local_overlay_to_chunks(&mut self, coords: &[(i32, i32)]) {
        let Some(ref store) = self.local_delta_store else {
            return;
        };
        let mut all_edits = Vec::new();
        for &(cx, cz) in coords {
            let (_, edits) = store.chunk_edits(cx, cz);
            all_edits.extend(edits);
        }
        if all_edits.is_empty() {
            return;
        }
        let remeshed = self.streamer.apply_delta_entries(&all_edits);
        if let Some(gpu) = &mut self.gpu {
            for m in &remeshed {
                gpu.renderer.upload_chunk_mesh(&gpu.device, m);
            }
        }
    }

    fn request_mp_chunks_around(&mut self, cam_cx: i32, cam_cz: i32, radius: i32) {
        let Some(ref client) = self.net_client else {
            return;
        };
        if !client.is_connected() {
            return;
        }
        let mut to_req = Vec::new();
        let r = radius.clamp(2, 8);
        for dz in -r..=r {
            for dx in -r..=r {
                if dx * dx + dz * dz > r * r {
                    continue;
                }
                let c = (cam_cx + dx, cam_cz + dz);
                if self.requested_mp_chunks.insert(c) {
                    to_req.push(c);
                    if to_req.len() >= 48 {
                        break;
                    }
                }
            }
            if to_req.len() >= 48 {
                break;
            }
        }
        if !to_req.is_empty() {
            let _ = client.request_chunks(to_req);
        }
    }

    fn perform_block_edit(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        block_id: &str,
        properties: Vec<(String, String)>,
        record_undo: bool,
        label: &str,
    ) -> bool {
        if record_undo {
            let (prev_id, prev_props) = self
                .streamer
                .get_block_state_full(x, y, z)
                .unwrap_or_else(|| ("minecraft:air".to_string(), Vec::new()));
            let sp_snapshot_id = if self.net_client.is_none()
                && let Some(ref store) = self.local_delta_store
            {
                store
                    .apply_batch(
                        label,
                        self.cfg.username.clone(),
                        vec![BlockEditEntry {
                            x,
                            y,
                            z,
                            block_id: block_id.to_string(),
                            properties: properties.clone(),
                        }],
                    )
                    .ok()
                    .map(|r| r.snapshot_id)
            } else {
                None
            };
            self.undo_stack.push(UndoRecord {
                x,
                y,
                z,
                prev_block_id: prev_id,
                prev_properties: prev_props,
                sp_snapshot_id,
            });
        }

        let remeshed = self.streamer.set_block_and_remesh(x, y, z, block_id, &properties);
        if let Some(gpu) = &mut self.gpu {
            for m in &remeshed {
                gpu.renderer.upload_chunk_mesh(&gpu.device, m);
            }
        }
        if let Some(ref client) = self.net_client
            && client.is_connected()
        {
            let _ = client.send_block_edit(x, y, z, block_id.to_string(), properties);
        }
        !remeshed.is_empty()
    }

    fn select_hotbar_slot(&mut self, slot: usize) {
        let clamped = slot.min(8);
        if self.selected_hotbar_slot != clamped {
            self.selected_hotbar_slot = clamped;
            self.item_toast_timer = 2.5;
            self.hand_equip_progress = 0.0;
        }
        self.force_hud_refresh();
    }

    fn spawn_break_particles(&mut self, bx: i32, by: i32, bz: i32, block_id: &str) {
        let (_, uv_side, _, tint) = resolve_block_item_visual(&self.block_engine, block_id);
        let base = Vec3::new(bx as f32 + 0.5, by as f32 + 0.5, bz as f32 + 0.5);
        for i in 0..14 {
            let fi = i as f32;
            let ang = fi * 2.399_963;
            let elev = 0.35 + ((i * 7) % 10) as f32 * 0.06;
            let speed = 1.6 + ((i * 13) % 10) as f32 * 0.25;
            let dir = Vec3::new(ang.cos(), elev, ang.sin()).normalize();
            let du = (uv_side[2] - uv_side[0]) * 0.25;
            let dv = (uv_side[3] - uv_side[1]) * 0.25;
            let ou = uv_side[0] + ((i % 3) as f32) * du;
            let ov = uv_side[1] + (((i / 3) % 3) as f32) * dv;
            self.particles.push(BlockParticle {
                pos: base + Vec3::new(ang.cos() * 0.28, ((i % 4) as f32 - 1.5) * 0.18, ang.sin() * 0.28),
                vel: dir * speed + Vec3::new(0.0, 2.2, 0.0),
                uv_rect: [ou, ov, ou + du, ov + dv],
                tint: [tint[0], tint[1], tint[2], 1.0],
                scale: 0.10 + (i % 3) as f32 * 0.03,
                age: 0.0,
                max_age: 0.55 + (i % 4) as f32 * 0.12,
            });
        }
    }

    fn perform_break_targeted_block(&mut self) {
        let Some(hit) = self.last_raycast_hit.clone() else {
            return;
        };
        if hit.distance > 8.0 {
            return;
        }
        self.hand_swing_progress = 0.001;
        let [x, y, z] = hit.block_pos;
        if self.perform_block_edit(x, y, z, "minecraft:air", Vec::new(), true, "player-break") {
            self.audio.play_dig_break(material_for_block(&hit.block_id));
            self.spawn_break_particles(x, y, z, &hit.block_id);
            self.smoke_block_edit_remeshed = true;
            self.force_hud_refresh();
        }
    }

    fn perform_place_selected_block(&mut self) {
        let Some(hit) = self.last_raycast_hit.clone() else {
            return;
        };
        if hit.distance > 8.0 {
            return;
        }
        let px = hit.block_pos[0] + hit.face_normal[0];
        let py = hit.block_pos[1] + hit.face_normal[1];
        let pz = hit.block_pos[2] + hit.face_normal[2];
        if player_intersects_block(self.player.eye_pos, px, py, pz) {
            return;
        }
        self.hand_swing_progress = 0.001;
        let item = self.hotbar_items[self.selected_hotbar_slot.min(8)].clone();
        let facing = cardinal_facing_from_yaw(self.player.yaw_deg);
        let props = item.placement_properties(facing);
        if self.perform_block_edit(px, py, pz, &item.block_id, props, true, "player-place") {
            self.audio.play_place(material_for_block(&item.block_id));
            self.smoke_block_edit_remeshed = true;
            self.force_hud_refresh();
        }
    }

    fn perform_pick_block(&mut self) {
        let Some(hit) = self.last_raycast_hit.clone() else {
            return;
        };
        if hit.distance > 16.0 || hit.block_id == "minecraft:air" {
            return;
        }
        let (uv_top, uv_side, tint_top, tint_side) =
            resolve_block_item_visual(&self.block_engine, &hit.block_id);
        let slot = self.selected_hotbar_slot.min(8);
        self.hotbar_items[slot] = HotbarItem {
            block_id: hit.block_id.clone(),
            display_name: hit.block_id.clone(),
            uv_top,
            uv_side,
            tint_top,
            tint_side,
        };
        self.audio.play_ui_click();
        self.item_toast_timer = 2.5;
        self.hand_equip_progress = 0.0;
        self.force_hud_refresh();
    }

    fn perform_undo(&mut self) {
        let Some(rec) = self.undo_stack.pop() else {
            self.chat_state.push("System", "没有可撤销的方块编辑 | Nothing to undo", true);
            return;
        };
        if self.net_client.is_none()
            && let (Some(store), Some(snap_id)) = (&self.local_delta_store, &rec.sp_snapshot_id)
        {
            let _ = store.rollback(snap_id);
        }
        let _ = self.perform_block_edit(
            rec.x,
            rec.y,
            rec.z,
            &rec.prev_block_id,
            rec.prev_properties,
            false,
            "player-undo",
        );
        self.chat_state.push(
            "System",
            format!(
                "已撤销编辑 ({}, {}, {}) -> {}",
                rec.x, rec.y, rec.z, rec.prev_block_id
            ),
            true,
        );
    }

    fn teleport_to_station_index(&mut self, st_idx: usize) {
        let Some(st) = self.system_map_data.stations.get(st_idx).cloned() else {
            return;
        };
        let target = DVec3::new(st.center[0], st.center[1] + 2.0, st.center[2]);
        self.player.teleport_to(target, None, Some(10.0));
        if let Some(ref client) = self.net_client
            && client.is_connected()
        {
            let _ = client.send_chat(format!(
                "/tp {:.1} {:.1} {:.1}",
                target.x, target.y, target.z
            ));
        }
        self.chat_state.push(
            "System",
            format!(
                "已传送至 {} ({:.0}, {:.0}, {:.0})",
                st.display_name, target.x, target.y, target.z
            ),
            true,
        );
        self.active_overlay = ActiveOverlay::None;
        self.force_hud_refresh();
    }

    fn apply_vanilla_settings_action(&mut self, action: VanillaSettingsAction) {
        self.audio.play_ui_click();
        match action {
            VanillaSettingsAction::ToggleVanillaVsShaders => {
                if let Some(gpu) = &mut self.gpu {
                    let next_vanilla = !gpu.renderer.quality.vanilla_mode;
                    gpu.renderer.quality.vanilla_mode = next_vanilla;
                    gpu.renderer.quality.shadows_enabled = !next_vanilla;
                    gpu.renderer.quality.bloom_enabled = !next_vanilla;
                }
            }
            VanillaSettingsAction::ToggleShadows => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.renderer.quality.shadows_enabled = !gpu.renderer.quality.shadows_enabled;
                    if gpu.renderer.quality.shadows_enabled {
                        gpu.renderer.quality.vanilla_mode = false;
                    }
                }
            }
            VanillaSettingsAction::ToggleMsaa => {
                if let Some(gpu) = &mut self.gpu {
                    let next = if gpu.renderer.quality.msaa_samples >= 4 { 1 } else { 4 };
                    gpu.renderer.set_msaa_samples(&gpu.device, &gpu.queue, next);
                }
            }
            VanillaSettingsAction::ToggleBloom => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.renderer.quality.bloom_enabled = !gpu.renderer.quality.bloom_enabled;
                    if gpu.renderer.quality.bloom_enabled {
                        gpu.renderer.quality.vanilla_mode = false;
                    }
                }
            }
            VanillaSettingsAction::DecreaseRenderDistance => {
                let rd = self.streamer.render_distance - 2;
                self.streamer.set_render_distance(rd);
            }
            VanillaSettingsAction::IncreaseRenderDistance => {
                let rd = self.streamer.render_distance + 2;
                self.streamer.set_render_distance(rd);
            }
            VanillaSettingsAction::ToggleVsync => {
                self.vsync_enabled = !self.vsync_enabled;
                if let Some(gpu) = &mut self.gpu
                    && gpu.config.width > 0
                    && gpu.config.height > 0
                {
                    gpu.config.present_mode =
                        choose_present_mode(&gpu.caps_present_modes, self.vsync_enabled);
                    gpu.surface.configure(&gpu.device, &gpu.config);
                }
            }
            VanillaSettingsAction::DecreaseVolume => {
                let v = (self.audio.master_volume() - 0.1).max(0.0);
                self.audio.set_master_volume(v);
            }
            VanillaSettingsAction::IncreaseVolume => {
                let v = (self.audio.master_volume() + 0.1).min(1.0);
                self.audio.set_master_volume(v);
            }
            VanillaSettingsAction::Done => {
                self.active_overlay = ActiveOverlay::None;
            }
        }
        self.force_hud_refresh();
    }

    fn execute_chat_submission(&mut self, raw: String) {
        let text = raw.trim().to_string();
        if text.is_empty() {
            return;
        }

        if let Some(cmd_line) = text.strip_prefix('/') {
            let mut parts = cmd_line.split_whitespace();
            let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
            let rest = cmd_line.get(cmd.len()..).unwrap_or("").trim();

            match cmd.as_str() {
                "tp" => {
                    let nums: Vec<f64> = rest
                        .split_whitespace()
                        .filter_map(|t| t.parse::<f64>().ok())
                        .collect();
                    if nums.len() == 3 {
                        let dst = DVec3::new(nums[0], nums[1], nums[2]);
                        self.player.teleport_to(dst, None, None);
                        if let Some(ref c) = self.net_client
                            && c.is_connected()
                        {
                            let _ = c.send_chat(text);
                        } else {
                            self.chat_state.push(
                                "System",
                                format!("已传送至 ({:.1}, {:.1}, {:.1})", dst.x, dst.y, dst.z),
                                true,
                            );
                        }
                    } else {
                        self.chat_state.push("System", "用法: /tp <x> <y> <z>", true);
                    }
                }
                "station" => {
                    if rest.is_empty() {
                        self.chat_state.push(
                            "System",
                            format!("用法: /station <站名> (共 {} 座车站)", self.system_map_data.stations.len()),
                            true,
                        );
                    } else {
                        let matches = self.system_map_data.filtered_station_indices(rest);
                        if let Some(&first_idx) = matches.first() {
                            self.teleport_to_station_index(first_idx);
                        } else {
                            self.chat_state.push(
                                "System",
                                format!("未找到匹配车站: {rest}"),
                                true,
                            );
                        }
                    }
                }
                "time" => {
                    let arg = rest.to_ascii_lowercase();
                    match arg.as_str() {
                        "day" | "noon" => self.player.time_of_day = TimeOfDay::Day,
                        "sunset" | "dusk" => self.player.time_of_day = TimeOfDay::Sunset,
                        "night" | "midnight" => self.player.time_of_day = TimeOfDay::Night,
                        _ => {
                            self.chat_state
                                .push("System", "用法: /time day | sunset | night", true);
                            return;
                        }
                    }
                    if let Some(ref c) = self.net_client
                        && c.is_connected()
                    {
                        let _ = c.send_chat(text);
                    } else {
                        self.chat_state.push(
                            "System",
                            format!("已切换时间: {}", self.player.time_of_day.label()),
                            true,
                        );
                    }
                }
                "train" => {
                    let snap = self.active_sim_snapshot();
                    let sub = rest.to_ascii_lowercase();
                    if sub == "ride" {
                        self.player.toggle_train_ride(&snap);
                        self.chat_state.push("System", "已切换乘车视角 (按 C 切换驾驶室/第三人称)", true);
                    } else if sub == "next" {
                        self.player.cycle_train(1, &snap);
                        self.chat_state.push("System", "已切换至下一班运行列车", true);
                    } else if let Some(ref c) = self.net_client
                        && c.is_connected()
                    {
                        let _ = c.send_chat(text);
                    } else {
                        self.chat_state.push(
                            "System",
                            format!(
                                "当前实时列车: {} 节车厢 / {} 台电梯 (输入 /train ride 登车, /train next 换车)",
                                snap.cars.len(),
                                snap.lifts.len()
                            ),
                            true,
                        );
                    }
                }
                "undo" => {
                    self.perform_undo();
                }
                "save" => {
                    if let Some(ref c) = self.net_client
                        && c.is_connected()
                    {
                        let _ = c.send_chat("/save");
                    } else if let Some(ref store) = self.local_delta_store {
                        match store.save_now() {
                            Ok(ds) => self.chat_state.push(
                                "System",
                                format!(
                                    "已保存本地增量修改: {} 处方块 ({} 个快照)",
                                    ds.active_edits, ds.snapshots
                                ),
                                true,
                            ),
                            Err(e) => self.chat_state.push("System", format!("保存失败: {e}"), true),
                        }
                    } else {
                        self.chat_state.push(
                            "System",
                            format!(
                                "内存模式当前已记录 {} 步编辑 (启动时加 --overlay-dir 可持久化落盘)",
                                self.undo_stack.len()
                            ),
                            true,
                        );
                    }
                }
                "metrics" => {
                    let loaded = self
                        .gpu
                        .as_ref()
                        .map(|g| g.renderer.geom_stats.loaded_chunks)
                        .unwrap_or(0);
                    let snap = self.active_sim_snapshot();
                    let rtt = self
                        .net_client
                        .as_ref()
                        .and_then(|c| c.rtt_ms())
                        .map(|ms| format!(" · RTT {ms:.1}ms"))
                        .unwrap_or_default();
                    self.chat_state.push(
                        "System",
                        format!(
                            "{:.0} FPS · {} 区块 · {} 轨道 · {} 车厢 · {} 电梯{}",
                            self.smoothed_fps,
                            loaded,
                            self.world.rails.len(),
                            snap.cars.len(),
                            snap.lifts.len(),
                            rtt
                        ),
                        true,
                    );
                    if let Some(ref c) = self.net_client
                        && c.is_connected()
                    {
                        let _ = c.send_chat("/metrics");
                    }
                }
                "help" => {
                    self.chat_state.push(
                        "System",
                        "命令: /tp <x> <y> <z> · /station <站名> · /time day|sunset|night · /train [ride|next] · /undo · /save · /metrics",
                        true,
                    );
                }
                _ => {
                    if let Some(ref c) = self.net_client
                        && c.is_connected()
                    {
                        let _ = c.send_chat(text);
                    } else {
                        self.chat_state
                            .push("System", format!("未知命令 '/{cmd}'，输入 /help 查看帮助"), true);
                    }
                }
            }
            return;
        }

        // Plain chat message
        if let Some(ref c) = self.net_client
            && c.is_connected()
        {
            let _ = c.send_chat(text);
        } else {
            self.chat_state.push(self.cfg.username.clone(), text, false);
        }
    }

    fn active_sim_snapshot(&self) -> TransitSimSnapshot {
        if self.net_client.is_some() && !self.mp_sim_snapshot.cars.is_empty() {
            self.mp_sim_snapshot.clone()
        } else if let Some(ref s) = self.sim {
            s.snapshot.read().unwrap().clone()
        } else {
            self.mp_sim_snapshot.clone()
        }
    }

    fn active_sim_stats(&self) -> SimTickStats {
        if self.net_client.is_some() {
            SimTickStats {
                ticks_executed: self.mp_snapshot_tick,
                mean_mspt: self.mp_server_mspt as f64,
                active_vehicles: self.mp_sim_snapshot.cars.iter().filter(|c| c.is_cab).count(),
                active_cars: self.mp_sim_snapshot.cars.len(),
                active_lifts: self.mp_sim_snapshot.lifts.len(),
                ..Default::default()
            }
        } else if let Some(ref s) = self.sim {
            s.stats.read().unwrap().clone()
        } else {
            SimTickStats::default()
        }
    }

    fn drain_multiplayer_events(&mut self, dt: f32) {
        let events = {
            let Some(ref client) = self.net_client else {
                return;
            };
            client.drain_events()
        };

        let mut new_meshes = Vec::new();
        let my_id = self.net_client.as_ref().map(|c| c.player_id()).unwrap_or(0);

        for ev in events {
            match ev {
                S2C::Welcome {
                    existing_players,
                    time_of_day,
                    ..
                } => {
                    self.player.time_of_day = TimeOfDay::from_normalized(time_of_day);
                    for rp in existing_players {
                        if rp.player_id != my_id {
                            self.remote_players
                                .entry(rp.player_id)
                                .or_insert_with(|| remote_entry_from_state(&rp));
                        }
                    }
                }
                S2C::ChunkBlob { zstd_payload, .. } => {
                    if let Ok(blob) = decode_chunk_blob(&zstd_payload) {
                        if !blob.delta_blocks.is_empty() {
                            new_meshes.extend(self.streamer.ingest_network_chunk_blob(&blob));
                        }
                    }
                }
                S2C::BlockDelta {
                    x,
                    y,
                    z,
                    block_id,
                    properties,
                    ..
                } => {
                    self.smoke_mp_deltas += 1;
                    new_meshes.extend(self.streamer.set_block_and_remesh(x, y, z, &block_id, &properties));
                }
                S2C::PlayerJoin { player } => {
                    if player.player_id != my_id {
                        self.remote_players
                            .insert(player.player_id, remote_entry_from_state(&player));
                        self.smoke_remote_seen = self.smoke_remote_seen.max(self.remote_players.len());
                        self.force_hud_refresh();
                    }
                }
                S2C::PlayerMove {
                    player_id,
                    x,
                    y,
                    z,
                    yaw,
                    pitch,
                    ..
                } => {
                    if player_id != my_id {
                        let ent = self.remote_players.entry(player_id).or_insert_with(|| {
                            RemotePlayerEntry {
                                player_id,
                                username: format!("Player#{player_id}"),
                                pos: Vec3::new(x as f32, y as f32, z as f32),
                                target_pos: Vec3::new(x as f32, y as f32, z as f32),
                                yaw_deg: yaw,
                                pitch_deg: pitch,
                                walk_phase: 0.0,
                                accent_rgb: avatar_accent_color(player_id),
                            }
                        });
                        ent.target_pos = Vec3::new(x as f32, y as f32, z as f32);
                        ent.yaw_deg = yaw;
                        ent.pitch_deg = pitch;
                        self.smoke_remote_seen = self.smoke_remote_seen.max(self.remote_players.len());
                    }
                }
                S2C::PlayerLeave { player_id, .. } => {
                    self.remote_players.remove(&player_id);
                    self.force_hud_refresh();
                }
                S2C::TransitSnapshot {
                    sim_millis,
                    vehicles,
                    lifts,
                    arrivals,
                    ..
                } => {
                    self.mp_snapshot_tick += 1;
                    self.smoke_mp_snaps += 1;
                    self.mp_sim_snapshot = snapshot_from_network(
                        self.mp_snapshot_tick,
                        sim_millis,
                        &vehicles,
                        &lifts,
                        &arrivals,
                        &self.siding_car_models,
                    );
                }
                S2C::ChatBroadcast {
                    sender,
                    text,
                    is_system,
                } => {
                    self.chat_state.push(sender, text, is_system);
                    self.force_hud_refresh();
                }
                S2C::TimeSync {
                    time_of_day,
                    server_tps,
                    server_mspt,
                } => {
                    self.player.time_of_day = TimeOfDay::from_normalized(time_of_day);
                    self.mp_server_tps = Some(server_tps);
                    self.mp_server_mspt = server_mspt;
                }
                S2C::Pong { .. } | S2C::Error { .. } => {}
            }
        }

        if let Some(gpu) = &mut self.gpu {
            for m in &new_meshes {
                gpu.renderer.upload_chunk_mesh(&gpu.device, m);
            }
        }

        // Smoothly interpolate remote player positions & animate stride phase
        let lerp_a = (1.0 - (-14.0 * dt).exp()).clamp(0.05, 1.0);
        for rp in self.remote_players.values_mut() {
            let delta = rp.target_pos - rp.pos;
            let dist = delta.length();
            if dist > 20.0 {
                rp.pos = rp.target_pos;
            } else {
                rp.pos += delta * lerp_a;
                if dist > 0.02 {
                    rp.walk_phase += (dist * 3.8).min(12.0 * dt);
                }
            }
        }

        // Publish our own pose at 20 Hz to the server
        let now = Instant::now();
        if now.duration_since(self.last_move_sent) >= Duration::from_millis(50)
            && let Some(ref client) = self.net_client
            && client.is_connected()
        {
            let mode = match self.player.mode {
                MovementMode::FreeFly => PlayerMoveMode::Fly,
                MovementMode::WalkCollision => PlayerMoveMode::Walk,
                MovementMode::TrainRide => PlayerMoveMode::Ride,
            };
            let feet_y = self.player.eye_pos.y - crate::player::PLAYER_EYE_HEIGHT;
            let _ = client.send_move(
                self.player.eye_pos.x,
                feet_y,
                self.player.eye_pos.z,
                self.player.yaw_deg,
                self.player.pitch_deg,
                mode,
                self.player.ride_key.map(|k| k.vehicle_id),
            );
            self.last_move_sent = now;
        }
    }

    fn shutdown(&mut self) {
        if let Some(c) = self.net_client.take() {
            c.disconnect();
        }
        if let Some(ref store) = self.local_delta_store {
            let _ = store.save_now();
        }
        if let Some(s) = self.sim.take() {
            let _ = s.stop_and_stats();
        }
    }
}

impl ApplicationHandler for PlayApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        let title = if let Some(ref addr) = self.cfg.connect_addr {
            format!(
                "FrankRail Horizon v4 — Multiplayer ({} @ {addr})",
                self.cfg.username
            )
        } else {
            "FrankRail Horizon v4 — AAA Textured MTR Transit Engine".to_string()
        };
        let attrs = Window::default_attributes()
            .with_title(title)
            .with_inner_size(LogicalSize::new(1440u32, 810u32));
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .expect("create interactive desktop window"),
        );

        let backends = match self.cfg.backend.to_ascii_lowercase().as_str() {
            "dx12" => wgpu::Backends::DX12,
            _ => wgpu::Backends::VULKAN,
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance
            .create_surface(window.clone())
            .expect("create wgpu window surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("no hardware wgpu adapter for window surface");
        let info = adapter.get_info();
        println!(
            "Interactive Swapchain Adapter: {} ({:?}, {})",
            info.name, info.backend, info.driver_info
        );

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("frankrail-play-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            ..Default::default()
        }))
        .expect("create play wgpu device");

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb
                )
            })
            .unwrap_or(caps.formats[0]);
        let present_mode = choose_present_mode(&caps.present_modes, self.vsync_enabled);
        let phys = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: phys.width.max(1),
            height: phys.height.max(1),
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::default(),
        };
        surface.configure(&device, &config);
        let (depth_tex, depth_view) = create_depth(&device, config.width, config.height);

        let mut renderer = TransitGpuRenderer::new(
            &device,
            &queue,
            format,
            Some(&self.block_engine.atlas),
            self.cfg.assets_dir.as_deref(),
            &[],
            &self.world,
            None,
            None,
            &HashMap::new(),
            &[],
            self.cfg.quality,
        );

        let mut signage = SignageGpuManager::build(
            &self.cfg.save_dir,
            &self.world,
            self.cfg.horizon_root.as_deref(),
            &device,
            renderer.signage_bgl.clone(),
        );
        let bridge = signage.as_ref().map(|s| Arc::clone(&s.bridge));

        // Start local 20 TPS simulator in singleplayer (and keep live signage PIDS ticking!)
        let sim = TransitServerSim::start_with_options(self.world.clone(), bridge, 40);

        let cam_cx = (self.player.eye_pos.x.floor() as i32).div_euclid(16);
        let cam_cz = (self.player.eye_pos.z.floor() as i32).div_euclid(16);
        let core_r = self.cfg.render_distance.min(8);
        let (core_meshes, core_ms) = self.streamer.preload_radius_sync(cam_cx, cam_cz, core_r);
        let core_coords: Vec<(i32, i32)> = core_meshes.iter().map(|m| (m.cx, m.cz)).collect();
        for m in &core_meshes {
            renderer.upload_chunk_mesh(&device, m);
        }
        println!(
            "Preloaded {} core chunks in {:.1} ms (streaming out to radius {} across {} regions)",
            core_meshes.len(),
            core_ms,
            self.streamer.render_distance,
            self.streamer.region_count
        );

        // Load real Vanilla 1.20.1 BlockEntities (chests, beds, signs, hanging signs, banners, beacons, pots!)
        let t_be = Instant::now();
        if let Ok(be_scene) = extract_all_jcmbench_block_entities(&self.cfg.save_dir, None) {
            println!(
                "Loaded real Vanilla BlockEntities in {:.1} ms: {} chests, {} signs, {} hanging signs, {} banners, {} beacons, {} beds, {} pots",
                t_be.elapsed().as_secs_f64() * 1000.0,
                be_scene.stats.chests,
                be_scene.stats.signs,
                be_scene.stats.hanging_signs,
                be_scene.stats.banners,
                be_scene.stats.beacons,
                be_scene.stats.beds,
                be_scene.stats.decorated_pots
            );
            renderer.upload_vanilla_block_entities(&device, &queue, Arc::new(be_scene));
        }

        if let Some(ref mut sg) = signage {
            let loaded = renderer.loaded_chunk_coords();
            sg.sync_loaded_chunks(&device, &queue, &loaded, 2.0);
        }

        self.sim = Some(sim);
        self.gpu = Some(GpuSurfaceState {
            window,
            surface,
            config,
            caps_present_modes: caps.present_modes,
            device,
            queue,
            depth_tex,
            depth_view,
            renderer,
            signage,
            backend_name: format!("{:?}", info.backend),
            adapter_name: info.name,
        });

        // Apply persisted SP edits or request authoritative MP chunk overlays around spawn
        self.apply_local_overlay_to_chunks(&core_coords);
        self.request_mp_chunks_around(cam_cx, cam_cz, 4);
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if self.cursor_captured
            && self.active_overlay == ActiveOverlay::None
            && let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
        {
            self.player.add_mouse_look(dx, dy);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.shutdown();
                event_loop.exit();
            }
            WindowEvent::Focused(false) => {
                // Release cursor capture and clear held keys automatically on focus loss / Alt+Tab!
                self.set_cursor_capture(false);
                self.player.input = InputState::default();
                self.force_hud_refresh();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_pos_phys = (position.x, position.y);
                if self.active_overlay == ActiveOverlay::CreativeInventory
                    && let Some(gpu) = &self.gpu
                {
                    let hx = (position.x as f32 / gpu.config.width.max(1) as f32) * HUD_WIDTH as f32;
                    let hy = (position.y as f32 / gpu.config.height.max(1) as f32) * HUD_HEIGHT as f32;
                    let (_, hov, _) = creative_inventory_hit_test(
                        &self.creative_catalog,
                        &self.creative_state,
                        hx,
                        hy,
                    );
                    if self.creative_state.hovered_item != hov {
                        self.creative_state.hovered_item = hov;
                        self.force_hud_refresh();
                    }
                } else if matches!(
                    self.active_overlay,
                    ActiveOverlay::PauseMenu | ActiveOverlay::GraphicsSettings
                ) {
                    self.force_hud_refresh();
                }
            }
            WindowEvent::Resized(new_size) => {
                // Guard zero-size minimized windows!
                if let Some(gpu) = &mut self.gpu
                    && new_size.width > 0
                    && new_size.height > 0
                {
                    gpu.config.width = new_size.width;
                    gpu.config.height = new_size.height;
                    gpu.surface.configure(&gpu.device, &gpu.config);
                    let (dt, dv) = create_depth(&gpu.device, gpu.config.width, gpu.config.height);
                    gpu.depth_tex = dt;
                    gpu.depth_view = dv;
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let scroll_y = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y as f32) / 40.0,
                };
                if scroll_y.abs() > 0.01 {
                    match self.active_overlay {
                        ActiveOverlay::None => {
                            let step: isize = if scroll_y > 0.0 { -1 } else { 1 };
                            let next =
                                (self.selected_hotbar_slot as isize + step).rem_euclid(9) as usize;
                            self.select_hotbar_slot(next);
                        }
                        ActiveOverlay::CreativeInventory => {
                            let filtered = creative_filtered_items(
                                &self.creative_catalog,
                                &self.creative_state,
                            );
                            let max_scroll = filtered.len().div_ceil(9).saturating_sub(5);
                            if scroll_y > 0.0 {
                                self.creative_state.scroll_row =
                                    self.creative_state.scroll_row.saturating_sub(1);
                            } else {
                                self.creative_state.scroll_row =
                                    (self.creative_state.scroll_row + 1).min(max_scroll);
                            }
                            self.force_hud_refresh();
                        }
                        ActiveOverlay::SystemMap => {
                            let factor = if scroll_y > 0.0 { 1.18 } else { 1.0 / 1.18 };
                            self.system_map_state.zoom =
                                (self.system_map_state.zoom * factor).clamp(0.5, 6.0);
                            self.force_hud_refresh();
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => {
                let hud_xy = self.gpu.as_ref().map(|g| {
                    let w = g.config.width.max(1) as f32;
                    let h = g.config.height.max(1) as f32;
                    (
                        (self.cursor_pos_phys.0 as f32 / w) * HUD_WIDTH as f32,
                        (self.cursor_pos_phys.1 as f32 / h) * HUD_HEIGHT as f32,
                    )
                });
                match self.active_overlay {
                    ActiveOverlay::SystemMap if button == MouseButton::Left => {
                        if let Some((hx, hy)) = hud_xy
                            && let Some(st_idx) = system_map_click_station(
                                hx,
                                hy,
                                &self.system_map_data,
                                &self.system_map_state,
                            )
                        {
                            self.teleport_to_station_index(st_idx);
                        }
                    }
                    ActiveOverlay::CreativeInventory if button == MouseButton::Left => {
                        if let Some((hx, hy)) = hud_xy {
                            let (tab_hit, item_hit, hb_hit) = creative_inventory_hit_test(
                                &self.creative_catalog,
                                &self.creative_state,
                                hx,
                                hy,
                            );
                            if let Some(t) = tab_hit {
                                self.audio.play_ui_click();
                                self.creative_state.active_tab = t;
                                self.creative_state.scroll_row = 0;
                                self.force_hud_refresh();
                            } else if let Some(item_idx) = item_hit {
                                if let Some(it) = self.creative_catalog.all_items.get(item_idx) {
                                    self.audio.play_ui_click();
                                    let slot = self.selected_hotbar_slot.min(8);
                                    self.hotbar_items[slot] = it.clone();
                                    self.item_toast_timer = 2.5;
                                    self.hand_equip_progress = 0.0;
                                    self.force_hud_refresh();
                                }
                            } else if let Some(slot) = hb_hit {
                                self.audio.play_ui_click();
                                self.select_hotbar_slot(slot);
                            }
                        }
                    }
                    ActiveOverlay::PauseMenu if button == MouseButton::Left => {
                        if let Some((hx, hy)) = hud_xy
                            && let Some(act) = pause_menu_click(hx, hy)
                        {
                            self.audio.play_ui_click();
                            match act {
                                PauseAction::BackToGame => {
                                    self.active_overlay = ActiveOverlay::None;
                                    self.set_cursor_capture(true);
                                    self.force_hud_refresh();
                                }
                                PauseAction::OpenVideoSettings => {
                                    self.open_overlay(ActiveOverlay::GraphicsSettings);
                                }
                                PauseAction::OpenSystemMap => {
                                    self.open_overlay(ActiveOverlay::SystemMap);
                                }
                                PauseAction::QuitGame => {
                                    self.shutdown();
                                    event_loop.exit();
                                }
                            }
                        }
                    }
                    ActiveOverlay::GraphicsSettings if button == MouseButton::Left => {
                        if let Some((hx, hy)) = hud_xy
                            && let Some(act) = vanilla_settings_click(hx, hy)
                        {
                            self.apply_vanilla_settings_action(act);
                        }
                    }
                    ActiveOverlay::None => match button {
                        MouseButton::Left => {
                            if !self.cursor_captured {
                                self.set_cursor_capture(true);
                                self.force_hud_refresh();
                            } else {
                                self.perform_break_targeted_block();
                            }
                        }
                        MouseButton::Right => {
                            if self.cursor_captured {
                                self.perform_place_selected_block();
                            }
                        }
                        MouseButton::Middle => {
                            if self.cursor_captured {
                                self.perform_pick_block();
                            }
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            WindowEvent::KeyboardInput { event: key_ev, .. } => {
                let pressed = key_ev.state == ElementState::Pressed;
                let PhysicalKey::Code(code) = key_ev.physical_key else {
                    return;
                };

                // 1. Handle active modal / text-input key routing cleanly (zero keybind collisions!)
                match self.active_overlay {
                    ActiveOverlay::Chat => {
                        if !pressed {
                            return;
                        }
                        match code {
                            KeyCode::Escape => {
                                self.chat_state.input_text.clear();
                                self.active_overlay = ActiveOverlay::None;
                                self.force_hud_refresh();
                            }
                            KeyCode::Enter | KeyCode::NumpadEnter => {
                                let line = std::mem::take(&mut self.chat_state.input_text);
                                self.active_overlay = ActiveOverlay::None;
                                self.execute_chat_submission(line);
                                self.force_hud_refresh();
                            }
                            KeyCode::Backspace => {
                                self.chat_state.input_text.pop();
                                self.force_hud_refresh();
                            }
                            _ => {
                                if let Some(txt) = key_ev.text.as_deref() {
                                    for ch in txt.chars() {
                                        if !ch.is_control() && self.chat_state.input_text.len() < 160
                                        {
                                            self.chat_state.input_text.push(ch);
                                        }
                                    }
                                    self.force_hud_refresh();
                                }
                            }
                        }
                        return;
                    }
                    ActiveOverlay::SystemMap => {
                        if !pressed {
                            return;
                        }
                        let filtered = self
                            .system_map_data
                            .filtered_station_indices(&self.system_map_state.search_query);
                        let count = filtered.len();
                        match code {
                            KeyCode::Escape | KeyCode::Tab if !key_ev.repeat => {
                                self.active_overlay = ActiveOverlay::None;
                                self.force_hud_refresh();
                            }
                            KeyCode::ArrowDown => {
                                if count > 0 {
                                    self.system_map_state.selected_idx =
                                        (self.system_map_state.selected_idx + 1).min(count - 1);
                                    if self.system_map_state.selected_idx
                                        >= self.system_map_state.scroll_offset + MAP_VISIBLE_ROWS
                                    {
                                        self.system_map_state.scroll_offset = self
                                            .system_map_state
                                            .selected_idx
                                            + 1
                                            - MAP_VISIBLE_ROWS;
                                    }
                                    self.force_hud_refresh();
                                }
                            }
                            KeyCode::ArrowUp => {
                                if self.system_map_state.selected_idx > 0 {
                                    self.system_map_state.selected_idx -= 1;
                                    if self.system_map_state.selected_idx
                                        < self.system_map_state.scroll_offset
                                    {
                                        self.system_map_state.scroll_offset =
                                            self.system_map_state.selected_idx;
                                    }
                                    self.force_hud_refresh();
                                }
                            }
                            KeyCode::Enter | KeyCode::NumpadEnter => {
                                if let Some(&st_idx) =
                                    filtered.get(self.system_map_state.selected_idx)
                                {
                                    self.teleport_to_station_index(st_idx);
                                }
                            }
                            KeyCode::Backspace => {
                                self.system_map_state.search_query.pop();
                                self.system_map_state.selected_idx = 0;
                                self.system_map_state.scroll_offset = 0;
                                self.force_hud_refresh();
                            }
                            _ => {
                                if let Some(txt) = key_ev.text.as_deref() {
                                    let mut added = false;
                                    for ch in txt.chars() {
                                        if !ch.is_control()
                                            && self.system_map_state.search_query.len() < 48
                                        {
                                            self.system_map_state.search_query.push(ch);
                                            added = true;
                                        }
                                    }
                                    if added {
                                        self.system_map_state.selected_idx = 0;
                                        self.system_map_state.scroll_offset = 0;
                                        self.force_hud_refresh();
                                    }
                                }
                            }
                        }
                        return;
                    }
                    ActiveOverlay::CreativeInventory => {
                        if !pressed {
                            return;
                        }
                        match code {
                            KeyCode::Escape => {
                                self.audio.play_ui_click();
                                self.active_overlay = ActiveOverlay::None;
                                self.force_hud_refresh();
                            }
                            KeyCode::KeyE if self.creative_state.active_tab != CreativeTab::Search && !key_ev.repeat => {
                                self.audio.play_ui_click();
                                self.active_overlay = ActiveOverlay::None;
                                self.force_hud_refresh();
                            }
                            KeyCode::Digit1
                            | KeyCode::Digit2
                            | KeyCode::Digit3
                            | KeyCode::Digit4
                            | KeyCode::Digit5
                            | KeyCode::Digit6
                            | KeyCode::Digit7
                            | KeyCode::Digit8
                            | KeyCode::Digit9
                                if self.creative_state.active_tab != CreativeTab::Search =>
                            {
                                let slot = match code {
                                    KeyCode::Digit1 => 0,
                                    KeyCode::Digit2 => 1,
                                    KeyCode::Digit3 => 2,
                                    KeyCode::Digit4 => 3,
                                    KeyCode::Digit5 => 4,
                                    KeyCode::Digit6 => 5,
                                    KeyCode::Digit7 => 6,
                                    KeyCode::Digit8 => 7,
                                    _ => 8,
                                };
                                if let Some(hi) = self.creative_state.hovered_item
                                    && let Some(it) = self.creative_catalog.all_items.get(hi)
                                {
                                    self.hotbar_items[slot] = it.clone();
                                    self.audio.play_ui_click();
                                }
                                self.select_hotbar_slot(slot);
                            }
                            KeyCode::Backspace => {
                                self.creative_state.search_query.pop();
                                self.creative_state.scroll_row = 0;
                                self.force_hud_refresh();
                            }
                            _ => {
                                if self.creative_state.active_tab == CreativeTab::Search
                                    && let Some(txt) = key_ev.text.as_deref()
                                {
                                    for ch in txt.chars() {
                                        if !ch.is_control()
                                            && self.creative_state.search_query.len() < 40
                                        {
                                            self.creative_state.search_query.push(ch);
                                        }
                                    }
                                    self.creative_state.scroll_row = 0;
                                    self.force_hud_refresh();
                                }
                            }
                        }
                        return;
                    }
                    ActiveOverlay::PauseMenu => {
                        if !pressed || key_ev.repeat {
                            return;
                        }
                        if code == KeyCode::Escape {
                            self.audio.play_ui_click();
                            self.active_overlay = ActiveOverlay::None;
                            self.set_cursor_capture(true);
                            self.force_hud_refresh();
                        }
                        return;
                    }
                    ActiveOverlay::GraphicsSettings => {
                        if !pressed || key_ev.repeat {
                            return;
                        }
                        match code {
                            KeyCode::Escape | KeyCode::KeyG => {
                                self.audio.play_ui_click();
                                self.active_overlay = ActiveOverlay::None;
                                self.force_hud_refresh();
                            }
                            KeyCode::Digit1 => {
                                self.apply_vanilla_settings_action(VanillaSettingsAction::ToggleVanillaVsShaders);
                            }
                            KeyCode::Digit2 => {
                                self.apply_vanilla_settings_action(VanillaSettingsAction::ToggleShadows);
                            }
                            KeyCode::Digit3 => {
                                self.apply_vanilla_settings_action(VanillaSettingsAction::ToggleMsaa);
                            }
                            KeyCode::Digit4 => {
                                self.apply_vanilla_settings_action(VanillaSettingsAction::ToggleBloom);
                            }
                            KeyCode::Equal | KeyCode::ArrowRight => {
                                self.apply_vanilla_settings_action(VanillaSettingsAction::IncreaseRenderDistance);
                            }
                            KeyCode::Minus | KeyCode::ArrowLeft => {
                                self.apply_vanilla_settings_action(VanillaSettingsAction::DecreaseRenderDistance);
                            }
                            KeyCode::Digit5 => {
                                self.apply_vanilla_settings_action(VanillaSettingsAction::ToggleVsync);
                            }
                            _ => {}
                        }
                        return;
                    }
                    ActiveOverlay::None => {}
                }

                // 2. Normal In-World Gameplay Controls
                match code {
                    KeyCode::KeyW => self.player.input.forward = pressed,
                    KeyCode::KeyS => self.player.input.back = pressed,
                    KeyCode::KeyA => self.player.input.left = pressed,
                    KeyCode::KeyD => self.player.input.right = pressed,
                    KeyCode::Space => self.player.input.up = pressed,
                    KeyCode::ShiftLeft | KeyCode::ShiftRight => self.player.input.down = pressed,
                    KeyCode::ControlLeft | KeyCode::ControlRight => {
                        self.player.input.sprint = pressed;
                    }
                    KeyCode::Digit1 if pressed && !key_ev.repeat => self.select_hotbar_slot(0),
                    KeyCode::Digit2 if pressed && !key_ev.repeat => self.select_hotbar_slot(1),
                    KeyCode::Digit3 if pressed && !key_ev.repeat => self.select_hotbar_slot(2),
                    KeyCode::Digit4 if pressed && !key_ev.repeat => self.select_hotbar_slot(3),
                    KeyCode::Digit5 if pressed && !key_ev.repeat => self.select_hotbar_slot(4),
                    KeyCode::Digit6 if pressed && !key_ev.repeat => self.select_hotbar_slot(5),
                    KeyCode::Digit7 if pressed && !key_ev.repeat => self.select_hotbar_slot(6),
                    KeyCode::Digit8 if pressed && !key_ev.repeat => self.select_hotbar_slot(7),
                    KeyCode::Digit9 if pressed && !key_ev.repeat => self.select_hotbar_slot(8),
                    KeyCode::KeyE if pressed && !key_ev.repeat => {
                        self.audio.play_ui_click();
                        self.open_overlay(ActiveOverlay::CreativeInventory);
                    }
                    KeyCode::F3 if pressed && !key_ev.repeat => {
                        self.f3_open = !self.f3_open;
                        self.force_hud_refresh();
                    }
                    KeyCode::F1 | KeyCode::KeyH if pressed && !key_ev.repeat => {
                        self.player.hud_visible = !self.player.hud_visible;
                        self.force_hud_refresh();
                    }
                    KeyCode::Tab | KeyCode::KeyM if pressed && !key_ev.repeat => {
                        self.audio.play_ui_click();
                        self.open_overlay(ActiveOverlay::SystemMap);
                    }
                    KeyCode::KeyT | KeyCode::Enter | KeyCode::NumpadEnter
                        if pressed && !key_ev.repeat =>
                    {
                        self.chat_state.input_text.clear();
                        self.open_overlay(ActiveOverlay::Chat);
                    }
                    KeyCode::Slash if pressed && !key_ev.repeat => {
                        self.chat_state.input_text = "/".to_string();
                        self.open_overlay(ActiveOverlay::Chat);
                    }
                    KeyCode::KeyG if pressed && !key_ev.repeat => {
                        self.audio.play_ui_click();
                        self.open_overlay(ActiveOverlay::GraphicsSettings);
                    }
                    KeyCode::Escape if pressed && !key_ev.repeat => {
                        self.audio.play_ui_click();
                        self.open_overlay(ActiveOverlay::PauseMenu);
                    }
                    KeyCode::KeyF if pressed && !key_ev.repeat => {
                        self.player.toggle_fly_walk();
                        self.force_hud_refresh();
                    }
                    KeyCode::KeyR if pressed && !key_ev.repeat => {
                        let snap = self.active_sim_snapshot();
                        self.player.toggle_train_ride(&snap);
                        self.force_hud_refresh();
                    }
                    KeyCode::KeyC if pressed && !key_ev.repeat => {
                        self.player.toggle_train_camera();
                        self.force_hud_refresh();
                    }
                    KeyCode::BracketLeft if pressed && !key_ev.repeat => {
                        let snap = self.active_sim_snapshot();
                        self.player.cycle_train(-1, &snap);
                        self.force_hud_refresh();
                    }
                    KeyCode::BracketRight if pressed && !key_ev.repeat => {
                        let snap = self.active_sim_snapshot();
                        self.player.cycle_train(1, &snap);
                        self.force_hud_refresh();
                    }
                    KeyCode::Minus if pressed && !key_ev.repeat => {
                        let rd = self.streamer.render_distance - 2;
                        self.streamer.set_render_distance(rd);
                        self.force_hud_refresh();
                    }
                    KeyCode::Equal if pressed && !key_ev.repeat => {
                        let rd = self.streamer.render_distance + 2;
                        self.streamer.set_render_distance(rd);
                        self.force_hud_refresh();
                    }
                    KeyCode::KeyL if pressed && !key_ev.repeat => {
                        self.player.teleport_next_landmark();
                        self.force_hud_refresh();
                    }
                    KeyCode::KeyV if pressed && !key_ev.repeat => {
                        self.player.cycle_time_of_day();
                        if let Some(ref c) = self.net_client
                            && c.is_connected()
                        {
                            let _ = c.send_chat(format!(
                                "/time {}",
                                self.player.time_of_day.label().to_ascii_lowercase()
                            ));
                        }
                        self.force_hud_refresh();
                    }
                    KeyCode::KeyP if pressed && !key_ev.repeat => {
                        self.player.toggle_demo_flight();
                        self.force_hud_refresh();
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                // Guard zero-size minimized window cleanly before rendering
                if let Some(gpu) = &self.gpu {
                    let phys = gpu.window.inner_size();
                    if phys.width == 0 || phys.height == 0 || gpu.config.width == 0 || gpu.config.height == 0 {
                        return;
                    }
                }

                let now = Instant::now();
                let dt = (now - self.last_frame_instant).as_secs_f32().clamp(0.0005, 0.1);
                self.last_frame_instant = now;
                let inst_fps = (1.0 / dt).clamp(1.0, 2000.0);
                self.smoothed_fps = self.smoothed_fps * 0.90 + inst_fps * 0.10;
                self.fps_accum += inst_fps as f64;

                // Drain multiplayer packets & interpolate remote avatars
                self.drain_multiplayer_events(dt);

                let sim_snap = self.active_sim_snapshot();
                let sim_stats = self.active_sim_stats();

                // Automated smoke-test progression verifying physics, block edit, train camera, System Map & MP!
                if let Some(limit) = self.cfg.smoke_frames {
                    let f = self.frames_rendered;
                    if f == 2 {
                        self.player.mode = MovementMode::WalkCollision;
                        for _ in 0..40 {
                            self.player.step(0.025, &self.collision_world, &sim_snap);
                        }
                        self.smoke_walk_grounded |= self.player.on_ground;
                    } else if f == 4 {
                        // Exercise live block edit + instant remesh (+ MP BlockEdit sync when connected!)
                        let ok = self.perform_block_edit(
                            186,
                            74,
                            -384,
                            "minecraft:pearlescent_froglight",
                            Vec::new(),
                            true,
                            "smoke-test-edit",
                        );
                        self.smoke_block_edit_remeshed |= ok;
                    } else if f == (limit / 2).max(5) {
                        self.player.toggle_train_ride(&sim_snap);
                        self.player.step(0.025, &self.collision_world, &sim_snap);
                        self.smoke_train_attached |= self.player.mode == MovementMode::TrainRide;
                        self.player.toggle_train_camera();
                        self.smoke_train_cam_toggled |= true;
                    } else if f + 3 == limit {
                        self.active_overlay = ActiveOverlay::SystemMap;
                        self.smoke_system_map_rendered = true;
                        self.force_hud_refresh();
                    } else if f + 2 == limit {
                        self.active_overlay = ActiveOverlay::None;
                        self.player.time_of_day = TimeOfDay::Night;
                        self.force_hud_refresh();
                    }
                }

                self.player.step(dt, &self.collision_world, &sim_snap);

                // Drive authentic Vanilla 1.20.1 + MTR `.ogg` Audio (footsteps, splash, train traction!)
                if let Some(step_blk) = self.player.take_step_sound_block() {
                    self.audio.play_step(material_for_block(&step_blk), 1.0);
                }
                if self.player.take_water_splash() {
                    self.audio.play_splash(false);
                }
                if self.player.mode == MovementMode::TrainRide {
                    let spd = self.player.riding_train_speed;
                    let vol = (0.06 + spd * 0.014).clamp(0.06, 0.42);
                    let pitch = (0.78 + spd * 0.025).clamp(0.78, 1.55);
                    self.audio.set_train_loop(vol, pitch);
                } else {
                    self.audio.set_train_loop(0.0, 1.0);
                }

                // Advance first-person swing, equip raise, item toast fade, and 3D block break particles!
                if self.hand_swing_progress > 0.0 {
                    self.hand_swing_progress += dt * 4.2;
                    if self.hand_swing_progress >= 1.0 {
                        self.hand_swing_progress = 0.0;
                    }
                }
                if self.hand_equip_progress < 1.0 {
                    self.hand_equip_progress = (self.hand_equip_progress + dt * 5.8).min(1.0);
                }
                if self.item_toast_timer > 0.0 {
                    self.item_toast_timer = (self.item_toast_timer - dt).max(0.0);
                }
                for p in &mut self.particles {
                    p.age += dt;
                    p.vel.y -= 18.0 * dt;
                    p.pos += p.vel * dt;
                }
                self.particles.retain(|p| p.age < p.max_age);

                let cam_eye = self.player.render_eye_pos();
                let cam_cx = (cam_eye.x.floor() as i32).div_euclid(16);
                let cam_cz = (cam_eye.z.floor() as i32).div_euclid(16);
                self.streamer.update_camera(cam_cx, cam_cz);
                self.request_mp_chunks_around(cam_cx, cam_cz, 4);

                let hit = raycast_voxel(
                    &self.collision_world,
                    cam_eye,
                    self.player.forward_vec(),
                    64.0,
                );
                if let Some(ref h) = hit {
                    self.smoke_raycast_hits += 1;
                    if h.is_modded && self.smoke_modded_hit.is_none() {
                        self.smoke_modded_hit = Some(h.block_id.clone());
                    }
                }
                self.last_raycast_hit = hit.clone();

                let selection_aabb = hit.as_ref().and_then(|h| {
                    (h.distance <= 8.0 && self.active_overlay == ActiveOverlay::None)
                        .then(|| target_block_world_aabb(&self.collision_world, h.block_pos))
                });

                let prox = nearest_station_and_platform(&self.world, self.player.eye_pos);
                if self.smoke_station.is_none() {
                    self.smoke_station = prox
                        .as_ref()
                        .map(|p| format!("{} · {}", p.station_name, p.platform_name));
                }
                let underwater = self.collision_world.is_point_underwater(
                    self.player.eye_pos.x,
                    self.player.eye_pos.y,
                    self.player.eye_pos.z,
                );

                // Per-frame chunk streaming upload budget (up to 10 chunks/frame) & eviction
                let (ready_chunks, evicted) = self.streamer.poll_updates(10);
                let ready_coords: Vec<(i32, i32)> =
                    ready_chunks.iter().map(|m| (m.cx, m.cz)).collect();
                let chunks_changed = !ready_chunks.is_empty() || !evicted.is_empty();

                // Build 3D remote player avatar list & prepare GPU frame
                let avatars: Vec<RemoteAvatarPose> = self
                    .remote_players
                    .values()
                    .map(|rp| RemoteAvatarPose {
                        player_id: rp.player_id,
                        username: rp.username.clone(),
                        pos: rp.pos,
                        yaw_deg: rp.yaw_deg,
                        pitch_deg: rp.pitch_deg,
                        walk_phase: rp.walk_phase,
                        accent_rgb: rp.accent_rgb,
                    })
                    .collect();

                let remote_map_positions: Vec<([f32; 2], [u8; 3])> = self
                    .remote_players
                    .values()
                    .map(|rp| {
                        (
                            [rp.pos.x, rp.pos.z],
                            [
                                (rp.accent_rgb[0] * 255.0) as u8,
                                (rp.accent_rgb[1] * 255.0) as u8,
                                (rp.accent_rgb[2] * 255.0) as u8,
                            ],
                        )
                    })
                    .collect();

                let Some(gpu) = &mut self.gpu else { return };
                for (ecx, ecz) in evicted {
                    gpu.renderer.evict_chunk_mesh(ecx, ecz);
                }
                for m in &ready_chunks {
                    gpu.renderer.upload_chunk_mesh(&gpu.device, m);
                }

                let size = [gpu.config.width, gpu.config.height];
                let aspect = size[0] as f32 / size[1].max(1) as f32;
                let vp = reversed_z_view_proj(
                    cam_eye,
                    self.player.yaw_deg,
                    self.player.pitch_deg,
                    aspect,
                    self.player.current_fov_deg,
                );

                // Upload 3D selection outline, 64×64 skinned avatars, particles, cracks & first-person hand!
                gpu.renderer.set_selection_outline(&gpu.queue, selection_aabb);
                gpu.renderer.set_remote_avatars(&gpu.device, &gpu.queue, &avatars);
                gpu.renderer.set_block_particles(&gpu.queue, &self.particles);
                gpu.renderer.set_break_crack(&gpu.queue, self.break_crack);

                let active_item = &self.hotbar_items[self.selected_hotbar_slot.min(8)];
                let (hb_uv, hb_tint) = held_block_visual_for_item(active_item);
                let hand_hidden = !self.player.hud_visible
                    || self.player.demo_flight
                    || (self.player.mode == MovementMode::TrainRide
                        && self.player.train_camera
                            == crate::player::TrainCameraView::ThirdPersonFollow);
                gpu.renderer.set_first_person_hand(
                    &gpu.queue,
                    FirstPersonHandState {
                        held_block_uv: Some(hb_uv),
                        held_block_tint: hb_tint,
                        swing_progress: self.hand_swing_progress,
                        equip_progress: self.hand_equip_progress,
                        walk_bob_phase: self.player.walk_bob_phase,
                        walk_bob_amp: self.player.walk_bob_amp,
                        hidden: hand_hidden,
                    },
                    aspect,
                );

                if let Some(ref mut sg) = gpu.signage {
                    if chunks_changed {
                        let loaded = gpu.renderer.loaded_chunk_coords();
                        sg.sync_loaded_chunks(
                            &gpu.device,
                            &gpu.queue,
                            &loaded,
                            sim_snap.sim_time_sec,
                        );
                    }
                    if (now - self.last_pids_check).as_millis() >= 250 {
                        sg.upload_dirty_pids(&gpu.queue, sim_snap.sim_time_sec);
                        self.last_pids_check = now;
                    }
                }

                // Project remote player head nameplates into 1280×720 HUD coordinates
                let nametags: Vec<RemoteNameTag> = avatars
                    .iter()
                    .filter_map(|av| {
                        let head_top =
                            DVec3::new(av.pos.x as f64, av.pos.y as f64 + 2.15, av.pos.z as f64);
                        let dist = head_top.distance(self.player.eye_pos) as f32;
                        if dist > 96.0 {
                            return None;
                        }
                        let screen_xy = project_world_to_hud(head_top, self.player.eye_pos, vp)?;
                        Some(RemoteNameTag {
                            username: av.username.clone(),
                            screen_xy,
                            accent_rgb: [
                                (av.accent_rgb[0] * 255.0) as u8,
                                (av.accent_rgb[1] * 255.0) as u8,
                                (av.accent_rgb[2] * 255.0) as u8,
                            ],
                            distance_m: dist,
                        })
                    })
                    .collect();

                let hud_interval_ms = if self.active_overlay != ActiveOverlay::None || !nametags.is_empty() {
                    33
                } else {
                    66
                };

                if (self.player.hud_visible || self.active_overlay != ActiveOverlay::None)
                    && (now - self.last_hud_instant).as_millis() >= hud_interval_ms
                {
                    let mp_info = MultiplayerHudInfo {
                        connected: self
                            .net_client
                            .as_ref()
                            .is_some_and(|c| c.is_connected()),
                        server_addr: self.cfg.connect_addr.clone().unwrap_or_default(),
                        username: self.cfg.username.clone(),
                        rtt_ms: self.net_client.as_ref().and_then(|c| c.rtt_ms()),
                        online_count: self.remote_players.len() + 1,
                        server_tps: self.mp_server_tps,
                        local_edits: self
                            .local_delta_store
                            .as_ref()
                            .map(|s| s.stats().active_edits)
                            .unwrap_or(self.undo_stack.len()),
                    };
                    let gs_view = GraphicsSettingsView {
                        vanilla_mode: gpu.renderer.quality.vanilla_mode,
                        shadows_enabled: gpu.renderer.quality.shadows_enabled,
                        msaa_samples: gpu.renderer.quality.msaa_samples,
                        bloom_enabled: gpu.renderer.quality.bloom_enabled,
                        render_distance: self.streamer.render_distance,
                        vsync_enabled: self.vsync_enabled,
                        master_volume: self.audio.master_volume(),
                    };
                    let cursor_hud = [
                        (self.cursor_pos_phys.0 as f32 / gpu.config.width.max(1) as f32) * HUD_WIDTH as f32,
                        (self.cursor_pos_phys.1 as f32 / gpu.config.height.max(1) as f32) * HUD_HEIGHT as f32,
                    ];
                    let hud_state = HudState {
                        fps: self.smoothed_fps,
                        gpu_ms: None,
                        backend: gpu.backend_name.clone(),
                        vanilla_mode: gpu.renderer.quality.vanilla_mode,
                        f3_open: self.f3_open,
                        pos: cam_eye,
                        yaw_deg: self.player.yaw_deg,
                        pitch_deg: self.player.pitch_deg,
                        mode: self.player.mode,
                        train_camera: self.player.train_camera,
                        on_escalator: self.player.on_escalator,
                        on_lift: self.player.active_lift_id.is_some(),
                        time_of_day: self.player.time_of_day,
                        demo_flight: self.player.demo_flight,
                        cursor_captured: self.cursor_captured,
                        cursor_hud,
                        nearest_station: prox,
                        raycast_hit: hit,
                        rails_count: self.world.rails.len(),
                        vehicles_count: sim_stats.active_vehicles,
                        cars_count: sim_snap.cars.len(),
                        lifts_count: sim_snap.lifts.len(),
                        sim_mspt: sim_stats.mean_mspt as f32,
                        selected_hotbar_slot: self.selected_hotbar_slot,
                        hotbar_items: Some(&self.hotbar_items),
                        item_toast_alpha: (self.item_toast_timer / 0.8).clamp(0.0, 1.0),
                        active_overlay: self.active_overlay,
                        multiplayer: Some(&mp_info),
                        remote_nametags: &nametags,
                        remote_map_positions: &remote_map_positions,
                        chat: Some(&self.chat_state),
                        system_map_data: Some(&self.system_map_data),
                        system_map_state: Some(&self.system_map_state),
                        sim_snapshot: Some(&sim_snap),
                        graphics_settings: Some(gs_view),
                        creative_catalog: Some(&self.creative_catalog),
                        creative_state: Some(&self.creative_state),
                    };
                    let rgba = self.hud.rasterize(&hud_state);
                    gpu.renderer.upload_hud(&gpu.queue, rgba);
                    self.last_hud_instant = now;
                }

                let frame = match gpu.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(f)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
                    wgpu::CurrentSurfaceTexture::Outdated
                    | wgpu::CurrentSurfaceTexture::Lost
                    | wgpu::CurrentSurfaceTexture::Validation => {
                        let phys = gpu.window.inner_size();
                        if phys.width > 0 && phys.height > 0 {
                            gpu.config.width = phys.width;
                            gpu.config.height = phys.height;
                            gpu.surface.configure(&gpu.device, &gpu.config);
                            let (dt, dv) =
                                create_depth(&gpu.device, gpu.config.width, gpu.config.height);
                            gpu.depth_tex = dt;
                            gpu.depth_view = dv;
                        }
                        return;
                    }
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded => return,
                };
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());

                let mut encoder =
                    gpu.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("frankrail-play-encoder"),
                        });
                gpu.renderer.encode_frame(
                    &gpu.device,
                    &gpu.queue,
                    &mut encoder,
                    &view,
                    size,
                    &gpu.depth_view,
                    size,
                    vp,
                    cam_eye,
                    None,
                    self.player.time_of_day,
                    underwater,
                    &sim_snap,
                    gpu.signage.as_ref(),
                    None,
                    true,
                    self.player.hud_visible || self.active_overlay != ActiveOverlay::None,
                    None,
                );
                gpu.queue.submit(Some(encoder.finish()));
                gpu.queue.present(frame);
                self.frames_rendered += 1;

                // Apply persisted SP delta overlay onto newly streamed chunks after GPU borrow ends
                if !ready_coords.is_empty() {
                    self.apply_local_overlay_to_chunks(&ready_coords);
                }

                if let Some(limit) = self.cfg.smoke_frames
                    && self.frames_rendered >= limit
                {
                    let (bname, aname, sfmt, lchunks, vauth, squads) = {
                        let g = self.gpu.as_ref().unwrap();
                        (
                            g.backend_name.clone(),
                            g.adapter_name.clone(),
                            format!("{:?}", g.config.format),
                            g.renderer.geom_stats.loaded_chunks,
                            g.renderer.geom_stats.vehicle_authentic_models,
                            g.signage
                                .as_ref()
                                .map(|s| s.stats.active_chunk_sign_quads)
                                .unwrap_or(0),
                        )
                    };
                    let summary = PlaySmokeSummary {
                        backend: bname,
                        adapter: aname,
                        surface_format: sfmt,
                        resolution: size,
                        frames_rendered: self.frames_rendered,
                        mean_fps: self.fps_accum / self.frames_rendered.max(1) as f64,
                        regions_indexed: self.streamer.region_count,
                        total_available_chunks: self.streamer.total_available_chunks,
                        loaded_chunks: lchunks,
                        atlas_total_tiles: self.block_engine.atlas.stats.total_tiles_packed,
                        vehicle_models_authentic: vauth,
                        signage_quads_active: squads,
                        walk_collision_grounded: self.smoke_walk_grounded,
                        train_ride_attached: self.smoke_train_attached,
                        train_camera_toggled: self.smoke_train_cam_toggled,
                        block_edit_remeshed: self.smoke_block_edit_remeshed,
                        system_map_rendered: self.smoke_system_map_rendered,
                        raycast_hits: self.smoke_raycast_hits,
                        modded_raycast_hit: self.smoke_modded_hit.clone(),
                        nearest_station: self.smoke_station.clone(),
                        multiplayer_mode: self.cfg.connect_addr.is_some(),
                        multiplayer_connected: self
                            .net_client
                            .as_ref()
                            .is_some_and(|c| c.is_connected()),
                        mp_rtt_ms: self.net_client.as_ref().and_then(|c| c.rtt_ms()),
                        remote_players_seen: self.smoke_remote_seen,
                        mp_block_deltas_received: self.smoke_mp_deltas,
                        mp_transit_snapshots_received: self.smoke_mp_snaps,
                    };
                    println!(
                        "\n=== INTERACTIVE --play SMOKE TEST SUMMARY ===\n{}",
                        serde_json::to_string_pretty(&summary).unwrap()
                    );
                    self.shutdown();
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(gpu) = &self.gpu {
            gpu.window.request_redraw();
        }
    }
}

pub fn run_interactive_play(cfg: PlayConfig) {
    let event_loop = EventLoop::new().expect("create winit EventLoop");
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = PlayApp::new(cfg);
    event_loop.run_app(&mut app).expect("run interactive play loop");
    app.shutdown();
}
