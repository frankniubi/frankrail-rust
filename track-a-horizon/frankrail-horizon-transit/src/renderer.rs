//! AAA Track A Master Renderer (`wgpu 31.0.1`, Vulkan / DX12, Horizon Reversed-Z Compatible):
//!
//! Standalone HDR Pipeline (`--bench` & `--play`):
//! - Pass 0: `2048×2048` Texel-Snapped Directional Shadow Map (Opaque + Cutout Alpha-Tested Chunks + 3D Trains)
//! - Pass 1: `4× MSAA` HDR `Rgba16Float` Scene Pass (resolved to single-sample HDR):
//!   - 1a. Procedural 3D Rayleigh/Mie Sky Dome + Sun/Halo + Moon/Twinkling Stars + Drifting Clouds
//!   - 1b. Frustum-Culled Per-Chunk Baked JSON Block Models (Opaque + Cutout, 4096×4096 5-mip Atlas,
//!         9-tap Rotated Poisson PCF Shadows, Smooth Voxel AO, 1.20.1 SkyLight/BlockLight, Biome Tints)
//!   - 1c. Static GPU-Driven 12,468-Rail Ribbon Pass (PCF Shadows + Metallic Specular)
//!   - 1d. Real 3D `.bbmodel`/`.obj` Instanced Trains (`frankrail-vehicle-models` unified 4096×4096 atlas,
//!         `VEHICLE_PART_FLAGS_WGSL` animated sliding/plug doors, condition culling, HDR headlights/interiors)
//!   - 1e. Synchronized Textured Sliding APG/PSD/Lift Doors (`mtr:apg_door`, `psd_door*`, `lift_door_*`)
//!   - 1f. Real Dynamic MTR/JCM Signage (`frankrail-signage` `D2Array` Atlas — Railway Signs, Route Maps, Live PIDS)
//!   - 1g. Animated Fresnel Reflective Water (Dual-Octave Waves, Schlick Fresnel, Sun Sparkle, Shoreline Depth)
//!   - 1h. Translucent Glass Roofs/APGs + Translucent 3D Train Windows + 237 Transparent Lift Cabins
//! - Pass 2: Quarter-Res Soft-Knee HDR Bloom Extract + Separable 9-Tap Gaussian Blur (H + V)
//! - Pass 3: ACES Filmic Tonemapping + Underwater Tint + Exact sRGB Output
//! - Pass 4: Premultiplied-Alpha Bilingual HUD Overlay Blit
//!
//! Horizon Hook Mode (`standalone == false`, `horizon_hook.rs`):
//! - Direct single-sample overlay pipelines (`AttachmentStrategy::Direct` & `ScaledComposite`) that
//!   preserve 100% compatibility with Horizon's `WorldDrawn` color/depth targets and TAA scaling!

use crate::hud::{HUD_HEIGHT, HUD_WIDTH};
use crate::mtr_data::{TransportMode, WorldData, sample_rail_ribbon};
use crate::pids_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH, AsyncPidsAtlas, TILE_COLS, TILE_ROWS};
use crate::player::TimeOfDay;
use crate::shaders;
use crate::signage_gpu::{
    SignageGpuManager, SignageQuadVertex, build_signage_unit_quad, create_signage_bgl,
};
use crate::sim::{SimulatedCarPose, TransitSimSnapshot, model_matrix};
use crate::vanilla_passes::{
    BlockParticle, BreakCrackState, FirstPersonHandState, VanillaExtrasRenderer,
};
use crate::world_loader::{
    ChunkMeshCpu, DynamicDoorKind, DynamicDoorProp, ExtractedTransitProp, TransitPropKind,
    WorldVertex,
};
use ahash::AHashMap;
use bytemuck::{Pod, Zeroable};
use frankrail_block_models::{AtlasData, Face};
use frankrail_vanilla_assets::{VanillaBlockEntityScene, VanillaTexturePack};
use frankrail_vehicle_models::{
    CompileOptions, VehicleLibrary, VehicleVertex, discover_default_sources,
};
use glam::{DVec3, Mat4, Quat, Vec3, Vec4};
use horizon_client_render::render_slots::WorldLook;
use rayon::prelude::*;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Instant;
use wgpu::util::DeviceExt;

pub const SHADOW_MAP_SIZE: u32 = 2048;
pub const SHADOW_HALF_EXTENT: f32 = 112.0;

#[derive(Clone, Copy, Debug)]
pub struct RendererQualityConfig {
    /// `true` = 1:1 Vanilla Minecraft 1.20.1 Lightmap + Zero-ACES sRGB + `sun.png` + 3D `clouds.png`
    /// + Vanilla Water; `false` = Shaders Mode (2048² PCF Soft Shadows + Bloom + ACES + Fresnel Water).
    pub vanilla_mode: bool,
    pub shadows_enabled: bool,
    pub msaa_samples: u32,
    pub bloom_enabled: bool,
}

