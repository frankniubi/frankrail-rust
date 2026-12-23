//! Modular Vanilla Minecraft 1.20.1 3D Visual Passes (`wgpu 31.0.1`, Reversed-Z compatible):
//! 1. **Pixel Sun & Moon Billboards** (`sun.png` + `moon_phases.png`, additive sky blend)
//! 2. **True 3D Extruded Minecraft Fancy Clouds** (`clouds.png` at `Y=192`, drifting west)
//! 3. **Real Vanilla BlockEntities** (`chest`, `bed`, `sign`, `hanging_sign`, `banner`, `decorated_pot`)
//!    + **Animated Rotating Translucent Beacon Light Beams** (`beacon_beam.png`)
//! 4. **64×64 UV-Mapped Vanilla Skinned Multiplayer Avatars** (all 9 official skins: Steve..Zuri)
//! 5. **10-Stage Mining Crack Overlay** (`destroy_stage_0..9.png`) + **3D Textured Block Break Particles**
//! 6. **First-Person 3D Steve Right Arm & Held Block Viewmodel** (depth-cleared pass with walk bob,
//!    swing animation, and hotbar equip animation!)

use crate::renderer::RemoteAvatarPose;
use bytemuck::{Pod, Zeroable};
use frankrail_vanilla_assets::{
    BeaconBeamInstance, CloudVertex, PlayerRigMeshes, PlayerSkinVertex, RgbaImage, VanillaBeVertex,
    VanillaBlockEntityScene, VanillaTexturePack, build_vanilla_3d_cloud_mesh,
    build_vanilla_player_rig_meshes,
};
use glam::{Mat4, Quat, Vec3};
use wgpu::util::DeviceExt;

const MAX_SKIN_INSTANCES: usize = 512;
const MAX_BEACON_INSTANCES: usize = 512;
const MAX_PARTICLES: usize = 384;

/// State of the first-person right hand / held block passed every frame.
#[derive(Clone, Copy, Debug)]
pub struct FirstPersonHandState {
    /// `None` = empty hand (draw 3D Steve right arm); `Some(uv_rect)` = draw 3D held block `[u0,v0,u1,v1]`
    pub held_block_uv: Option<[f32; 4]>,
    pub held_block_tint: [f32; 4],
    /// `[0.0..1.0]` click swing progress (`0` = idle)
    pub swing_progress: f32,
    /// `[0.0..1.0]` equip raise progress (`1.0` = fully raised, `0.0` = newly switched slot)
    pub equip_progress: f32,
    /// Continuous walk bobbing phase (radians) & strength `[0..1]`
    pub walk_bob_phase: f32,
    pub walk_bob_amp: f32,
    /// True when hiding hand (e.g. third-person train view or benchmark flyover)
    pub hidden: bool,
}

impl Default for FirstPersonHandState {
    fn default() -> Self {
        Self {
            held_block_uv: None,
            held_block_tint: [1.0; 4],
            swing_progress: 0.0,
            equip_progress: 1.0,
            walk_bob_phase: 0.0,
            walk_bob_amp: 0.0,
            hidden: false,
        }
    }
}

/// Active block-breaking crack stage (`0..=9`) on a targeted block.
#[derive(Clone, Copy, Debug)]
pub struct BreakCrackState {
    pub aabb: ([f32; 3], [f32; 3]),
    pub stage: u8,
}

/// One flying 3D textured voxel chip particle spawned on block break.
#[derive(Clone, Copy, Debug)]
pub struct BlockParticle {
    pub pos: Vec3,
    pub vel: Vec3,
    pub uv_rect: [f32; 4],
    pub tint: [f32; 4],
    pub scale: f32,
    pub age: f32,
    pub max_age: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct SkinPartInstanceGpu {
    model: [[f32; 4]; 4],
    /// x = skin_u_offset (skin_idx / cols), y = sky_light, z = block_light, w = is_viewmodel (0/1)
    meta: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct BeaconGpu {
    /// xyz = world base center, w = beam height
    base_h: [f32; 4],
    /// rgb = stained-glass tinted beam color, w = phase
    color_phase: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct TexturedBoxInstanceGpu {
    model: [[f32; 4]; 4],
    uv_rect: [f32; 4],
    tint: [f32; 4],
    /// x = is_viewmodel (0/1), y = alpha_mul, z = pad, w = pad
    meta: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct UnitTexVert {
    pos: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
}

// ============================================================================
// WGSL Shaders for All Vanilla 1.20.1 3D Passes
// ============================================================================

const CAM_HEADER: &str = r#"
struct CameraUniform {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    shadow_origin: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    fog_color: vec4<f32>,
    fog_params: vec4<f32>,
    sky_horizon: vec4<f32>,
    sky_zenith: vec4<f32>,
    post_params: vec4<f32>,
};
"#;

pub fn vanilla_celestial_wgsl() -> String {
    format!(
        r#"{CAM_HEADER}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(1) @binding(0) var sun_tex: texture_2d<f32>;
@group(1) @binding(1) var moon_tex: texture_2d<f32>;
@group(1) @binding(2) var sky_samp: sampler;

struct CelOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) is_moon: u32,
}};

@vertex
fn vs_celestial(@builtin(vertex_index) vi: u32) -> CelOut {{
    // 6 vertices = 1 camera-facing square billboard aligned to sun_dir (or moon dir at night)
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    var uvs = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );
    let c = corners[vi];
    let dir = normalize(cam.sun_dir.xyz);
    let up_ref = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(dir.y) > 0.97);
    let right = normalize(cross(up_ref, dir));
    let up = normalize(cross(dir, right));
    let is_moon = select(0u, 1u, cam.post_params.w < 0.0);
    // Exact authentic Minecraft square sun/moon angular size (~16° full width)
    let half_sz = select(0.18, 0.135, is_moon == 1u);
    let world_dir = normalize(dir + right * (c.x * half_sz) + up * (c.y * half_sz));
    let clip = cam.view_proj * vec4<f32>(world_dir * 450.0, 1.0);
    var out: CelOut;
    out.clip = vec4<f32>(clip.xy, 0.00001 * clip.w, clip.w);
    if (is_moon == 1u) {{
        // Full moon phase is cell (0,0) of 4x2 `moon_phases.png`
        out.uv = vec2<f32>(uvs[vi].x * 0.25, uvs[vi].y * 0.5);
    }} else {{
        out.uv = uvs[vi];
    }}
    out.is_moon = is_moon;
    return out;
}}

@fragment
fn fs_celestial(in: CelOut) -> @location(0) vec4<f32> {{
    let tex = select(
        textureSample(sun_tex, sky_samp, in.uv),
        textureSample(moon_tex, sky_samp, in.uv),
        in.is_moon == 1u,
    );
    if (cam.camera_pos.w > 0.5) {{
        discard;
    }}
    let lum = max(tex.r, max(tex.g, tex.b));
    if (lum < 0.03) {{
        discard;
    }}
    return vec4<f32>(tex.rgb * 1.08, lum);
}}
"#
    )
}

