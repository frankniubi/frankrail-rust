//! CLI Runner, Interactive Playable Desktop Client (`--play`), 133-Block World Auditor (`--audit-world`),
//! Headless Horizon TSC Daemon (`--dedicated`), and RTX 5060 wgpu 31.0.1 AAA v4 Benchmark (`--bench`).
//!
//! Usage:
//!   frankrail-horizon-transit --audit-world <jcmbench_dir> [--out <json_path>]
//!   frankrail-horizon-transit --bench <jcmbench_dir> [--backend vulkan|dx12] [--frames 60] [--out <dir>]
//!       [--horizon-root <dir>] [--assets-dir <dir>] [--render-distance 14] [--no-shadows] [--no-msaa] [--hud]
//!   frankrail-horizon-transit --play <jcmbench_dir> [--backend vulkan|dx12] [--horizon-root <dir>]
//!       [--assets-dir <dir>] [--render-distance 14] [--time day|sunset|night] [--no-shadows] [--no-msaa] [--play-smoke-frames N]
//!   frankrail-horizon-transit --dedicated [--nogui] [--resources <dir>] [--control-socket <path>]

use frankrail_block_models::{AtlasConfig, BlockModelEngine};
use frankrail_horizon_transit::hud::{HudRasterizer, HudState};
use frankrail_horizon_transit::mtr_data::load_mtr_overworld;
use frankrail_horizon_transit::play::{PlayConfig, run_interactive_play};
use frankrail_horizon_transit::player::{
    MovementMode, TimeOfDay, TrainCameraView, nearest_station_and_platform, raycast_voxel,
    target_block_world_aabb,
};
use frankrail_horizon_transit::renderer::{
    RemoteAvatarPose, RendererQualityConfig, TransitGpuRenderer, project_world_to_hud,
    reversed_z_view_proj,
};
use frankrail_horizon_transit::signage_gpu::SignageGpuManager;
use frankrail_horizon_transit::sim::{SimulatedCarPose, TransitServerSim};
use frankrail_horizon_transit::ui_overlay::{
    ActiveOverlay, ChatState, MultiplayerHudInfo, RemoteNameTag, SystemMapData, SystemMapState,
};
use frankrail_horizon_transit::vanilla_gui::{
    CreativeInventoryState, CreativeTab, build_creative_catalog, default_hotbar_items,
    held_block_visual_for_item,
};
use frankrail_horizon_transit::vanilla_passes::FirstPersonHandState;
use frankrail_horizon_transit::world_loader::{
    ChunkStreamManager, DEFAULT_RENDER_DISTANCE, DEFAULT_Y_MAX, DEFAULT_Y_MIN,
    audit_jcmbench_with_horizon,
};
use frankrail_vanilla_assets::extract_all_jcmbench_block_entities;
use glam::{DVec3, Vec3};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