impl Default for RendererQualityConfig {
    fn default() -> Self {
        Self {
            vanilla_mode: true,
            shadows_enabled: false,
            msaa_samples: 4,
            bloom_enabled: false,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct CameraUniform {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    pub light_view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 4],
    pub shadow_origin: [f32; 4],
    pub sun_dir: [f32; 4],
    pub sun_color: [f32; 4],
    pub fog_color: [f32; 4],
    pub fog_params: [f32; 4],
    pub sky_horizon: [f32; 4],
    pub sky_zenith: [f32; 4],
    pub post_params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct RailVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub rail_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct RailMetaGpu {
    pub accent_color: [f32; 4],
    pub flags: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct BoxVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct TransitInstanceGpu {
    pub model: [[f32; 4]; 4],
    pub color: [f32; 4],
    pub accent: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct VehicleInstanceGpu {
    pub model: [[f32; 4]; 4],
    pub anim: [f32; 4],
    pub tint: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct DoorInstanceGpu {
    pub model: [[f32; 4]; 4],
    pub uv_rect: [f32; 4],
    pub light: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct QuadVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PidsInstanceGpu {
    pub model: [[f32; 4]; 4],
    pub uv_rect: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct WireframeVertex {
    pub pos: [f32; 3],
    pub color: [f32; 4],
}

/// 3D articulated Transit-Engineer remote player avatar pose rendered via instanced boxes.
#[derive(Clone, Debug)]
pub struct RemoteAvatarPose {
    pub player_id: u32,
    pub username: String,
    /// Feet world position.
    pub pos: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub walk_phase: f32,
    pub accent_rgb: [f32; 3],
}

/// Project a world position into 1280×720 HUD pixel coordinates `(x, y)` using camera-relative
/// reversed-Z `view_proj`. Returns `None` if behind the camera or outside the viewport.
pub fn project_world_to_hud(
    world_pos: DVec3,
    camera_pos: DVec3,
    view_proj: Mat4,
) -> Option<[f32; 2]> {
    let rel = (world_pos - camera_pos).as_vec3();
    let clip = view_proj * rel.extend(1.0);
    if clip.w <= 0.1 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    if ndc.x < -1.05 || ndc.x > 1.05 || ndc.y < -1.05 || ndc.y > 1.05 || ndc.z <= 0.0 {
        return None;
    }
    let hx = (ndc.x * 0.5 + 0.5) * HUD_WIDTH as f32;
    let hy = (0.5 - ndc.y * 0.5) * HUD_HEIGHT as f32;
    Some([hx, hy])
}

#[derive(Debug, Clone, Default)]
pub struct GeometryStats {
    pub rails_tessellated: usize,
    pub rail_tess_ms: f64,
    pub rail_triangles: usize,
    pub world_opaque_triangles: usize,
    pub world_cutout_triangles: usize,
    pub world_translucent_triangles: usize,
    pub world_water_triangles: usize,
    pub loaded_chunks: usize,
    pub dynamic_door_panels: usize,
    pub vehicle_models_compiled: usize,
    pub vehicle_authentic_models: usize,
    pub vehicle_atlas_dims: [u32; 2],
    pub vehicle_compile_ms: f64,
    pub static_prop_instances: usize,
    pub pids_sign_instances: usize,
    pub pids_exact_be_bound: usize,
    pub total_static_vram_bytes: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FrameDrawStats {
    pub draw_calls: u32,
    pub total_triangles: u64,
    pub chunks_drawn: usize,
    pub chunks_culled: usize,
    pub vehicle_cars_drawn: usize,
    pub dynamic_doors_drawn: usize,
    pub lifts_drawn: usize,
    pub signage_quads_drawn: usize,
    pub static_instances: usize,
    pub dynamic_instances: usize,
    pub atlas_uploaded: bool,
    pub used_scaled_composite: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentStrategy {
    Direct,
    ScaledComposite {
        color_size: [u32; 2],
        depth_size: [u32; 2],
    },
    SkipZeroSized,
}

pub fn choose_attachment_strategy(color_size: [u32; 2], depth_size: [u32; 2]) -> AttachmentStrategy {
    if color_size[0] == 0 || color_size[1] == 0 || depth_size[0] == 0 || depth_size[1] == 0 {
        AttachmentStrategy::SkipZeroSized
    } else if color_size == depth_size {
        AttachmentStrategy::Direct
    } else {
        AttachmentStrategy::ScaledComposite {
            color_size,
            depth_size,
        }
    }
}

pub fn needs_manual_srgb_encode(format: wgpu::TextureFormat) -> bool {
    matches!(
        format,
        wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Bgra8Unorm
    )
}

/// 6-plane frustum extracted from camera-relative `view_proj` (wgpu reversed-Z `[0, 1]` NDC).
#[derive(Clone, Copy, Debug)]
pub struct Frustum {
    planes: [Vec4; 6],
}

impl Frustum {
    pub fn from_view_proj(vp: Mat4) -> Self {
        let r0 = vp.row(0);
        let r1 = vp.row(1);
        let r2 = vp.row(2);
        let r3 = vp.row(3);
        let raw = [
            r3 + r0, // Left
            r3 - r0, // Right
            r3 + r1, // Bottom
            r3 - r1, // Top
            r2,      // Far (z >= 0)
            r3 - r2, // Near (z <= w)
        ];
        let mut planes = [Vec4::ZERO; 6];
        for i in 0..6 {
            let len = raw[i].truncate().length();
            planes[i] = if len > 1e-6 { raw[i] / len } else { raw[i] };
        }
        Self { planes }
    }

    /// Test whether a world-space AABB `[mn, mx]` intersects this frustum centered at `cam_pos`.
    #[inline]
    pub fn intersects_aabb(&self, mn: [f32; 3], mx: [f32; 3], cam_pos: Vec3) -> bool {
        let rmin = Vec3::from_array(mn) - cam_pos;
        let rmax = Vec3::from_array(mx) - cam_pos;
        for p in &self.planes {
            let px = if p.x >= 0.0 { rmax.x } else { rmin.x };
            let py = if p.y >= 0.0 { rmax.y } else { rmin.y };
            let pz = if p.z >= 0.0 { rmax.z } else { rmin.z };
            if p.x * px + p.y * py + p.z * pz + p.w < 0.0 {
                return false;
            }
        }
        true
    }
}

/// Compute texel-snapped directional orthographic shadow matrix `(light_view_proj, snapped_origin)`.
pub fn compute_shadow_matrix(camera_pos: DVec3, sun_dir: Vec3) -> (Mat4, Vec3) {
    let ldir = sun_dir.normalize_or_zero();
    let ldir = if ldir.length_squared() < 1e-4 {
        Vec3::new(0.45, 0.80, 0.38).normalize()
    } else {
        ldir
    };
    let up = if ldir.y.abs() > 0.96 { Vec3::Z } else { Vec3::Y };
    let light_view = Mat4::look_to_rh(Vec3::ZERO, -ldir, up);
    let inv_light_view = light_view.transpose();

    let texel_world = (2.0 * SHADOW_HALF_EXTENT) / (SHADOW_MAP_SIZE as f32);
    let cam_f = camera_pos.as_vec3();
    let cam_ls = light_view.transform_point3(cam_f);
    let snapped_ls = Vec3::new(
        (cam_ls.x / texel_world).floor() * texel_world,
        (cam_ls.y / texel_world).floor() * texel_world,
        cam_ls.z,
    );
    let snapped_origin = inv_light_view.transform_point3(snapped_ls);
    let proj = Mat4::orthographic_rh(
        -SHADOW_HALF_EXTENT,
        SHADOW_HALF_EXTENT,
        -SHADOW_HALF_EXTENT,
        SHADOW_HALF_EXTENT,
        -220.0,
        220.0,
    );
    (proj * light_view, snapped_origin)
}

fn build_unit_cube() -> (Vec<BoxVertex>, Vec<u32>) {
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([0.0, 1.0, 0.0], [[-0.5, 0.5, -0.5], [-0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [0.5, 0.5, -0.5]]),
        ([0.0, -1.0, 0.0], [[-0.5, -0.5, 0.5], [-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, -0.5, 0.5]]),
        ([1.0, 0.0, 0.0], [[0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [0.5, 0.5, 0.5], [0.5, -0.5, 0.5]]),
        ([-1.0, 0.0, 0.0], [[-0.5, -0.5, 0.5], [-0.5, 0.5, 0.5], [-0.5, 0.5, -0.5], [-0.5, -0.5, -0.5]]),
        ([0.0, 0.0, 1.0], [[0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5], [-0.5, -0.5, 0.5]]),
        ([0.0, 0.0, -1.0], [[-0.5, -0.5, -0.5], [-0.5, 0.5, -0.5], [0.5, 0.5, -0.5], [0.5, -0.5, -0.5]]),
    ];
    let uvs = [[1.0, 1.0], [1.0, 0.0], [0.0, 0.0], [0.0, 1.0]];
    let mut v = Vec::with_capacity(24);
    let mut i = Vec::with_capacity(36);
    for (n, qs) in faces {
        let base = v.len() as u32;
        for (k, p) in qs.iter().enumerate() {
            v.push(BoxVertex {
                pos: *p,
                normal: n,
                uv: uvs[k],
            });
        }
        i.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (v, i)
}

fn build_double_sided_quad() -> (Vec<QuadVertex>, Vec<u32>) {
    let v = vec![
        QuadVertex { pos: [-0.5, -0.5, 0.02], uv: [0.0, 1.0] },
        QuadVertex { pos: [-0.5, 0.5, 0.02], uv: [0.0, 0.0] },
        QuadVertex { pos: [0.5, 0.5, 0.02], uv: [1.0, 0.0] },
        QuadVertex { pos: [0.5, -0.5, 0.02], uv: [1.0, 1.0] },
        QuadVertex { pos: [0.5, -0.5, -0.02], uv: [0.0, 1.0] },
        QuadVertex { pos: [0.5, 0.5, -0.02], uv: [0.0, 0.0] },
        QuadVertex { pos: [-0.5, 0.5, -0.02], uv: [1.0, 0.0] },
        QuadVertex { pos: [-0.5, -0.5, -0.02], uv: [1.0, 1.0] },
    ];
    let i = vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
    (v, i)
}

/// Parallel Rayon tessellation of ALL real `frankrail-tsc` rails (12,468/12,468 in `jcmbench`,
/// 0 dropped!) into one static GPU VBO/IBO + metadata SSBO.
pub fn tessellate_all_rails_parallel(
    world: &WorldData,
    bbox_xz: Option<(i64, i64, i64, i64)>,
) -> (Vec<RailVertex>, Vec<u32>, Vec<RailMetaGpu>, usize, f64) {
    let t0 = Instant::now();
    let half_w = 1.05f32;

    let selected: Vec<(usize, &crate::mtr_data::Rail)> = world
        .rails
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            if let Some((x0, x1, z0, z1)) = bbox_xz {
                let p1 = r.position1;
                let p2 = r.position2;
                (p1.x >= x0 && p1.x <= x1 && p1.z >= z0 && p1.z <= z1)
                    || (p2.x >= x0 && p2.x <= x1 && p2.z >= z0 && p2.z <= z1)
            } else {
                true
            }
        })
        .collect();

    let per_rail: Vec<(Vec<RailVertex>, Vec<u32>, RailMetaGpu)> = selected
        .par_iter()
        .enumerate()
        .map(|(local_idx, (_, rail))| {
            let samples = sample_rail_ribbon(&rail.rail_math, 0.5);
            let mode_id = match rail.transport_mode {
                TransportMode::Train => 0u32,
                TransportMode::Boat => 1u32,
                TransportMode::Airplane => 2u32,
                TransportMode::CableCar => 3u32,
            };
            let is_platform = rail.is_platform;
            let accent = if is_platform {
                [0.21, 0.65, 0.45, 1.0]
            } else if rail.speed_limit1 >= 200 || rail.speed_limit2 >= 200 {
                [0.95, 0.68, 0.18, 1.0]
            } else if mode_id == 1 {
                [0.18, 0.56, 0.92, 0.5]
            } else {
                [0.36, 0.56, 0.78, 0.5]
            };
            let meta = RailMetaGpu {
                accent_color: accent,
                flags: [u32::from(is_platform), mode_id, local_idx as u32, 0],
            };
            if samples.len() < 2 {
                return (Vec::new(), Vec::new(), meta);
            }
            let mut rv = Vec::with_capacity(samples.len() * 2);
            let mut ri = Vec::with_capacity((samples.len() - 1) * 6);
            for (k, (center, right, dist)) in samples.iter().enumerate() {
                let lift_y = 0.08f32;
                let left_p = *center - *right * half_w + Vec3::new(0.0, lift_y, 0.0);
                let right_p = *center + *right * half_w + Vec3::new(0.0, lift_y, 0.0);
                rv.push(RailVertex {
                    pos: left_p.to_array(),
                    normal: [0.0, 1.0, 0.0],
                    uv: [-1.0, *dist],
                    rail_index: local_idx as u32,
                });
                rv.push(RailVertex {
                    pos: right_p.to_array(),
                    normal: [0.0, 1.0, 0.0],
                    uv: [1.0, *dist],
                    rail_index: local_idx as u32,
                });
                if k + 1 < samples.len() {
                    let b = (k * 2) as u32;
                    ri.extend_from_slice(&[b, b + 1, b + 3, b, b + 3, b + 2]);
                }
            }
            (rv, ri, meta)
        })
        .collect();

    let mut verts = Vec::new();
    let mut indices = Vec::new();
    let mut metas = Vec::with_capacity(per_rail.len());
    let mut count = 0usize;

    for (rv, ri, meta) in per_rail {
        metas.push(meta);
        if rv.is_empty() {
            continue;
        }
        count += 1;
        let base = verts.len() as u32;
        verts.extend(rv);
        indices.extend(ri.into_iter().map(|i| i + base));
    }
    if metas.is_empty() {
        metas.push(RailMetaGpu {
            accent_color: [0.5, 0.6, 0.7, 1.0],
            flags: [0; 4],
        });
    }

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    (verts, indices, metas, count, ms)
}

/// Build reversed-Z infinite perspective projection matching Horizon's Depth32Float convention
/// (`near -> 1.0`, `far -> 0.0`).
pub fn reversed_z_view_proj(
    camera_pos: DVec3,
    yaw_deg: f32,
    pitch_deg: f32,
    aspect: f32,
    fov_y_deg: f32,
) -> Mat4 {
    let yaw = yaw_deg.to_radians();
    let pitch = pitch_deg.to_radians();
    let forward = Vec3::new(
        -yaw.sin() * pitch.cos(),
        -pitch.sin(),
        yaw.cos() * pitch.cos(),
    )
    .normalize();
    let _ = camera_pos;
    let view = Mat4::look_to_rh(Vec3::ZERO, forward, Vec3::Y);
    let proj = Mat4::perspective_infinite_reverse_rh(fov_y_deg.to_radians(), aspect, 0.15);
    proj * view
}

/// Upload `frankrail_block_models::AtlasData` (4096×4096, 5 mip levels) to a `wgpu::Texture`.
fn upload_block_model_atlas(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    atlas: &AtlasData,
) -> (wgpu::Texture, usize) {
    let mip_count = atlas.mip_levels_rgba.len().max(1) as u32;
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("frankrail-block-models-atlas-4k"),
        size: wgpu::Extent3d {
            width: atlas.atlas_size,
            height: atlas.atlas_size,
            depth_or_array_layers: 1,
        },
        mip_level_count: mip_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });

    let mut total_bytes = 0usize;
    for (level, (sz, rgba)) in atlas.mip_levels_rgba.iter().enumerate() {
        total_bytes += rgba.len();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(*sz * 4),
                rows_per_image: Some(*sz),
            },
            wgpu::Extent3d {
                width: *sz,
                height: *sz,
                depth_or_array_layers: 1,
            },
        );
    }
    (tex, total_bytes)
}

/// Simple 2x2 mip downsampler for unified vehicle livery atlas (eliminates livery aliasing at distance).
fn downsample_rgba_2x(src: &[u8], w: u32, h: u32) -> (u32, u32, Vec<u8>) {
    let nw = (w / 2).max(1);
    let nh = (h / 2).max(1);
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];
    let sw = w as usize;
    let dw = nw as usize;
    dst.par_chunks_exact_mut(dw * 4)
        .enumerate()
        .for_each(|(dy, row)| {
            let sy = (dy * 2).min(h as usize - 1);
            let sy1 = (sy + 1).min(h as usize - 1);
            for dx in 0..dw {
                let sx = (dx * 2).min(w as usize - 1);
                let sx1 = (sx + 1).min(w as usize - 1);
                let idxs = [
                    (sy * sw + sx) * 4,
                    (sy * sw + sx1) * 4,
                    (sy1 * sw + sx) * 4,
                    (sy1 * sw + sx1) * 4,
                ];
                let mut wr = 0.0f32;
                let mut wg = 0.0f32;
                let mut wb = 0.0f32;
                let mut wsum = 0.0f32;
                let mut asum = 0.0f32;
                for &idx in &idxs {
                    let a = src[idx + 3] as f32;
                    asum += a;
                    let wt = a.max(1.0);
                    wr += src[idx] as f32 * wt;
                    wg += src[idx + 1] as f32 * wt;
                    wb += src[idx + 2] as f32 * wt;
                    wsum += wt;
                }
                let di = dx * 4;
                row[di] = (wr / wsum).clamp(0.0, 255.0) as u8;
                row[di + 1] = (wg / wsum).clamp(0.0, 255.0) as u8;
                row[di + 2] = (wb / wsum).clamp(0.0, 255.0) as u8;
                row[di + 3] = (asum * 0.25).clamp(0.0, 255.0) as u8;
            }
        });
    (nw, nh, dst)
}

#[derive(Clone, Copy, Debug)]
struct VehicleDrawRange {
    base_vertex: i32,
    opaque_first: u32,
    opaque_count: u32,
    trans_first: u32,
    trans_count: u32,
}

/// Static GPU geometry + ONE unified 4096×4096 livery atlas for ALL real 3D `.bbmodel`/`.obj` trains!
struct VehicleGpuAssets {
    vbo: wgpu::Buffer,
    opaque_ibo: wgpu::Buffer,
    trans_ibo: wgpu::Buffer,
    _atlas_tex: wgpu::Texture,
    atlas_view: wgpu::TextureView,
    atlas_sampler: wgpu::Sampler,
    id_to_slot: AHashMap<String, usize>,
    ranges: Vec<VehicleDrawRange>,
    fallback_slot: usize,
    vram_bytes: usize,
    models_compiled: usize,
    authentic_models: usize,
    atlas_dims: [u32; 2],
    compile_ms: f64,
}

impl VehicleGpuAssets {
    fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        world: &WorldData,
        assets_dir: Option<&Path>,
    ) -> Self {
        let t0 = Instant::now();
        // Discover local MC + mod JARs + resourcepacks
        let mut sources: Vec<PathBuf> = Vec::new();
        if let Some(ad) = assets_dir {
            sources.extend(discover_default_sources(ad));
        }
        let default_mc = Path::new(r"C:\Users\frankniubi\Downloads\newmc\.minecraft");
        if default_mc.is_dir() {
            for s in discover_default_sources(default_mc) {
                if !sources.contains(&s) {
                    sources.push(s);
                }
            }
        }

        let mut unique_vids: Vec<String> = Vec::new();
        let mut seen = ahash::AHashSet::new();
        for siding in &world.sidings {
            for car in &siding.vehicle_cars {
                if !car.vehicle_id.is_empty() && seen.insert(car.vehicle_id.clone()) {
                    unique_vids.push(car.vehicle_id.clone());
                }
            }
        }
        if unique_vids.is_empty() {
            unique_vids.push("sp1900_cab_1".to_string());
        }
        unique_vids.sort();

        let (atlas, compiled_map) = if let Ok(lib) = VehicleLibrary::load_from_sources(&sources) {
            let opts = CompileOptions {
                max_texture_dim: 512,
                include_bogies: true,
                include_overlays: true,
            };
            lib.build_unified_atlas(&unique_vids, 4096, opts)
        } else {
            // Zero-JAR unit-test fallback (procedural detailed vehicle)
            let mut map = AHashMap::new();
            let fb = frankrail_vehicle_models::build_procedural_fallback(
                "fallback_train",
                18.0,
                2.8,
                0x2266AA,
            );
            let atlas = frankrail_vehicle_models::PackedVehicleAtlas {
                rgba: fb.texture_rgba.clone(),
                width: fb.texture_w,
                height: fb.texture_h,
                uv_rects: AHashMap::new(),
            };
            for vid in &unique_vids {
                map.insert(vid.clone(), fb.clone());
            }
            (atlas, map)
        };

        let mut all_verts: Vec<VehicleVertex> = Vec::new();
        let mut all_op_idx: Vec<u32> = Vec::new();
        let mut all_tr_idx: Vec<u32> = Vec::new();
        let mut id_to_slot: AHashMap<String, usize> = AHashMap::with_capacity(unique_vids.len());
        let mut ranges: Vec<VehicleDrawRange> = Vec::with_capacity(unique_vids.len());
        let mut authentic_models = 0usize;

        for vid in &unique_vids {
            let Some(mesh) = compiled_map.get(vid) else {
                continue;
            };
            if !mesh.is_procedural_fallback {
                authentic_models += 1;
            }
            let base_v = all_verts.len() as i32;
            let op_first = all_op_idx.len() as u32;
            let op_count = mesh.opaque_indices.len() as u32;
            let tr_first = all_tr_idx.len() as u32;
            let tr_count = mesh.translucent_indices.len() as u32;

            all_verts.extend_from_slice(&mesh.vertices);
            all_op_idx.extend_from_slice(&mesh.opaque_indices);
            all_tr_idx.extend_from_slice(&mesh.translucent_indices);

            let slot = ranges.len();
            id_to_slot.insert(vid.clone(), slot);
            ranges.push(VehicleDrawRange {
                base_vertex: base_v,
                opaque_first: op_first,
                opaque_count: op_count,
                trans_first: tr_first,
                trans_count: tr_count,
            });
        }

        let dummy_v = VehicleVertex::zeroed();
        let vbo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-vehicles-vbo"),
            contents: if all_verts.is_empty() {
                bytemuck::bytes_of(&dummy_v)
            } else {
                bytemuck::cast_slice(&all_verts)
            },
            usage: wgpu::BufferUsages::VERTEX,
        });
        let opaque_ibo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-vehicles-opaque-ibo"),
            contents: if all_op_idx.is_empty() {
                &[0u8; 4]
            } else {
                bytemuck::cast_slice(&all_op_idx)
            },
            usage: wgpu::BufferUsages::INDEX,
        });
        let trans_ibo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-vehicles-trans-ibo"),
            contents: if all_tr_idx.is_empty() {
                &[0u8; 4]
            } else {
                bytemuck::cast_slice(&all_tr_idx)
            },
            usage: wgpu::BufferUsages::INDEX,
        });

        // Build 4-level mip chain for unified vehicle livery atlas
        let max_mips = (atlas.width.min(atlas.height).trailing_zeros() + 1).min(4).max(1);
        let mut mips: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(max_mips as usize);
        mips.push((atlas.width, atlas.height, atlas.rgba));
        for _ in 1..max_mips {
            let (pw, ph, ref pbuf) = *mips.last().unwrap();
            if pw <= 1 || ph <= 1 {
                break;
            }
            mips.push(downsample_rgba_2x(pbuf, pw, ph));
        }

        let atlas_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frankrail-vehicles-unified-atlas"),
            size: wgpu::Extent3d {
                width: atlas.width,
                height: atlas.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: mips.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let mut atlas_bytes = 0usize;
        for (lvl, (mw, mh, buf)) in mips.iter().enumerate() {
            atlas_bytes += buf.len();
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &atlas_tex,
                    mip_level: lvl as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                buf,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(*mw * 4),
                    rows_per_image: Some(*mh),
                },
                wgpu::Extent3d {
                    width: *mw,
                    height: *mh,
                    depth_or_array_layers: 1,
                },
            );
        }
        let atlas_view = atlas_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("frankrail-vehicles-atlas-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let vram_bytes = atlas_bytes
            + all_verts.len() * std::mem::size_of::<VehicleVertex>()
            + (all_op_idx.len() + all_tr_idx.len()) * 4;
        let models_compiled = ranges.len();
        let compile_ms = t0.elapsed().as_secs_f64() * 1000.0;

        Self {
            vbo,
            opaque_ibo,
            trans_ibo,
            _atlas_tex: atlas_tex,
            atlas_view,
            atlas_sampler,
            id_to_slot,
            ranges,
            fallback_slot: 0,
            vram_bytes,
            models_compiled,
            authentic_models,
            atlas_dims: [atlas.width, atlas.height],
            compile_ms,
        }
    }
}

/// GPU-resident buffers for one streamed chunk `(cx, cz)`.
struct GpuChunkBuffers {
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
    opaque_vbo: Option<wgpu::Buffer>,
    opaque_ibo: Option<wgpu::Buffer>,
    opaque_count: u32,
    cutout_vbo: Option<wgpu::Buffer>,
    cutout_ibo: Option<wgpu::Buffer>,
    cutout_count: u32,
    trans_vbo: Option<wgpu::Buffer>,
    trans_ibo: Option<wgpu::Buffer>,
    trans_count: u32,
    water_vbo: Option<wgpu::Buffer>,
    water_ibo: Option<wgpu::Buffer>,
    water_count: u32,
    dynamic_doors: Vec<DynamicDoorProp>,
    vram_bytes: usize,
}

struct HdrFrameTargets {
    size: [u32; 2],
    msaa_samples: u32,
    _msaa_color_tex: Option<wgpu::Texture>,
    msaa_color_view: Option<wgpu::TextureView>,
    _hdr_resolve_tex: wgpu::Texture,
    hdr_resolve_view: wgpu::TextureView,
    _hdr_depth_tex: wgpu::Texture,
    hdr_depth_view: wgpu::TextureView,
    _bloom_a_tex: wgpu::Texture,
    bloom_a_view: wgpu::TextureView,
    _bloom_b_tex: wgpu::Texture,
    bloom_b_view: wgpu::TextureView,
    bloom_extract_bg: wgpu::BindGroup,
    bloom_blur_h_bg: wgpu::BindGroup,
    bloom_blur_v_bg: wgpu::BindGroup,
    tonemap_bg: wgpu::BindGroup,
}

struct ScaledTarget {
    size: [u32; 2],
    _tex: wgpu::Texture,
    view: wgpu::TextureView,
    blit_bg: wgpu::BindGroup,
}

struct ScenePipelines {
    sky: wgpu::RenderPipeline,
    world_opaque: wgpu::RenderPipeline,
    world_cutout: wgpu::RenderPipeline,
    world_trans: wgpu::RenderPipeline,
    water: wgpu::RenderPipeline,
    rail: wgpu::RenderPipeline,
    vehicle_opaque: wgpu::RenderPipeline,
    vehicle_trans: wgpu::RenderPipeline,
    door: wgpu::RenderPipeline,
    instanced_opaque: wgpu::RenderPipeline,
    instanced_trans: wgpu::RenderPipeline,
    signage_d2array: wgpu::RenderPipeline,
    pids_legacy: wgpu::RenderPipeline,
    wireframe: wgpu::RenderPipeline,
}

pub struct TransitGpuRenderer {
    color_format: wgpu::TextureFormat,
    encode_srgb: bool,
    pub quality: RendererQualityConfig,

    // Shared Camera + Shadow BindGroups
    camera_buf: wgpu::Buffer,
    camera_only_bgl: wgpu::BindGroupLayout,
    camera_only_bg: wgpu::BindGroup,
    camera_shadow_bgl: wgpu::BindGroupLayout,
    camera_shadow_bg: wgpu::BindGroup,

    // Pass 0: 2048x2048 Directional Shadow Map
    _shadow_tex: wgpu::Texture,
    shadow_view: wgpu::TextureView,
    shadow_world_opaque_pl: wgpu::RenderPipeline,
    shadow_world_cutout_pl: wgpu::RenderPipeline,
    shadow_vehicle_pl: wgpu::RenderPipeline,

    // Block Model Atlas (4096x4096 5-mip)
    _block_atlas_tex: wgpu::Texture,
    block_atlas_view: wgpu::TextureView,
    block_atlas_sampler: wgpu::Sampler,
    block_atlas_bgl: wgpu::BindGroupLayout,
    block_atlas_bg: wgpu::BindGroup,

    // Dual pipeline sets: HDR MSAA (standalone) + Direct 1x Overlay (Horizon Hook)
    hdr_pipelines: ScenePipelines,
    overlay_pipelines: ScenePipelines,

    // Post-process Bloom + ACES Tonemap
    post_bgl: wgpu::BindGroupLayout,
    post_sampler: wgpu::Sampler,
    bloom_extract_pl: wgpu::RenderPipeline,
    bloom_blur_h_pl: wgpu::RenderPipeline,
    bloom_blur_v_pl: wgpu::RenderPipeline,
    tonemap_pl: wgpu::RenderPipeline,
    hdr_targets: Option<HdrFrameTargets>,