pub fn vanilla_clouds_wgsl() -> String {
    format!(
        r#"{CAM_HEADER}
@group(0) @binding(0) var<uniform> cam: CameraUniform;

struct CloudIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) shade: f32,
}};

struct CloudOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) rel_xz: vec2<f32>,
    @location(1) shade: f32,
}};

@vertex
fn vs_clouds(in: CloudIn) -> CloudOut {{
    let cloud_y = 192.0;
    let span = 3072.0;
    let drift_x = cam.fog_params.z * 0.65;
    // Tile the entire 3072x3072 cloud sheet cleanly around camera without per-vertex modulo tearing!
    let tile_x = floor((cam.camera_pos.x + drift_x) / span + 0.5) * span;
    let tile_z = floor(cam.camera_pos.z / span + 0.5) * span;
    let rel_x = (in.pos.x + tile_x - drift_x) - cam.camera_pos.x;
    let rel_z = (in.pos.z + tile_z) - cam.camera_pos.z;
    let rel_y = cloud_y + in.pos.y - cam.camera_pos.y;
    var out: CloudOut;
    out.clip = cam.view_proj * vec4<f32>(rel_x, rel_y, rel_z, 1.0);
    out.rel_xz = vec2<f32>(rel_x, rel_z);
    out.shade = in.shade;
    return out;
}}

@fragment
fn fs_clouds(in: CloudOut) -> @location(0) vec4<f32> {{
    if (cam.camera_pos.w > 0.5) {{
        discard;
    }}
    let dist = length(in.rel_xz);
    let fade = 1.0 - smoothstep(260.0, 920.0, dist);
    if (fade < 0.01) {{
        discard;
    }}
    let sky_f = clamp(cam.sun_dir.w, 0.14, 1.0);
    // Authentic crisp white vanilla clouds (warm-tinted at sunset, cool dark slate at night)
    let is_sunset = sky_f > 0.25 && sky_f < 0.72;
    let base_col = select(
        vec3<f32>(1.0, 1.0, 1.0) * mix(0.16, 1.0, sky_f),
        vec3<f32>(1.0, 0.76, 0.62) * 0.85,
        is_sunset,
    );
    let rgb = base_col * in.shade;
    let fogged = mix(rgb, cam.fog_color.rgb, clamp(1.0 - fade, 0.0, 0.92));
    return vec4<f32>(fogged, 0.82 * fade);
}}
"#
    )
}

pub fn vanilla_be_wgsl() -> String {
    format!(
        r#"{CAM_HEADER}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(1) @binding(0) var be_atlas: texture_2d<f32>;
@group(1) @binding(1) var be_samp: sampler;

struct BeIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) light: vec2<f32>,
}};

struct BeOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) light: vec2<f32>,
}};

@vertex
fn vs_be(in: BeIn) -> BeOut {{
    var out: BeOut;
    out.clip = cam.view_proj * vec4<f32>(in.pos - cam.camera_pos.xyz, 1.0);
    out.world_pos = in.pos;
    out.normal = in.normal;
    out.uv = in.uv;
    out.color = in.color;
    out.light = in.light;
    return out;
}}

fn mc_bright(l: f32) -> f32 {{
    let f = clamp(l, 0.0, 1.0);
    return f / (4.0 - 3.0 * f);
}}

@fragment
fn fs_be(in: BeOut) -> @location(0) vec4<f32> {{
    let tex = textureSample(be_atlas, be_samp, in.uv);
    if (tex.a < 0.1) {{
        discard;
    }}
    let n = normalize(in.normal);
    let dir_shade = select(
        select(
            select(0.60, 0.80, abs(n.z) > 0.5),
            0.50,
            n.y < -0.5,
        ),
        1.00,
        n.y > 0.5,
    );
    let sky_f = clamp(cam.sun_dir.w, 0.18, 1.0);
    let sb = mc_bright(in.light.x);
    let bb = mc_bright(in.light.y);
    let sky_rgb = vec3<f32>(sky_f, sky_f, min(1.0, sky_f * 0.65 + 0.35)) * sb;
    let blk_rgb = vec3<f32>(
        bb * 1.06,
        bb * ((bb * 0.56 + 0.44) * 0.58 + 0.36),
        bb * (bb * bb * 0.50 + 0.34),
    );
    let l_srgb = clamp((sky_rgb + blk_rgb) * 0.96 + vec3<f32>(0.04), vec3<f32>(0.0), vec3<f32>(1.0));
    let inv = vec3<f32>(1.0) - l_srgb;
    let ng = vec3<f32>(1.0) - inv * inv * inv * inv;
    let boosted = mix(l_srgb, ng, 0.55);
    let light_lin = pow(boosted, vec3<f32>(2.2));
    let lit = tex.rgb * in.color.rgb * light_lin * dir_shade;
    let dist = length(in.world_pos - cam.camera_pos.xyz);
    let fog = clamp((dist - cam.fog_params.x) / max(cam.fog_params.y - cam.fog_params.x, 1.0), 0.0, 1.0);
    let out_rgb = mix(lit, cam.fog_color.rgb, fog * fog * 0.9);
    return vec4<f32>(out_rgb, 1.0);
}}
"#
    )
}

pub fn vanilla_beacon_wgsl() -> String {
    format!(
        r#"{CAM_HEADER}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(1) @binding(0) var<storage, read> beacons: array<BeaconGpu>;
@group(1) @binding(1) var beam_tex: texture_2d<f32>;
@group(1) @binding(2) var beam_samp: sampler;

struct BeaconGpu {{
    base_h: vec4<f32>,
    color_phase: vec4<f32>,
}};

struct BoxIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}};

struct BeamOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
}};