#[cfg(windows)]
fn process_rss_mb() -> f64 {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
    if ok != 0 {
        pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

#[cfg(not(windows))]
fn process_rss_mb() -> f64 {
    0.0
}

#[derive(Serialize)]
struct BenchReport {
    backend: String,
    adapter_name: String,
    driver_info: String,
    resolution: [u32; 2],
    frames_measured: usize,
    timestamp_query_enabled: bool,
    vanilla_mode: bool,
    shadows_enabled: bool,
    msaa_samples: u32,
    bloom_enabled: bool,
    hud_enabled: bool,
    render_distance_chunks: i32,
    regions_indexed: usize,
    total_available_chunks: usize,
    chunks_preloaded: usize,
    atlas_size: u32,
    atlas_total_tiles: usize,
    atlas_vanilla_tiles: usize,
    atlas_modded_tiles: usize,
    atlas_mip_levels: u32,
    solid_blocks_meshed: usize,
    skylight_sections_sampled: usize,
    blocklight_sections_sampled: usize,
    dynamic_door_panels: usize,
    world_preload_mesh_ms: f64,
    mtr_overworld_rails: usize,
    mtr_rails_tessellated: usize,
    rail_tess_ms: f64,
    vehicle_models_compiled: usize,
    vehicle_authentic_models: usize,
    vehicle_atlas_dims: [u32; 2],
    vehicle_compile_ms: f64,
    signage_world_bindings: usize,
    signage_unique_boards: usize,
    signage_active_quads: usize,
    signage_gpu_tiles: usize,
    signage_vram_mb: f64,
    signage_cjk_loaded: bool,
    signage_icons_loaded: usize,
    draw_calls_per_frame: u32,
    total_triangles_per_frame: u64,
    chunks_drawn_last_frame: usize,
    chunks_culled_last_frame: usize,
    world_opaque_triangles: usize,
    world_cutout_triangles: usize,
    world_translucent_triangles: usize,
    world_water_triangles: usize,
    rail_triangles: usize,
    vehicle_cars_drawn: usize,
    dynamic_doors_drawn: usize,
    lifts_drawn: usize,
    static_vram_mb: f64,
    total_vram_est_mb: f64,
    process_rss_mb: f64,
    mean_frame_ms: f64,
    p50_frame_ms: f64,
    p95_frame_ms: f64,
    p99_frame_ms: f64,
    max_frame_ms: f64,
    mean_fps: f64,
    p95_low_fps: f64,
    min_fps: f64,
    mean_gpu_full_frame_ms: Option<f64>,
    p95_gpu_full_frame_ms: Option<f64>,
    gpu_fps_equivalent: Option<f64>,
    sim_ticks: u64,
    sim_mean_mspt: f64,
    sim_p95_mspt: f64,
    sim_active_vehicles: usize,
    sim_active_cars: usize,
    sim_active_lifts: usize,
    screenshot_d3_day: String,
    screenshot_overview_day: String,
    screenshot_train_closeup: String,
    screenshot_night_emissive: String,
    screenshot_sunset: String,
}

fn save_texture_png(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    width: u32,
    height: u32,
    is_bgra: bool,
    out_path: &Path,
) -> std::io::Result<()> {
    let bytes_per_pixel = 4u32;
    let unpadded = width * bytes_per_pixel;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded = unpadded.div_ceil(align) * align;
    let buf_size = (padded * height) as u64;

    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("frankrail-png-readback"),
        size: buf_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("frankrail-png-copy"),
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(enc.finish()));

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().expect("map readback");

    let mapped = slice.get_mapped_range().expect("mapped view");
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height as usize {
        let row = &mapped[y * padded as usize..y * padded as usize + unpadded as usize];
        if is_bgra {
            for px in row.chunks_exact(4) {
                rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
        } else {
            for px in row.chunks_exact(4) {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
    }
    drop(mapped);
    readback.unmap();

    let file = std::fs::File::create(out_path)?;
    let w = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rgba)?;
    Ok(())
}

/// Find the best active 3D `.bbmodel` train car well inside our loaded chunk radius (strongly
/// preferring a dwelling train with open doors at a bright station platform!) and pick a 3/4
/// camera angle verified unobstructed via `raycast_voxel` (no foreground pillars or sign backs!).
fn pick_closeup_train_camera(
    cars: &[SimulatedCarPose],
    loaded_chunks: &[(i32, i32)],
    collision: &frankrail_horizon_transit::world_loader::VoxelCollisionWorld,
) -> (DVec3, f32, f32, String) {
    let loaded_set: ahash::AHashSet<(i32, i32)> = loaded_chunks.iter().copied().collect();
    let hub = Vec3::new(186.5, 70.0, -370.0);

    // Check whether a chunk is strictly interior (all chunks within ±2 chunks are loaded, so zero world cliff!)
    let is_interior = |cx: i32, cz: i32| -> bool {
        for dz in -2..=2 {
            for dx in -2..=2 {
                if !loaded_set.contains(&(cx + dx, cz + dz)) {
                    return false;
                }
            }
        }
        true
    };

    let mut candidates: Vec<(f32, &SimulatedCarPose)> = Vec::new();
    for car in cars {
        let cx = (car.pos.x.floor() as i32).div_euclid(16);
        let cz = (car.pos.z.floor() as i32).div_euclid(16);
        if !loaded_set.contains(&(cx, cz)) {
            continue;
        }
        if car.pos.y < 58.0 {
            continue;
        }
        let dist = car.pos.distance(hub);
        let door_open = car.door_open_left.max(car.door_open_right);
        let mut score = dist;
        if is_interior(cx, cz) {
            score -= 600.0; // Always pick a train surrounded by full loaded scenery!
        }
        if door_open > 0.25 {
            score -= 800.0; // Strongly prefer a dwelling train with open doors!
        } else if car.dwelling_platform_id.is_some() {
            score -= 300.0;
        }
        if car.is_cab {
            score -= 100.0;
        }
        if !car.is_at_depot {
            score -= 120.0;
        }
        candidates.push((score, car));
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));

    for (_, car) in candidates.into_iter().take(12) {
        let fwd = Vec3::new(car.yaw.sin(), 0.0, car.yaw.cos()).normalize();
        let left = Vec3::new(car.yaw.cos(), 0.0, -car.yaw.sin()).normalize();
        let target = car.pos + Vec3::Y * 1.95;

        // Try 4 clean 3/4 angles (front-left, front-right, mid-left, mid-right) and pick the first
        // with clear air at the camera AND unobstructed sightline to the train!
        let offsets = [
            fwd * (car.length * 0.38 + 6.5) + left * 5.8 + Vec3::Y * 3.0,
            fwd * (car.length * 0.38 + 6.5) - left * 5.8 + Vec3::Y * 3.0,
            fwd * (car.length * 0.20 + 5.5) + left * 6.8 + Vec3::Y * 3.4,
            fwd * (car.length * 0.20 + 5.5) - left * 6.8 + Vec3::Y * 3.4,
        ];
        for off in offsets {
            let cam_v = car.pos + off;
            let cam_blk = collision.get_block(
                cam_v.x.floor() as i32,
                cam_v.y.floor() as i32,
                cam_v.z.floor() as i32,
            );
            if cam_blk.is_some_and(|b| b.solid_collision) {
                continue;
            }
            let to_target = target - cam_v;
            let dist_t = to_target.length();
            let dir = to_target / dist_t.max(1e-4);
            let blocked = raycast_voxel(collision, cam_v.as_dvec3(), dir, dist_t - 2.2).is_some();
            if !blocked {
                let yaw_deg = (-dir.x).atan2(dir.z).to_degrees();
                let pitch_deg = (-dir.y).asin().to_degrees();
                let desc = format!(
                    "{} at ({:.1}, {:.1}, {:.1}) door_open={:.2} (unobstructed)",
                    car.vehicle_id,
                    car.pos.x,
                    car.pos.y,
                    car.pos.z,
                    car.door_open_left.max(car.door_open_right)
                );
                return (cam_v.as_dvec3(), yaw_deg, pitch_deg, desc);
            }
        }
    }

    (
        DVec3::new(188.5, 71.2, -378.0),
        -18.0,
        9.0,
        "Shuyuan North D3 fallback".into(),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_bench(
    save_dir: &Path,
    backend_arg: &str,
    frames: usize,
    out_dir: &Path,
    horizon_root: Option<&Path>,
    assets_dir: Option<&Path>,
    render_distance: i32,
    quality: RendererQualityConfig,
    enable_hud: bool,
    bench_overlays: bool,
    overlays_only: bool,
) {
    let frames = frames.max(1);
    std::fs::create_dir_all(out_dir).expect("create out dir");

    println!("=== Track A v4: AAA Textured FrankRail Horizon Engine Benchmark (wgpu 31.0.1 + 3 Phase-1 Crates) ===");
    let t_eng = Instant::now();
    let block_engine = if let Some(extra) = assets_dir {
        Arc::new(BlockModelEngine::load_with_extra(
            &[extra.to_path_buf()],
            AtlasConfig::default(),
        ))
    } else {
        Arc::new(BlockModelEngine::load_default(AtlasConfig::default()))
    };
    println!(
        "Built {}x{} bleeding-free mipmapped BlockModelEngine atlas in {:.1} ms ({} tiles: {} vanilla + {} modded, {} mips)",
        block_engine.atlas.atlas_size,
        block_engine.atlas.atlas_size,
        t_eng.elapsed().as_secs_f64() * 1000.0,
        block_engine.atlas.stats.total_tiles_packed,
        block_engine.atlas.stats.vanilla_tiles_packed,
        block_engine.atlas.stats.modded_tiles_packed,
        block_engine.atlas.stats.mip_levels
    );

    let t_mtr = Instant::now();
    let world = load_mtr_overworld(save_dir).expect("load real jcmbench MTR overworld");
    println!(
        "Loaded MTR overworld in {:.1} ms: {} rails, {} stations, {} platforms, {} routes, {} lifts, {} sidings",
        t_mtr.elapsed().as_secs_f64() * 1000.0,
        world.rails.len(),
        world.stations.len(),
        world.platforms.len(),
        world.routes.len(),
        world.lifts.len(),
        world.sidings.len()
    );

    let mut streamer = ChunkStreamManager::new(
        save_dir.to_path_buf(),
        Arc::clone(&block_engine),
        render_distance,
        DEFAULT_Y_MIN,
        DEFAULT_Y_MAX,
    );
    println!(
        "ChunkStreamManager indexed {} regions / {} total chunks; synchronously preloading radius {} around Shuyuan North ...",
        streamer.region_count, streamer.total_available_chunks, render_distance
    );
    // Shuyuan North center: (186.5, -375.0) -> chunk (11, -24)
    let (preloaded_meshes, preload_ms) = streamer.preload_radius_sync(11, -24, render_distance);
    let solid_blocks_meshed: usize = preloaded_meshes.iter().map(|m| m.solid_blocks).sum();
    let skylight_sections: usize = preloaded_meshes.iter().map(|m| m.skylight_sections).sum();
    let blocklight_sections: usize = preloaded_meshes.iter().map(|m| m.blocklight_sections).sum();
    println!(
        "Preloaded {} real JSON-model chunks in {:.1} ms ({} blocks, SkyLight={} secs, BlockLight={} secs)",
        preloaded_meshes.len(),
        preload_ms,
        solid_blocks_meshed,
        skylight_sections,
        blocklight_sections
    );

    let backends = match backend_arg.to_ascii_lowercase().as_str() {
        "dx12" => wgpu::Backends::DX12,
        _ => wgpu::Backends::VULKAN,
    };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("no hardware wgpu adapter found");
    let info = adapter.get_info();
    println!(
        "GPU Adapter: {} | Backend: {:?} | Driver: {} ({})",
        info.name, info.backend, info.driver, info.driver_info
    );

    let has_ts = adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
    let mut required_features = wgpu::Features::empty();
    if has_ts {
        required_features |= wgpu::Features::TIMESTAMP_QUERY;
    }

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("frankrail-rtx5060-v4-device"),
        required_features,
        required_limits: wgpu::Limits::default(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        ..Default::default()
    }))
    .expect("create wgpu device");

    let width = 1920u32;
    let height = 1080u32;
    let color_format = wgpu::TextureFormat::Rgba8UnormSrgb;

    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("frankrail-offscreen-color"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: color_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("frankrail-offscreen-depth-revz"),
        size: wgpu::Extent3d {
            width,
            height,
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
    let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let mut renderer = TransitGpuRenderer::new(
        &device,
        &queue,
        color_format,
        Some(&block_engine.atlas),
        assets_dir,
        &[],
        &world,
        None,
        None,
        &HashMap::new(),
        &[],
        quality,
    );
    for m in &preloaded_meshes {
        renderer.upload_chunk_mesh(&device, m);
    }

    let mut signage = SignageGpuManager::build(
        save_dir,
        &world,
        horizon_root,
        &device,
        renderer.signage_bgl.clone(),
    );
    let bridge = signage.as_ref().map(|s| Arc::clone(&s.bridge));

    // Warm up 160 ticks (8s sim time) so trains cruise along viaducts & dwelling trains open doors smoothly!
    let sim = TransitServerSim::start_with_options(world.clone(), bridge, 160);

    let loaded_coords = renderer.loaded_chunk_coords();
    if let Some(ref mut sg) = signage {
        sg.sync_loaded_chunks(&device, &queue, &loaded_coords, 4.0);
        sg.upload_dirty_pids(&queue, 4.0);
        println!(
            "SignageGpuManager ready: {} total world bindings ({} unique), {} active sign quads in loaded chunks, {} GPU tiles in {} layers ({:.1} MiB VRAM, CJK={}, {} icons)",
            sg.stats.total_world_bindings,
            sg.stats.total_unique_boards,
            sg.stats.active_chunk_sign_quads,
            sg.stats.resident_gpu_tiles,
            sg.stats.allocated_layers,
            sg.stats.gpu_vram_bytes as f64 / (1024.0 * 1024.0),
            sg.stats.cjk_font_loaded,
            sg.stats.icons_loaded
        );
    }

    let sig_vram_bytes = signage.as_ref().map(|s| s.stats.gpu_vram_bytes).unwrap_or(0);
    println!(
        "GPU Assets Ready: {}/{} rails ({:.1} ms, {} tris), {}/{} authentic 3D vehicle models ({}x{} atlas, {:.1} ms), {} loaded chunks ({} op / {} cu / {} tr / {} water tris, {} dynamic doors), VRAM = {:.1} MiB",
        renderer.geom_stats.rails_tessellated,
        world.rails.len(),
        renderer.geom_stats.rail_tess_ms,
        renderer.geom_stats.rail_triangles,
        renderer.geom_stats.vehicle_authentic_models,
        renderer.geom_stats.vehicle_models_compiled,
        renderer.geom_stats.vehicle_atlas_dims[0],
        renderer.geom_stats.vehicle_atlas_dims[1],
        renderer.geom_stats.vehicle_compile_ms,
        renderer.geom_stats.loaded_chunks,
        renderer.geom_stats.world_opaque_triangles,
        renderer.geom_stats.world_cutout_triangles,
        renderer.geom_stats.world_translucent_triangles,
        renderer.geom_stats.world_water_triangles,
        renderer.geom_stats.dynamic_door_panels,
        (renderer.geom_stats.total_static_vram_bytes + sig_vram_bytes) as f64 / (1024.0 * 1024.0)
    );

    // Load real Vanilla 1.20.1 BlockEntities (chests, beds, signs, hanging signs, banners, beacons, pots!)
    if let Ok(be_scene) = extract_all_jcmbench_block_entities(save_dir, None) {
        println!(
            "Vanilla BlockEntities loaded: {} chests, {} signs, {} hanging signs, {} banners, {} beacons, {} beds, {} pots",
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

    let mut hud_raster = HudRasterizer::new_with_atlas(horizon_root, Some(&block_engine.atlas));
    let hotbar_items = default_hotbar_items(&block_engine);
    let creative_catalog = build_creative_catalog(&block_engine);
    let collision_world = streamer.collision_world();

    // Hide first-person hand during automated cinematic benchmark sweep; enabled on gameplay HUD captures!
    renderer.set_first_person_hand(
        &queue,
        FirstPersonHandState {
            hidden: true,
            ..Default::default()
        },
        width as f32 / height as f32,
    );

    let ts_period_ns = queue.get_timestamp_period() as f64;
    let query_set = has_ts.then(|| {
        device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("frankrail-ts-queries"),
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        })
    });
    let ts_resolve = has_ts.then(|| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frankrail-ts-resolve"),
            size: 16,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    });
    let ts_readback = has_ts.then(|| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frankrail-ts-readback"),
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        })
    });

    let aspect = width as f32 / height as f32;
    let warmup = if frames >= 20 { 10usize } else { 3usize };
    let mut frame_ms_list: Vec<f64> = Vec::with_capacity(frames);
    let mut gpu_ms_list: Vec<f64> = Vec::with_capacity(frames);
    let mut last_draw_stats = Default::default();

    let shot_d3_day = out_dir.join("render_v4_shuyuan_d3_day.png");
    let shot_overview_day = out_dir.join("render_v4_overview_day.png");
    let shot_train_closeup = out_dir.join("render_v4_train_closeup.png");
    let shot_night = out_dir.join("render_v4_night_emissive.png");
    let shot_sunset = out_dir.join("render_v4_sunset.png");

    let shot_idx = (frames / 3).min(frames - 1);
    let mut saved_d3 = false;
    let backend_label = format!("{:?}", info.backend);

    // Measure `frames` frames gliding along Shuyuan North D3 platform
    for i in 0..(warmup + frames) {
        let measured_idx = i.saturating_sub(warmup);
        let pass_frac = if frames == 1 {
            0.25
        } else {
            (measured_idx as f64) / (frames as f64)
        };
        let cam_pos = DVec3::new(186.5, 72.0, -389.5 + 36.0 * pass_frac);
        let vp = reversed_z_view_proj(cam_pos, 0.0, 11.0, aspect, 70.0);

        let sim_snap = sim.snapshot.read().unwrap().clone();
        if let Some(ref mut sg) = signage {
            sg.upload_dirty_pids(&queue, sim_snap.sim_time_sec);
        }

        if enable_hud && (i == 0 || (i >= warmup && measured_idx == shot_idx)) {
            let fwd = Vec3::new(0.0, -11.0f32.to_radians().sin(), 11.0f32.to_radians().cos())
                .normalize();
            let hit = raycast_voxel(&collision_world, cam_pos, fwd, 64.0);
            let prox = nearest_station_and_platform(&world, cam_pos);
            let sim_st = sim.stats.read().unwrap().clone();
            let recent_fps = frame_ms_list
                .last()
                .map(|&ms| (1000.0 / ms.max(0.1)) as f32)
                .unwrap_or(240.0);
            let recent_gpu = gpu_ms_list.last().map(|&g| g as f32);
            let rgba = hud_raster.rasterize(&HudState {
                fps: recent_fps,
                gpu_ms: recent_gpu,
                backend: backend_label.clone(),
                vanilla_mode: renderer.quality.vanilla_mode,
                f3_open: false,
                pos: cam_pos,
                yaw_deg: 0.0,
                pitch_deg: 11.0,
                mode: MovementMode::FreeFly,
                train_camera: TrainCameraView::CabDriver,
                on_escalator: false,
                on_lift: false,
                time_of_day: TimeOfDay::Day,
                demo_flight: true,
                cursor_captured: false,
                cursor_hud: [640.0, 360.0],
                nearest_station: prox,
                raycast_hit: hit,
                rails_count: world.rails.len(),
                vehicles_count: sim_st.active_vehicles,
                cars_count: sim_snap.cars.len(),
                lifts_count: sim_snap.lifts.len(),
                sim_mspt: sim_st.mean_mspt as f32,
                selected_hotbar_slot: 0,
                hotbar_items: Some(&hotbar_items),
                item_toast_alpha: 0.0,
                active_overlay: ActiveOverlay::None,
                multiplayer: None,
                remote_nametags: &[],
                remote_map_positions: &[],
                chat: None,
                system_map_data: None,
                system_map_state: None,
                sim_snapshot: None,
                graphics_settings: None,
                creative_catalog: None,
                creative_state: None,
            });
            renderer.upload_hud(&queue, rgba);
        }

        let t_frame = Instant::now();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frankrail-v4-bench-encoder"),
        });
        let dstats = renderer.encode_frame(
            &device,
            &queue,
            &mut encoder,
            &color_view,
            [width, height],
            &depth_view,
            [width, height],
            vp,
            cam_pos,
            None,
            TimeOfDay::Day,
            false,
            &sim_snap,
            signage.as_ref(),
            None,
            true,
            enable_hud,
            query_set.as_ref(),
        );
        if let (Some(qs), Some(res), Some(rb)) = (&query_set, &ts_resolve, &ts_readback) {
            encoder.resolve_query_set(qs, 0..2, res, 0);
            encoder.copy_buffer_to_buffer(res, 0, rb, 0, 16);
        }
        queue.submit(Some(encoder.finish()));

        let mut gpu_ms_opt = None;
        if let Some(rb) = &ts_readback {
            let slice = rb.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            rx.recv().unwrap().expect("map ts readback");
            let mapped = slice.get_mapped_range().expect("mapped view");
            let raw: &[u64] = bytemuck::cast_slice(&mapped);
            if raw.len() >= 2 && raw[1] >= raw[0] {
                gpu_ms_opt = Some(((raw[1] - raw[0]) as f64 * ts_period_ns) / 1_000_000.0);
            }
            drop(mapped);
            rb.unmap();
        } else {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        let elapsed_ms = t_frame.elapsed().as_secs_f64() * 1000.0;

        if i >= warmup {
            frame_ms_list.push(elapsed_ms);
            if let Some(gms) = gpu_ms_opt {
                gpu_ms_list.push(gms);
            }
            last_draw_stats = dstats;
            if !saved_d3 && measured_idx == shot_idx {
                save_texture_png(&device, &queue, &color_tex, width, height, false, &shot_d3_day)
                    .expect("save render_v4_shuyuan_d3_day.png");
                saved_d3 = true;
            }
        }
    }

    // Helper closure to capture the remaining 4 high-res showcase screenshots cleanly
    let mut capture_view = |pos: DVec3,
                            yaw_deg: f32,
                            pitch_deg: f32,
                            tod: TimeOfDay,
                            with_hud: bool,
                            out_path: &Path| {
        let vp = reversed_z_view_proj(pos, yaw_deg, pitch_deg, aspect, 68.0);
        let sim_snap = sim.snapshot.read().unwrap().clone();
        if let Some(ref mut sg) = signage {
            sg.upload_dirty_pids(&queue, sim_snap.sim_time_sec);
        }
        if with_hud {
            let yaw = yaw_deg.to_radians();
            let pitch = pitch_deg.to_radians();
            let fwd = Vec3::new(-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos())
                .normalize();
            let hit = raycast_voxel(&collision_world, pos, fwd, 64.0);
            let prox = nearest_station_and_platform(&world, pos);
            let sim_st = sim.stats.read().unwrap().clone();
            let avg_fps = (1000.0
                / (frame_ms_list.iter().sum::<f64>() / frame_ms_list.len().max(1) as f64).max(0.1))
                as f32;
            let avg_gpu = (!gpu_ms_list.is_empty())
                .then(|| (gpu_ms_list.iter().sum::<f64>() / gpu_ms_list.len() as f64) as f32);
            let rgba = hud_raster.rasterize(&HudState {
                fps: avg_fps,
                gpu_ms: avg_gpu,
                backend: backend_label.clone(),
                vanilla_mode: renderer.quality.vanilla_mode,
                f3_open: false,
                pos,
                yaw_deg,
                pitch_deg,
                mode: MovementMode::FreeFly,
                train_camera: TrainCameraView::CabDriver,
                on_escalator: false,
                on_lift: false,
                time_of_day: tod,
                demo_flight: false,
                cursor_captured: false,
                cursor_hud: [640.0, 360.0],
                nearest_station: prox,
                raycast_hit: hit,
                rails_count: world.rails.len(),
                vehicles_count: sim_st.active_vehicles,
                cars_count: sim_snap.cars.len(),
                lifts_count: sim_snap.lifts.len(),
                sim_mspt: sim_st.mean_mspt as f32,
                selected_hotbar_slot: 0,
                hotbar_items: Some(&hotbar_items),
                item_toast_alpha: 0.0,
                active_overlay: ActiveOverlay::None,
                multiplayer: None,
                remote_nametags: &[],
                remote_map_positions: &[],
                chat: None,
                system_map_data: None,
                system_map_state: None,
                sim_snapshot: None,
                graphics_settings: None,
                creative_catalog: None,
                creative_state: None,
            });
            renderer.upload_hud(&queue, rgba);
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frankrail-v4-shot-encoder"),
        });
        renderer.encode_frame(
            &device,
            &queue,
            &mut encoder,
            &color_view,
            [width, height],
            &depth_view,
            [width, height],
            vp,
            pos,
            None,
            tod,
            false,
            &sim_snap,
            signage.as_ref(),
            None,
            true,
            with_hud,
            None,
        );
        queue.submit(Some(encoder.finish()));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        save_texture_png(&device, &queue, &color_tex, width, height, false, out_path)
            .expect("save screenshot PNG");
    };

    // 2. Elevated Overview Daytime (curved glass roof + shadows + biome foliage + Fresnel water + 3D trains + horizon!)
    capture_view(
        DVec3::new(132.0, 114.0, -450.0),
        -28.0,
        22.0,
        TimeOfDay::Day,
        false,
        &shot_overview_day,
    );

    // 3. Close-up on active 3D `.bbmodel` train (dwelling with open doors + station signage, unobstructed sightline!)
    let snap_for_closeup = sim.snapshot.read().unwrap().clone();
    let (tc_pos, tc_yaw, tc_pitch, tc_desc) =
        pick_closeup_train_camera(&snap_for_closeup.cars, &loaded_coords, &collision_world);
    println!("Train closeup target: {tc_desc}");
    capture_view(
        tc_pos,
        tc_yaw,
        tc_pitch,
        TimeOfDay::Day,
        false,
        &shot_train_closeup,
    );

    // 4. Nighttime Emissive Showcase (glowing froglights, sea lanterns, lit PIDS/signs, train headlights/interiors, moon & stars!)
    capture_view(
        DVec3::new(186.5, 72.0, -378.0),
        -12.0,
        4.0,
        TimeOfDay::Night,
        enable_hud,
        &shot_night,
    );

    // 5. Golden-Hour Sunset View (low golden Sun + clouds + long shadows + sparkling animated Fresnel river water + canopy!)
    capture_view(
        DVec3::new(112.0, 96.0, -456.0),
        -38.0,
        7.5,
        TimeOfDay::Sunset,
        false,
        &shot_sunset,
    );

    // 6. Optional Interactive Overlay Visual Verification Captures (`--bench-overlays`)
    if bench_overlays {
        let map_data = SystemMapData::build(&world);
        let map_state = SystemMapState::default();
        let sim_snap = sim.snapshot.read().unwrap().clone();
        let sim_st = sim.stats.read().unwrap().clone();
        let avg_fps = (1000.0
            / (frame_ms_list.iter().sum::<f64>() / frame_ms_list.len().max(1) as f64).max(0.1))
            as f32;
        let avg_gpu = (!gpu_ms_list.is_empty())
            .then(|| (gpu_ms_list.iter().sum::<f64>() / gpu_ms_list.len() as f64) as f32);

        // 6a. Hotbar + 3D Cyan Selection Wireframe Outline + 3D Articulated Remote Player Avatar + Multiplayer HUD + Chat
        // Stand cleanly on Shuyuan North platform concourse (`x=181.2`) looking along the platform toward
        // an unobstructed APG glass / platform block (~3.5m) with the remote Transit Engineer ahead on the right!
        let hud_cam_pos = DVec3::new(181.2, 70.62, -384.5);
        let hud_yaw = -22.0f32;
        let hud_pitch = 14.0f32;
        let hud_vp = reversed_z_view_proj(hud_cam_pos, hud_yaw, hud_pitch, aspect, 70.0);
        let fwd = Vec3::new(
            -hud_yaw.to_radians().sin() * hud_pitch.to_radians().cos(),
            -hud_pitch.to_radians().sin(),
            hud_yaw.to_radians().cos() * hud_pitch.to_radians().cos(),
        )
        .normalize();
        let target_hit = raycast_voxel(&collision_world, hud_cam_pos, fwd, 12.0);
        if let Some(ref h) = target_hit {
            let aabb = target_block_world_aabb(&collision_world, h.block_pos);
            renderer.set_selection_outline(&queue, Some(aabb));
        }

        // Place a Transit Engineer remote player standing right on the platform deck (`y ~ 69.0`, never roof!)
        let mut peer_feet_y = 69.0f32;
        for py in (66..71).rev() {
            let h = collision_world.solid_height_at(182, py, -379);
            if h > 0.0 {
                peer_feet_y = py as f32 + h;
                break;
            }
        }
        let sample_avatar = RemoteAvatarPose {
            player_id: 2,
            username: "Steve".into(),
            pos: Vec3::new(182.2, peer_feet_y, -379.2),
            yaw_deg: 165.0,
            pitch_deg: 2.0,
            walk_phase: 0.65,
            accent_rgb: [0.18, 0.78, 0.58],
        };
        renderer.set_remote_avatars(&device, &queue, std::slice::from_ref(&sample_avatar));

        // 6a. Authentic 1:1 Vanilla 1.20.1 First-Person Gameplay View (Held Stone Bricks + Vanilla Hotbar + Survival Bars + Steve Skin + Black Selection Box + Vanilla Chat!)
        let (hb_uv, hb_tint) = held_block_visual_for_item(&hotbar_items[2]);
        renderer.set_first_person_hand(
            &queue,
            FirstPersonHandState {
                held_block_uv: Some(hb_uv),
                held_block_tint: hb_tint,
                swing_progress: 0.0,
                equip_progress: 1.0,
                walk_bob_phase: 0.4,
                walk_bob_amp: 0.25,
                hidden: false,
            },
            aspect,
        );

        let head_top = DVec3::new(
            sample_avatar.pos.x as f64,
            sample_avatar.pos.y as f64 + 2.05,
            sample_avatar.pos.z as f64,
        );
        let nametags: Vec<RemoteNameTag> = project_world_to_hud(head_top, hud_cam_pos, hud_vp)
            .into_iter()
            .map(|xy| RemoteNameTag {
                username: sample_avatar.username.clone(),
                screen_xy: xy,
                accent_rgb: [255, 255, 255],
                distance_m: head_top.distance(hud_cam_pos) as f32,
            })
            .collect();

        let mut demo_chat = ChatState::default();
        demo_chat.push("System", "Steve joined the game", true);
        demo_chat.push("Steve", "树园北 D3 站台列车正在进站！", false);

        let mp_info = MultiplayerHudInfo {
            connected: true,
            server_addr: "127.0.0.1:25575".into(),
            username: "TransitEngineer".into(),
            rtt_ms: Some(1.4),
            online_count: 2,
            server_tps: Some(20.0),
            local_edits: 3,
        };
        let prox = nearest_station_and_platform(&world, hud_cam_pos);
        let rgba_hotbar = hud_raster.rasterize(&HudState {
            fps: avg_fps,
            gpu_ms: avg_gpu,
            backend: backend_label.clone(),
            vanilla_mode: renderer.quality.vanilla_mode,
            f3_open: false,
            pos: hud_cam_pos,
            yaw_deg: hud_yaw,
            pitch_deg: hud_pitch,
            mode: MovementMode::WalkCollision,
            train_camera: TrainCameraView::CabDriver,
            on_escalator: false,
            on_lift: false,
            time_of_day: TimeOfDay::Day,
            demo_flight: false,
            cursor_captured: true,
            cursor_hud: [640.0, 360.0],
            nearest_station: prox.clone(),
            raycast_hit: target_hit.clone(),
            rails_count: world.rails.len(),
            vehicles_count: sim_st.active_vehicles,
            cars_count: sim_snap.cars.len(),
            lifts_count: sim_snap.lifts.len(),
            sim_mspt: sim_st.mean_mspt as f32,
            selected_hotbar_slot: 2,
            hotbar_items: Some(&hotbar_items),
            item_toast_alpha: 1.0,
            active_overlay: ActiveOverlay::None,
            multiplayer: Some(&mp_info),
            remote_nametags: &nametags,
            remote_map_positions: &[([sample_avatar.pos.x, sample_avatar.pos.z], [46, 198, 148])],
            chat: Some(&demo_chat),
            system_map_data: Some(&map_data),
            system_map_state: Some(&map_state),
            sim_snapshot: Some(&sim_snap),
            graphics_settings: None,
            creative_catalog: None,
            creative_state: None,
        });
        renderer.upload_hud(&queue, rgba_hotbar);

        let mut enc_hb = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frankrail-v5-vanilla-hud-encoder"),
        });
        renderer.encode_frame(
            &device,
            &queue,
            &mut enc_hb,
            &color_view,
            [width, height],
            &depth_view,
            [width, height],
            hud_vp,
            hud_cam_pos,
            None,
            TimeOfDay::Day,
            false,
            &sim_snap,
            signage.as_ref(),
            None,
            true,
            true,
            None,
        );
        queue.submit(Some(enc_hb.finish()));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let shot_hotbar = out_dir.join("render_v5_vanilla_hud.png");
        save_texture_png(&device, &queue, &color_tex, width, height, false, &shot_hotbar)
            .expect("save render_v5_vanilla_hud.png");
        println!("Saved Vanilla HUD showcase: {}", shot_hotbar.display());

        // 6b. Authentic Vanilla F3 Debug Screen + First-Person 3D Steve Right Arm!
        renderer.set_first_person_hand(
            &queue,
            FirstPersonHandState {
                held_block_uv: None,
                held_block_tint: [1.0; 4],
                swing_progress: 0.0,
                equip_progress: 1.0,
                walk_bob_phase: 0.0,
                walk_bob_amp: 0.0,
                hidden: false,
            },
            aspect,
        );
        let rgba_f3 = hud_raster.rasterize(&HudState {
            fps: avg_fps,
            gpu_ms: avg_gpu,
            backend: backend_label.clone(),
            vanilla_mode: renderer.quality.vanilla_mode,
            f3_open: true,
            pos: hud_cam_pos,
            yaw_deg: hud_yaw,
            pitch_deg: hud_pitch,
            mode: MovementMode::WalkCollision,
            train_camera: TrainCameraView::CabDriver,
            on_escalator: false,
            on_lift: false,
            time_of_day: TimeOfDay::Day,
            demo_flight: false,
            cursor_captured: true,
            cursor_hud: [640.0, 360.0],
            nearest_station: prox.clone(),
            raycast_hit: target_hit,
            rails_count: world.rails.len(),
            vehicles_count: sim_st.active_vehicles,
            cars_count: sim_snap.cars.len(),
            lifts_count: sim_snap.lifts.len(),
            sim_mspt: sim_st.mean_mspt as f32,
            selected_hotbar_slot: 0,
            hotbar_items: Some(&hotbar_items),
            item_toast_alpha: 0.0,
            active_overlay: ActiveOverlay::None,
            multiplayer: Some(&mp_info),
            remote_nametags: &nametags,
            remote_map_positions: &[],
            chat: None,
            system_map_data: None,
            system_map_state: None,
            sim_snapshot: None,
            graphics_settings: None,
            creative_catalog: None,
            creative_state: None,
        });
        renderer.upload_hud(&queue, rgba_f3);
        let mut enc_f3 = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frankrail-v5-vanilla-f3-encoder"),
        });
        renderer.encode_frame(
            &device,
            &queue,
            &mut enc_f3,
            &color_view,
            [width, height],
            &depth_view,
            [width, height],
            hud_vp,
            hud_cam_pos,
            None,
            TimeOfDay::Day,
            false,
            &sim_snap,
            signage.as_ref(),
            None,
            true,
            true,
            None,
        );
        queue.submit(Some(enc_f3.finish()));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let shot_f3 = out_dir.join("render_v5_vanilla_f3.png");
        save_texture_png(&device, &queue, &color_tex, width, height, false, &shot_f3)
            .expect("save render_v5_vanilla_f3.png");
        println!("Saved Vanilla F3 showcase: {}", shot_f3.display());

        // 6c. Authentic Vanilla `E` Creative Inventory (MTR Transit Tab — All 133 Modded Blocks!)
        renderer.set_selection_outline(&queue, None);
        let creative_st = CreativeInventoryState {
            active_tab: CreativeTab::MtrTransit,
            scroll_row: 0,
            search_query: String::new(),
            hovered_item: creative_catalog.by_tab[CreativeTab::MtrTransit as usize].first().copied(),
        };
        let rgba_cr = hud_raster.rasterize(&HudState {
            fps: avg_fps,
            gpu_ms: avg_gpu,
            backend: backend_label.clone(),
            vanilla_mode: renderer.quality.vanilla_mode,
            f3_open: false,
            pos: hud_cam_pos,
            yaw_deg: hud_yaw,
            pitch_deg: hud_pitch,
            mode: MovementMode::WalkCollision,
            train_camera: TrainCameraView::CabDriver,
            on_escalator: false,
            on_lift: false,
            time_of_day: TimeOfDay::Day,
            demo_flight: false,
            cursor_captured: false,
            cursor_hud: [640.0, 360.0],
            nearest_station: prox.clone(),
            raycast_hit: None,
            rails_count: world.rails.len(),
            vehicles_count: sim_st.active_vehicles,
            cars_count: sim_snap.cars.len(),
            lifts_count: sim_snap.lifts.len(),
            sim_mspt: sim_st.mean_mspt as f32,
            selected_hotbar_slot: 7,
            hotbar_items: Some(&hotbar_items),
            item_toast_alpha: 0.0,
            active_overlay: ActiveOverlay::CreativeInventory,
            multiplayer: Some(&mp_info),
            remote_nametags: &[],
            remote_map_positions: &[],
            chat: None,
            system_map_data: None,
            system_map_state: None,
            sim_snapshot: None,
            graphics_settings: None,
            creative_catalog: Some(&creative_catalog),
            creative_state: Some(&creative_st),
        });
        renderer.upload_hud(&queue, rgba_cr);
        let mut enc_cr = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frankrail-v5-vanilla-creative-encoder"),
        });
        renderer.encode_frame(
            &device,
            &queue,
            &mut enc_cr,
            &color_view,
            [width, height],
            &depth_view,
            [width, height],
            hud_vp,
            hud_cam_pos,
            None,
            TimeOfDay::Day,
            false,
            &sim_snap,
            signage.as_ref(),
            None,
            true,
            true,
            None,
        );
        queue.submit(Some(enc_cr.finish()));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let shot_cr = out_dir.join("render_v5_vanilla_creative.png");
        save_texture_png(&device, &queue, &color_tex, width, height, false, &shot_cr)
            .expect("save render_v5_vanilla_creative.png");
        println!("Saved Vanilla Creative Inventory showcase: {}", shot_cr.display());

        // 6d. Interactive System Map Modal over Live 3D Shuyuan North Scene
        let rgba_map = hud_raster.rasterize(&HudState {
            fps: avg_fps,
            gpu_ms: avg_gpu,
            backend: backend_label.clone(),
            vanilla_mode: renderer.quality.vanilla_mode,
            f3_open: false,
            pos: hud_cam_pos,
            yaw_deg: hud_yaw,
            pitch_deg: hud_pitch,
            mode: MovementMode::WalkCollision,
            train_camera: TrainCameraView::CabDriver,
            on_escalator: false,
            on_lift: false,
            time_of_day: TimeOfDay::Day,
            demo_flight: false,
            cursor_captured: false,
            cursor_hud: [640.0, 360.0],
            nearest_station: prox,
            raycast_hit: None,
            rails_count: world.rails.len(),
            vehicles_count: sim_st.active_vehicles,
            cars_count: sim_snap.cars.len(),
            lifts_count: sim_snap.lifts.len(),
            sim_mspt: sim_st.mean_mspt as f32,
            selected_hotbar_slot: 7,
            hotbar_items: Some(&hotbar_items),
            item_toast_alpha: 0.0,
            active_overlay: ActiveOverlay::SystemMap,
            multiplayer: Some(&mp_info),
            remote_nametags: &[],
            remote_map_positions: &[([sample_avatar.pos.x, sample_avatar.pos.z], [46, 198, 148])],
            chat: None,
            system_map_data: Some(&map_data),
            system_map_state: Some(&map_state),
            sim_snapshot: Some(&sim_snap),
            graphics_settings: None,
            creative_catalog: None,
            creative_state: None,
        });
        renderer.upload_hud(&queue, rgba_map);

        let mut enc_map = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frankrail-v4-system-map-encoder"),
        });
        renderer.encode_frame(
            &device,
            &queue,
            &mut enc_map,
            &color_view,
            [width, height],
            &depth_view,
            [width, height],
            hud_vp,
            hud_cam_pos,
            None,
            TimeOfDay::Day,
            false,
            &sim_snap,
            signage.as_ref(),
            None,
            true,
            true,
            None,
        );
        queue.submit(Some(enc_map.finish()));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let shot_map = out_dir.join("render_v4_system_map.png");
        save_texture_png(&device, &queue, &color_tex, width, height, false, &shot_map)
            .expect("save render_v4_system_map.png");
        println!("Saved overlay showcase: {}", shot_map.display());
    }

    let rss_mb = process_rss_mb();
    let sim_stats = sim.stop_and_stats();

    frame_ms_list.sort_by(|a, b| a.total_cmp(b));
    let n = frame_ms_list.len();
    let mean_frame_ms = frame_ms_list.iter().sum::<f64>() / n as f64;
    let p50_frame_ms = frame_ms_list[n / 2];
    let p95_frame_ms = frame_ms_list[((n as f64 * 0.95) as usize).min(n - 1)];
    let p99_frame_ms = frame_ms_list[((n as f64 * 0.99) as usize).min(n - 1)];
    let max_frame_ms = frame_ms_list[n - 1];

    let (mean_gpu, p95_gpu, gpu_fps) = if !gpu_ms_list.is_empty() {
        gpu_ms_list.sort_by(|a, b| a.total_cmp(b));
        let gn = gpu_ms_list.len();
        let mg = gpu_ms_list.iter().sum::<f64>() / gn as f64;
        let pg = gpu_ms_list[((gn as f64 * 0.95) as usize).min(gn - 1)];
        (
            Some(mg),
            Some(pg),
            if mg > 0.0 { Some(1000.0 / mg) } else { None },
        )
    } else {
        (None, None, None)
    };

    let s_stats = signage.as_ref().map(|s| s.stats.clone()).unwrap_or_default();
    let static_vram_mb = renderer.geom_stats.total_static_vram_bytes as f64 / (1024.0 * 1024.0);
    let sig_vram_mb = s_stats.gpu_vram_bytes as f64 / (1024.0 * 1024.0);
    let hdr_rt_mb = if renderer.quality.msaa_samples >= 4 {
        (width * height * 8 * 5 + width * height * 4 * 4) as f64 / (1024.0 * 1024.0)
    } else {
        (width * height * 8 + width * height * 4) as f64 / (1024.0 * 1024.0)
    };

    let report = BenchReport {
        backend: backend_label,
        adapter_name: info.name,
        driver_info: format!("{} ({})", info.driver, info.driver_info),
        resolution: [width, height],
        frames_measured: n,
        timestamp_query_enabled: has_ts,
        vanilla_mode: renderer.quality.vanilla_mode,
        shadows_enabled: renderer.quality.shadows_enabled,
        msaa_samples: renderer.quality.msaa_samples,
        bloom_enabled: renderer.quality.bloom_enabled,
        hud_enabled: enable_hud,
        render_distance_chunks: render_distance,
        regions_indexed: streamer.region_count,
        total_available_chunks: streamer.total_available_chunks,
        chunks_preloaded: preloaded_meshes.len(),
        atlas_size: block_engine.atlas.atlas_size,
        atlas_total_tiles: block_engine.atlas.stats.total_tiles_packed,
        atlas_vanilla_tiles: block_engine.atlas.stats.vanilla_tiles_packed,
        atlas_modded_tiles: block_engine.atlas.stats.modded_tiles_packed,
        atlas_mip_levels: block_engine.atlas.stats.mip_levels,
        solid_blocks_meshed,
        skylight_sections_sampled: skylight_sections,
        blocklight_sections_sampled: blocklight_sections,
        dynamic_door_panels: renderer.geom_stats.dynamic_door_panels,
        world_preload_mesh_ms: preload_ms,
        mtr_overworld_rails: world.rails.len(),
        mtr_rails_tessellated: renderer.geom_stats.rails_tessellated,
        rail_tess_ms: renderer.geom_stats.rail_tess_ms,
        vehicle_models_compiled: renderer.geom_stats.vehicle_models_compiled,
        vehicle_authentic_models: renderer.geom_stats.vehicle_authentic_models,
        vehicle_atlas_dims: renderer.geom_stats.vehicle_atlas_dims,
        vehicle_compile_ms: renderer.geom_stats.vehicle_compile_ms,
        signage_world_bindings: s_stats.total_world_bindings,
        signage_unique_boards: s_stats.total_unique_boards,
        signage_active_quads: s_stats.active_chunk_sign_quads,
        signage_gpu_tiles: s_stats.resident_gpu_tiles,
        signage_vram_mb: sig_vram_mb,
        signage_cjk_loaded: s_stats.cjk_font_loaded,
        signage_icons_loaded: s_stats.icons_loaded,
        draw_calls_per_frame: last_draw_stats.draw_calls,
        total_triangles_per_frame: last_draw_stats.total_triangles,
        chunks_drawn_last_frame: last_draw_stats.chunks_drawn,
        chunks_culled_last_frame: last_draw_stats.chunks_culled,
        world_opaque_triangles: renderer.geom_stats.world_opaque_triangles,
        world_cutout_triangles: renderer.geom_stats.world_cutout_triangles,
        world_translucent_triangles: renderer.geom_stats.world_translucent_triangles,
        world_water_triangles: renderer.geom_stats.world_water_triangles,
        rail_triangles: renderer.geom_stats.rail_triangles,
        vehicle_cars_drawn: last_draw_stats.vehicle_cars_drawn,
        dynamic_doors_drawn: last_draw_stats.dynamic_doors_drawn,
        lifts_drawn: last_draw_stats.lifts_drawn,
        static_vram_mb,
        total_vram_est_mb: static_vram_mb + sig_vram_mb + hdr_rt_mb,
        process_rss_mb: rss_mb,
        mean_frame_ms,
        p50_frame_ms,
        p95_frame_ms,
        p99_frame_ms,
        max_frame_ms,
        mean_fps: 1000.0 / mean_frame_ms,
        p95_low_fps: 1000.0 / p95_frame_ms,
        min_fps: 1000.0 / max_frame_ms,
        mean_gpu_full_frame_ms: mean_gpu,
        p95_gpu_full_frame_ms: p95_gpu,
        gpu_fps_equivalent: gpu_fps,
        sim_ticks: sim_stats.ticks_executed,
        sim_mean_mspt: sim_stats.mean_mspt,
        sim_p95_mspt: sim_stats.p95_mspt,
        sim_active_vehicles: sim_stats.active_vehicles,
        sim_active_cars: sim_stats.active_cars,
        sim_active_lifts: sim_stats.active_lifts,
        screenshot_d3_day: shot_d3_day.display().to_string(),
        screenshot_overview_day: shot_overview_day.display().to_string(),
        screenshot_train_closeup: shot_train_closeup.display().to_string(),
        screenshot_night_emissive: shot_night.display().to_string(),
        screenshot_sunset: shot_sunset.display().to_string(),
    };

    let json = serde_json::to_string_pretty(&report).unwrap();
    let report_filename = if overlays_only {
        format!("bench_overlays_{}.json", backend_arg.to_ascii_lowercase())
    } else {
        format!("bench_{}.json", backend_arg.to_ascii_lowercase())
    };
    let report_file = out_dir.join(report_filename);
    std::fs::write(&report_file, &json).expect("write bench json");
    println!("\n=== BENCHMARK v4 SUMMARY ({}) ===", report.backend);
    println!("{json}");
}