    // Scaled-Composite & HUD Overlay
    blit_bgl: wgpu::BindGroupLayout,
    blit_sampler: wgpu::Sampler,
    blit_pipeline: wgpu::RenderPipeline,
    scaled_target: Option<ScaledTarget>,
    hud_tex: wgpu::Texture,
    hud_bg: wgpu::BindGroup,
    hud_has_content: bool,

    // Authentic Vanilla Minecraft 1.20.1 3D Passes (Sun/Moon, 3D Clouds, BlockEntities, Skins, Hand)
    vanilla_pack: Option<std::sync::Arc<VanillaTexturePack>>,
    vanilla_extras: Option<VanillaExtrasRenderer>,
    cached_be_scene: Option<std::sync::Arc<VanillaBlockEntityScene>>,

    // Streamed Per-Chunk World Geometry Cache
    chunk_meshes: AHashMap<(i32, i32), GpuChunkBuffers>,

    // Static GPU-Driven 12,468-Rail Ribbon Buffers
    rail_vbo: wgpu::Buffer,
    rail_ibo: wgpu::Buffer,
    rail_index_count: u32,
    rail_bgl: wgpu::BindGroupLayout,
    rail_bg: wgpu::BindGroup,

    // Real 3D `.bbmodel`/`.obj` Vehicles + Unified Atlas + Dynamic Instance SSBO
    vehicles: VehicleGpuAssets,
    vehicle_bgl: wgpu::BindGroupLayout,
    vehicle_shadow_bgl: wgpu::BindGroupLayout,
    vehicle_inst_buf: wgpu::Buffer,
    vehicle_inst_cap: usize,
    vehicle_bg: wgpu::BindGroup,
    vehicle_shadow_bg: wgpu::BindGroup,

    // Synchronized Sliding APG/PSD/Lift Doors
    door_bgl: wgpu::BindGroupLayout,
    door_inst_buf: wgpu::Buffer,
    door_inst_cap: usize,
    door_bg: wgpu::BindGroup,

    // 237 Lift Cabins & Horizon-Hook Props (Instanced Cube)
    cube_vbo: wgpu::Buffer,
    cube_ibo: wgpu::Buffer,
    cube_index_count: u32,
    inst_bgl: wgpu::BindGroupLayout,
    static_opaque_bg: wgpu::BindGroup,
    static_opaque_count: u32,
    dyn_opaque_buf: wgpu::Buffer,
    dyn_opaque_bg: wgpu::BindGroup,
    dyn_opaque_cap: usize,
    dyn_opaque_count: u32,
    static_trans_bg: wgpu::BindGroup,
    static_trans_count: u32,
    dyn_trans_buf: wgpu::Buffer,
    dyn_trans_bg: wgpu::BindGroup,
    dyn_trans_cap: usize,

    // 3D Block Selection Wireframe Outline (`LineList`)
    wireframe_vbo: wgpu::Buffer,
    wireframe_vert_count: u32,

    // Dynamic `frankrail-signage` D2Array Signage
    sign_quad_vbo: wgpu::Buffer,
    sign_quad_ibo: wgpu::Buffer,
    sign_quad_count: u32,
    pub signage_bgl: wgpu::BindGroupLayout,

    // Legacy 2D PIDS (Horizon Hook fallback)
    quad_vbo: wgpu::Buffer,
    quad_ibo: wgpu::Buffer,
    quad_index_count: u32,
    pids_bgl: wgpu::BindGroupLayout,
    pids_tex: wgpu::Texture,
    pids_inst_count: u32,
    pids_bg: wgpu::BindGroup,
    last_atlas_rev: u64,

    // Reusable per-frame scratch buffers (zero steady-state allocations!)
    scratch_vehicle_insts: Vec<VehicleInstanceGpu>,
    scratch_vehicle_batches: Vec<(usize, Range<u32>)>,
    scratch_door_insts: Vec<DoorInstanceGpu>,
    scratch_lift_insts: Vec<TransitInstanceGpu>,
    scratch_avatar_insts: Vec<TransitInstanceGpu>,

    pub geom_stats: GeometryStats,
}