@vertex
fn vs_beacon(in: BoxIn, @builtin(instance_index) ii: u32) -> BeamOut {{
    // 2 instances per beacon: even = inner solid core (radius 0.2), odd = outer glow (radius 0.28)
    let b = beacons[ii / 2u];
    let is_outer = (ii & 1u) == 1u;
    let rad = select(0.20, 0.27, is_outer);
    let ang = cam.fog_params.z * select(1.4, -0.8, is_outer) + b.color_phase.w;
    let ca = cos(ang);
    let sa = sin(ang);
    let lx = in.pos.x * rad;
    let lz = in.pos.z * rad;
    let rx = lx * ca - lz * sa;
    let rz = lx * sa + lz * ca;
    let wy = b.base_h.y + (in.pos.y + 0.5) * b.base_h.w;
    let wp = vec3<f32>(b.base_h.x + rx, wy, b.base_h.z + rz);
    var out: BeamOut;
    out.clip = cam.view_proj * vec4<f32>(wp - cam.camera_pos.xyz, 1.0);
    out.uv = vec2<f32>(in.uv.x, (in.pos.y + 0.5) * b.base_h.w * 0.5 - cam.fog_params.z * 1.2);
    out.color = vec4<f32>(b.color_phase.rgb, select(0.92, 0.30, is_outer));
    return out;
}}

@fragment
fn fs_beacon(in: BeamOut) -> @location(0) vec4<f32> {{
    let tex = textureSample(beam_tex, beam_samp, in.uv);
    return vec4<f32>(tex.rgb * in.color.rgb * 1.25, tex.a * in.color.a);
}}
"#
    )
}

pub fn vanilla_player_skin_wgsl() -> String {
    format!(
        r#"{CAM_HEADER}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(1) @binding(0) var<storage, read> parts: array<SkinPartInst>;
@group(1) @binding(1) var skin_atlas: texture_2d<f32>;
@group(1) @binding(2) var skin_samp: sampler;

struct SkinPartInst {{
    model_0: vec4<f32>,
    model_1: vec4<f32>,
    model_2: vec4<f32>,
    model_3: vec4<f32>,
    extra: vec4<f32>, // x = skin_u_offset, y = sky_light, z = block_light, w = is_viewmodel
}};

struct SkinVertIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}};

struct SkinOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) is_vm: f32,
}};

@vertex
fn vs_skin(in: SkinVertIn, @builtin(instance_index) ii: u32) -> SkinOut {{
    let inst = parts[ii];
    let m = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    let m3 = mat3x3<f32>(inst.model_0.xyz, inst.model_1.xyz, inst.model_2.xyz);
    var out: SkinOut;
    if (inst.extra.w > 0.5) {{
        // Viewmodel pass: `m` is already full clip-space MVP (view_proj_fp * hand_model)!
        out.clip = m * vec4<f32>(in.pos, 1.0);
        out.normal = normalize(m3 * in.normal);
    }} else {{
        let wp = (m * vec4<f32>(in.pos, 1.0)).xyz;
        out.clip = cam.view_proj * vec4<f32>(wp - cam.camera_pos.xyz, 1.0);
        out.normal = normalize(m3 * in.normal);
    }}
    out.uv = vec2<f32>(in.uv.x + inst.extra.x, in.uv.y);
    out.is_vm = inst.extra.w;
    return out;
}}

@fragment
fn fs_skin(in: SkinOut) -> @location(0) vec4<f32> {{
    let tex = textureSample(skin_atlas, skin_samp, in.uv);
    if (tex.a < 0.25) {{
        discard;
    }}
    let n = normalize(in.normal);
    let shade = select(
        select(
            select(0.74, 0.88, abs(n.z) > 0.5),
            0.62,
            n.y < -0.5,
        ),
        1.00,
        n.y > 0.5,
    );
    let sky_f = clamp(cam.sun_dir.w, 0.28, 1.0);
    let vm_boost = select(sky_f, max(sky_f, 0.72), in.is_vm > 0.5);
    let rgb = tex.rgb * shade * vm_boost;
    return vec4<f32>(rgb, 1.0);
}}
"#
    )
}

pub fn vanilla_textured_box_wgsl() -> String {
    format!(
        r#"{CAM_HEADER}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(1) @binding(0) var<storage, read> boxes: array<TexBoxInst>;
@group(1) @binding(1) var tex_2d: texture_2d<f32>;
@group(1) @binding(2) var tex_samp: sampler;

struct TexBoxInst {{
    model_0: vec4<f32>,
    model_1: vec4<f32>,
    model_2: vec4<f32>,
    model_3: vec4<f32>,
    uv_rect: vec4<f32>,
    tint: vec4<f32>,
    extra: vec4<f32>, // x = is_viewmodel, y = alpha_mul, z = pad, w = pad
}};

struct BoxIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}};

struct BoxOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) tint: vec4<f32>,
    @location(3) @interpolate(flat) is_vm: f32,
}};

@vertex
fn vs_tex_box(in: BoxIn, @builtin(instance_index) ii: u32) -> BoxOut {{
    let inst = boxes[ii];
    let m = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    let m3 = mat3x3<f32>(inst.model_0.xyz, inst.model_1.xyz, inst.model_2.xyz);
    var out: BoxOut;
    if (inst.extra.x > 0.5) {{
        out.clip = m * vec4<f32>(in.pos, 1.0);
    }} else {{
        let wp = (m * vec4<f32>(in.pos, 1.0)).xyz;
        out.clip = cam.view_proj * vec4<f32>(wp - cam.camera_pos.xyz, 1.0);
    }}
    out.normal = normalize(m3 * in.normal);
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, in.uv);
    out.tint = vec4<f32>(inst.tint.rgb, inst.tint.a * inst.extra.y);
    out.is_vm = inst.extra.x;
    return out;
}}

@fragment
fn fs_tex_box(in: BoxOut) -> @location(0) vec4<f32> {{
    let tex = textureSample(tex_2d, tex_samp, in.uv);
    let a = tex.a * in.tint.a;
    if (a < 0.08) {{
        discard;
    }}
    let n = normalize(in.normal);
    let shade = select(
        select(
            select(0.68, 0.84, abs(n.z) > 0.5),
            0.55,
            n.y < -0.5,
        ),
        1.00,
        n.y > 0.5,
    );
    let sky_f = clamp(cam.sun_dir.w, 0.30, 1.0);
    let l = select(sky_f, max(sky_f, 0.78), in.is_vm > 0.5);
    return vec4<f32>(tex.rgb * in.tint.rgb * shade * l, a);
}}
"#
    )
}

fn upload_rgba_tex(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    img: &RgbaImage,
    repeat: bool,
) -> (wgpu::Texture, wgpu::TextureView, wgpu::Sampler) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: img.width.max(1),
            height: img.height.max(1),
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
        &img.pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(img.width * 4),
            rows_per_image: Some(img.height),
        },
        wgpu::Extent3d {
            width: img.width,
            height: img.height,
            depth_or_array_layers: 1,
        },
    );
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let mode = if repeat {
        wgpu::AddressMode::Repeat
    } else {
        wgpu::AddressMode::ClampToEdge
    };
    let samp = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(&format!("{label}-sampler")),
        address_mode_u: mode,
        address_mode_v: mode,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    (tex, view, samp)
}