fn print_usage(prog: &str) {
    println!(
        "frankrail-horizon-transit v4: AAA Textured Track A Horizon Transit Engine\n\
         Usage:\n  \
         {prog} --audit-world <jcmbench_dir> [--out <json_path>]\n  \
         {prog} --bench <jcmbench_dir> [--backend vulkan|dx12] [--frames 60] [--out <dir>] [--horizon-root <dir>] [--assets-dir <dir>] [--render-distance 14] [--no-shadows] [--no-msaa] [--hud] [--bench-overlays]\n  \
         {prog} --bench-overlays <jcmbench_dir> [--backend vulkan|dx12] [--out <dir>] [--horizon-root <dir>] [--assets-dir <dir>] [--render-distance 12]\n  \
         {prog} --play <jcmbench_dir> [--backend vulkan|dx12] [--horizon-root <dir>] [--assets-dir <dir>] [--render-distance 14] [--time day|sunset|night] [--connect host:port] [--username <name>] [--overlay-dir <dir>] [--vsync] [--no-shadows] [--no-msaa] [--play-smoke-frames N]\n  \
         {prog} --dedicated [--world <dir>] [--overlay-dir <dir>] [--port 25575] [--http-port 25580] [--no-http] [--bind 127.0.0.1] [--max-players 64] [--control-socket <path>]"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_usage(&args[0]);
        return;
    }
    if args.iter().any(|a| a == "--dedicated") {
        frankrail_horizon_transit::dedicated_engine::run_dedicated_engine(&args);
        return;
    }
    if args.len() < 3 {
        print_usage(&args[0]);
        std::process::exit(2);
    }

    match args[1].as_str() {
        "--audit-world" => {
            let save_dir = PathBuf::from(&args[2]);
            let mut out_path: Option<PathBuf> = None;
            let mut stride = 1usize;
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--out" if i + 1 < args.len() => {
                        out_path = Some(PathBuf::from(&args[i + 1]));
                        i += 2;
                    }
                    "--stride" if i + 1 < args.len() => {
                        stride = args[i + 1].parse().unwrap_or(1);
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            let audit = audit_jcmbench_with_horizon(&save_dir, stride);
            let json = serde_json::to_string_pretty(&audit).unwrap();
            if let Some(p) = out_path {
                if let Some(par) = p.parent() {
                    let _ = std::fs::create_dir_all(par);
                }
                std::fs::write(&p, &json).expect("write audit json");
            }
            println!("{json}");
        }
        "--bench" | "--bench-overlays" => {
            let overlays_only = args[1] == "--bench-overlays";
            let save_dir = PathBuf::from(&args[2]);
            let mut backend = "vulkan".to_string();
            let mut frames = if overlays_only { 4usize } else { 60usize };
            let mut out_dir = PathBuf::from("../bench-out-v4");
            let mut horizon_root: Option<PathBuf> = None;
            let mut assets_dir: Option<PathBuf> = None;
            let mut render_distance = if overlays_only {
                12
            } else {
                DEFAULT_RENDER_DISTANCE
            };
            let mut quality = RendererQualityConfig::default();
            let mut enable_hud = overlays_only;
            let mut bench_overlays = overlays_only;

            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--backend" if i + 1 < args.len() => {
                        backend = args[i + 1].clone();
                        i += 2;
                    }
                    "--frames" if i + 1 < args.len() => {
                        frames = args[i + 1].parse().unwrap_or(60);
                        i += 2;
                    }
                    "--out" if i + 1 < args.len() => {
                        out_dir = PathBuf::from(&args[i + 1]);
                        i += 2;
                    }
                    "--horizon-root" if i + 1 < args.len() => {
                        horizon_root = Some(PathBuf::from(&args[i + 1]));
                        i += 2;
                    }
                    "--assets-dir" if i + 1 < args.len() => {
                        assets_dir = Some(PathBuf::from(&args[i + 1]));
                        i += 2;
                    }
                    "--render-distance" if i + 1 < args.len() => {
                        render_distance = args[i + 1].parse().unwrap_or(DEFAULT_RENDER_DISTANCE);
                        i += 2;
                    }
                    "--shaders" => {
                        quality.vanilla_mode = false;
                        quality.shadows_enabled = true;
                        quality.bloom_enabled = true;
                        i += 1;
                    }
                    "--no-shadows" => {
                        quality.shadows_enabled = false;
                        i += 1;
                    }
                    "--no-msaa" => {
                        quality.msaa_samples = 1;
                        i += 1;
                    }
                    "--no-bloom" => {
                        quality.bloom_enabled = false;
                        i += 1;
                    }
                    "--hud" => {
                        enable_hud = true;
                        i += 1;
                    }
                    "--bench-overlays" => {
                        bench_overlays = true;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            run_bench(
                &save_dir,
                &backend,
                frames,
                &out_dir,
                horizon_root.as_deref(),
                assets_dir.as_deref(),
                render_distance,
                quality,
                enable_hud,
                bench_overlays,
                overlays_only,
            );
        }
        "--play" => {
            let save_dir = PathBuf::from(&args[2]);
            let mut cfg = PlayConfig {
                save_dir,
                ..Default::default()
            };
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--backend" if i + 1 < args.len() => {
                        cfg.backend = args[i + 1].clone();
                        i += 2;
                    }
                    "--horizon-root" if i + 1 < args.len() => {
                        cfg.horizon_root = Some(PathBuf::from(&args[i + 1]));
                        i += 2;
                    }
                    "--assets-dir" if i + 1 < args.len() => {
                        cfg.assets_dir = Some(PathBuf::from(&args[i + 1]));
                        i += 2;
                    }
                    "--render-distance" if i + 1 < args.len() => {
                        cfg.render_distance = args[i + 1].parse().unwrap_or(DEFAULT_RENDER_DISTANCE);
                        i += 2;
                    }
                    "--time" if i + 1 < args.len() => {
                        cfg.initial_time = TimeOfDay::from_arg(&args[i + 1]);
                        i += 2;
                    }
                    "--connect" if i + 1 < args.len() => {
                        cfg.connect_addr = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--username" if i + 1 < args.len() => {
                        cfg.username = args[i + 1].clone();
                        i += 2;
                    }
                    "--overlay-dir" if i + 1 < args.len() => {
                        cfg.overlay_dir = Some(PathBuf::from(&args[i + 1]));
                        i += 2;
                    }
                    "--vsync" => {
                        cfg.vsync = true;
                        i += 1;
                    }
                    "--shaders" => {
                        cfg.quality.vanilla_mode = false;
                        cfg.quality.shadows_enabled = true;
                        cfg.quality.bloom_enabled = true;
                        i += 1;
                    }
                    "--no-shadows" => {
                        cfg.quality.shadows_enabled = false;
                        i += 1;
                    }
                    "--no-msaa" => {
                        cfg.quality.msaa_samples = 1;
                        i += 1;
                    }
                    "--no-bloom" => {
                        cfg.quality.bloom_enabled = false;
                        i += 1;
                    }
                    "--play-smoke-frames" if i + 1 < args.len() => {
                        cfg.smoke_frames = args[i + 1].parse().ok();
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            run_interactive_play(cfg);
        }
        _ => {
            print_usage(&args[0]);
            std::process::exit(2);
        }
    }
}