impl TransitGpuRenderer {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        color_format: wgpu::TextureFormat,
        block_atlas: Option<&AtlasData>,
        assets_dir: Option<&Path>,
        extracted_props: &[ExtractedTransitProp],
        world: &WorldData,
        rail_bbox_xz: Option<(i64, i64, i64, i64)>,
        initial_legacy_pids: Option<&[u8]>,
        platform_id_to_slot: &HashMap<i64, u32>,
        watched_platform_positions: &[(i64, u32, f64, f64)],
        quality: RendererQualityConfig,
    ) -> Self {
        let encode_srgb = needs_manual_srgb_encode(color_format);
        let init_light = TimeOfDay::Day.hdr_lighting();
        let camera_uniform = CameraUniform {
            view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            inv_view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            light_view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            camera_pos: [0.0; 4],
            shadow_origin: [0.0, 0.0, 0.0, if quality.shadows_enabled { 1.0 } else { 0.0 }],
            sun_dir: init_light.sun_dir,
            sun_color: init_light.sun_color,
            fog_color: init_light.fog_color,
            fog_params: [180.0, 440.0, 0.0, if encode_srgb { 1.0 } else { 0.0 }],
            sky_horizon: init_light.sky_horizon,
            sky_zenith: init_light.sky_zenith,
            post_params: init_light.post_params,
        };
        let camera_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-camera-ubo"),
            contents: bytemuck::bytes_of(&camera_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        // 2048x2048 Directional Shadow Map + Hardware PCF Comparison Sampler
        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frankrail-shadow-map-2k"),
            size: wgpu::Extent3d {
                width: SHADOW_MAP_SIZE,
                height: SHADOW_MAP_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let shadow_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("frankrail-shadow-pcf-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });

        let camera_only_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-camera-only-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let camera_only_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-camera-only-bg"),
            layout: &camera_only_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buf.as_entire_binding(),
            }],
        });

        let camera_shadow_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-camera-shadow-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let camera_shadow_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-camera-shadow-bg"),
            layout: &camera_shadow_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&shadow_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&shadow_sampler),
                },
            ],
        });

        // Block Model Atlas (4096x4096 5-mip or 1x1 dummy in Horizon Hook mode)
        let (block_atlas_tex, block_atlas_vram, block_max_lod) = if let Some(ba) = block_atlas {
            let (tex, bytes) = upload_block_model_atlas(device, queue, ba);
            (tex, bytes, ba.mip_levels_rgba.len().saturating_sub(1) as f32)
        } else {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("frankrail-block-atlas-dummy"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &[255u8, 255, 255, 255],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
            (tex, 4, 0.0)
        };
        let block_atlas_view =
            block_atlas_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let block_atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("frankrail-block-atlas-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            lod_min_clamp: 0.0,
            lod_max_clamp: block_max_lod,
            ..Default::default()
        });
        let block_atlas_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-block-atlas-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let block_atlas_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-block-atlas-bg"),
            layout: &block_atlas_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&block_atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&block_atlas_sampler),
                },
            ],
        });

        // Rail Ribbon Static Buffers
        let (rail_verts, rail_indices, rail_metas, rails_tessellated, rail_tess_ms) =
            tessellate_all_rails_parallel(world, rail_bbox_xz);
        let rail_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-rail-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let rail_meta_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-rail-meta-ssbo"),
            contents: bytemuck::cast_slice(&rail_metas),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let rail_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-rail-bg"),
            layout: &rail_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: rail_meta_buf.as_entire_binding(),
            }],
        });
        let dummy_rail = RailVertex::zeroed();
        let rail_vbo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-rail-vbo"),
            contents: if rail_verts.is_empty() {
                bytemuck::bytes_of(&dummy_rail)
            } else {
                bytemuck::cast_slice(&rail_verts)
            },
            usage: wgpu::BufferUsages::VERTEX,
        });
        let rail_ibo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-rail-ibo"),
            contents: if rail_indices.is_empty() {
                &[0u8; 4]
            } else {
                bytemuck::cast_slice(&rail_indices)
            },
            usage: wgpu::BufferUsages::INDEX,
        });

        // Real 3D `.bbmodel`/`.obj` Vehicles + Unified 4096x4096 Atlas
        let vehicles = VehicleGpuAssets::build(device, queue, world, assets_dir);
        let vehicle_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-vehicle-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let vehicle_shadow_bgl =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("frankrail-vehicle-shadow-bgl"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
        let vehicle_inst_cap = 2048usize;
        let vehicle_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frankrail-vehicle-inst-ssbo"),
            size: (vehicle_inst_cap * std::mem::size_of::<VehicleInstanceGpu>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let vehicle_bg = create_vehicle_bg(
            device,
            &vehicle_bgl,
            &vehicle_inst_buf,
            &vehicles.atlas_view,
            &vehicles.atlas_sampler,
        );
        let vehicle_shadow_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-vehicle-shadow-bg"),
            layout: &vehicle_shadow_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: vehicle_inst_buf.as_entire_binding(),
            }],
        });

        // Synchronized Sliding APG/PSD/Lift Door BindGroup
        let door_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-door-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let door_inst_cap = 2048usize;
        let door_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frankrail-door-inst-ssbo"),
            size: (door_inst_cap * std::mem::size_of::<DoorInstanceGpu>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let door_bg = create_door_bg(
            device,
            &door_bgl,
            &door_inst_buf,
            &block_atlas_view,
            &block_atlas_sampler,
        );

        // Instanced Cube Geometry (237 Transparent Lift Cabins + Horizon Hook Props)
        let (cube_verts, cube_indices) = build_unit_cube();
        let cube_vbo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-cube-vbo"),
            contents: bytemuck::cast_slice(&cube_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let cube_ibo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-cube-ibo"),
            contents: bytemuck::cast_slice(&cube_indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let inst_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-inst-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let mut static_opaque_props = Vec::new();
        let mut static_trans_props = Vec::new();
        let mut pids_instances = Vec::new();
        let mut pids_exact_be_bound = 0usize;
        classify_extracted_props(
            extracted_props,
            platform_id_to_slot,
            watched_platform_positions,
            &mut static_opaque_props,
            &mut static_trans_props,
            &mut pids_instances,
            &mut pids_exact_be_bound,
        );
        let dummy_inst = TransitInstanceGpu::zeroed();
        let static_opaque_count = static_opaque_props.len() as u32;
        let static_trans_count = static_trans_props.len() as u32;
        let static_opaque_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-static-opaque-ssbo"),
            contents: if static_opaque_props.is_empty() {
                bytemuck::bytes_of(&dummy_inst)
            } else {
                bytemuck::cast_slice(&static_opaque_props)
            },
            usage: wgpu::BufferUsages::STORAGE,
        });
        let static_trans_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-static-trans-ssbo"),
            contents: if static_trans_props.is_empty() {
                bytemuck::bytes_of(&dummy_inst)
            } else {
                bytemuck::cast_slice(&static_trans_props)
            },
            usage: wgpu::BufferUsages::STORAGE,
        });
        let static_opaque_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-static-opaque-bg"),
            layout: &inst_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: static_opaque_buf.as_entire_binding(),
            }],
        });
        let static_trans_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-static-trans-bg"),
            layout: &inst_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: static_trans_buf.as_entire_binding(),
            }],
        });

        let dyn_opaque_cap = 256usize;
        let dyn_opaque_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frankrail-dyn-avatars-ssbo"),
            size: (dyn_opaque_cap * std::mem::size_of::<TransitInstanceGpu>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dyn_opaque_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-dyn-avatars-bg"),
            layout: &inst_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: dyn_opaque_buf.as_entire_binding(),
            }],
        });

        let wireframe_vbo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frankrail-selection-wireframe-vbo"),
            size: (48 * std::mem::size_of::<WireframeVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let dyn_trans_cap = 512usize;
        let dyn_trans_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frankrail-dyn-lifts-ssbo"),
            size: (dyn_trans_cap * std::mem::size_of::<TransitInstanceGpu>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dyn_trans_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-dyn-lifts-bg"),
            layout: &inst_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: dyn_trans_buf.as_entire_binding(),
            }],
        });

        // Signage D2Array Quad Geometry + Layout
        let (sq_verts, sq_indices) = build_signage_unit_quad();
        let sign_quad_vbo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-sign-quad-vbo"),
            contents: bytemuck::cast_slice(&sq_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let sign_quad_ibo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-sign-quad-ibo"),
            contents: bytemuck::cast_slice(&sq_indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let signage_bgl = create_signage_bgl(device);

        // Legacy 2D PIDS (Horizon Hook fallback)
        let (quad_verts, quad_indices) = build_double_sided_quad();
        let quad_vbo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-quad-vbo"),
            contents: bytemuck::cast_slice(&quad_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let quad_ibo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-quad-ibo"),
            contents: bytemuck::cast_slice(&quad_indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let pids_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frankrail-pids-legacy-atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_WIDTH,
                height: ATLAS_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        if let Some(rgba) = initial_legacy_pids {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &pids_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(ATLAS_WIDTH * 4),
                    rows_per_image: Some(ATLAS_HEIGHT),
                },
                wgpu::Extent3d {
                    width: ATLAS_WIDTH,
                    height: ATLAS_HEIGHT,
                    depth_or_array_layers: 1,
                },
            );
        }
        let pids_view = pids_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let pids_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("frankrail-pids-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dummy_pids = PidsInstanceGpu::zeroed();
        let pids_inst_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frankrail-pids-inst-ssbo"),
            contents: if pids_instances.is_empty() {
                bytemuck::bytes_of(&dummy_pids)
            } else {
                bytemuck::cast_slice(&pids_instances)
            },
            usage: wgpu::BufferUsages::STORAGE,
        });
        let pids_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-pids-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pids_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-pids-bg"),
            layout: &pids_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: pids_inst_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&pids_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&pids_sampler),
                },
            ],
        });

        // Shadow Map Depth Pipelines (Opaque + Cutout + 3D Trains)
        let (shadow_world_opaque_pl, shadow_world_cutout_pl, shadow_vehicle_pl) =
            build_shadow_pipelines(
                device,
                &camera_only_bgl,
                &block_atlas_bgl,
                &vehicle_shadow_bgl,
            );

        // Dual Scene Pipelines: HDR MSAA (standalone) + 1x Direct Overlay (Horizon Hook)
        let msaa_clamped = if quality.msaa_samples >= 4 { 4 } else { 1 };
        let hdr_pipelines = build_scene_pipelines(
            device,
            wgpu::TextureFormat::Rgba16Float,
            msaa_clamped,
            &camera_only_bgl,
            &camera_shadow_bgl,
            &block_atlas_bgl,
            &rail_bgl,
            &vehicle_bgl,
            &door_bgl,
            &inst_bgl,
            &signage_bgl,
            &pids_bgl,
        );
        let overlay_pipelines = build_scene_pipelines(
            device,
            color_format,
            1,
            &camera_only_bgl,
            &camera_shadow_bgl,
            &block_atlas_bgl,
            &rail_bgl,
            &vehicle_bgl,
            &door_bgl,
            &inst_bgl,
            &signage_bgl,
            &pids_bgl,
        );

        // Post-Process Bloom + ACES Filmic Tonemapping Pipelines
        let post_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-post-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let post_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("frankrail-post-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let (bloom_extract_pl, bloom_blur_h_pl, bloom_blur_v_pl, tonemap_pl) =
            build_post_pipelines(device, color_format, &camera_only_bgl, &post_bgl);

        // Scaled-Composite & HUD Overlay Blit
        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frankrail-scaled-blit-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("frankrail-scaled-blit-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let blit_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("frankrail-scaled-blit-wgsl"),
            source: wgpu::ShaderSource::Wgsl(shaders::SCALED_COMPOSITE_WGSL.into()),
        });
        let blit_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("frankrail-scaled-blit-pl"),
            bind_group_layouts: &[Some(&blit_bgl)],
            immediate_size: 0,
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("frankrail-scaled-blit-pipeline"),
            layout: Some(&blit_pl),
            vertex: wgpu::VertexState {
                module: &blit_mod,
                entry_point: Some("vs_blit"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_mod,
                entry_point: Some("fs_blit"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let hud_tex_format = if encode_srgb {
            wgpu::TextureFormat::Rgba8Unorm
        } else {
            wgpu::TextureFormat::Rgba8UnormSrgb
        };
        let hud_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frankrail-hud-overlay-tex"),
            size: wgpu::Extent3d {
                width: HUD_WIDTH,
                height: HUD_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: hud_tex_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let hud_view = hud_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let hud_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frankrail-hud-bg"),
            layout: &blit_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&hud_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&blit_sampler),
                },
            ],
        });

        let base_vram = block_atlas_vram
            + vehicles.vram_bytes
            + (SHADOW_MAP_SIZE * SHADOW_MAP_SIZE * 4) as usize
            + (HUD_WIDTH * HUD_HEIGHT * 4) as usize
            + rail_verts.len() * std::mem::size_of::<RailVertex>()
            + rail_indices.len() * 4
            + rail_metas.len() * std::mem::size_of::<RailMetaGpu>()
            + vehicle_inst_cap * std::mem::size_of::<VehicleInstanceGpu>()
            + door_inst_cap * std::mem::size_of::<DoorInstanceGpu>()
            + (static_opaque_props.len() + static_trans_props.len() + dyn_trans_cap)
                * std::mem::size_of::<TransitInstanceGpu>();

        let geom_stats = GeometryStats {
            rails_tessellated,
            rail_tess_ms,
            rail_triangles: rail_indices.len() / 3,
            world_opaque_triangles: 0,
            world_cutout_triangles: 0,
            world_translucent_triangles: 0,
            world_water_triangles: 0,
            loaded_chunks: 0,
            dynamic_door_panels: 0,
            vehicle_models_compiled: vehicles.models_compiled,
            vehicle_authentic_models: vehicles.authentic_models,
            vehicle_atlas_dims: vehicles.atlas_dims,
            vehicle_compile_ms: vehicles.compile_ms,
            static_prop_instances: (static_opaque_count + static_trans_count) as usize,
            pids_sign_instances: pids_instances.len(),
            pids_exact_be_bound,
            total_static_vram_bytes: base_vram,
        };

        let vanilla_pack = VanillaTexturePack::load_default().ok().map(std::sync::Arc::new);
        let vanilla_extras = vanilla_pack.as_ref().map(|pack| {
            VanillaExtrasRenderer::new(
                device,
                queue,
                pack,
                wgpu::TextureFormat::Rgba16Float,
                msaa_clamped,
                &camera_only_bgl,
                &block_atlas_view,
                &block_atlas_sampler,
            )
        });

        Self {
            color_format,
            encode_srgb,
            quality: RendererQualityConfig {
                msaa_samples: msaa_clamped,
                ..quality
            },
            camera_buf,
            camera_only_bgl,
            camera_only_bg,
            camera_shadow_bgl,
            camera_shadow_bg,
            _shadow_tex: shadow_tex,
            shadow_view,
            shadow_world_opaque_pl,
            shadow_world_cutout_pl,
            shadow_vehicle_pl,
            _block_atlas_tex: block_atlas_tex,
            block_atlas_view,
            block_atlas_sampler,
            block_atlas_bgl,
            block_atlas_bg,
            hdr_pipelines,
            overlay_pipelines,
            post_bgl,
            post_sampler,
            bloom_extract_pl,
            bloom_blur_h_pl,
            bloom_blur_v_pl,
            tonemap_pl,
            hdr_targets: None,
            blit_bgl,
            blit_sampler,
            blit_pipeline,
            scaled_target: None,
            hud_tex,
            hud_bg,
            hud_has_content: false,
            vanilla_pack,
            vanilla_extras,
            cached_be_scene: None,
            chunk_meshes: AHashMap::with_capacity(1024),
            rail_vbo,
            rail_ibo,
            rail_index_count: rail_indices.len() as u32,
            rail_bgl,
            rail_bg,
            vehicles,
            vehicle_bgl,
            vehicle_shadow_bgl,
            vehicle_inst_buf,
            vehicle_inst_cap,
            vehicle_bg,
            vehicle_shadow_bg,
            door_bgl,
            door_inst_buf,
            door_inst_cap,
            door_bg,
            cube_vbo,
            cube_ibo,
            cube_index_count: cube_indices.len() as u32,
            inst_bgl,
            static_opaque_bg,
            static_opaque_count,
            dyn_opaque_buf,
            dyn_opaque_bg,
            dyn_opaque_cap,
            dyn_opaque_count: 0,
            static_trans_bg,
            static_trans_count,
            dyn_trans_buf,
            dyn_trans_bg,
            dyn_trans_cap,
            wireframe_vbo,
            wireframe_vert_count: 0,
            sign_quad_vbo,
            sign_quad_ibo,
            sign_quad_count: sq_indices.len() as u32,
            signage_bgl,
            quad_vbo,
            quad_ibo,
            quad_index_count: quad_indices.len() as u32,
            pids_bgl,
            pids_tex,
            pids_inst_count: pids_instances.len() as u32,
            pids_bg,
            last_atlas_rev: if initial_legacy_pids.is_some() { 1 } else { 0 },
            scratch_vehicle_insts: Vec::with_capacity(1024),
            scratch_vehicle_batches: Vec::with_capacity(128),
            scratch_door_insts: Vec::with_capacity(1024),
            scratch_lift_insts: Vec::with_capacity(256),
            scratch_avatar_insts: Vec::with_capacity(128),
            geom_stats,
        }
    }

    /// Upload extracted real Vanilla 1.20.1 BlockEntities (chests, beds, signs, banners, beacons, pots).
    pub fn upload_vanilla_block_entities(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: std::sync::Arc<VanillaBlockEntityScene>,
    ) {
        if let Some(ref mut ve) = self.vanilla_extras {
            ve.upload_block_entities(device, queue, &scene);
        }
        self.cached_be_scene = Some(scene);
    }

    pub fn set_first_person_hand(
        &mut self,
        queue: &wgpu::Queue,
        state: FirstPersonHandState,
        aspect: f32,
    ) {
        if let Some(ref mut ve) = self.vanilla_extras {
            ve.set_first_person_hand(queue, state, aspect);
        }
    }

    pub fn set_break_crack(&mut self, queue: &wgpu::Queue, crack: Option<BreakCrackState>) {
        if let Some(ref mut ve) = self.vanilla_extras {
            ve.set_break_crack(queue, crack);
        }
    }

    pub fn set_block_particles(&mut self, queue: &wgpu::Queue, particles: &[BlockParticle]) {
        if let Some(ref mut ve) = self.vanilla_extras {
            ve.set_particles(queue, particles);
        }
    }

    pub fn vanilla_pack(&self) -> Option<&std::sync::Arc<VanillaTexturePack>> {
        self.vanilla_pack.as_ref()
    }

    /// Update the 3D block selection outline around the targeted block's exact sub-block
    /// AABB (`[min_x, min_y, min_z, max_x, max_y, max_z]`), matching Vanilla Minecraft 1.20.1's
    /// crisp translucent black 1px selection outline!
    pub fn set_selection_outline(&mut self, queue: &wgpu::Queue, aabb: Option<[f32; 6]>) {
        let Some(b) = aabb else {
            self.wireframe_vert_count = 0;
            return;
        };
        const EDGES: [(usize, usize); 12] = [
            (0, 1), (1, 2), (2, 3), (3, 0),
            (4, 5), (5, 6), (6, 7), (7, 4),
            (0, 4), (1, 5), (2, 6), (3, 7),
        ];
        let mut verts = Vec::with_capacity(24);
        let eps = 0.0025f32;
        let col = [0.0f32, 0.0, 0.0, 0.45];
        let x0 = b[0] - eps;
        let y0 = b[1] - eps;
        let z0 = b[2] - eps;
        let x1 = b[3] + eps;
        let y1 = b[4] + eps;
        let z1 = b[5] + eps;
        let c = [
            [x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1],
            [x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1],
        ];
        for &(i0, i1) in &EDGES {
            verts.push(WireframeVertex { pos: c[i0], color: col });
            verts.push(WireframeVertex { pos: c[i1], color: col });
        }
        queue.write_buffer(&self.wireframe_vbo, 0, bytemuck::cast_slice(&verts));
        self.wireframe_vert_count = verts.len() as u32;
    }

    /// Update 3D multiplayer remote player avatars (uses authentic 64×64 UV-mapped official
    /// Minecraft 1.20.1 skins whenever `vanilla_extras` is available!).
    pub fn set_remote_avatars(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        avatars: &[RemoteAvatarPose],
    ) {
        if let (Some(ve), Some(pack)) = (&mut self.vanilla_extras, &self.vanilla_pack) {
            ve.set_skinned_avatars(queue, avatars, pack);
            self.dyn_opaque_count = 0;
            return;
        }
        self.scratch_avatar_insts.clear();
        for av in avatars {
            // Player yaw convention: yaw_deg = 0 looks along +Z; yaw_deg = 90 looks along -X.
            let yaw_rad = -av.yaw_deg.to_radians();
            let body_rot = Quat::from_rotation_y(yaw_rad);
            let head_rot = body_rot * Quat::from_rotation_x(av.pitch_deg.to_radians().clamp(-1.1, 1.1));
            let swing = (av.walk_phase).sin() * 0.55;
            let arm_l_rot = body_rot * Quat::from_rotation_x(swing);
            let arm_r_rot = body_rot * Quat::from_rotation_x(-swing);
            let leg_l_rot = body_rot * Quat::from_rotation_x(-swing * 0.85);
            let leg_r_rot = body_rot * Quat::from_rotation_x(swing * 0.85);

            let push_part = |out: &mut Vec<TransitInstanceGpu>,
                             local_off: Vec3,
                             rot: Quat,
                             scale: Vec3,
                             col: [f32; 3]| {
                let world_p = av.pos + body_rot * local_off;
                let m = Mat4::from_scale_rotation_translation(scale, rot, world_p);
                out.push(TransitInstanceGpu {
                    model: m.to_cols_array_2d(),
                    color: [col[0], col[1], col[2], 1.0],
                    accent: [av.accent_rgb[0], av.accent_rgb[1], av.accent_rgb[2], 0.0],
                });
            };

            let skin = [0.89, 0.72, 0.58];
            let vest = av.accent_rgb;
            let sleeve = [0.22, 0.28, 0.38];
            let pants = [0.16, 0.20, 0.28];

            // 1. Head
            push_part(
                &mut self.scratch_avatar_insts,
                Vec3::new(0.0, 1.56, 0.0),
                head_rot,
                Vec3::new(0.46, 0.46, 0.46),
                skin,
            );
            // 2. Transit Engineer Safety Cap / Visor
            push_part(
                &mut self.scratch_avatar_insts,
                Vec3::new(0.0, 1.81, 0.03),
                head_rot,
                Vec3::new(0.50, 0.14, 0.54),
                vest,
            );
            // 3. Torso (High-visibility FrankRail Transit Engineer vest)
            push_part(
                &mut self.scratch_avatar_insts,
                Vec3::new(0.0, 1.02, 0.0),
                body_rot,
                Vec3::new(0.50, 0.66, 0.28),
                vest,
            );
            // 4-5. Articulated Arms
            push_part(
                &mut self.scratch_avatar_insts,
                Vec3::new(-0.36, 1.02, 0.0),
                arm_l_rot,
                Vec3::new(0.20, 0.64, 0.22),
                sleeve,
            );
            push_part(
                &mut self.scratch_avatar_insts,
                Vec3::new(0.36, 1.02, 0.0),
                arm_r_rot,
                Vec3::new(0.20, 0.64, 0.22),
                sleeve,
            );
            // 6-7. Articulated Legs
            push_part(
                &mut self.scratch_avatar_insts,
                Vec3::new(-0.13, 0.35, 0.0),
                leg_l_rot,
                Vec3::new(0.22, 0.70, 0.24),
                pants,
            );
            push_part(
                &mut self.scratch_avatar_insts,
                Vec3::new(0.13, 0.35, 0.0),
                leg_r_rot,
                Vec3::new(0.22, 0.70, 0.24),
                pants,
            );
        }

        if self.scratch_avatar_insts.len() > self.dyn_opaque_cap {
            self.dyn_opaque_cap = (self.scratch_avatar_insts.len() * 2).max(256);
            self.dyn_opaque_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("frankrail-dyn-avatars-ssbo"),
                size: (self.dyn_opaque_cap * std::mem::size_of::<TransitInstanceGpu>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.dyn_opaque_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frankrail-dyn-avatars-bg"),
                layout: &self.inst_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.dyn_opaque_buf.as_entire_binding(),
                }],
            });
        }
        if !self.scratch_avatar_insts.is_empty() {
            queue.write_buffer(
                &self.dyn_opaque_buf,
                0,
                bytemuck::cast_slice(&self.scratch_avatar_insts),
            );
        }
        self.dyn_opaque_count = self.scratch_avatar_insts.len() as u32;
    }

    pub fn color_format(&self) -> wgpu::TextureFormat {
        self.color_format
    }

    /// Toggle 4× MSAA vs 1× MSAA dynamically at runtime (rebuilds HDR & Vanilla pipelines cleanly).
    pub fn set_msaa_samples(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, samples: u32) {
        let clamped = if samples >= 4 { 4 } else { 1 };
        if self.quality.msaa_samples == clamped {
            return;
        }
        self.quality.msaa_samples = clamped;
        self.hdr_targets = None;
        self.hdr_pipelines = build_scene_pipelines(
            device,
            wgpu::TextureFormat::Rgba16Float,
            clamped,
            &self.camera_only_bgl,
            &self.camera_shadow_bgl,
            &self.block_atlas_bgl,
            &self.rail_bgl,
            &self.vehicle_bgl,
            &self.door_bgl,
            &self.inst_bgl,
            &self.signage_bgl,
            &self.pids_bgl,
        );
        if let Some(ref pack) = self.vanilla_pack {
            let mut ve = VanillaExtrasRenderer::new(
                device,
                queue,
                pack,
                wgpu::TextureFormat::Rgba16Float,
                clamped,
                &self.camera_only_bgl,
                &self.block_atlas_view,
                &self.block_atlas_sampler,
            );
            if let Some(ref be_scene) = self.cached_be_scene {
                ve.upload_block_entities(device, queue, be_scene);
            }
            self.vanilla_extras = Some(ve);
        }
    }

    /// Upload (or replace) a single streamed chunk mesh onto the GPU!
    pub fn upload_chunk_mesh(&mut self, device: &wgpu::Device, mesh: &ChunkMeshCpu) {
        let key = (mesh.cx, mesh.cz);
        self.evict_chunk_mesh(mesh.cx, mesh.cz);
        if mesh.is_empty() {
            return;
        }

        let mut vram = 0usize;
        let make_pair = |label_v: &str,
                         label_i: &str,
                         verts: &[WorldVertex],
                         indices: &[u32],
                         vram_acc: &mut usize|
         -> (Option<wgpu::Buffer>, Option<wgpu::Buffer>, u32) {
            if indices.is_empty() {
                return (None, None, 0);
            }
            let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label_v),
                contents: bytemuck::cast_slice(verts),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label_i),
                contents: bytemuck::cast_slice(indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            *vram_acc += verts.len() * std::mem::size_of::<WorldVertex>() + indices.len() * 4;
            (Some(vb), Some(ib), indices.len() as u32)
        };

        let (opaque_vbo, opaque_ibo, opaque_count) = make_pair(
            "chunk-op-vbo",
            "chunk-op-ibo",
            &mesh.opaque_verts,
            &mesh.opaque_indices,
            &mut vram,
        );
        let (cutout_vbo, cutout_ibo, cutout_count) = make_pair(
            "chunk-cu-vbo",
            "chunk-cu-ibo",
            &mesh.cutout_verts,
            &mesh.cutout_indices,
            &mut vram,
        );
        let (trans_vbo, trans_ibo, trans_count) = make_pair(
            "chunk-tr-vbo",
            "chunk-tr-ibo",
            &mesh.translucent_verts,
            &mesh.translucent_indices,
            &mut vram,
        );
        let (water_vbo, water_ibo, water_count) = make_pair(
            "chunk-wa-vbo",
            "chunk-wa-ibo",
            &mesh.water_verts,
            &mesh.water_indices,
            &mut vram,
        );

        self.geom_stats.world_opaque_triangles += (opaque_count / 3) as usize;
        self.geom_stats.world_cutout_triangles += (cutout_count / 3) as usize;
        self.geom_stats.world_translucent_triangles += (trans_count / 3) as usize;
        self.geom_stats.world_water_triangles += (water_count / 3) as usize;
        self.geom_stats.dynamic_door_panels += mesh.dynamic_doors.len();
        self.geom_stats.total_static_vram_bytes += vram;

        self.chunk_meshes.insert(
            key,
            GpuChunkBuffers {
                aabb_min: mesh.aabb_min,
                aabb_max: mesh.aabb_max,
                opaque_vbo,
                opaque_ibo,
                opaque_count,
                cutout_vbo,
                cutout_ibo,
                cutout_count,
                trans_vbo,
                trans_ibo,
                trans_count,
                water_vbo,
                water_ibo,
                water_count,
                dynamic_doors: mesh.dynamic_doors.clone(),
                vram_bytes: vram,
            },
        );
        self.geom_stats.loaded_chunks = self.chunk_meshes.len();
    }

    /// Evict a distant chunk's GPU buffers and reclaim VRAM cleanly.
    pub fn evict_chunk_mesh(&mut self, cx: i32, cz: i32) {
        if let Some(old) = self.chunk_meshes.remove(&(cx, cz)) {
            self.geom_stats.world_opaque_triangles = self
                .geom_stats
                .world_opaque_triangles
                .saturating_sub((old.opaque_count / 3) as usize);
            self.geom_stats.world_cutout_triangles = self
                .geom_stats
                .world_cutout_triangles
                .saturating_sub((old.cutout_count / 3) as usize);
            self.geom_stats.world_translucent_triangles = self
                .geom_stats
                .world_translucent_triangles
                .saturating_sub((old.trans_count / 3) as usize);
            self.geom_stats.world_water_triangles = self
                .geom_stats
                .world_water_triangles
                .saturating_sub((old.water_count / 3) as usize);
            self.geom_stats.dynamic_door_panels = self
                .geom_stats
                .dynamic_door_panels
                .saturating_sub(old.dynamic_doors.len());
            self.geom_stats.total_static_vram_bytes = self
                .geom_stats
                .total_static_vram_bytes
                .saturating_sub(old.vram_bytes);
            self.geom_stats.loaded_chunks = self.chunk_meshes.len();
        }
    }

    pub fn loaded_chunk_coords(&self) -> Vec<(i32, i32)> {
        self.chunk_meshes.keys().copied().collect()
    }

    pub fn upload_hud(&mut self, queue: &wgpu::Queue, rgba: &[u8]) {
        if rgba.len() != (HUD_WIDTH * HUD_HEIGHT * 4) as usize {
            return;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.hud_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(HUD_WIDTH * 4),
                rows_per_image: Some(HUD_HEIGHT),
            },
            wgpu::Extent3d {
                width: HUD_WIDTH,
                height: HUD_HEIGHT,
                depth_or_array_layers: 1,
            },
        );
        self.hud_has_content = true;
    }

    fn ensure_hdr_targets(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        let msaa = self.quality.msaa_samples;
        let needs = self
            .hdr_targets
            .as_ref()
            .is_none_or(|t| t.size != size || t.msaa_samples != msaa);
        if !needs {
            return;
        }

        let w = size[0].max(1);
        let h = size[1].max(1);
        let bw = (w / 4).max(1);
        let bh = (h / 4).max(1);

        let (msaa_color_tex, msaa_color_view) = if msaa > 1 {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("frankrail-hdr-msaa-color"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: msaa,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let v = t.create_view(&wgpu::TextureViewDescriptor::default());
            (Some(t), Some(v))
        } else {
            (None, None)
        };

        let hdr_resolve_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frankrail-hdr-resolve"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let hdr_resolve_view = hdr_resolve_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let hdr_depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frankrail-hdr-depth-revz"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: msaa,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let hdr_depth_view = hdr_depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let make_bloom = |label: &str| {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: bw,
                    height: bh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let v = t.create_view(&wgpu::TextureViewDescriptor::default());
            (t, v)
        };
        let (bloom_a_tex, bloom_a_view) = make_bloom("frankrail-bloom-a");
        let (bloom_b_tex, bloom_b_view) = make_bloom("frankrail-bloom-b");

        let mk_pp_bg = |label: &str, a: &wgpu::TextureView, b: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.post_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(a),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(b),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.post_sampler),
                    },
                ],
            })
        };

        let bloom_extract_bg = mk_pp_bg("pp-extract-bg", &hdr_resolve_view, &bloom_b_view);
        let bloom_blur_h_bg = mk_pp_bg("pp-blur-h-bg", &bloom_a_view, &bloom_a_view);
        let bloom_blur_v_bg = mk_pp_bg("pp-blur-v-bg", &bloom_b_view, &bloom_b_view);
        let tonemap_bg = mk_pp_bg("pp-tonemap-bg", &hdr_resolve_view, &bloom_a_view);

        self.hdr_targets = Some(HdrFrameTargets {
            size,
            msaa_samples: msaa,
            _msaa_color_tex: msaa_color_tex,
            msaa_color_view,
            _hdr_resolve_tex: hdr_resolve_tex,
            hdr_resolve_view,
            _hdr_depth_tex: hdr_depth_tex,
            hdr_depth_view,
            _bloom_a_tex: bloom_a_tex,
            bloom_a_view,
            _bloom_b_tex: bloom_b_tex,
            bloom_b_view,
            bloom_extract_bg,
            bloom_blur_h_bg,
            bloom_blur_v_bg,
            tonemap_bg,
        });
    }

    fn ensure_scaled_target(&mut self, device: &wgpu::Device, size: [u32; 2]) -> &ScaledTarget {
        let needs_create = self.scaled_target.as_ref().is_none_or(|t| t.size != size);
        if needs_create {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("frankrail-scaled-transit-color"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.color_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let blit_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frankrail-scaled-blit-bg"),
                layout: &self.blit_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.blit_sampler),
                    },
                ],
            });
            self.scaled_target = Some(ScaledTarget {
                size,
                _tex: tex,
                view,
                blit_bg,
            });
        }
        self.scaled_target.as_ref().unwrap()
    }

    /// Prepare dynamic per-frame SSBOs: grouped real 3D `.bbmodel`/`.obj` train instances,
    /// synchronized APG/PSD/Lift sliding doors, and 237 transparent 3×3 lift cabins!
    fn prepare_dynamic_buffers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sim: &TransitSimSnapshot,
        camera_pos: DVec3,
    ) {
        let cam_f = camera_pos.as_vec3();

        // 1. Identify dwelling cars (for synchronized platform door opening & per-side train door opening)
        let dwelling_cars: Vec<(usize, &SimulatedCarPose)> = sim
            .cars
            .iter()
            .enumerate()
            .filter(|(_, c)| c.door_open_left > 0.01 || c.door_open_right > 0.01)
            .collect();

        // Track which side (left/right) of each dwelling car actually faces platform APG/PSD doors!
        let mut car_has_left_apg: AHashMap<usize, bool> = AHashMap::new();
        let mut car_has_right_apg: AHashMap<usize, bool> = AHashMap::new();

        // 2. Build animated sliding APG/PSD/Lift door instances for loaded chunks
        self.scratch_door_insts.clear();
        for chunk in self.chunk_meshes.values() {
            // Skip distant door chunks (> 260 blocks)
            let cc = Vec3::new(
                (chunk.aabb_min[0] + chunk.aabb_max[0]) * 0.5,
                (chunk.aabb_min[1] + chunk.aabb_max[1]) * 0.5,
                (chunk.aabb_min[2] + chunk.aabb_max[2]) * 0.5,
            );
            if cc.distance_squared(cam_f) > 260.0 * 260.0 {
                continue;
            }
            for door in &chunk.dynamic_doors {
                let dpos = Vec3::new(
                    door.block_pos[0] as f32 + 0.5,
                    door.block_pos[1] as f32 + 0.5,
                    door.block_pos[2] as f32 + 0.5,
                );
                let mut slide = 0.0f32;
                match door.kind {
                    DynamicDoorKind::Apg | DynamicDoorKind::Psd => {
                        for &(car_idx, car) in &dwelling_cars {
                            let half_len = car.length * 0.5 + 1.2;
                            let diff = dpos - car.pos;
                            if diff.y.abs() > 3.6 {
                                continue;
                            }
                            // Transform diff into car-local space
                            let fwd = Vec3::new(car.yaw.sin(), 0.0, car.yaw.cos());
                            let left = Vec3::new(car.yaw.cos(), 0.0, -car.yaw.sin());
                            let along = diff.dot(fwd);
                            let lateral = diff.dot(left);
                            if along.abs() <= half_len && lateral.abs() <= 4.2 {
                                slide = slide.max(car.door_open_left.max(car.door_open_right));
                                if lateral > 0.0 {
                                    car_has_left_apg.insert(car_idx, true);
                                } else {
                                    car_has_right_apg.insert(car_idx, true);
                                }
                            }
                        }
                    }
                    DynamicDoorKind::Lift => {
                        for lift in &sim.lifts {
                            if lift.door_open <= 0.01 {
                                continue;
                            }
                            let dx = (dpos.x - lift.pos.x).abs();
                            let dy = (dpos.y - (lift.pos.y + 1.0)).abs();
                            let dz = (dpos.z - lift.pos.z).abs();
                            if dx <= 3.6 && dz <= 3.6 && dy <= 2.4 {
                                slide = slide.max(lift.door_open);
                            }
                        }
                    }
                }

                let slide_dist = (slide * 0.94).clamp(0.0, 0.95);
                let (rx, rz) = match door.facing {
                    Face::North => (1.0f32, 0.0f32),
                    Face::East => (0.0, 1.0),
                    Face::South => (-1.0, 0.0),
                    Face::West => (0.0, -1.0),
                    _ => (1.0, 0.0),
                };
                let dir_sign = if door.is_right { 1.0 } else { -1.0 };
                let off = Vec3::new(rx * dir_sign * slide_dist, 0.0, rz * dir_sign * slide_dist);

                let a = door.local_aabb;
                let size = Vec3::new(
                    (a[3] - a[0]).max(0.06),
                    (a[4] - a[1]).max(0.1),
                    (a[5] - a[2]).max(0.06),
                );
                let center = Vec3::new(
                    door.block_pos[0] as f32 + (a[0] + a[3]) * 0.5,
                    door.block_pos[1] as f32 + (a[1] + a[4]) * 0.5,
                    door.block_pos[2] as f32 + (a[2] + a[5]) * 0.5,
                ) + off;

                let m = Mat4::from_scale_rotation_translation(size, Quat::IDENTITY, center);
                self.scratch_door_insts.push(DoorInstanceGpu {
                    model: m.to_cols_array_2d(),
                    uv_rect: door.uv_rect,
                    light: [door.sky_light, door.block_light, 0.0, 0.0],
                });
            }
        }

        if self.scratch_door_insts.len() > self.door_inst_cap {
            self.door_inst_cap = (self.scratch_door_insts.len() * 2).max(2048);
            self.door_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("frankrail-door-inst-ssbo"),
                size: (self.door_inst_cap * std::mem::size_of::<DoorInstanceGpu>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.door_bg = create_door_bg(
                device,
                &self.door_bgl,
                &self.door_inst_buf,
                &self.block_atlas_view,
                &self.block_atlas_sampler,
            );
        }
        if !self.scratch_door_insts.is_empty() {
            queue.write_buffer(
                &self.door_inst_buf,
                0,
                bytemuck::cast_slice(&self.scratch_door_insts),
            );
        }

        // 3. Group all active 3D train cars by compiled vehicle model slot!
        let num_slots = self.vehicles.ranges.len();
        self.scratch_vehicle_insts.clear();
        self.scratch_vehicle_batches.clear();
        if num_slots > 0 && !sim.cars.is_empty() {
            let mut buckets: Vec<Vec<VehicleInstanceGpu>> = vec![Vec::new(); num_slots];
            for (ci, car) in sim.cars.iter().enumerate() {
                let slot = self
                    .vehicles
                    .id_to_slot
                    .get(&car.vehicle_id)
                    .copied()
                    .unwrap_or(self.vehicles.fallback_slot);
                let has_l = car_has_left_apg.contains_key(&ci);
                let has_r = car_has_right_apg.contains_key(&ci);
                let (dl, dr) = if has_l || has_r {
                    (
                        if has_l { car.door_open_left } else { 0.0 },
                        if has_r { car.door_open_right } else { 0.0 },
                    )
                } else {
                    (car.door_open_left, car.door_open_right)
                };
                let flags_u = (car.is_reversed as u32)
                    | ((car.is_at_depot as u32) << 1)
                    | ((car.headlight_on as u32) << 2);
                let m = Mat4::from_rotation_translation(
                    Quat::from_rotation_y(car.yaw) * Quat::from_rotation_x(car.pitch),
                    car.pos,
                );
                buckets[slot].push(VehicleInstanceGpu {
                    model: m.to_cols_array_2d(),
                    anim: [dl, dr, flags_u as f32, 0.0],
                    tint: [car.livery_rgb[0], car.livery_rgb[1], car.livery_rgb[2], 1.0],
                });
            }
            for (slot, list) in buckets.into_iter().enumerate() {
                if list.is_empty() {
                    continue;
                }
                let start = self.scratch_vehicle_insts.len() as u32;
                self.scratch_vehicle_insts.extend(list);
                let end = self.scratch_vehicle_insts.len() as u32;
                self.scratch_vehicle_batches.push((slot, start..end));
            }
        }

        if self.scratch_vehicle_insts.len() > self.vehicle_inst_cap {
            self.vehicle_inst_cap = (self.scratch_vehicle_insts.len() * 2).max(2048);
            self.vehicle_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("frankrail-vehicle-inst-ssbo"),
                size: (self.vehicle_inst_cap * std::mem::size_of::<VehicleInstanceGpu>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.vehicle_bg = create_vehicle_bg(
                device,
                &self.vehicle_bgl,
                &self.vehicle_inst_buf,
                &self.vehicles.atlas_view,
                &self.vehicles.atlas_sampler,
            );
            self.vehicle_shadow_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frankrail-vehicle-shadow-bg"),
                layout: &self.vehicle_shadow_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.vehicle_inst_buf.as_entire_binding(),
                }],
            });
        }
        if !self.scratch_vehicle_insts.is_empty() {
            queue.write_buffer(
                &self.vehicle_inst_buf,
                0,
                bytemuck::cast_slice(&self.scratch_vehicle_insts),
            );
        }

        // 4. Build 237 transparent 3x3 lift cabin instances!
        self.scratch_lift_insts.clear();
        for lift in &sim.lifts {
            let center = lift.pos + Vec3::new(0.0, lift.size.y * 0.5, 0.0);
            let m = model_matrix(center, lift.yaw_rad, 0.0, lift.size);
            self.scratch_lift_insts.push(TransitInstanceGpu {
                model: m.to_cols_array_2d(),
                color: [0.68, 0.88, 0.98, 0.36],
                accent: [lift.color_rgb[0], lift.color_rgb[1], lift.color_rgb[2], 1.0],
            });
        }
        if self.scratch_lift_insts.len() > self.dyn_trans_cap {
            self.dyn_trans_cap = (self.scratch_lift_insts.len() * 2).max(512);
            self.dyn_trans_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("frankrail-dyn-lifts-ssbo"),
                size: (self.dyn_trans_cap * std::mem::size_of::<TransitInstanceGpu>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.dyn_trans_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frankrail-dyn-lifts-bg"),
                layout: &self.inst_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.dyn_trans_buf.as_entire_binding(),
                }],
            });
        }
        if !self.scratch_lift_insts.is_empty() {
            queue.write_buffer(
                &self.dyn_trans_buf,
                0,
                bytemuck::cast_slice(&self.scratch_lift_insts),
            );
        }
    }

    /// Encode a complete frame (Standalone AAA HDR+MSAA+Shadows+Bloom+ACES OR Horizon Hook Overlay).
    /// When `timestamp_query_set` is supplied, index `0` is stamped at the VERY FIRST render pass
    /// and index `1` at the VERY LAST render pass so GPU timing covers 100% of the frame!
    #[allow(clippy::too_many_arguments)]
    pub fn encode_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        color_size: [u32; 2],
        depth_view: &wgpu::TextureView,
        depth_size: [u32; 2],
        view_proj: Mat4,
        camera_pos: DVec3,
        world_look: Option<&WorldLook>,
        time_of_day: TimeOfDay,
        underwater: bool,
        sim: &TransitSimSnapshot,
        signage: Option<&SignageGpuManager>,
        legacy_atlas: Option<&AsyncPidsAtlas>,
        standalone: bool,
        draw_hud: bool,
        timestamp_query_set: Option<&wgpu::QuerySet>,
    ) -> FrameDrawStats {
        let strategy = choose_attachment_strategy(color_size, depth_size);
        if strategy == AttachmentStrategy::SkipZeroSized {
            return FrameDrawStats::default();
        }

        let (sun_dir, sun_color, fog_color, fog_start, fog_end, sky_hor, sky_zen, post_params) =
            if let Some(look) = world_look {
                let ldir = if look.light_direction.length_squared() > 1e-4 {
                    look.light_direction.normalize()
                } else {
                    Vec3::new(0.45, 0.80, 0.38).normalize()
                };
                let sky_factor = look.sky_light_factor.clamp(0.14, 1.0);
                let raw_fog = if look.underwater {
                    [
                        look.water_fog_color[0],
                        look.water_fog_color[1],
                        look.water_fog_color[2],
                    ]
                } else {
                    [look.fog_color[0], look.fog_color[1], look.fog_color[2]]
                };
                let lin_fog = [
                    raw_fog[0].clamp(0.0, 1.0).powf(2.2),
                    raw_fog[1].clamp(0.0, 1.0).powf(2.2),
                    raw_fog[2].clamp(0.0, 1.0).powf(2.2),
                    1.0,
                ];
                let f_start = if look.fog[2] > 0.0 { look.fog[2] } else { 180.0 };
                let f_end = if look.fog[3] > f_start {
                    look.fog[3]
                } else {
                    f_start + 260.0
                };
                (
                    [ldir.x, ldir.y, ldir.z, sky_factor],
                    [1.2 * sky_factor, 1.15 * sky_factor, 1.05 * sky_factor, 0.0],
                    lin_fog,
                    f_start,
                    f_end,
                    [lin_fog[0], lin_fog[1], lin_fog[2], 1.0],
                    [lin_fog[0] * 0.4, lin_fog[1] * 0.55, lin_fog[2] * 0.85, 1.0],
                    [1.0, 0.0, 0.0, 1.0],
                )
            } else {
                let l = if self.quality.vanilla_mode {
                    time_of_day.vanilla_lighting()
                } else {
                    time_of_day.hdr_lighting()
                };
                let pp = [
                    l.post_params[0],
                    if !self.quality.vanilla_mode && self.quality.bloom_enabled {
                        l.post_params[1]
                    } else {
                        0.0
                    },
                    l.post_params[2],
                    l.post_params[3],
                ];
                let loaded_r_blocks = ((self.chunk_meshes.len() as f32 / std::f32::consts::PI)
                    .sqrt()
                    * 16.0)
                    .clamp(112.0, 384.0);
                let (f_start, f_end) = if self.quality.vanilla_mode {
                    (loaded_r_blocks * 0.74, loaded_r_blocks * 0.98)
                } else {
                    (loaded_r_blocks * 0.56, loaded_r_blocks * 0.96)
                };
                (
                    l.sun_dir,
                    l.sun_color,
                    l.fog_color,
                    f_start,
                    f_end,
                    l.sky_horizon,
                    l.sky_zenith,
                    pp,
                )
            };

        let do_shadows = standalone && !self.quality.vanilla_mode && self.quality.shadows_enabled;
        let (light_vp, shadow_origin) = compute_shadow_matrix(
            camera_pos,
            Vec3::new(sun_dir[0], sun_dir[1], sun_dir[2]),
        );
        let inv_vp = view_proj.inverse();
        let cam_ubo = CameraUniform {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: inv_vp.to_cols_array_2d(),
            light_view_proj: light_vp.to_cols_array_2d(),
            camera_pos: [
                camera_pos.x as f32,
                camera_pos.y as f32,
                camera_pos.z as f32,
                if underwater || world_look.is_some_and(|l| l.underwater) {
                    1.0
                } else {
                    0.0
                },
            ],
            shadow_origin: [
                shadow_origin.x,
                shadow_origin.y,
                shadow_origin.z,
                if do_shadows { 1.0 } else { 0.0 },
            ],
            sun_dir,
            sun_color,
            fog_color,
            fog_params: [
                fog_start,
                fog_end,
                sim.sim_time_sec as f32,
                if self.encode_srgb { 1.0 } else { 0.0 },
            ],
            sky_horizon: sky_hor,
            sky_zenith: sky_zen,
            post_params,
        };
        queue.write_buffer(&self.camera_buf, 0, bytemuck::bytes_of(&cam_ubo));

        let mut atlas_uploaded = false;
        if let Some(a) = legacy_atlas
            && let Ok(guard) = a.buffer.try_read()
            && guard.revision > self.last_atlas_rev
        {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.pids_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &guard.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(ATLAS_WIDTH * 4),
                    rows_per_image: Some(ATLAS_HEIGHT),
                },
                wgpu::Extent3d {
                    width: ATLAS_WIDTH,
                    height: ATLAS_HEIGHT,
                    depth_or_array_layers: 1,
                },
            );
            self.last_atlas_rev = guard.revision;
            atlas_uploaded = true;
        }

        self.prepare_dynamic_buffers(device, queue, sim, camera_pos);

        // Frustum cull loaded chunks against camera-relative `view_proj`
        let cam_f = camera_pos.as_vec3();
        let frustum = Frustum::from_view_proj(view_proj);
        let mut visible_chunks: Vec<(i32, i32)> = Vec::with_capacity(self.chunk_meshes.len());
        let mut shadow_chunks: Vec<(i32, i32)> = Vec::new();
        let shadow_rad = SHADOW_HALF_EXTENT + 20.0;
        let shadow_rad2 = shadow_rad * shadow_rad;

        for (&key, ch) in &self.chunk_meshes {
            if frustum.intersects_aabb(ch.aabb_min, ch.aabb_max, cam_f) {
                visible_chunks.push(key);
            }
            if do_shadows {
                let cx = (ch.aabb_min[0] + ch.aabb_max[0]) * 0.5 - shadow_origin.x;
                let cz = (ch.aabb_min[2] + ch.aabb_max[2]) * 0.5 - shadow_origin.z;
                if cx * cx + cz * cz <= shadow_rad2 {
                    shadow_chunks.push(key);
                }
            }
        }

        let chunks_drawn = visible_chunks.len();
        let chunks_culled = self.chunk_meshes.len().saturating_sub(chunks_drawn);
        let mut draw_calls = 0u32;
        let mut total_triangles = 0u64;
        let mut used_scaled_composite = false;

        let will_draw_hud = draw_hud && self.hud_has_content;
        let ts_start_done = if do_shadows {
            // Pass 0: 2048x2048 Directional Shadow Map Pass (timestamp BEGIN!)
            let ts = timestamp_query_set.map(|qs| wgpu::RenderPassTimestampWrites {
                query_set: qs,
                beginning_of_pass_write_index: Some(0),
                end_of_pass_write_index: None,
            });
            let mut spass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("frankrail-shadow-pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            // Shadow Opaque Chunks
            spass.set_pipeline(&self.shadow_world_opaque_pl);
            spass.set_bind_group(0, &self.camera_only_bg, &[]);
            for &key in &shadow_chunks {
                if let Some(ch) = self.chunk_meshes.get(&key)
                    && let (Some(vb), Some(ib)) = (&ch.opaque_vbo, &ch.opaque_ibo)
                {
                    spass.set_vertex_buffer(0, vb.slice(..));
                    spass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    spass.draw_indexed(0..ch.opaque_count, 0, 0..1);
                    draw_calls += 1;
                    total_triangles += (ch.opaque_count / 3) as u64;
                }
            }
            // Shadow Cutout Chunks (leaves, fences, iron bars, APG glass frames cast real shadows!)
            spass.set_pipeline(&self.shadow_world_cutout_pl);
            spass.set_bind_group(0, &self.camera_only_bg, &[]);
            spass.set_bind_group(1, &self.block_atlas_bg, &[]);
            for &key in &shadow_chunks {
                if let Some(ch) = self.chunk_meshes.get(&key)
                    && let (Some(vb), Some(ib)) = (&ch.cutout_vbo, &ch.cutout_ibo)
                {
                    spass.set_vertex_buffer(0, vb.slice(..));
                    spass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    spass.draw_indexed(0..ch.cutout_count, 0, 0..1);
                    draw_calls += 1;
                    total_triangles += (ch.cutout_count / 3) as u64;
                }
            }
            // Shadow 3D Trains
            if !self.scratch_vehicle_batches.is_empty() {
                spass.set_pipeline(&self.shadow_vehicle_pl);
                spass.set_bind_group(0, &self.camera_only_bg, &[]);
                spass.set_bind_group(1, &self.vehicle_shadow_bg, &[]);
                spass.set_vertex_buffer(0, self.vehicles.vbo.slice(..));
                spass.set_index_buffer(self.vehicles.opaque_ibo.slice(..), wgpu::IndexFormat::Uint32);
                for &(slot, ref range) in &self.scratch_vehicle_batches {
                    let dr = self.vehicles.ranges[slot];
                    if dr.opaque_count > 0 {
                        spass.draw_indexed(
                            dr.opaque_first..(dr.opaque_first + dr.opaque_count),
                            dr.base_vertex,
                            range.clone(),
                        );
                        draw_calls += 1;
                        total_triangles += ((dr.opaque_count / 3) as u64) * (range.len() as u64);
                    }
                }
            }
            true
        } else {
            false
        };

        if standalone {
            // Standalone AAA Path: 4x MSAA HDR Rgba16Float -> Bloom -> ACES Filmic Tonemap -> color_view!
            self.ensure_hdr_targets(device, color_size);
            let targets = self.hdr_targets.as_ref().unwrap();
            let (scene_color_view, scene_resolve) = if let Some(ref mv) = targets.msaa_color_view {
                (mv, Some(&targets.hdr_resolve_view))
            } else {
                (&targets.hdr_resolve_view, None)
            };

            let ts_main = if !ts_start_done {
                timestamp_query_set.map(|qs| wgpu::RenderPassTimestampWrites {
                    query_set: qs,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: None,
                })
            } else {
                None
            };

            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("frankrail-hdr-msaa-scene-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: scene_color_view,
                        depth_slice: None,
                        resolve_target: scene_resolve,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: sky_hor[0] as f64,
                                g: sky_hor[1] as f64,
                                b: sky_hor[2] as f64,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &targets.hdr_depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: ts_main,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });

                self.record_scene_draws(
                    &mut pass,
                    &self.hdr_pipelines,
                    true,
                    &visible_chunks,
                    signage,
                    &mut draw_calls,
                    &mut total_triangles,
                );
            }

            // Pass 1b: Depth-Cleared First-Person 3D Steve Right Arm / Held Block Viewmodel!
            if let Some(ref ve) = self.vanilla_extras {
                let targets = self.hdr_targets.as_ref().unwrap();
                let (vm_color_view, vm_resolve) = if let Some(ref mv) = targets.msaa_color_view {
                    (mv, Some(&targets.hdr_resolve_view))
                } else {
                    (&targets.hdr_resolve_view, None)
                };
                let mut vm_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("frankrail-first-person-viewmodel-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: vm_color_view,
                        depth_slice: None,
                        resolve_target: vm_resolve,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &targets.hdr_depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                ve.draw_first_person_hand(
                    &mut vm_pass,
                    &self.camera_only_bg,
                    &mut draw_calls,
                    &mut total_triangles,
                );
            }

            // Pass 2: Quarter-Res Emissive Bloom Extract + Separable 9-Tap Gaussian Blur (Shaders Mode only)
            let targets = self.hdr_targets.as_ref().unwrap();
            if !self.quality.vanilla_mode && self.quality.bloom_enabled {
                {
                    let mut bp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("frankrail-bloom-extract"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &targets.bloom_a_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    bp.set_pipeline(&self.bloom_extract_pl);
                    bp.set_bind_group(0, &self.camera_only_bg, &[]);
                    bp.set_bind_group(1, &targets.bloom_extract_bg, &[]);
                    bp.draw(0..3, 0..1);
                    draw_calls += 1;
                    total_triangles += 1;
                }
                {
                    let mut bp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("frankrail-bloom-blur-h"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &targets.bloom_b_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    bp.set_pipeline(&self.bloom_blur_h_pl);
                    bp.set_bind_group(0, &self.camera_only_bg, &[]);
                    bp.set_bind_group(1, &targets.bloom_blur_h_bg, &[]);
                    bp.draw(0..3, 0..1);
                    draw_calls += 1;
                    total_triangles += 1;
                }
                {
                    let mut bp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("frankrail-bloom-blur-v"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &targets.bloom_a_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    bp.set_pipeline(&self.bloom_blur_v_pl);
                    bp.set_bind_group(0, &self.camera_only_bg, &[]);
                    bp.set_bind_group(1, &targets.bloom_blur_v_bg, &[]);
                    bp.draw(0..3, 0..1);
                    draw_calls += 1;
                    total_triangles += 1;
                }
            }

            // Pass 3: ACES Filmic Tonemapping + Bloom Composite -> color_view!
            let ts_tonemap = if !will_draw_hud {
                timestamp_query_set.map(|qs| wgpu::RenderPassTimestampWrites {
                    query_set: qs,
                    beginning_of_pass_write_index: None,
                    end_of_pass_write_index: Some(1),
                })
            } else {
                None
            };
            {
                let mut tp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("frankrail-aces-tonemap-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: ts_tonemap,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                tp.set_pipeline(&self.tonemap_pl);
                tp.set_bind_group(0, &self.camera_only_bg, &[]);
                tp.set_bind_group(1, &targets.tonemap_bg, &[]);
                tp.draw(0..3, 0..1);
                draw_calls += 1;
                total_triangles += 1;
            }
        } else {
            // Horizon Hook Overlay Path (preserves Horizon's vanilla world color + reversed-Z depth!)
            match strategy {
                AttachmentStrategy::SkipZeroSized => return FrameDrawStats::default(),
                AttachmentStrategy::Direct => {
                    let ts_overlay = timestamp_query_set.map(|qs| wgpu::RenderPassTimestampWrites {
                        query_set: qs,
                        beginning_of_pass_write_index: Some(0),
                        end_of_pass_write_index: (!will_draw_hud).then_some(1),
                    });
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("frankrail-horizon-overlay-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: color_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: ts_overlay,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    self.record_scene_draws(
                        &mut pass,
                        &self.overlay_pipelines,
                        false,
                        &[],
                        signage,
                        &mut draw_calls,
                        &mut total_triangles,
                    );
                }
                AttachmentStrategy::ScaledComposite { depth_size, .. } => {
                    used_scaled_composite = true;
                    let _ = self.ensure_scaled_target(device, depth_size);
                    let target = self.scaled_target.as_ref().unwrap();
                    let ts_sc = timestamp_query_set.map(|qs| wgpu::RenderPassTimestampWrites {
                        query_set: qs,
                        beginning_of_pass_write_index: Some(0),
                        end_of_pass_write_index: None,
                    });
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("frankrail-transit-scaled-depth-pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &target.view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                                view: depth_view,
                                depth_ops: Some(wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                }),
                                stencil_ops: None,
                            }),
                            timestamp_writes: ts_sc,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        self.record_scene_draws(
                            &mut pass,
                            &self.overlay_pipelines,
                            false,
                            &[],
                            signage,
                            &mut draw_calls,
                            &mut total_triangles,
                        );
                    }
                    let ts_blit = if !will_draw_hud {
                        timestamp_query_set.map(|qs| wgpu::RenderPassTimestampWrites {
                            query_set: qs,
                            beginning_of_pass_write_index: None,
                            end_of_pass_write_index: Some(1),
                        })
                    } else {
                        None
                    };
                    {
                        let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("frankrail-transit-scaled-blit-pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: color_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: ts_blit,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        blit_pass.set_pipeline(&self.blit_pipeline);
                        blit_pass.set_bind_group(0, &target.blit_bg, &[]);
                        blit_pass.draw(0..3, 0..1);
                        draw_calls += 1;
                        total_triangles += 1;
                    }
                }
            }
        }

        // Pass 4: Premultiplied-Alpha Bilingual HUD Overlay Blit (timestamp END when enabled!)
        if will_draw_hud {
            let ts_hud = timestamp_query_set.map(|qs| wgpu::RenderPassTimestampWrites {
                query_set: qs,
                beginning_of_pass_write_index: None,
                end_of_pass_write_index: Some(1),
            });
            let mut hud_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("frankrail-hud-overlay-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts_hud,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            hud_pass.set_pipeline(&self.blit_pipeline);
            hud_pass.set_bind_group(0, &self.hud_bg, &[]);
            hud_pass.draw(0..3, 0..1);
            draw_calls += 1;
            total_triangles += 1;
        }

        let signage_quads_drawn = signage.map(|s| s.instance_count as usize).unwrap_or(self.pids_inst_count as usize);

        FrameDrawStats {
            draw_calls,
            total_triangles,
            chunks_drawn,
            chunks_culled,
            vehicle_cars_drawn: self.scratch_vehicle_insts.len(),
            dynamic_doors_drawn: self.scratch_door_insts.len(),
            lifts_drawn: self.scratch_lift_insts.len(),
            signage_quads_drawn,
            static_instances: (self.static_opaque_count + self.static_trans_count) as usize
                + signage_quads_drawn,
            dynamic_instances: self.scratch_vehicle_insts.len()
                + self.scratch_door_insts.len()
                + self.scratch_lift_insts.len(),
            atlas_uploaded,
            used_scaled_composite,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_scene_draws<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        pls: &'a ScenePipelines,
        standalone: bool,
        visible_chunks: &[(i32, i32)],
        signage: Option<&'a SignageGpuManager>,
        draw_calls: &mut u32,
        total_triangles: &mut u64,
    ) {
        if standalone {
            // 1a. Sky Dome (+ authentic pixel `sun.png` & `moon_phases.png` billboards in Vanilla Mode!)
            pass.set_pipeline(&pls.sky);
            pass.set_bind_group(0, &self.camera_only_bg, &[]);
            pass.draw(0..3, 0..1);
            *draw_calls += 1;
            *total_triangles += 1;

            if self.quality.vanilla_mode
                && let Some(ref ve) = self.vanilla_extras
            {
                ve.draw_celestial(pass, &self.camera_only_bg, draw_calls, total_triangles);
            }

            // 1b. Frustum-Culled Opaque Chunk Meshes
            if !visible_chunks.is_empty() {
                pass.set_pipeline(&pls.world_opaque);
                pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
                pass.set_bind_group(1, &self.block_atlas_bg, &[]);
                for &key in visible_chunks {
                    if let Some(ch) = self.chunk_meshes.get(&key)
                        && let (Some(vb), Some(ib)) = (&ch.opaque_vbo, &ch.opaque_ibo)
                    {
                        pass.set_vertex_buffer(0, vb.slice(..));
                        pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..ch.opaque_count, 0, 0..1);
                        *draw_calls += 1;
                        *total_triangles += (ch.opaque_count / 3) as u64;
                    }
                }

                // 1c. Frustum-Culled Cutout Chunk Meshes (leaves, glass panes, iron bars, APGs, flowers!)
                pass.set_pipeline(&pls.world_cutout);
                pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
                pass.set_bind_group(1, &self.block_atlas_bg, &[]);
                for &key in visible_chunks {
                    if let Some(ch) = self.chunk_meshes.get(&key)
                        && let (Some(vb), Some(ib)) = (&ch.cutout_vbo, &ch.cutout_ibo)
                    {
                        pass.set_vertex_buffer(0, vb.slice(..));
                        pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..ch.cutout_count, 0, 0..1);
                        *draw_calls += 1;
                        *total_triangles += (ch.cutout_count / 3) as u64;
                    }
                }
            }
        }

        // 1d. Static GPU-Driven 12,468-Rail Ribbon Pass (1 draw call!)
        if self.rail_index_count > 0 {
            pass.set_pipeline(&pls.rail);
            pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
            pass.set_bind_group(1, &self.rail_bg, &[]);
            pass.set_vertex_buffer(0, self.rail_vbo.slice(..));
            pass.set_index_buffer(self.rail_ibo.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.rail_index_count, 0, 0..1);
            *draw_calls += 1;
            *total_triangles += (self.rail_index_count / 3) as u64;
        }

        // 1e. Real 3D `.bbmodel`/`.obj` Instanced Trains — Opaque Pass!
        if !self.scratch_vehicle_batches.is_empty() {
            pass.set_pipeline(&pls.vehicle_opaque);
            pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
            pass.set_bind_group(1, &self.vehicle_bg, &[]);
            pass.set_vertex_buffer(0, self.vehicles.vbo.slice(..));
            pass.set_index_buffer(self.vehicles.opaque_ibo.slice(..), wgpu::IndexFormat::Uint32);
            for &(slot, ref range) in &self.scratch_vehicle_batches {
                let dr = self.vehicles.ranges[slot];
                if dr.opaque_count > 0 {
                    pass.draw_indexed(
                        dr.opaque_first..(dr.opaque_first + dr.opaque_count),
                        dr.base_vertex,
                        range.clone(),
                    );
                    *draw_calls += 1;
                    *total_triangles += ((dr.opaque_count / 3) as u64) * (range.len() as u64);
                }
            }
        }

        // 1f. Horizon Hook static opaque props + 3D Multiplayer Remote Player Avatars!
        if self.static_opaque_count > 0 || self.dyn_opaque_count > 0 {
            pass.set_pipeline(&pls.instanced_opaque);
            pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
            pass.set_vertex_buffer(0, self.cube_vbo.slice(..));
            pass.set_index_buffer(self.cube_ibo.slice(..), wgpu::IndexFormat::Uint32);
            if self.static_opaque_count > 0 {
                pass.set_bind_group(1, &self.static_opaque_bg, &[]);
                pass.draw_indexed(0..self.cube_index_count, 0, 0..self.static_opaque_count);
                *draw_calls += 1;
                *total_triangles +=
                    ((self.cube_index_count / 3) as u64) * (self.static_opaque_count as u64);
            }
            if self.dyn_opaque_count > 0 {
                pass.set_bind_group(1, &self.dyn_opaque_bg, &[]);
                pass.draw_indexed(0..self.cube_index_count, 0, 0..self.dyn_opaque_count);
                *draw_calls += 1;
                *total_triangles +=
                    ((self.cube_index_count / 3) as u64) * (self.dyn_opaque_count as u64);
            }
        }

        // 1f-2. Real Vanilla 1.20.1 BlockEntities (chests, beds, signs, hanging signs, banners, pots)
        //       + 64×64 UV-Mapped Official Skinned Multiplayer Avatars!
        if standalone
            && let Some(ref ve) = self.vanilla_extras
        {
            ve.draw_opaque_extras(pass, &self.camera_only_bg, draw_calls, total_triangles);
        }

        // 1g. Real Dynamic MTR/JCM Signage (`frankrail-signage` D2Array — 1 draw call!)
        if let Some(sg) = signage {
            if sg.instance_count > 0 {
                pass.set_pipeline(&pls.signage_d2array);
                pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
                pass.set_bind_group(1, &sg.bind_group, &[]);
                pass.set_vertex_buffer(0, self.sign_quad_vbo.slice(..));
                pass.set_index_buffer(self.sign_quad_ibo.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.sign_quad_count, 0, 0..sg.instance_count);
                *draw_calls += 1;
                *total_triangles += ((self.sign_quad_count / 3) as u64) * (sg.instance_count as u64);
            }
        } else if self.pids_inst_count > 0 {
            pass.set_pipeline(&pls.pids_legacy);
            pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
            pass.set_bind_group(1, &self.pids_bg, &[]);
            pass.set_vertex_buffer(0, self.quad_vbo.slice(..));
            pass.set_index_buffer(self.quad_ibo.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.quad_index_count, 0, 0..self.pids_inst_count);
            *draw_calls += 1;
            *total_triangles +=
                ((self.quad_index_count / 3) as u64) * (self.pids_inst_count as u64);
        }

        // 1h. Synchronized Textured Sliding APG/PSD/Lift Doors!
        if !self.scratch_door_insts.is_empty() {
            pass.set_pipeline(&pls.door);
            pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
            pass.set_bind_group(1, &self.door_bg, &[]);
            pass.set_vertex_buffer(0, self.cube_vbo.slice(..));
            pass.set_index_buffer(self.cube_ibo.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(
                0..self.cube_index_count,
                0,
                0..(self.scratch_door_insts.len() as u32),
            );
            *draw_calls += 1;
            *total_triangles +=
                ((self.cube_index_count / 3) as u64) * (self.scratch_door_insts.len() as u64);
        }

        // 1i. Animated Fresnel Reflective Water!
        if standalone && !visible_chunks.is_empty() {
            pass.set_pipeline(&pls.water);
            pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
            pass.set_bind_group(1, &self.block_atlas_bg, &[]);
            for &key in visible_chunks {
                if let Some(ch) = self.chunk_meshes.get(&key)
                    && let (Some(vb), Some(ib)) = (&ch.water_vbo, &ch.water_ibo)
                {
                    pass.set_vertex_buffer(0, vb.slice(..));
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..ch.water_count, 0, 0..1);
                    *draw_calls += 1;
                    *total_triangles += (ch.water_count / 3) as u64;
                }
            }

            // 1j. Translucent World Blocks (Stained Glass Canopies, Tinted Glass, Ice!)
            pass.set_pipeline(&pls.world_trans);
            pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
            pass.set_bind_group(1, &self.block_atlas_bg, &[]);
            for &key in visible_chunks {
                if let Some(ch) = self.chunk_meshes.get(&key)
                    && let (Some(vb), Some(ib)) = (&ch.trans_vbo, &ch.trans_ibo)
                {
                    pass.set_vertex_buffer(0, vb.slice(..));
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..ch.trans_count, 0, 0..1);
                    *draw_calls += 1;
                    *total_triangles += (ch.trans_count / 3) as u64;
                }
            }
        }

        // 1k. Translucent 3D Train Windows & Headlight Halos!
        if !self.scratch_vehicle_batches.is_empty() {
            pass.set_pipeline(&pls.vehicle_trans);
            pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
            pass.set_bind_group(1, &self.vehicle_bg, &[]);
            pass.set_vertex_buffer(0, self.vehicles.vbo.slice(..));
            pass.set_index_buffer(self.vehicles.trans_ibo.slice(..), wgpu::IndexFormat::Uint32);
            for &(slot, ref range) in &self.scratch_vehicle_batches {
                let dr = self.vehicles.ranges[slot];
                if dr.trans_count > 0 {
                    pass.draw_indexed(
                        dr.trans_first..(dr.trans_first + dr.trans_count),
                        dr.base_vertex,
                        range.clone(),
                    );
                    *draw_calls += 1;
                    *total_triangles += ((dr.trans_count / 3) as u64) * (range.len() as u64);
                }
            }
        }

        // 1l. Translucent Lift Cabins (all 237 live `frankrail-tsc` transparent lifts!) & Hook Props
        if self.static_trans_count > 0 || !self.scratch_lift_insts.is_empty() {
            pass.set_pipeline(&pls.instanced_trans);
            pass.set_bind_group(0, &self.camera_shadow_bg, &[]);
            pass.set_vertex_buffer(0, self.cube_vbo.slice(..));
            pass.set_index_buffer(self.cube_ibo.slice(..), wgpu::IndexFormat::Uint32);
            if self.static_trans_count > 0 {
                pass.set_bind_group(1, &self.static_trans_bg, &[]);
                pass.draw_indexed(0..self.cube_index_count, 0, 0..self.static_trans_count);
                *draw_calls += 1;
                *total_triangles +=
                    ((self.cube_index_count / 3) as u64) * (self.static_trans_count as u64);
            }
            if !self.scratch_lift_insts.is_empty() {
                pass.set_bind_group(1, &self.dyn_trans_bg, &[]);
                pass.draw_indexed(
                    0..self.cube_index_count,
                    0,
                    0..(self.scratch_lift_insts.len() as u32),
                );
                *draw_calls += 1;
                *total_triangles +=
                    ((self.cube_index_count / 3) as u64) * (self.scratch_lift_insts.len() as u64);
            }
        }

        // 1m. Authentic 3D Extruded `clouds.png` Fancy Clouds + Animated Beacon Beams
        //     + 10-Stage Mining Cracks + 3D Textured Block Break Particles!
        if standalone
            && let Some(ref ve) = self.vanilla_extras
        {
            ve.draw_translucent_extras(
                pass,
                &self.camera_only_bg,
                self.quality.vanilla_mode,
                draw_calls,
                total_triangles,
            );
        }

        // 1n. Crisp 3D Block Selection Wireframe Outline (`LineList`)
        if self.wireframe_vert_count > 0 {
            pass.set_pipeline(&pls.wireframe);
            pass.set_bind_group(0, &self.camera_only_bg, &[]);
            pass.set_vertex_buffer(0, self.wireframe_vbo.slice(..));
            pass.draw(0..self.wireframe_vert_count, 0..1);
            *draw_calls += 1;
        }
    }
}