fn build_unit_tex_cube() -> (Vec<UnitTexVert>, Vec<u32>) {
    let mut v = Vec::with_capacity(24);
    let mut i = Vec::with_capacity(36);
    let faces: [([[f32; 3]; 4], [f32; 3]); 6] = [
        ([[-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5]], [0.0, 0.0, 1.0]),
        ([[0.5, -0.5, -0.5], [-0.5, -0.5, -0.5], [-0.5, 0.5, -0.5], [0.5, 0.5, -0.5]], [0.0, 0.0, -1.0]),
        ([[0.5, -0.5, 0.5], [0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [0.5, 0.5, 0.5]], [1.0, 0.0, 0.0]),
        ([[-0.5, -0.5, -0.5], [-0.5, -0.5, 0.5], [-0.5, 0.5, 0.5], [-0.5, 0.5, -0.5]], [-1.0, 0.0, 0.0]),
        ([[-0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5]], [0.0, 1.0, 0.0]),
        ([[-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, -0.5, 0.5], [-0.5, -0.5, 0.5]], [0.0, -1.0, 0.0]),
    ];
    let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    for (pts, n) in faces {
        let base = v.len() as u32;
        for k in 0..4 {
            v.push(UnitTexVert {
                pos: pts[k],
                normal: n,
                uv: uvs[k],
            });
        }
        i.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (v, i)
}

/// GPU-side manager for all 6 authentic Vanilla Minecraft 1.20.1 visual passes.
pub struct VanillaExtrasRenderer {
    // 1. Pixel Sun & Moon Billboards
    celestial_pl: wgpu::RenderPipeline,
    celestial_bg: wgpu::BindGroup,
    _sun_tex: wgpu::Texture,
    _moon_tex: wgpu::Texture,

    // 2. 3D Extruded Fancy Clouds (`clouds.png`)
    clouds_pl: wgpu::RenderPipeline,
    clouds_vbo: wgpu::Buffer,
    clouds_ibo: wgpu::Buffer,
    clouds_idx_count: u32,

    // 3. Real Vanilla BlockEntities + Beacon Beams
    be_pl: wgpu::RenderPipeline,
    be_bgl: wgpu::BindGroupLayout,
    be_bg: Option<wgpu::BindGroup>,
    _be_atlas_tex: Option<wgpu::Texture>,
    be_vbo: Option<wgpu::Buffer>,
    be_ibo: Option<wgpu::Buffer>,
    be_idx_count: u32,

    beacon_pl: wgpu::RenderPipeline,
    beacon_bg: wgpu::BindGroup,
    beacon_inst_buf: wgpu::Buffer,
    beacon_count: u32,
    _beacon_tex: wgpu::Texture,

    // 4. 64×64 UV-Mapped Skinned Player Avatars + First-Person Right Arm
    skin_pl: wgpu::RenderPipeline,
    skin_vm_pl: wgpu::RenderPipeline,
    skin_bg: wgpu::BindGroup,
    skin_vm_bg: wgpu::BindGroup,
    skin_inst_buf: wgpu::Buffer,
    skin_vm_inst_buf: wgpu::Buffer,
    skin_vbo: wgpu::Buffer,
    skin_ibo: wgpu::Buffer,
    rig: PlayerRigMeshes,
    skin_count: usize,
    _skin_atlas_tex: wgpu::Texture,
    avatar_draws: Vec<(u32, u32, u32)>, // (idx_start, idx_count, instance_idx)

    // 5. Destroy Stage Cracks + 3D Textured Block Break Particles + Held Block Viewmodel
    box_pl: wgpu::RenderPipeline,
    box_vm_pl: wgpu::RenderPipeline,
    unit_cube_vbo: wgpu::Buffer,
    unit_cube_ibo: wgpu::Buffer,
    unit_cube_idx_count: u32,
    crack_bg: wgpu::BindGroup,
    crack_inst_buf: wgpu::Buffer,
    crack_active: bool,
    _crack_tex: wgpu::Texture,
    particle_bg: wgpu::BindGroup,
    particle_inst_buf: wgpu::Buffer,
    particle_count: u32,
    held_block_bg: wgpu::BindGroup,
    held_block_inst_buf: wgpu::Buffer,
    hand_state: FirstPersonHandState,
}

impl VanillaExtrasRenderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pack: &VanillaTexturePack,
        target_format: wgpu::TextureFormat,
        msaa_samples: u32,
        camera_only_bgl: &wgpu::BindGroupLayout,
        block_atlas_view: &wgpu::TextureView,
        block_atlas_sampler: &wgpu::Sampler,
    ) -> Self {
        let msaa = wgpu::MultisampleState {
            count: msaa_samples.max(1),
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
        let additive_blend = Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::OVER,
        });

        // 1. Sun & Moon Billboards
        let (sun_tex, sun_view, sky_samp) = upload_rgba_tex(device, queue, "mc-sun", &pack.sun, false);
        let (moon_tex, moon_view, _) = upload_rgba_tex(device, queue, "mc-moon", &pack.moon_phases, false);
        let cel_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vanilla-cel-bgl"),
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
        let celestial_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vanilla-cel-bg"),
            layout: &cel_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&sun_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&moon_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sky_samp) },
            ],
        });
        let cel_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vanilla-cel-wgsl"),
            source: wgpu::ShaderSource::Wgsl(vanilla_celestial_wgsl().into()),
        });
        let cel_pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vanilla-cel-pl-layout"),
            bind_group_layouts: &[Some(camera_only_bgl), Some(&cel_bgl)],
            immediate_size: 0,
        });
        let celestial_pl = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vanilla-celestial-pl"),
            layout: Some(&cel_pl_layout),
            vertex: wgpu::VertexState {
                module: &cel_mod,
                entry_point: Some("vs_celestial"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &cel_mod,
                entry_point: Some("fs_celestial"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: additive_blend,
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

        // 2. 3D Extruded Fancy Clouds (`clouds.png`)
        let (cverts, cidxs) = build_vanilla_3d_cloud_mesh(&pack.clouds);
        let clouds_vbo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vanilla-clouds-vbo"),
            contents: bytemuck::cast_slice(&cverts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let clouds_ibo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vanilla-clouds-ibo"),
            contents: bytemuck::cast_slice(&cidxs),
            usage: wgpu::BufferUsages::INDEX,
        });
        let clouds_idx_count = cidxs.len() as u32;
        let clouds_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vanilla-clouds-wgsl"),
            source: wgpu::ShaderSource::Wgsl(vanilla_clouds_wgsl().into()),
        });
        let clouds_pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vanilla-clouds-pl-layout"),
            bind_group_layouts: &[Some(camera_only_bgl)],
            immediate_size: 0,
        });
        let clouds_pl = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vanilla-clouds-pl"),
            layout: Some(&clouds_pl_layout),
            vertex: wgpu::VertexState {
                module: &clouds_mod,
                entry_point: Some("vs_clouds"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<CloudVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x3 },
                        wgpu::VertexAttribute { offset: 12, shader_location: 1, format: wgpu::VertexFormat::Float32x3 },
                        wgpu::VertexAttribute { offset: 24, shader_location: 2, format: wgpu::VertexFormat::Float32 },
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &clouds_mod,
                entry_point: Some("fs_clouds"),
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

        // 3. Vanilla BlockEntities + Beacon Beams
        let be_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vanilla-be-bgl"),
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
        let be_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vanilla-be-wgsl"),
            source: wgpu::ShaderSource::Wgsl(vanilla_be_wgsl().into()),
        });
        let be_pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vanilla-be-pl-layout"),
            bind_group_layouts: &[Some(camera_only_bgl), Some(&be_bgl)],
            immediate_size: 0,
        });
        let be_pl = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vanilla-be-pl"),
            layout: Some(&be_pl_layout),
            vertex: wgpu::VertexState {
                module: &be_mod,
                entry_point: Some("vs_be"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<VanillaBeVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x3 },
                        wgpu::VertexAttribute { offset: 12, shader_location: 1, format: wgpu::VertexFormat::Float32x3 },
                        wgpu::VertexAttribute { offset: 24, shader_location: 2, format: wgpu::VertexFormat::Float32x2 },
                        wgpu::VertexAttribute { offset: 32, shader_location: 3, format: wgpu::VertexFormat::Float32x4 },
                        wgpu::VertexAttribute { offset: 48, shader_location: 4, format: wgpu::VertexFormat::Float32x2 },
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &be_mod,
                entry_point: Some("fs_be"),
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

        let (unit_verts, unit_idxs) = build_unit_tex_cube();
        let unit_cube_vbo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vanilla-unit-cube-vbo"),
            contents: bytemuck::cast_slice(&unit_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let unit_cube_ibo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vanilla-unit-cube-ibo"),
            contents: bytemuck::cast_slice(&unit_idxs),
            usage: wgpu::BufferUsages::INDEX,
        });
        let unit_cube_idx_count = unit_idxs.len() as u32;
        let unit_cube_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<UnitTexVert>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x3 },
                wgpu::VertexAttribute { offset: 12, shader_location: 1, format: wgpu::VertexFormat::Float32x3 },
                wgpu::VertexAttribute { offset: 24, shader_location: 2, format: wgpu::VertexFormat::Float32x2 },
            ],
        };

        let storage_tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vanilla-storage-tex-bgl"),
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

        let (beacon_tex, beacon_view, beacon_samp) =
            upload_rgba_tex(device, queue, "mc-beacon-beam", &pack.beacon_beam, true);
        let beacon_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vanilla-beacon-ssbo"),
            size: (MAX_BEACON_INSTANCES * std::mem::size_of::<BeaconGpu>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let beacon_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vanilla-beacon-bg"),
            layout: &storage_tex_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: beacon_inst_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&beacon_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&beacon_samp) },
            ],
        });
        let beacon_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vanilla-beacon-wgsl"),
            source: wgpu::ShaderSource::Wgsl(vanilla_beacon_wgsl().into()),
        });
        let beacon_pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vanilla-beacon-pl-layout"),
            bind_group_layouts: &[Some(camera_only_bgl), Some(&storage_tex_bgl)],
            immediate_size: 0,
        });
        let beacon_pl = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vanilla-beacon-pl"),
            layout: Some(&beacon_pl_layout),
            vertex: wgpu::VertexState {
                module: &beacon_mod,
                entry_point: Some("vs_beacon"),
                buffers: &[Some(unit_cube_layout.clone())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &beacon_mod,
                entry_point: Some("fs_beacon"),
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

        // 4. 64×64 Skinned Player Rig + First-Person Right Arm
        let skin_atlas_img = pack.build_combined_player_skin_atlas();
        let skin_count = pack.player_skins.len().max(1);
        let rig = build_vanilla_player_rig_meshes(skin_count as u32);
        let (skin_atlas_tex, skin_atlas_view, skin_samp) =
            upload_rgba_tex(device, queue, "mc-player-skins", &skin_atlas_img, false);
        let skin_vbo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vanilla-skin-rig-vbo"),
            contents: bytemuck::cast_slice(&rig.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let skin_ibo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vanilla-skin-rig-ibo"),
            contents: bytemuck::cast_slice(&rig.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let skin_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vanilla-skin-parts-ssbo"),
            size: (MAX_SKIN_INSTANCES * std::mem::size_of::<SkinPartInstanceGpu>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let skin_vm_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vanilla-skin-vm-ssbo"),
            size: std::mem::size_of::<SkinPartInstanceGpu>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let skin_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vanilla-skin-bg"),
            layout: &storage_tex_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: skin_inst_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&skin_atlas_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&skin_samp) },
            ],
        });
        let skin_vm_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vanilla-skin-vm-bg"),
            layout: &storage_tex_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: skin_vm_inst_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&skin_atlas_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&skin_samp) },
            ],
        });
        let skin_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vanilla-skin-wgsl"),
            source: wgpu::ShaderSource::Wgsl(vanilla_player_skin_wgsl().into()),
        });
        let skin_vlayout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<PlayerSkinVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x3 },
                wgpu::VertexAttribute { offset: 12, shader_location: 1, format: wgpu::VertexFormat::Float32x3 },
                wgpu::VertexAttribute { offset: 24, shader_location: 2, format: wgpu::VertexFormat::Float32x2 },
            ],
        };
        let skin_pl = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vanilla-skin-world-pl"),
            layout: Some(&beacon_pl_layout),
            vertex: wgpu::VertexState {
                module: &skin_mod,
                entry_point: Some("vs_skin"),
                buffers: &[Some(skin_vlayout.clone())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &skin_mod,
                entry_point: Some("fs_skin"),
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
        let skin_vm_pl = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vanilla-skin-viewmodel-pl"),
            layout: Some(&beacon_pl_layout),
            vertex: wgpu::VertexState {
                module: &skin_mod,
                entry_point: Some("vs_skin"),
                buffers: &[Some(skin_vlayout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &skin_mod,
                entry_point: Some("fs_skin"),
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
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: msaa,
            multiview_mask: None,
            cache: None,
        });

        // 5. Destroy Stage Cracks + 3D Break Particles + First-Person Held Block
        let crack_img = pack.build_destroy_stage_atlas();
        let (crack_tex, crack_view, crack_samp) =
            upload_rgba_tex(device, queue, "mc-destroy-stages", &crack_img, false);
        let crack_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vanilla-crack-ssbo"),
            size: std::mem::size_of::<TexturedBoxInstanceGpu>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let crack_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vanilla-crack-bg"),
            layout: &storage_tex_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: crack_inst_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&crack_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&crack_samp) },
            ],
        });
        let particle_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vanilla-particles-ssbo"),
            size: (MAX_PARTICLES * std::mem::size_of::<TexturedBoxInstanceGpu>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let particle_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vanilla-particles-bg"),
            layout: &storage_tex_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: particle_inst_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(block_atlas_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(block_atlas_sampler) },
            ],
        });
        let held_block_inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vanilla-held-block-ssbo"),
            size: std::mem::size_of::<TexturedBoxInstanceGpu>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let held_block_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vanilla-held-block-bg"),
            layout: &storage_tex_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: held_block_inst_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(block_atlas_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(block_atlas_sampler) },
            ],
        });

        let box_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vanilla-tex-box-wgsl"),
            source: wgpu::ShaderSource::Wgsl(vanilla_textured_box_wgsl().into()),
        });
        let box_pl = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vanilla-tex-box-world-pl"),
            layout: Some(&beacon_pl_layout),
            vertex: wgpu::VertexState {
                module: &box_mod,
                entry_point: Some("vs_tex_box"),
                buffers: &[Some(unit_cube_layout.clone())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &box_mod,
                entry_point: Some("fs_tex_box"),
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
            depth_stencil: rev_depth_readonly,
            multisample: msaa,
            multiview_mask: None,
            cache: None,
        });
        let box_vm_pl = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vanilla-tex-box-viewmodel-pl"),
            layout: Some(&beacon_pl_layout),
            vertex: wgpu::VertexState {
                module: &box_mod,
                entry_point: Some("vs_tex_box"),
                buffers: &[Some(unit_cube_layout)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &box_mod,
                entry_point: Some("fs_tex_box"),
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
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: msaa,
            multiview_mask: None,
            cache: None,
        });

        Self {
            celestial_pl,
            celestial_bg,
            _sun_tex: sun_tex,
            _moon_tex: moon_tex,
            clouds_pl,
            clouds_vbo,
            clouds_ibo,
            clouds_idx_count,
            be_pl,
            be_bgl,
            be_bg: None,
            _be_atlas_tex: None,
            be_vbo: None,
            be_ibo: None,
            be_idx_count: 0,
            beacon_pl,
            beacon_bg,
            beacon_inst_buf,
            beacon_count: 0,
            _beacon_tex: beacon_tex,
            skin_pl,
            skin_vm_pl,
            skin_bg,
            skin_vm_bg,
            skin_inst_buf,
            skin_vm_inst_buf,
            skin_vbo,
            skin_ibo,
            rig,
            skin_count,
            _skin_atlas_tex: skin_atlas_tex,
            avatar_draws: Vec::new(),
            box_pl,
            box_vm_pl,
            unit_cube_vbo,
            unit_cube_ibo,
            unit_cube_idx_count,
            crack_bg,
            crack_inst_buf,
            crack_active: false,
            _crack_tex: crack_tex,
            particle_bg,
            particle_inst_buf,
            particle_count: 0,
            held_block_bg,
            held_block_inst_buf,
            hand_state: FirstPersonHandState::default(),
        }
    }

    /// Upload extracted real Vanilla BlockEntities (`chest`, `bed`, `sign`, `banner`, `beacon`, `decorated_pot`).
    pub fn upload_block_entities(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &VanillaBlockEntityScene,
    ) {
        let (tex, view, samp) = upload_rgba_tex(device, queue, "mc-be-atlas", &scene.atlas, false);
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vanilla-be-bg"),
            layout: &self.be_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&samp) },
            ],
        });
        self._be_atlas_tex = Some(tex);
        self.be_bg = Some(bg);

        if !scene.vertices.is_empty() && !scene.indices.is_empty() {
            self.be_vbo = Some(device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("vanilla-be-vbo"),
                contents: bytemuck::cast_slice(&scene.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }));
            self.be_ibo = Some(device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("vanilla-be-ibo"),
                contents: bytemuck::cast_slice(&scene.indices),
                usage: wgpu::BufferUsages::INDEX,
            }));
            self.be_idx_count = scene.indices.len() as u32;
        } else {
            self.be_vbo = None;
            self.be_ibo = None;
            self.be_idx_count = 0;
        }

        let beacons_gpu: Vec<BeaconGpu> = scene
            .beacons
            .iter()
            .take(MAX_BEACON_INSTANCES)
            .enumerate()
            .map(|(i, b): (usize, &BeaconBeamInstance)| BeaconGpu {
                base_h: [b.pos[0] as f32 + 0.5, b.pos[1] as f32 + 0.85, b.pos[2] as f32 + 0.5, b.height],
                color_phase: [b.color[0], b.color[1], b.color[2], (i as f32) * 0.73],
            })
            .collect();
        if !beacons_gpu.is_empty() {
            queue.write_buffer(&self.beacon_inst_buf, 0, bytemuck::cast_slice(&beacons_gpu));
        }
        self.beacon_count = beacons_gpu.len() as u32;
    }

    /// Update 64×64 UV-mapped articulated Vanilla Player Skins for all remote multiplayer peers.
    pub fn set_skinned_avatars(
        &mut self,
        queue: &wgpu::Queue,
        avatars: &[RemoteAvatarPose],
        pack: &VanillaTexturePack,
    ) {
        self.avatar_draws.clear();
        let mut insts: Vec<SkinPartInstanceGpu> = Vec::with_capacity(avatars.len() * 6);
        let scale_px = (1.0f32 / 16.0) * 0.9375;

        for av in avatars {
            if insts.len() + 6 > MAX_SKIN_INSTANCES {
                break;
            }
            let skin_idx = pack.skin_index_for_username(&av.username);
            let skin_u_off = skin_idx as f32 / self.skin_count as f32;
            let yaw_rad = -av.yaw_deg.to_radians();
            let pitch_rad = av.pitch_deg.to_radians().clamp(-1.3, 1.3);
            let rot_body = Quat::from_rotation_y(yaw_rad);
            let swing = av.walk_phase.sin() * 0.65;
            let feet = av.pos;

            let push_part = |insts: &mut Vec<SkinPartInstanceGpu>,
                             draws: &mut Vec<(u32, u32, u32)>,
                             range: frankrail_vanilla_assets::RigPartRange,
                             local_pivot_px: Vec3,
                             local_rot: Quat| {
                let idx = insts.len() as u32;
                let pivot_world = feet + rot_body * (local_pivot_px * scale_px);
                let m = Mat4::from_rotation_translation(rot_body * local_rot, pivot_world);
                insts.push(SkinPartInstanceGpu {
                    model: m.to_cols_array_2d(),
                    meta: [skin_u_off, 1.0, 0.0, 0.0],
                });
                draws.push((range.index_start, range.index_count, idx));
            };

            // Vanilla HumanoidModel pivot heights from feet (total 32 px):
            // Legs hip @ 12 px; Torso top @ 24 px; Arms shoulder @ 22 px; Head neck @ 24 px
            push_part(&mut insts, &mut self.avatar_draws, self.rig.head, Vec3::new(0.0, 24.0, 0.0), Quat::from_rotation_x(pitch_rad));
            push_part(&mut insts, &mut self.avatar_draws, self.rig.torso, Vec3::new(0.0, 24.0, 0.0), Quat::IDENTITY);
            push_part(&mut insts, &mut self.avatar_draws, self.rig.left_arm, Vec3::new(6.0, 22.0, 0.0), Quat::from_rotation_x(-swing));
            push_part(&mut insts, &mut self.avatar_draws, self.rig.right_arm, Vec3::new(-6.0, 22.0, 0.0), Quat::from_rotation_x(swing));
            push_part(&mut insts, &mut self.avatar_draws, self.rig.left_leg, Vec3::new(2.0, 12.0, 0.0), Quat::from_rotation_x(swing));
            push_part(&mut insts, &mut self.avatar_draws, self.rig.right_leg, Vec3::new(-2.0, 12.0, 0.0), Quat::from_rotation_x(-swing));
        }

        if !insts.is_empty() {
            queue.write_buffer(&self.skin_inst_buf, 0, bytemuck::cast_slice(&insts));
        }
    }

    pub fn set_break_crack(&mut self, queue: &wgpu::Queue, crack: Option<BreakCrackState>) {
        if let Some(c) = crack {
            let stage = c.stage.min(9) as f32;
            let mn = Vec3::from_array(c.aabb.0);
            let mx = Vec3::from_array(c.aabb.1);
            let center = (mn + mx) * 0.5;
            let size = (mx - mn) + Vec3::splat(0.008);
            let m = Mat4::from_scale_rotation_translation(size, Quat::IDENTITY, center);
            let inst = TexturedBoxInstanceGpu {
                model: m.to_cols_array_2d(),
                uv_rect: [stage * 0.1, 0.0, (stage + 1.0) * 0.1, 1.0],
                tint: [1.0, 1.0, 1.0, 1.0],
                meta: [0.0, 0.88, 0.0, 0.0],
            };
            queue.write_buffer(&self.crack_inst_buf, 0, bytemuck::bytes_of(&inst));
            self.crack_active = true;
        } else {
            self.crack_active = false;
        }
    }

    pub fn set_particles(&mut self, queue: &wgpu::Queue, particles: &[BlockParticle]) {
        let gpu: Vec<TexturedBoxInstanceGpu> = particles
            .iter()
            .take(MAX_PARTICLES)
            .map(|p| {
                let m = Mat4::from_scale_rotation_translation(
                    Vec3::splat(p.scale),
                    Quat::from_rotation_y(p.age * 5.0),
                    p.pos,
                );
                TexturedBoxInstanceGpu {
                    model: m.to_cols_array_2d(),
                    uv_rect: p.uv_rect,
                    tint: p.tint,
                    meta: [0.0, 1.0, 0.0, 0.0],
                }
            })
            .collect();
        if !gpu.is_empty() {
            queue.write_buffer(&self.particle_inst_buf, 0, bytemuck::cast_slice(&gpu));
        }
        self.particle_count = gpu.len() as u32;
    }

    pub fn set_first_person_hand(
        &mut self,
        queue: &wgpu::Queue,
        state: FirstPersonHandState,
        aspect: f32,
    ) {
        self.hand_state = state;
        if state.hidden {
            return;
        }

        // Standard right-handed perspective for first-person viewmodel (FOV 70°, near=0.05, far=10.0)
        let proj = Mat4::perspective_rh(70.0f32.to_radians(), aspect.max(0.5), 0.05, 10.0);

        let bob_x = state.walk_bob_phase.cos() * 0.032 * state.walk_bob_amp;
        let bob_y = (state.walk_bob_phase * 2.0).cos().abs() * -0.028 * state.walk_bob_amp;
        let equip_dip = (1.0 - state.equip_progress.clamp(0.0, 1.0)) * -0.45;
        let sw = (state.swing_progress.clamp(0.0, 1.0) * std::f32::consts::PI).sin();
        let sw_sqrt = (state.swing_progress.clamp(0.0, 1.0).sqrt() * std::f32::consts::PI).sin();

        if let Some(uv) = state.held_block_uv {
            // Authentic Vanilla Minecraft first-person held block pose (lower-right, 45° isometric angle!)
            let pos = Vec3::new(
                0.56 + bob_x - sw_sqrt * 0.30,
                -0.52 + bob_y + equip_dip + sw * 0.14,
                -0.86 - sw_sqrt * 0.22,
            );
            let rot = Quat::from_euler(
                glam::EulerRot::YXZ,
                45.0f32.to_radians() - sw * 0.55,
                -10.0f32.to_radians() - sw_sqrt * 0.85,
                sw * 0.35,
            );
            let m = proj * Mat4::from_scale_rotation_translation(Vec3::splat(0.40), rot, pos);
            let inst = TexturedBoxInstanceGpu {
                model: m.to_cols_array_2d(),
                uv_rect: uv,
                tint: state.held_block_tint,
                meta: [1.0, 1.0, 0.0, 0.0],
            };
            queue.write_buffer(&self.held_block_inst_buf, 0, bytemuck::bytes_of(&inst));
        } else {
            // Authentic Vanilla Minecraft first-person Steve right arm (`ItemInHandRenderer.renderPlayerArm`)
            // Arm extends diagonally forward-left from the bottom-right corner with cyan sleeve at the corner!
            let pos = Vec3::new(
                0.76 + bob_x - sw_sqrt * 0.30,
                -0.66 + bob_y + equip_dip + sw * 0.20,
                -0.82 - sw_sqrt * 0.16,
            );
            let rot = Quat::from_euler(
                glam::EulerRot::YXZ,
                -42.0f32.to_radians() + sw * 0.45,
                -62.0f32.to_radians() - sw_sqrt * 0.55,
                28.0f32.to_radians() - sw * 0.35,
            );
            let m = proj * Mat4::from_scale_rotation_translation(Vec3::splat(1.15), rot, pos);
            let inst = SkinPartInstanceGpu {
                model: m.to_cols_array_2d(),
                meta: [0.0, 1.0, 0.0, 1.0],
            };
            queue.write_buffer(&self.skin_vm_inst_buf, 0, bytemuck::bytes_of(&inst));
        }
    }

    pub fn draw_celestial<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        camera_only_bg: &'a wgpu::BindGroup,
        draw_calls: &mut u32,
        total_triangles: &mut u64,
    ) {
        pass.set_pipeline(&self.celestial_pl);
        pass.set_bind_group(0, camera_only_bg, &[]);
        pass.set_bind_group(1, &self.celestial_bg, &[]);
        pass.draw(0..6, 0..1);
        *draw_calls += 1;
        *total_triangles += 2;
    }

    pub fn draw_opaque_extras<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        camera_only_bg: &'a wgpu::BindGroup,
        draw_calls: &mut u32,
        total_triangles: &mut u64,
    ) {
        // 1. Real Vanilla BlockEntities (chests, beds, signs, hanging signs, banners, decorated pots)
        if self.be_idx_count > 0
            && let (Some(bg), Some(vbo), Some(ibo)) = (&self.be_bg, &self.be_vbo, &self.be_ibo)
        {
            pass.set_pipeline(&self.be_pl);
            pass.set_bind_group(0, camera_only_bg, &[]);
            pass.set_bind_group(1, bg, &[]);
            pass.set_vertex_buffer(0, vbo.slice(..));
            pass.set_index_buffer(ibo.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.be_idx_count, 0, 0..1);
            *draw_calls += 1;
            *total_triangles += (self.be_idx_count / 3) as u64;
        }

        // 2. 64×64 UV-Mapped Vanilla Skinned Remote Player Avatars!
        if !self.avatar_draws.is_empty() {
            pass.set_pipeline(&self.skin_pl);
            pass.set_bind_group(0, camera_only_bg, &[]);
            pass.set_bind_group(1, &self.skin_bg, &[]);
            pass.set_vertex_buffer(0, self.skin_vbo.slice(..));
            pass.set_index_buffer(self.skin_ibo.slice(..), wgpu::IndexFormat::Uint32);
            for &(start, count, inst_idx) in &self.avatar_draws {
                pass.draw_indexed(start..(start + count), 0, inst_idx..(inst_idx + 1));
                *draw_calls += 1;
                *total_triangles += (count / 3) as u64;
            }
        }
    }

    pub fn draw_translucent_extras<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        camera_only_bg: &'a wgpu::BindGroup,
        draw_clouds: bool,
        draw_calls: &mut u32,
        total_triangles: &mut u64,
    ) {
        // 1. Authentic 3D Extruded Minecraft Fancy Clouds (`clouds.png` @ Y=192)
        if draw_clouds && self.clouds_idx_count > 0 {
            pass.set_pipeline(&self.clouds_pl);
            pass.set_bind_group(0, camera_only_bg, &[]);
            pass.set_vertex_buffer(0, self.clouds_vbo.slice(..));
            pass.set_index_buffer(self.clouds_ibo.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.clouds_idx_count, 0, 0..1);
            *draw_calls += 1;
            *total_triangles += (self.clouds_idx_count / 3) as u64;
        }

        // 2. Animated Rotating Beacon Beams (inner core + outer glow)
        if self.beacon_count > 0 {
            pass.set_pipeline(&self.beacon_pl);
            pass.set_bind_group(0, camera_only_bg, &[]);
            pass.set_bind_group(1, &self.beacon_bg, &[]);
            pass.set_vertex_buffer(0, self.unit_cube_vbo.slice(..));
            pass.set_index_buffer(self.unit_cube_ibo.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.unit_cube_idx_count, 0, 0..(self.beacon_count * 2));
            *draw_calls += 1;
            *total_triangles += ((self.unit_cube_idx_count / 3) as u64) * (self.beacon_count as u64 * 2);
        }

        // 3. 10-Stage Mining Crack Overlay (`destroy_stage_0..9.png`)
        if self.crack_active {
            pass.set_pipeline(&self.box_pl);
            pass.set_bind_group(0, camera_only_bg, &[]);
            pass.set_bind_group(1, &self.crack_bg, &[]);
            pass.set_vertex_buffer(0, self.unit_cube_vbo.slice(..));
            pass.set_index_buffer(self.unit_cube_ibo.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.unit_cube_idx_count, 0, 0..1);
            *draw_calls += 1;
            *total_triangles += (self.unit_cube_idx_count / 3) as u64;
        }

        // 4. 3D Textured Block Break Particles
        if self.particle_count > 0 {
            pass.set_pipeline(&self.box_pl);
            pass.set_bind_group(0, camera_only_bg, &[]);
            pass.set_bind_group(1, &self.particle_bg, &[]);
            pass.set_vertex_buffer(0, self.unit_cube_vbo.slice(..));
            pass.set_index_buffer(self.unit_cube_ibo.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.unit_cube_idx_count, 0, 0..self.particle_count);
            *draw_calls += 1;
            *total_triangles += ((self.unit_cube_idx_count / 3) as u64) * (self.particle_count as u64);
        }
    }

    /// Record the depth-cleared First-Person 3D Steve Right Arm or Held Textured Block pass!
    pub fn draw_first_person_hand<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        camera_only_bg: &'a wgpu::BindGroup,
        draw_calls: &mut u32,
        total_triangles: &mut u64,
    ) {
        if self.hand_state.hidden {
            return;
        }
        if self.hand_state.held_block_uv.is_some() {
            pass.set_pipeline(&self.box_vm_pl);
            pass.set_bind_group(0, camera_only_bg, &[]);
            pass.set_bind_group(1, &self.held_block_bg, &[]);
            pass.set_vertex_buffer(0, self.unit_cube_vbo.slice(..));
            pass.set_index_buffer(self.unit_cube_ibo.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.unit_cube_idx_count, 0, 0..1);
            *draw_calls += 1;
            *total_triangles += (self.unit_cube_idx_count / 3) as u64;
        } else {
            pass.set_pipeline(&self.skin_vm_pl);
            pass.set_bind_group(0, camera_only_bg, &[]);
            pass.set_bind_group(1, &self.skin_vm_bg, &[]);
            pass.set_vertex_buffer(0, self.skin_vbo.slice(..));
            pass.set_index_buffer(self.skin_ibo.slice(..), wgpu::IndexFormat::Uint32);
            let r = self.rig.right_arm;
            pass.draw_indexed(r.index_start..(r.index_start + r.index_count), 0, 0..1);
            *draw_calls += 1;
            *total_triangles += (r.index_count / 3) as u64;
        }
    }
}