fn create_vehicle_bg(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    inst_buf: &wgpu::Buffer,
    atlas_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("frankrail-vehicle-bg"),
        layout: bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: inst_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(atlas_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

fn create_door_bg(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    inst_buf: &wgpu::Buffer,
    atlas_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("frankrail-door-bg"),
        layout: bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: inst_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(atlas_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

fn world_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<WorldVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 12,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 24,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: 32,
                shader_location: 3,
                format: wgpu::VertexFormat::Float32x4,
            },
            wgpu::VertexAttribute {
                offset: 48,
                shader_location: 4,
                format: wgpu::VertexFormat::Float32x4,
            },
            wgpu::VertexAttribute {
                offset: 64,
                shader_location: 5,
                format: wgpu::VertexFormat::Uint32,
            },
        ],
    }
}

fn vehicle_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<VehicleVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 12,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 24,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: 32,
                shader_location: 3,
                format: wgpu::VertexFormat::Uint32,
            },
        ],
    }
}

fn box_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<BoxVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 12,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 24,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x2,
            },
        ],
    }
}

fn build_shadow_pipelines(
    device: &wgpu::Device,
    camera_only_bgl: &wgpu::BindGroupLayout,
    block_atlas_bgl: &wgpu::BindGroupLayout,
    vehicle_shadow_bgl: &wgpu::BindGroupLayout,
) -> (
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
) {
    let sw_src = shaders::shadow_world_wgsl();
    let sw_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("frankrail-shadow-world-wgsl"),
        source: wgpu::ShaderSource::Wgsl(sw_src.into()),
    });
    let sv_src = shaders::shadow_vehicle_wgsl();
    let sv_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("frankrail-shadow-vehicle-wgsl"),
        source: wgpu::ShaderSource::Wgsl(sv_src.into()),
    });

    let depth_state = Some(wgpu::DepthStencilState {
        format: wgpu::TextureFormat::Depth32Float,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::LessEqual),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState {
            constant: 2,
            slope_scale: 2.0,
            clamp: 0.0,
        },
    });

    let op_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow-world-op-pl"),
        bind_group_layouts: &[Some(camera_only_bgl)],
        immediate_size: 0,
    });
    let shadow_world_opaque = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("shadow-world-opaque"),
        layout: Some(&op_pl),
        vertex: wgpu::VertexState {
            module: &sw_mod,
            entry_point: Some("vs_shadow_world"),
            buffers: &[Some(world_vertex_layout())],
            compilation_options: Default::default(),
        },
        fragment: None,
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: depth_state.clone(),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let cu_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow-world-cu-pl"),
        bind_group_layouts: &[Some(camera_only_bgl), Some(block_atlas_bgl)],
        immediate_size: 0,
    });
    let shadow_world_cutout = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("shadow-world-cutout"),
        layout: Some(&cu_pl),
        vertex: wgpu::VertexState {
            module: &sw_mod,
            entry_point: Some("vs_shadow_world"),
            buffers: &[Some(world_vertex_layout())],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &sw_mod,
            entry_point: Some("fs_shadow_cutout"),
            targets: &[],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: depth_state.clone(),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let veh_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow-vehicle-pl"),
        bind_group_layouts: &[Some(camera_only_bgl), Some(vehicle_shadow_bgl)],
        immediate_size: 0,
    });
    let shadow_vehicle = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("shadow-vehicle"),
        layout: Some(&veh_pl),
        vertex: wgpu::VertexState {
            module: &sv_mod,
            entry_point: Some("vs_shadow_vehicle"),
            buffers: &[Some(vehicle_vertex_layout())],
            compilation_options: Default::default(),
        },
        fragment: None,
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: depth_state,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    (shadow_world_opaque, shadow_world_cutout, shadow_vehicle)
}

#[allow(clippy::too_many_arguments)]
fn build_scene_pipelines(
    device: &wgpu::Device,
    target_format: wgpu::TextureFormat,
    sample_count: u32,
    camera_only_bgl: &wgpu::BindGroupLayout,
    camera_shadow_bgl: &wgpu::BindGroupLayout,
    block_atlas_bgl: &wgpu::BindGroupLayout,
    rail_bgl: &wgpu::BindGroupLayout,
    vehicle_bgl: &wgpu::BindGroupLayout,
    door_bgl: &wgpu::BindGroupLayout,
    inst_bgl: &wgpu::BindGroupLayout,
    signage_bgl: &wgpu::BindGroupLayout,
    pids_bgl: &wgpu::BindGroupLayout,
) -> ScenePipelines {
    let msaa = wgpu::MultisampleState {
        count: sample_count,
        mask: !0,
        alpha_to_coverage_enabled: false,
    };
    let rev_depth_write = Some(wgpu::DepthStencilState {
        format: wgpu::TextureFormat::Depth32Float,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    });
    let rev_depth_readonly = Some(wgpu::DepthStencilState {
        format: wgpu::TextureFormat::Depth32Float,
        depth_write_enabled: Some(false),
        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    });
    let alpha_blend = Some(wgpu::BlendState::ALPHA_BLENDING);

    // 1. Sky
    let sky_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("sky-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::sky_wgsl().into()),
    });
    let sky_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("sky-pl"),
        bind_group_layouts: &[Some(camera_only_bgl)],
        immediate_size: 0,
    });
    let sky = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("sky-pipeline"),
        layout: Some(&sky_pl),
        vertex: wgpu::VertexState {
            module: &sky_mod,
            entry_point: Some("vs_sky"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &sky_mod,
            entry_point: Some("fs_sky"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    // 2. World Voxels (Opaque + Cutout + Translucent)
    let world_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("world-voxel-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::world_voxel_wgsl().into()),
    });
    let world_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("world-voxel-pl"),
        bind_group_layouts: &[Some(camera_shadow_bgl), Some(block_atlas_bgl)],
        immediate_size: 0,
    });
    let world_vlayout = [Some(world_vertex_layout())];
    let world_opaque = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("world-opaque"),
        layout: Some(&world_pl),
        vertex: wgpu::VertexState {
            module: &world_mod,
            entry_point: Some("vs_world"),
            buffers: &world_vlayout,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &world_mod,
            entry_point: Some("fs_world_opaque"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: rev_depth_write.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });
    let world_cutout = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("world-cutout"),
        layout: Some(&world_pl),
        vertex: wgpu::VertexState {
            module: &world_mod,
            entry_point: Some("vs_world"),
            buffers: &world_vlayout,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &world_mod,
            entry_point: Some("fs_world_cutout"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: rev_depth_write.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });
    let world_trans = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("world-trans"),
        layout: Some(&world_pl),
        vertex: wgpu::VertexState {
            module: &world_mod,
            entry_point: Some("vs_world"),
            buffers: &world_vlayout,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &world_mod,
            entry_point: Some("fs_world_translucent"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: alpha_blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: rev_depth_readonly.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    // 3. Animated Fresnel Water
    let water_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("water-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::water_wgsl().into()),
    });
    let water = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("water-pipeline"),
        layout: Some(&world_pl),
        vertex: wgpu::VertexState {
            module: &water_mod,
            entry_point: Some("vs_water"),
            buffers: &world_vlayout,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &water_mod,
            entry_point: Some("fs_water"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: alpha_blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: rev_depth_readonly.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    // 4. Static Rail Ribbon
    let rail_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("rail-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::rail_ribbon_wgsl().into()),
    });
    let rail_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rail-pl"),
        bind_group_layouts: &[Some(camera_shadow_bgl), Some(rail_bgl)],
        immediate_size: 0,
    });
    let rail = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("rail-pipeline"),
        layout: Some(&rail_pl),
        vertex: wgpu::VertexState {
            module: &rail_mod,
            entry_point: Some("vs_rail"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<RailVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[
                    wgpu::VertexAttribute {
                        offset: 0,
                        shader_location: 0,
                        format: wgpu::VertexFormat::Float32x3,
                    },
                    wgpu::VertexAttribute {
                        offset: 12,
                        shader_location: 1,
                        format: wgpu::VertexFormat::Float32x3,
                    },
                    wgpu::VertexAttribute {
                        offset: 24,
                        shader_location: 2,
                        format: wgpu::VertexFormat::Float32x2,
                    },
                    wgpu::VertexAttribute {
                        offset: 32,
                        shader_location: 3,
                        format: wgpu::VertexFormat::Uint32,
                    },
                ],
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &rail_mod,
            entry_point: Some("fs_rail"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: rev_depth_write.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    // 5. Real 3D Vehicles (Opaque + Translucent Windows)
    let veh_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("vehicle-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::vehicle_wgsl().into()),
    });
    let veh_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("vehicle-pl"),
        bind_group_layouts: &[Some(camera_shadow_bgl), Some(vehicle_bgl)],
        immediate_size: 0,
    });
    let veh_vlayout = [Some(vehicle_vertex_layout())];
    let vehicle_opaque = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("vehicle-opaque"),
        layout: Some(&veh_pl),
        vertex: wgpu::VertexState {
            module: &veh_mod,
            entry_point: Some("vs_vehicle"),
            buffers: &veh_vlayout,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &veh_mod,
            entry_point: Some("fs_vehicle_opaque"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None, // Blockbench thin door/interior faces render cleanly from inside & outside!
            ..Default::default()
        },
        depth_stencil: rev_depth_write.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });
    let vehicle_trans = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("vehicle-trans"),
        layout: Some(&veh_pl),
        vertex: wgpu::VertexState {
            module: &veh_mod,
            entry_point: Some("vs_vehicle"),
            buffers: &veh_vlayout,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &veh_mod,
            entry_point: Some("fs_vehicle_translucent"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: alpha_blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: rev_depth_readonly.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    // 6. Synchronized Sliding APG/PSD/Lift Doors
    let door_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("door-prop-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::door_prop_wgsl().into()),
    });
    let door_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("door-prop-pl"),
        bind_group_layouts: &[Some(camera_shadow_bgl), Some(door_bgl)],
        immediate_size: 0,
    });
    let box_vlayout = [Some(box_vertex_layout())];
    let door = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("door-prop-pipeline"),
        layout: Some(&door_pl),
        vertex: wgpu::VertexState {
            module: &door_mod,
            entry_point: Some("vs_door"),
            buffers: &box_vlayout,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &door_mod,
            entry_point: Some("fs_door"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: alpha_blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: rev_depth_write.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    // 7. Instanced Lift Cabins & Horizon Hook Props
    let inst_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("instanced-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::instanced_transit_wgsl().into()),
    });
    let inst_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("instanced-pl"),
        bind_group_layouts: &[Some(camera_shadow_bgl), Some(inst_bgl)],
        immediate_size: 0,
    });
    let instanced_opaque = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("inst-opaque"),
        layout: Some(&inst_pl),
        vertex: wgpu::VertexState {
            module: &inst_mod,
            entry_point: Some("vs_instanced"),
            buffers: &box_vlayout,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &inst_mod,
            entry_point: Some("fs_instanced"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: rev_depth_write.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });
    let instanced_trans = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("inst-trans"),
        layout: Some(&inst_pl),
        vertex: wgpu::VertexState {
            module: &inst_mod,
            entry_point: Some("vs_instanced"),
            buffers: &box_vlayout,
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &inst_mod,
            entry_point: Some("fs_instanced"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: alpha_blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: rev_depth_readonly.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    // 8. Real Dynamic Signage (D2Array)
    let sign_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("signage-d2array-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::signage_wgsl().into()),
    });
    let sign_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("signage-d2array-pl"),
        bind_group_layouts: &[Some(camera_shadow_bgl), Some(signage_bgl)],
        immediate_size: 0,
    });
    let signage_d2array = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("signage-d2array-pipeline"),
        layout: Some(&sign_pl),
        vertex: wgpu::VertexState {
            module: &sign_mod,
            entry_point: Some("vs_signage"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<SignageQuadVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[
                    wgpu::VertexAttribute {
                        offset: 0,
                        shader_location: 0,
                        format: wgpu::VertexFormat::Float32x3,
                    },
                    wgpu::VertexAttribute {
                        offset: 12,
                        shader_location: 1,
                        format: wgpu::VertexFormat::Float32x2,
                    },
                ],
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &sign_mod,
            entry_point: Some("fs_signage"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: alpha_blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: rev_depth_write.clone(),
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    // 9. Legacy 2D PIDS (Horizon Hook fallback)
    let pids_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pids-legacy-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::pids_legacy_wgsl().into()),
    });
    let pids_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pids-legacy-pl"),
        bind_group_layouts: &[Some(camera_shadow_bgl), Some(pids_bgl)],
        immediate_size: 0,
    });
    let pids_legacy = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pids-legacy-pipeline"),
        layout: Some(&pids_pl),
        vertex: wgpu::VertexState {
            module: &pids_mod,
            entry_point: Some("vs_pids"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<QuadVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[
                    wgpu::VertexAttribute {
                        offset: 0,
                        shader_location: 0,
                        format: wgpu::VertexFormat::Float32x3,
                    },
                    wgpu::VertexAttribute {
                        offset: 12,
                        shader_location: 1,
                        format: wgpu::VertexFormat::Float32x2,
                    },
                ],
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &pids_mod,
            entry_point: Some("fs_pids"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: alpha_blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: rev_depth_write,
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    // 10. Crisp 3D Block Selection Wireframe Outline (`LineList`)
    let wire_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("wireframe-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::wireframe_wgsl().into()),
    });
    let wire_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("wireframe-pl"),
        bind_group_layouts: &[Some(camera_only_bgl)],
        immediate_size: 0,
    });
    let wireframe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("wireframe-pipeline"),
        layout: Some(&wire_pl),
        vertex: wgpu::VertexState {
            module: &wire_mod,
            entry_point: Some("vs_wireframe"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<WireframeVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[
                    wgpu::VertexAttribute {
                        offset: 0,
                        shader_location: 0,
                        format: wgpu::VertexFormat::Float32x3,
                    },
                    wgpu::VertexAttribute {
                        offset: 12,
                        shader_location: 1,
                        format: wgpu::VertexFormat::Float32x4,
                    },
                ],
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &wire_mod,
            entry_point: Some("fs_wireframe"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: alpha_blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: rev_depth_readonly,
        multisample: msaa,
        multiview_mask: None,
        cache: None,
    });

    ScenePipelines {
        sky,
        world_opaque,
        world_cutout,
        world_trans,
        water,
        rail,
        vehicle_opaque,
        vehicle_trans,
        door,
        instanced_opaque,
        instanced_trans,
        signage_d2array,
        pids_legacy,
        wireframe,
    }
}

fn build_post_pipelines(
    device: &wgpu::Device,
    out_format: wgpu::TextureFormat,
    camera_only_bgl: &wgpu::BindGroupLayout,
    post_bgl: &wgpu::BindGroupLayout,
) -> (
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
) {
    let pp_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("post-process-wgsl"),
        source: wgpu::ShaderSource::Wgsl(shaders::post_process_wgsl().into()),
    });
    let pp_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("post-process-pl"),
        bind_group_layouts: &[Some(camera_only_bgl), Some(post_bgl)],
        immediate_size: 0,
    });

    let mk = |label: &str, entry: &str, fmt: wgpu::TextureFormat| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&pp_pl),
            vertex: wgpu::VertexState {
                module: &pp_mod,
                entry_point: Some("vs_post"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &pp_mod,
                entry_point: Some(entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format: fmt,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    };

    (
        mk("bloom-extract", "fs_bloom_extract", wgpu::TextureFormat::Rgba16Float),
        mk("bloom-blur-h", "fs_bloom_blur_h", wgpu::TextureFormat::Rgba16Float),
        mk("bloom-blur-v", "fs_bloom_blur_v", wgpu::TextureFormat::Rgba16Float),
        mk("aces-tonemap", "fs_tonemap", out_format),
    )
}

fn classify_extracted_props(
    props: &[ExtractedTransitProp],
    platform_id_to_slot: &HashMap<i64, u32>,
    watched_platform_positions: &[(i64, u32, f64, f64)],
    opaque_out: &mut Vec<TransitInstanceGpu>,
    trans_out: &mut Vec<TransitInstanceGpu>,
    pids_out: &mut Vec<PidsInstanceGpu>,
    exact_be_bound: &mut usize,
) {
    let total_tiles = TILE_COLS * TILE_ROWS;
    for p in props {
        match p.kind {
            TransitPropKind::ApgGlass | TransitPropKind::ApgDoor | TransitPropKind::PsdGlass => {
                if p.is_upper {
                    continue;
                }
                let h = if p.kind == TransitPropKind::PsdGlass { 2.6 } else { 1.9 };
                let m = model_matrix(
                    p.pos + Vec3::new(0.0, h * 0.5, 0.0),
                    p.yaw_rad,
                    0.0,
                    Vec3::new(0.98, h, 0.14),
                );
                let accent = if p.kind == TransitPropKind::ApgDoor {
                    [0.95, 0.72, 0.16, 2.0]
                } else {
                    [0.21, 0.51, 0.36, 2.0]
                };
                trans_out.push(TransitInstanceGpu {
                    model: m.to_cols_array_2d(),
                    color: [0.62, 0.84, 0.94, 0.55],
                    accent,
                });
            }
            TransitPropKind::EscalatorStep | TransitPropKind::EscalatorSide => {
                let scale = if p.kind == TransitPropKind::EscalatorStep {
                    Vec3::new(0.95, 0.45, 0.95)
                } else {
                    Vec3::new(0.16, 1.15, 0.98)
                };
                let m = model_matrix(
                    p.pos + Vec3::new(0.0, scale.y * 0.5, 0.0),
                    p.yaw_rad,
                    0.0,
                    scale,
                );
                opaque_out.push(TransitInstanceGpu {
                    model: m.to_cols_array_2d(),
                    color: [0.46, 0.49, 0.54, 1.0],
                    accent: [0.92, 0.78, 0.22, 3.0],
                });
            }
            TransitPropKind::TicketBarrier
            | TransitPropKind::TicketMachine
            | TransitPropKind::LiftDoor => {
                if p.is_upper {
                    continue;
                }
                let m = model_matrix(
                    p.pos + Vec3::new(0.0, 0.65, 0.0),
                    p.yaw_rad,
                    0.0,
                    Vec3::new(0.32, 1.3, 0.92),
                );
                opaque_out.push(TransitInstanceGpu {
                    model: m.to_cols_array_2d(),
                    color: [0.78, 0.81, 0.86, 1.0],
                    accent: [0.16, 0.68, 0.92, 4.0],
                });
            }
            TransitPropKind::PidsScreen
            | TransitPropKind::RailwaySign
            | TransitPropKind::RouteSign => {
                if p.is_upper {
                    continue;
                }
                let slot = if let Some(pid) = p.bound_platform_id
                    && let Some(&s) = platform_id_to_slot.get(&pid)
                {
                    *exact_be_bound += 1;
                    s % total_tiles
                } else if !watched_platform_positions.is_empty() {
                    watched_platform_positions
                        .iter()
                        .min_by(|a, b| {
                            let da =
                                (p.pos.x as f64 - a.2).powi(2) + (p.pos.z as f64 - a.3).powi(2);
                            let db =
                                (p.pos.x as f64 - b.2).powi(2) + (p.pos.z as f64 - b.3).powi(2);
                            da.total_cmp(&db)
                        })
                        .map(|w| w.1 % total_tiles)
                        .unwrap_or(0)
                } else {
                    0
                };
                let col = slot % TILE_COLS;
                let row = slot / TILE_COLS;
                let u0 = col as f32 / TILE_COLS as f32;
                let v0 = row as f32 / TILE_ROWS as f32;
                let u1 = (col + 1) as f32 / TILE_COLS as f32;
                let v1 = (row + 1) as f32 / TILE_ROWS as f32;
                let (w, h, y_off) = match p.kind {
                    TransitPropKind::PidsScreen => (1.8, 0.9, 0.55),
                    TransitPropKind::RailwaySign => (2.4, 0.75, 0.5),
                    TransitPropKind::RouteSign => (1.1, 1.6, 0.9),
                    _ => (1.5, 0.8, 0.5),
                };
                let m = model_matrix(
                    p.pos + Vec3::new(0.0, y_off, 0.0),
                    p.yaw_rad,
                    0.0,
                    Vec3::new(w, h, 0.08),
                );
                pids_out.push(PidsInstanceGpu {
                    model: m.to_cols_array_2d(),
                    uv_rect: [u0, v0, u1, v1],
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_strategy_handles_direct_scaled_and_zero_sizes() {
        assert_eq!(
            choose_attachment_strategy([1920, 1080], [1920, 1080]),
            AttachmentStrategy::Direct
        );
        assert_eq!(
            choose_attachment_strategy([1920, 1080], [1280, 720]),
            AttachmentStrategy::ScaledComposite {
                color_size: [1920, 1080],
                depth_size: [1280, 720],
            }
        );
        assert_eq!(
            choose_attachment_strategy([0, 1080], [1280, 720]),
            AttachmentStrategy::SkipZeroSized
        );
        assert_eq!(
            choose_attachment_strategy([1920, 1080], [0, 0]),
            AttachmentStrategy::SkipZeroSized
        );
    }

    #[test]
    fn manual_srgb_encode_matches_horizon_overlay_formats() {
        assert!(needs_manual_srgb_encode(wgpu::TextureFormat::Bgra8Unorm));
        assert!(needs_manual_srgb_encode(wgpu::TextureFormat::Rgba8Unorm));
        assert!(!needs_manual_srgb_encode(wgpu::TextureFormat::Rgba8UnormSrgb));
        assert!(!needs_manual_srgb_encode(wgpu::TextureFormat::Bgra8UnormSrgb));
        assert!(!needs_manual_srgb_encode(wgpu::TextureFormat::Rgba16Float));
    }

    #[test]
    fn reversed_z_frustum_keeps_front_chunks_and_culls_behind_chunks() {
        let cam = DVec3::new(100.0, 70.0, -200.0);
        // yaw=0 looks along +Z!
        let vp = reversed_z_view_proj(cam, 0.0, 0.0, 16.0 / 9.0, 70.0);
        let fr = Frustum::from_view_proj(vp);
        // Box 40 blocks in front (+Z) must be visible
        assert!(fr.intersects_aabb([92.0, 60.0, -168.0], [108.0, 80.0, -152.0], cam.as_vec3()));
        // Box 40 blocks behind (-Z) must be culled
        assert!(!fr.intersects_aabb([92.0, 60.0, -256.0], [108.0, 80.0, -240.0], cam.as_vec3()));
    }

    #[test]
    fn wgpu_mismatched_color_depth_sizes_composite_cleanly() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        })) else {
            return;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("frankrail-scaled-test-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            ..Default::default()
        }))
        .expect("create wgpu test device");

        let color_format = wgpu::TextureFormat::Bgra8Unorm;
        let empty_world = crate::mtr_data::empty_world_data();
        let mut renderer = TransitGpuRenderer::new(
            &device,
            &queue,
            color_format,
            None,
            None,
            &[],
            &empty_world,
            None,
            None,
            &HashMap::new(),
            &[],
            RendererQualityConfig::default(),
        );
        assert_eq!(renderer.color_format(), color_format);

        let color_size = [640u32, 360];
        let depth_size = [320u32, 180];
        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test-color-640x360"),
            size: wgpu::Extent3d {
                width: color_size[0],
                height: color_size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: color_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test-depth-320x180"),
            size: wgpu::Extent3d {
                width: depth_size[0],
                height: depth_size[1],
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
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-scaled-encoder"),
        });
        let snap = TransitSimSnapshot::default();
        let look = WorldLook::default();
        let stats = renderer.encode_frame(
            &device,
            &queue,
            &mut encoder,
            &color_view,
            color_size,
            &depth_view,
            depth_size,
            reversed_z_view_proj(DVec3::ZERO, 0.0, 12.0, 16.0 / 9.0, 70.0),
            DVec3::ZERO,
            Some(&look),
            TimeOfDay::Day,
            false,
            &snap,
            None,
            None,
            false,
            false,
            None,
        );
        assert!(stats.used_scaled_composite);
        assert!(stats.draw_calls >= 1);
        queue.submit(Some(encoder.finish()));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
}
