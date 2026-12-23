//! AAA WGSL Shader Suite for Track A (`wgpu 31.0.1`, Horizon Reversed-Z Depth32Float compatible):
//! - `SHADOW_WORLD_WGSL` & `SHADOW_VEHICLE_WGSL`: 2048x2048 texel-snapped directional shadow map
//!   (opaque + cutout alpha-tested + animated 3D `.bbmodel`/`.obj` trains!)
//! - `SKY_WGSL`: Procedural 3D Rayleigh/Mie Sky Dome + Sun/Halo + Moon/Twinkling Stars + Layered Clouds
//! - `WORLD_VOXEL_WGSL`: Real Baked JSON Block Models (Opaque/Cutout/Translucent) + 9-tap PCF Shadows
//!   + 4-corner Smooth Voxel AO + 1.20.1 SkyLight/BlockLight + Biome Tints + Emissive + Escalator Shimmer
//! - `WATER_WGSL`: Animated Dual-Octave Wave Normals + Schlick Fresnel Sky Reflection + Sun Sparkle + Depth Tint
//! - `RAIL_RIBBON_WGSL`: Static GPU-Driven 12,468-Rail Ribbon Pass with PCF Shadows & Metallic Railhead Specular
//! - `VEHICLE_WGSL`: Real 3D `.bbmodel`/`.obj` Instanced Trains (`VEHICLE_PART_FLAGS_WGSL` animated sliding/plug
//!   doors, condition culling, HDR headlights/taillights/interiors, translucent windows, PCF shadows)
//! - `DOOR_PROP_WGSL`: Synchronized Textured Sliding APG/PSD/Lift Doors using authentic MTR JAR textures
//! - `INSTANCED_TRANSIT_WGSL`: 237 Transparent Lift Cabins & Horizon-hook Transit Props with PCF Shadows
//! - `SIGNAGE_WGSL`: `D2Array` Dynamic MTR/JCM Signage Pass (Railway Signs, Route Maps, Live PIDS, etc.)
//! - `POST_PROCESS_WGSL`: Soft-Knee HDR Bloom Extract, Separable 9-Tap Gaussian Blur & ACES Filmic Tonemapping
//! - `SCALED_COMPOSITE_WGSL`: Horizon `ScaledComposite` & Premultiplied-Alpha HUD Overlay Blit

/// Shared `CameraUniform` + 9-tap Rotated Poisson PCF Shadow Sampling WGSL header.
const CAMERA_UNIFORM_STRUCT: &str = r#"
struct CameraUniform {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,    // xyz = camera world pos, w = underwater [0 or 1]
    shadow_origin: vec4<f32>, // xyz = snapped shadow center world pos, w = shadow_enabled [0 or 1]
    sun_dir: vec4<f32>,       // xyz = normalized sun/moon dir, w = sky_light_factor
    sun_color: vec4<f32>,     // xyz = HDR direct light RGB, w = shadow_strength
    fog_color: vec4<f32>,     // linear rgb + alpha
    fog_params: vec4<f32>,    // x = fog_start, y = fog_end, z = time_sec, w = encode_srgb
    sky_horizon: vec4<f32>,   // linear rgb
    sky_zenith: vec4<f32>,    // linear rgb
    post_params: vec4<f32>,   // x = exposure, y = bloom_intensity, z = star_vis, w = sun_disc_mode
};
"#;

const COMMON_SHADOW_AND_HELPERS: &str = r#"
fn is_vanilla_mode() -> bool {
    return abs(cam.post_params.w) >= 1.5;
}

fn mc_bright_curve(l: f32) -> f32 {
    let f = clamp(l, 0.0, 1.0);
    return f / (4.0 - 3.0 * f);
}

/// Exact Vanilla Minecraft 1.20.1 `LightTexture.updateLightTexture` formula (returned in linear RGB).
fn mc_vanilla_light(sky_l: f32, blk_l: f32, sky_f: f32) -> vec3<f32> {
    let sb = mc_bright_curve(sky_l);
    let bb = mc_bright_curve(blk_l);
    let sky_tint = vec3<f32>(sky_f, sky_f, min(1.0, sky_f * 0.65 + 0.35));
    let sky_rgb = sky_tint * sb;
    let blk_rgb = vec3<f32>(
        bb * 1.06,
        bb * ((bb * 0.56 + 0.44) * 0.58 + 0.36),
        bb * (bb * bb * 0.50 + 0.34),
    );
    let l_srgb = clamp((sky_rgb + blk_rgb) * 0.96 + vec3<f32>(0.03), vec3<f32>(0.0), vec3<f32>(1.0));
    let inv = vec3<f32>(1.0) - l_srgb;
    let ng = vec3<f32>(1.0) - inv * inv * inv * inv;
    let boosted = mix(l_srgb, ng, 0.55);
    return pow(boosted, vec3<f32>(2.2));
}

fn maybe_encode_srgb(rgb: vec3<f32>) -> vec3<f32> {
    if (cam.fog_params.w > 0.5) {
        return pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    }
    return rgb;
}

fn sample_shadow_pcf(world_pos: vec3<f32>, normal: vec3<f32>) -> f32 {
    if (cam.shadow_origin.w < 0.5) {
        return 1.0;
    }
    let ldir = normalize(cam.sun_dir.xyz);
    let ndl = clamp(dot(normal, ldir), 0.0, 1.0);
    // Normal-offset bias removes acne on sloped/curved surfaces without peter-panning
    let bias_n = mix(0.11, 0.045, ndl);
    let sp = world_pos + normal * bias_n - cam.shadow_origin.xyz;
    let lp = cam.light_view_proj * vec4<f32>(sp, 1.0);
    let uv = vec2<f32>(lp.x * 0.5 + 0.5, 0.5 - lp.y * 0.5);
    let depth = lp.z - 0.00055;

    let in_bounds = uv.x > 0.002 && uv.x < 0.998 && uv.y > 0.002 && uv.y < 0.998 && depth > 0.0 && depth < 0.999;
    let safe_uv = clamp(uv, vec2<f32>(0.002), vec2<f32>(0.998));
    let safe_depth = clamp(depth, 0.0001, 0.9999);

    // 9-tap rotated Poisson / 3x3 PCF kernel (soft natural penumbra!)
    let texel = 1.65 / 2048.0;
    let angle = fract(sin(dot(floor(world_pos.xz * 4.0), vec2<f32>(12.9898, 78.233))) * 43758.5453) * 6.2831853;
    let ca = cos(angle);
    let sa = sin(angle);
    let rot = mat2x2<f32>(vec2<f32>(ca, sa), vec2<f32>(-sa, ca));

    let taps = array<vec2<f32>, 9>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.85, 0.25),
        vec2<f32>(-0.85, -0.25),
        vec2<f32>(-0.25, 0.85),
        vec2<f32>(0.25, -0.85),
        vec2<f32>(0.65, -0.65),
        vec2<f32>(-0.65, 0.65),
        vec2<f32>(0.58, 0.68),
        vec2<f32>(-0.58, -0.68),
    );

    var acc = 0.0;
    for (var i = 0u; i < 9u; i = i + 1u) {
        let off = (rot * taps[i]) * texel;
        acc += textureSampleCompare(shadow_tex, shadow_sampler, safe_uv + off, safe_depth);
    }
    let raw = acc / 9.0;

    // Smooth fade out near shadow map border so there is never a hard cutoff edge
    let edge = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
    let fade = smoothstep(0.0, 0.08, edge);
    let shadow_val = mix(1.0, raw, fade);
    return select(1.0, shadow_val, in_bounds);
}

fn apply_distance_fog(lit: vec3<f32>, world_pos: vec3<f32>, fog_scale: f32) -> vec3<f32> {
    let dist = length(world_pos - cam.camera_pos.xyz);
    if (cam.camera_pos.w > 0.5) {
        let uw = 1.0 - exp(-dist * 0.045);
        return mix(lit, vec3<f32>(0.04, 0.18, 0.34), clamp(uw, 0.0, 0.92));
    }
    let f = clamp((dist - cam.fog_params.x) / max(cam.fog_params.y - cam.fog_params.x, 1.0), 0.0, 1.0);
    let smooth_f = f * f * (3.0 - 2.0 * f);
    return mix(lit, cam.fog_color.rgb, clamp(smooth_f * fog_scale, 0.0, 1.0));
}
"#;

/// Pass 0: Shadow Map Depth Pass for World Voxels (Opaque + Alpha-Tested Cutout!).
pub fn shadow_world_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(1) @binding(0) var block_atlas_tex: texture_2d<f32>;
@group(1) @binding(1) var block_atlas_sampler: sampler;

struct ShadowVertIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) light_ao: vec4<f32>,
    @location(5) flags: u32,
}};

struct ShadowOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
}};

@vertex
fn vs_shadow_world(in: ShadowVertIn) -> ShadowOut {{
    var out: ShadowOut;
    let rel = in.pos - cam.shadow_origin.xyz;
    out.clip = cam.light_view_proj * vec4<f32>(rel, 1.0);
    out.uv = in.uv;
    return out;
}}

@fragment
fn fs_shadow_cutout(in: ShadowOut) {{
    let a = textureSample(block_atlas_tex, block_atlas_sampler, in.uv).a;
    if (a < 0.45) {{
        discard;
    }}
}}
"#
    )
}

/// Pass 0b: Shadow Map Depth Pass for Real 3D `.bbmodel`/`.obj` Vehicles (with Animated Doors!).
pub fn shadow_vehicle_wgsl() -> String {
    let vflags = frankrail_vehicle_models::VEHICLE_PART_FLAGS_WGSL;
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;

{vflags}

struct VehicleInstance {{
    model_0: vec4<f32>,
    model_1: vec4<f32>,
    model_2: vec4<f32>,
    model_3: vec4<f32>,
    anim: vec4<f32>, // x = door_open_left, y = door_open_right, z = inst_flags_bits, w = tint_strength
    tint: vec4<f32>,
}};
@group(1) @binding(0) var<storage, read> instances: array<VehicleInstance>;

struct VehicleVertIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) part_flags: u32,
}};

fn vehicle_part_visible(part_flags: u32, inst_flags: u32, door_open: f32) -> bool {{
    let cond = (part_flags >> 24u) & 15u;
    let is_rev = (inst_flags & 1u) != 0u;
    let is_depot = (inst_flags & 2u) != 0u;
    let at_depot_also = (part_flags & 536870912u) != 0u;
    if (cond == 1u) {{
        return (!is_depot && !is_rev) || (is_depot && at_depot_also);
    }}
    if (cond == 2u) {{
        return !is_depot && is_rev;
    }}
    if (cond == 3u) {{
        return is_depot;
    }}
    if (cond == 4u) {{
        return door_open <= 0.05;
    }}
    if (cond == 5u) {{
        return door_open > 0.05;
    }}
    return true;
}}

@vertex
fn vs_shadow_vehicle(in: VehicleVertIn, @builtin(instance_index) ii: u32) -> @builtin(position) vec4<f32> {{
    let inst = instances[ii];
    let inst_flags = u32(inst.anim.z + 0.5);
    let max_door = max(inst.anim.x, inst.anim.y);
    if (!vehicle_part_visible(in.part_flags, inst_flags, max_door)) {{
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }}
    let door_off = vehicle_door_offset(in.part_flags, inst.anim.x, inst.anim.y);
    let local_p = in.pos + door_off;
    let model = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    let world_p = (model * vec4<f32>(local_p, 1.0)).xyz;
    return cam.light_view_proj * vec4<f32>(world_p - cam.shadow_origin.xyz, 1.0);
}}
"#
    )
}

/// Pass 1a: Procedural 3D Atmospheric Sky Dome + Sun/Halo + Moon/Stars + Drifting Clouds.
pub fn sky_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;

struct SkyOut {{
    @builtin(position) pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}};

fn hash21(p: vec2<f32>) -> f32 {{
    let p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    let d = dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * d);
}}

fn hash31(p: vec3<f32>) -> f32 {{
    var q = fract(p * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}}

fn value_noise2(p: vec2<f32>) -> f32 {{
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(i + vec2<f32>(0.0, 0.0)), hash21(i + vec2<f32>(1.0, 0.0)), u.x),
        mix(hash21(i + vec2<f32>(0.0, 1.0)), hash21(i + vec2<f32>(1.0, 1.0)), u.x),
        u.y,
    );
}}

fn fbm_clouds(p: vec2<f32>) -> f32 {{
    var v = 0.0;
    var a = 0.55;
    var q = p;
    for (var i = 0; i < 4; i = i + 1) {{
        v += a * value_noise2(q);
        q = q * 2.07 + vec2<f32>(17.3, 9.1);
        a *= 0.48;
    }}
    return v;
}}

@vertex
fn vs_sky(@builtin(vertex_index) vi: u32) -> SkyOut {{
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pts[vi];
    var out: SkyOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.ndc = p;
    return out;
}}

@fragment
fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {{
    // Reconstruct exact 3D world view ray from reversed-Z inv_view_proj
    let wp4 = cam.inv_view_proj * vec4<f32>(in.ndc.x, in.ndc.y, 0.5, 1.0);
    let rd = normalize(wp4.xyz / max(abs(wp4.w), 1e-5));

    if (cam.camera_pos.w > 0.5) {{
        let uw = mix(vec3<f32>(0.02, 0.12, 0.24), vec3<f32>(0.08, 0.30, 0.46), clamp(rd.y * 0.5 + 0.5, 0.0, 1.0));
        return vec4<f32>(uw, 1.0);
    }}

    let up = clamp(rd.y, 0.0, 1.0);
    let ldir = normalize(cam.sun_dir.xyz);
    let cos_sun = dot(rd, ldir);
    let sky_factor = clamp(cam.sun_dir.w, 0.08, 1.0);
    let vanilla = abs(cam.post_params.w) >= 1.5;

    if (vanilla) {{
        // Exact Vanilla Minecraft 1.20.1 Overworld Sky: crisp `#78A7FF` zenith -> `#C0D8FF` horizon
        // (Sun/Moon pixel quads and 3D extruded `clouds.png` Fancy Clouds render in dedicated passes!)
        var sky = mix(cam.sky_horizon.rgb, cam.sky_zenith.rgb, pow(up, 0.45));
        if (rd.y < 0.0) {{
            sky = mix(cam.fog_color.rgb, cam.fog_color.rgb * 0.78, clamp(-rd.y * 3.0, 0.0, 1.0));
        }}
        // Warm sunset horizon glow band near sun azimuth (matches Minecraft `getSunriseColor`)
        let is_sunset = sky_factor > 0.25 && sky_factor < 0.75;
        if (is_sunset) {{
            let sun_az = max(dot(normalize(vec3<f32>(rd.x, 0.0, rd.z) + vec3<f32>(1e-4)), normalize(vec3<f32>(ldir.x, 0.0, ldir.z) + vec3<f32>(1e-4))), 0.0);
            let band = exp(-abs(rd.y) * 5.5) * pow(sun_az, 2.0);
            sky = mix(sky, vec3<f32>(0.92, 0.34, 0.14), clamp(band * 0.75, 0.0, 0.85));
        }}
        // Crisp square pixel stars at night (matching `LevelRenderer.createStars`)
        let star_vis = cam.post_params.z;
        if (star_vis > 0.05 && rd.y > 0.02) {{
            let grid = floor(rd * 190.0);
            let h = hash31(grid);
            if (h > 0.9942) {{
                sky += vec3<f32>(0.85, 0.88, 1.0) * star_vis * smoothstep(0.02, 0.18, rd.y);
            }}
        }}
        return vec4<f32>(sky, 1.0);
    }}

    // Rayleigh zenith-to-horizon gradient (Shaders Mode)
    var sky = mix(cam.sky_horizon.rgb, cam.sky_zenith.rgb, pow(up, 0.52));
    // Soft haze band right at horizon matching distance fog
    let hor_band = exp(-abs(rd.y) * 9.0);
    sky = mix(sky, cam.fog_color.rgb * 1.06, hor_band * 0.45);
    // Below horizon blends smoothly into fog color
    if (rd.y < 0.0) {{
        sky = mix(cam.fog_color.rgb, cam.fog_color.rgb * 0.72, clamp(-rd.y * 2.5, 0.0, 1.0));
    }}

    // Mie forward scattering + crisp Sun or Moon disc
    if (cam.post_params.w > 0.0) {{
        // Daytime / Sunset Sun + warm corona
        let mie_wide = pow(max(cos_sun, 0.0), 5.0) * 0.18;
        let mie_tight = pow(max(cos_sun, 0.0), 42.0) * 0.62;
        let sun_disc = smoothstep(0.9987, 0.99935, cos_sun) * 3.8;
        sky += cam.sun_color.rgb * (mie_wide + mie_tight + sun_disc) * smoothstep(-0.08, 0.06, rd.y);
    }} else {{
        // Night Moon + silver-blue halo
        let moon_halo = pow(max(cos_sun, 0.0), 28.0) * 0.25;
        let moon_disc = smoothstep(0.9986, 0.9992, cos_sun) * 2.2;
        sky += vec3<f32>(0.78, 0.86, 1.0) * (moon_halo + moon_disc) * smoothstep(-0.05, 0.05, rd.y);
    }}

    // Crisp twinkling procedural stars at night / twilight
    let star_vis = cam.post_params.z;
    if (star_vis > 0.01 && rd.y > 0.02) {{
        let grid = floor(rd * 260.0);
        let h = hash31(grid);
        if (h > 0.9935) {{
            let cell_center = normalize(grid + vec3<f32>(0.5));
            let d = length(rd - cell_center) * 260.0;
            let spot = smoothstep(0.32, 0.04, d);
            let twinkle = 0.68 + 0.32 * sin(cam.fog_params.z * (1.8 + fract(h * 19.0) * 3.2) + h * 113.0);
            let temp = fract(h * 73.1);
            let star_col = mix(vec3<f32>(0.78, 0.86, 1.0), vec3<f32>(1.0, 0.92, 0.78), temp);
            sky += star_col * spot * twinkle * star_vis * smoothstep(0.02, 0.25, rd.y) * 1.45;
        }}
    }}

    // Drifting layered Minecraft-meets-volumetric clouds overhead
    if (rd.y > 0.025) {{
        let cloud_alt = 196.0;
        let t = (cloud_alt - cam.camera_pos.y) / rd.y;
        if (t > 0.0 && t < 3200.0) {{
            let hit_xz = cam.camera_pos.xz + rd.xz * t;
            let drift = vec2<f32>(cam.fog_params.z * 1.4, cam.fog_params.z * 0.45);
            // Soft cumulus layer blended with subtle blocky Minecraft silhouette
            let p_soft = (hit_xz + drift) * 0.0055;
            let p_block = floor((hit_xz + drift) / 14.0) * 0.14;
            let n_soft = fbm_clouds(p_soft);
            let n_block = value_noise2(p_block);
            let density = smoothstep(0.50, 0.76, mix(n_soft, n_block, 0.28));

            // Self-shadowing directional cloud highlight (bright tops toward sun, soft cool undersides)
            let p_lit = p_soft + normalize(ldir.xz + vec2<f32>(0.001)) * 0.045;
            let shadow_sample = fbm_clouds(p_lit);
            let sun_lit = clamp(1.0 - (shadow_sample - n_soft) * 2.8, 0.25, 1.0);

            let cloud_dark = mix(cam.sky_zenith.rgb * 0.85, cam.sky_horizon.rgb * 0.88, 0.6);
            let cloud_bright = mix(vec3<f32>(0.96, 0.97, 1.0), cam.sun_color.rgb * 0.95, 0.48) * max(sky_factor, 0.14);
            let cloud_rgb = mix(cloud_dark, cloud_bright, sun_lit);

            let dist_fade = exp(-t * 0.00055) * smoothstep(0.025, 0.16, rd.y);
            let alpha = density * dist_fade * 0.82;
            sky = mix(sky, cloud_rgb, alpha);
        }}
    }}

    return vec4<f32>(sky, 1.0);
}}
"#
    )
}

/// Pass 1b: Real Baked JSON Block Models (Opaque + Cutout + Translucent) with 9-tap PCF Shadows,
/// Smooth Voxel AO, Real 1.20.1 SkyLight/BlockLight, Biome Tints, Emissive Glow & Escalator Shimmer.
pub fn world_voxel_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;
@group(1) @binding(0) var block_atlas_tex: texture_2d<f32>;
@group(1) @binding(1) var block_atlas_sampler: sampler;

{COMMON_SHADOW_AND_HELPERS}

struct VertIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) light_ao: vec4<f32>,
    @location(5) flags: u32,
}};

struct VertOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) light_ao: vec4<f32>,
    @location(5) @interpolate(flat) flags: u32,
}};

@vertex
fn vs_world(in: VertIn) -> VertOut {{
    var out: VertOut;
    let rel = in.pos - cam.camera_pos.xyz;
    out.clip = cam.view_proj * vec4<f32>(rel, 1.0);
    out.world_pos = in.pos;
    out.normal = in.normal;
    out.uv = in.uv;
    out.color = in.color;
    out.light_ao = in.light_ao;
    out.flags = in.flags;
    return out;
}}

fn shade_voxel(in: VertOut, texel: vec4<f32>, alpha_out: f32) -> vec4<f32> {{
    let n = normalize(in.normal);
    let l = normalize(cam.sun_dir.xyz);
    let sky_factor = clamp(cam.sun_dir.w, 0.12, 1.0);
    let no_dir_shade = (in.flags & 1u) != 0u;
    let is_escalator = (in.flags & 2u) != 0u;
    let is_emissive = (in.flags & 8u) != 0u || in.light_ao.w > 0.5;

    let raw_dir_shade = select(
        select(
            select(0.84, 0.90, abs(n.z) > 0.5),
            0.64,
            n.y < -0.5,
        ),
        1.00,
        n.y > 0.5,
    );
    let dir_shade = select(raw_dir_shade, 1.0, no_dir_shade);

    let ao = clamp(in.light_ao.x, 0.42, 1.0);
    let sky_l = clamp(in.light_ao.y, 0.0, 1.0);
    let blk_l = clamp(in.light_ao.z, 0.0, 1.0);

    var albedo = texel.rgb * in.color.rgb;
    if (is_escalator) {{
        // Subtle moving metallic escalator tread highlight (zero atlas UV bleed!)
        let tread_phase = fract((in.world_pos.x + in.world_pos.z) * 3.0 - cam.fog_params.z * 1.6);
        let stripe = smoothstep(0.65, 0.95, tread_phase) * 0.10;
        albedo = albedo + vec3<f32>(stripe);
    }}

    if (is_vanilla_mode()) {{
        // 1:1 Vanilla Minecraft 1.20.1 `ClientLevel.getShade` cardinal face shading + `LightTexture` LUT!
        let v_face_shade = select(
            select(
                select(0.60, 0.80, abs(n.z) > 0.5),
                0.50,
                n.y < -0.5,
            ),
            1.00,
            n.y > 0.5,
        );
        let v_dir = select(v_face_shade, 1.0, no_dir_shade);
        let v_light = mc_vanilla_light(sky_l, blk_l, clamp(cam.sun_dir.w, 0.18, 1.0));
        // Vanilla smooth AO in sRGB -> linear curve (bright crisp corners, zero muddy black crush!)
        let v_ao = pow(clamp(in.light_ao.x, 0.52, 1.0), 1.35);
        var lit = albedo * v_light * v_dir * v_ao;
        if (is_emissive) {{
            lit = max(lit, albedo * 1.02);
        }}
        let fogged = apply_distance_fog(lit, in.world_pos, 1.0);
        return vec4<f32>(maybe_encode_srgb(fogged), alpha_out);
    }}

    // 9-tap PCF soft shadows weighted by real Minecraft SkyLight so underground concourses never leak sun
    let ndl = max(dot(n, l), 0.0);
    let shadow = select(1.0, sample_shadow_pcf(in.world_pos, n), sky_l > 0.08 && ndl > 0.01);
    let shadow_vis = mix(1.0, shadow, cam.sun_color.w);

    // Direct sun / moon radiance (balanced so bright calcite keeps rich micro-texture detail!)
    let sky_curve = pow(sky_l, 1.25);
    let direct_rgb = cam.sun_color.rgb * ndl * shadow_vis * sky_curve * 0.68;

    // Hemisphere ambient sky fill (crisp blue-tinted shadows in daylight, deep cool indigo at night!)
    let hemi = mix(cam.sky_horizon.rgb * 0.62, cam.sky_zenith.rgb * 0.85, n.y * 0.5 + 0.5);
    let sky_amb_rgb = (hemi * 0.36 + vec3<f32>(0.13, 0.15, 0.20) * sky_factor) * sky_curve * dir_shade;
    let sky_total = direct_rgb + sky_amb_rgb;

    // Warm station/lantern/froglight tungsten BlockLight (Minecraft max-blend prevents daytime blowout
    // while making night & underground stations glow with dramatic golden pools of light!)
    let blk_curve = pow(blk_l, 1.52) * mix(0.96, 0.72, sky_factor);
    let blk_rgb = vec3<f32>(1.04, 0.80, 0.50) * blk_curve * dir_shade;

    let min_amb = mix(vec3<f32>(0.012, 0.017, 0.036), vec3<f32>(0.030, 0.036, 0.052), sky_factor);
    let combined_light = max(sky_total, blk_rgb) + 0.14 * min(sky_total, blk_rgb) + min_amb;

    var lit = albedo * combined_light * ao;
    if (is_emissive) {{
        // Self-lit froglights, sea lanterns, glowstone, lanterns & MTR ceiling lights glow crisply in HDR!
        let glow_boost = mix(1.38, 2.05, clamp(1.0 - sky_factor, 0.0, 1.0));
        lit = max(lit, albedo * vec3<f32>(1.10, 1.03, 0.92) * glow_boost);
    }}

    let fogged = apply_distance_fog(lit, in.world_pos, 0.98);
    return vec4<f32>(maybe_encode_srgb(fogged), alpha_out);
}}

@fragment
fn fs_world_opaque(in: VertOut) -> @location(0) vec4<f32> {{
    let texel = textureSample(block_atlas_tex, block_atlas_sampler, in.uv);
    return shade_voxel(in, texel, 1.0);
}}

@fragment
fn fs_world_cutout(in: VertOut) -> @location(0) vec4<f32> {{
    let texel = textureSample(block_atlas_tex, block_atlas_sampler, in.uv);
    if (texel.a < 0.45) {{
        discard;
    }}
    return shade_voxel(in, texel, 1.0);
}}

@fragment
fn fs_world_translucent(in: VertOut) -> @location(0) vec4<f32> {{
    let texel = textureSample(block_atlas_tex, block_atlas_sampler, in.uv);
    if (texel.a < 0.04) {{
        discard;
    }}
    let a = clamp(texel.a * in.color.a, 0.10, 0.92);
    var res = shade_voxel(in, texel, a);
    if (is_vanilla_mode()) {{
        return res;
    }}
    // Subtle crisp glass specular reflection on curved station glass roofs & APGs (Shaders Mode)
    let n = normalize(in.normal);
    let v = normalize(cam.camera_pos.xyz - in.world_pos);
    let l = normalize(cam.sun_dir.xyz);
    let h = normalize(l + v);
    let fresnel = pow(1.0 - abs(dot(n, v)), 3.0) * 0.22;
    let spec = pow(max(abs(dot(n, h)), 0.0), 64.0) * 0.45 * clamp(cam.sun_dir.w, 0.15, 1.0);
    let refl = mix(cam.sky_horizon.rgb, cam.sky_zenith.rgb, 0.45) * fresnel + cam.sun_color.rgb * spec;
    res = vec4<f32>(res.rgb + maybe_encode_srgb(refl), clamp(a + fresnel * 0.4, 0.12, 0.95));
    return res;
}}
"#
    )
}

/// Pass 1c: Animated Fresnel Reflective Water Shader (dual-octave scrolling wave normals,
/// Schlick Fresnel sky reflection, sun/moon sparkle, turquoise-to-deep-blue shoreline absorption).
pub fn water_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;
@group(1) @binding(0) var block_atlas_tex: texture_2d<f32>;
@group(1) @binding(1) var block_atlas_sampler: sampler;

{COMMON_SHADOW_AND_HELPERS}

struct VertIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) light_ao: vec4<f32>, // w = shoreline depth [0.125..1.0]
    @location(5) flags: u32,
}};

struct VertOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) light_ao: vec4<f32>,
    @location(5) @interpolate(flat) flags: u32,
}};

@vertex
fn vs_water(in: VertIn) -> VertOut {{
    var out: VertOut;
    var p = in.pos;
    if ((in.flags & 4u) != 0u && !is_vanilla_mode()) {{
        // Subtle animated vertical wave ripple on water top surfaces (Shaders Mode)
        let t = cam.fog_params.z;
        let ripple = sin(p.x * 1.45 + t * 2.1) * cos(p.z * 1.25 - t * 1.7) * 0.032;
        p.y += ripple;
    }}
    out.clip = cam.view_proj * vec4<f32>(p - cam.camera_pos.xyz, 1.0);
    out.world_pos = p;
    out.normal = in.normal;
    out.uv = in.uv;
    out.color = in.color;
    out.light_ao = in.light_ao;
    out.flags = in.flags;
    return out;
}}

@fragment
fn fs_water(in: VertOut) -> @location(0) vec4<f32> {{
    let t = cam.fog_params.z;
    let texel = textureSample(block_atlas_tex, block_atlas_sampler, in.uv);
    if (is_vanilla_mode()) {{
        // Exact Vanilla Minecraft 1.20.1 translucent biome-tinted pixelated water (`#3F76E4` Plains)!
        let base_n = normalize(in.normal);
        let dir_shade = select(select(select(0.60, 0.80, abs(base_n.z) > 0.5), 0.50, base_n.y < -0.5), 1.00, base_n.y > 0.5);
        let sky_l = clamp(in.light_ao.y, 0.05, 1.0);
        let blk_l = clamp(in.light_ao.z, 0.0, 1.0);
        let v_light = mc_vanilla_light(sky_l, blk_l, clamp(cam.sun_dir.w, 0.18, 1.0));
        // Subtle crisp 16x16 pixel water shimmer synced to 20Hz vanilla tick animation
        let px_cell = floor(in.world_pos.xz * 16.0);
        let tick = floor(t * 10.0);
        let shimmer = 0.92 + 0.08 * sin(px_cell.x * 0.45 + px_cell.y * 0.35 + tick * 0.7);
        let biome_blue = vec3<f32>(0.055, 0.195, 0.78) * mix(vec3<f32>(1.0), in.color.rgb, 0.55);
        let lit = texel.rgb * biome_blue * 1.45 * shimmer * v_light * dir_shade;
        let fogged = apply_distance_fog(lit, in.world_pos, 1.0);
        return vec4<f32>(maybe_encode_srgb(fogged), 0.74);
    }}
    let is_top = (in.flags & 4u) != 0u;
    let p = in.world_pos.xz;

    // Dual-octave scrolling procedural wave normal perturbation
    let w1 = sin(p.x * 1.8 + p.y * 0.9 + t * 2.0) * 0.5 + cos(p.x * 0.7 - p.y * 1.6 + t * 1.5) * 0.5;
    let w2 = sin(p.x * 4.3 - p.y * 3.1 - t * 3.1) * 0.5 + cos(p.x * 2.9 + p.y * 4.7 + t * 2.6) * 0.5;
    let dx = cos(p.x * 1.8 + p.y * 0.9 + t * 2.0) * 0.065 + cos(p.x * 4.3 - p.y * 3.1 - t * 3.1) * 0.035;
    let dz = sin(p.x * 0.7 - p.y * 1.6 + t * 1.5) * 0.065 - sin(p.x * 2.9 + p.y * 4.7 + t * 2.6) * 0.035;

    let base_n = normalize(in.normal);
    let n = select(base_n, normalize(vec3<f32>(dx, 1.0, dz)), is_top);
    let v = normalize(cam.camera_pos.xyz - in.world_pos);
    let l = normalize(cam.sun_dir.xyz);
    let h = normalize(l + v);
    let r = reflect(-v, n);

    let sky_l = clamp(in.light_ao.y, 0.05, 1.0);
    let blk_l = clamp(in.light_ao.z, 0.0, 1.0);
    let depth = clamp(in.light_ao.w, 0.12, 1.0);
    let sky_factor = clamp(cam.sun_dir.w, 0.12, 1.0);
    let shadow = select(1.0, sample_shadow_pcf(in.world_pos, base_n), sky_l > 0.1);
    let shadow_vis = mix(1.0, shadow, cam.sun_color.w * 0.85);

    // Biome-tinted turquoise shallows transitioning smoothly to deep river/ocean blue
    let shallow_col = vec3<f32>(0.10, 0.54, 0.62) * mix(vec3<f32>(1.0), in.color.rgb, 0.65);
    let deep_col = vec3<f32>(0.025, 0.14, 0.30) * mix(vec3<f32>(1.0), in.color.rgb, 0.55);
    let water_body = mix(shallow_col, deep_col, smoothstep(0.15, 0.95, depth))
        * (0.85 + 0.15 * texel.g + 0.06 * (w1 + w2));

    let body_light = (cam.sun_color.rgb * max(dot(n, l), 0.0) * shadow_vis * 0.55
        + cam.sky_horizon.rgb * 0.45 * sky_factor) * sky_l
        + vec3<f32>(1.0, 0.84, 0.58) * pow(blk_l, 1.2) * 0.65;

    // Schlick Fresnel sky reflection + crisp sun/moon specular sparkle!
    let ndv = max(dot(n, v), 0.0);
    let fresnel = clamp(0.04 + 0.96 * pow(1.0 - ndv, 4.0), 0.04, 0.92);
    let sky_refl = mix(cam.sky_horizon.rgb, cam.sky_zenith.rgb, clamp(r.y, 0.0, 1.0)) * sky_l;
    let sun_spec = pow(max(dot(n, h), 0.0), 140.0) * cam.sun_color.rgb * 2.2 * shadow_vis * sky_l;

    let lit = mix(water_body * body_light, sky_refl, fresnel * 0.78) + sun_spec;
    let alpha = clamp(mix(0.56, 0.88, depth) + fresnel * 0.25, 0.52, 0.95);
    let fogged = apply_distance_fog(lit, in.world_pos, 0.82);
    return vec4<f32>(maybe_encode_srgb(fogged), alpha);
}}
"#
    )
}

/// Pass 2: GPU-Driven Static Rail Ribbon Pass with PCF Soft Shadows & Metallic Specular.
pub fn rail_ribbon_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

{COMMON_SHADOW_AND_HELPERS}

struct RailMeta {{
    accent_color: vec4<f32>, // rgb + speed_norm
    flags: vec4<u32>,        // x = is_platform, y = mode, z = rail_id, w = pad
}};
@group(1) @binding(0) var<storage, read> rail_metas: array<RailMeta>;

struct RailVert {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,       // u = cross-track [-1..1], v = arc_dist
    @location(3) rail_index: u32,
}};

struct RailOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) @interpolate(flat) rail_index: u32,
}};

@vertex
fn vs_rail(in: RailVert) -> RailOut {{
    var out: RailOut;
    let rel = in.pos - cam.camera_pos.xyz;
    out.clip = cam.view_proj * vec4<f32>(rel, 1.0);
    out.world_pos = in.pos;
    out.normal = in.normal;
    out.uv = in.uv;
    out.rail_index = in.rail_index;
    return out;
}}

@fragment
fn fs_rail(in: RailOut) -> @location(0) vec4<f32> {{
    let rmeta = rail_metas[in.rail_index];
    let u = abs(in.uv.x);
    let sleeper = step(0.55, fract(in.uv.y * 1.65));

    let is_steel = step(0.46, u) * (1.0 - step(0.66, u));
    let is_flange = step(0.42, u) * (1.0 - step(0.70, u));

    let ballast_col = vec3<f32>(0.22, 0.23, 0.26);
    let sleeper_col = vec3<f32>(0.42, 0.41, 0.39);
    let steel_col = mix(vec3<f32>(0.78, 0.82, 0.88), rmeta.accent_color.rgb, 0.14);

    var base = mix(ballast_col, sleeper_col, sleeper * (1.0 - step(0.86, u)));
    base = mix(base, vec3<f32>(0.30, 0.33, 0.38), is_flange * 0.65);
    base = mix(base, steel_col, is_steel);

    if (rmeta.flags.x == 1u && u > 0.82 && u < 0.94) {{
        base = mix(base, vec3<f32>(0.95, 0.78, 0.18), 0.78);
    }}

    let n = normalize(in.normal);
    var lit = base;
    if (is_vanilla_mode()) {{
        let v_light = mc_vanilla_light(1.0, 0.45, clamp(cam.sun_dir.w, 0.22, 1.0));
        let v_dir = select(select(select(0.75, 0.85, abs(n.z) > 0.5), 0.60, n.y < -0.5), 1.00, n.y > 0.5);
        lit = base * v_light * v_dir;
    }} else {{
        let l = normalize(cam.sun_dir.xyz);
        let v = normalize(cam.camera_pos.xyz - in.world_pos);
        let h = normalize(l + v);
        let ndl = max(dot(n, l), 0.0);
        let shadow = sample_shadow_pcf(in.world_pos, n);
        let shadow_vis = mix(1.0, shadow, cam.sun_color.w);
        let sky_scale = max(cam.sun_dir.w, 0.25);

        let direct = cam.sun_color.rgb * ndl * shadow_vis * 0.72;
        let amb = cam.sky_horizon.rgb * 0.38 * sky_scale + vec3<f32>(0.22, 0.20, 0.17) * (1.0 - sky_scale * 0.6);
        let spec = pow(max(dot(n, h), 0.0), 48.0) * is_steel * 0.85 * shadow_vis * sky_scale;
        lit = base * (direct + amb) + cam.sun_color.rgb * spec;
    }}
    let dist = length(in.world_pos - cam.camera_pos.xyz);
    // Clip far-horizon rails cleanly beyond loaded chunk fog horizon so rails never float over unloaded chunks
    if (dist > cam.fog_params.y * 1.04) {{
        discard;
    }}
    let fogged = apply_distance_fog(lit, in.world_pos, 1.0);
    return vec4<f32>(maybe_encode_srgb(fogged), 1.0);
}}
"#
    )
}

/// Pass 3: Real 3D `.bbmodel`/`.obj` Textured Vehicles (`frankrail-vehicle-models`) with GPU
/// Instancing, `VEHICLE_PART_FLAGS_WGSL` Door Slide/Plug Animation, Condition Culling,
/// HDR Headlights/Taillights/Cabin Interiors, Translucent Windows & PCF Shadows!
pub fn vehicle_wgsl() -> String {
    let vflags = frankrail_vehicle_models::VEHICLE_PART_FLAGS_WGSL;
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

{COMMON_SHADOW_AND_HELPERS}
{vflags}

struct VehicleInstance {{
    model_0: vec4<f32>,
    model_1: vec4<f32>,
    model_2: vec4<f32>,
    model_3: vec4<f32>,
    anim: vec4<f32>, // x = door_open_left, y = door_open_right, z = inst_flags_bits, w = tint_strength
    tint: vec4<f32>,
}};
@group(1) @binding(0) var<storage, read> instances: array<VehicleInstance>;
@group(1) @binding(1) var vehicle_atlas_tex: texture_2d<f32>;
@group(1) @binding(2) var vehicle_atlas_sampler: sampler;

struct VehicleVertIn {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) part_flags: u32,
}};

struct VehicleOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) @interpolate(flat) part_flags: u32,
    @location(4) @interpolate(flat) inst_flags: u32,
}};

fn vehicle_part_visible(part_flags: u32, inst_flags: u32, door_open: f32) -> bool {{
    let cond = (part_flags >> 24u) & 15u;
    let is_rev = (inst_flags & 1u) != 0u;
    let is_depot = (inst_flags & 2u) != 0u;
    let at_depot_also = (part_flags & 536870912u) != 0u;
    if (cond == 1u) {{
        return (!is_depot && !is_rev) || (is_depot && at_depot_also);
    }}
    if (cond == 2u) {{
        return !is_depot && is_rev;
    }}
    if (cond == 3u) {{
        return is_depot;
    }}
    if (cond == 4u) {{
        return door_open <= 0.05;
    }}
    if (cond == 5u) {{
        return door_open > 0.05;
    }}
    return true;
}}

@vertex
fn vs_vehicle(in: VehicleVertIn, @builtin(instance_index) ii: u32) -> VehicleOut {{
    let inst = instances[ii];
    let inst_flags = u32(inst.anim.z + 0.5);
    let max_door = max(inst.anim.x, inst.anim.y);

    var out: VehicleOut;
    if (!vehicle_part_visible(in.part_flags, inst_flags, max_door)) {{
        out.clip = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        out.world_pos = vec3<f32>(0.0);
        out.normal = vec3<f32>(0.0, 1.0, 0.0);
        out.uv = in.uv;
        out.part_flags = in.part_flags;
        out.inst_flags = inst_flags;
        return out;
    }}

    let door_off = vehicle_door_offset(in.part_flags, inst.anim.x, inst.anim.y);
    let local_p = in.pos + door_off;
    let model = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    let world_p = (model * vec4<f32>(local_p, 1.0)).xyz;
    let rot = mat3x3<f32>(inst.model_0.xyz, inst.model_1.xyz, inst.model_2.xyz);
    let world_n = normalize(rot * in.normal);

    out.clip = cam.view_proj * vec4<f32>(world_p - cam.camera_pos.xyz, 1.0);
    out.world_pos = world_p;
    out.normal = world_n;
    out.uv = in.uv;
    out.part_flags = in.part_flags;
    out.inst_flags = inst_flags;
    return out;
}}

fn shade_vehicle(in: VehicleOut, texel: vec4<f32>, is_trans_pass: bool) -> vec4<f32> {{
    let kind = in.part_flags & 15u;
    let is_emissive = (in.part_flags & VFLAG_EMISSIVE) != 0u;
    let is_interior = (in.part_flags & VFLAG_INTERIOR_BRIGHT) != 0u;
    let headlight_on = (in.inst_flags & 4u) != 0u;

    let n = normalize(in.normal);
    let l = normalize(cam.sun_dir.xyz);
    let v = normalize(cam.camera_pos.xyz - in.world_pos);
    let h = normalize(l + v);
    let sky_factor = clamp(cam.sun_dir.w, 0.14, 1.0);

    var lit = texel.rgb;
    if (kind == VPART_HEADLIGHT && headlight_on) {{
        // Blazing warm-white HDR train headlights (glows crisply through ACES bloom!)
        lit = max(texel.rgb, vec3<f32>(0.95, 0.92, 0.80)) * 2.6;
    }} else if (kind == VPART_TAILLIGHT && headlight_on) {{
        // Crisp glowing red HDR taillights
        lit = max(texel.rgb, vec3<f32>(0.95, 0.12, 0.10)) * 2.2;
    }} else if (is_emissive || kind == VPART_LIGHT_EMISSIVE) {{
        // Illuminated interior ceiling lights / door indicator strips
        lit = texel.rgb * select(1.65, 1.05, is_vanilla_mode());
    }} else if (is_vanilla_mode()) {{
        let v_dir = select(select(select(0.70, 0.85, abs(n.z) > 0.5), 0.55, n.y < -0.5), 1.00, n.y > 0.5);
        let v_light = mc_vanilla_light(1.0, select(0.45, 0.95, is_interior), clamp(cam.sun_dir.w, 0.22, 1.0));
        lit = texel.rgb * v_light * v_dir;
    }} else {{
        let ndl = max(dot(n, l), 0.0);
        let shadow = sample_shadow_pcf(in.world_pos, n);
        let shadow_vis = mix(1.0, shadow, cam.sun_color.w);
        let hemi = mix(cam.sky_horizon.rgb * 0.75, cam.sky_zenith.rgb * 0.85, n.y * 0.5 + 0.5);
        let direct = cam.sun_color.rgb * ndl * shadow_vis * 0.78;
        let amb = hemi * 0.48 * sky_factor + vec3<f32>(0.16, 0.18, 0.22) * sky_factor;
        let spec = pow(max(dot(n, h), 0.0), 42.0) * 0.34 * shadow_vis * sky_factor;

        // Warm illuminated passenger interiors stay brightly visible through train windows at night & in tunnels!
        let cabin_glow = select(vec3<f32>(0.0), vec3<f32>(0.88, 0.82, 0.72), is_interior);
        let total_light = max(direct + amb + vec3<f32>(0.10, 0.10, 0.12), cabin_glow);
        lit = texel.rgb * total_light + cam.sun_color.rgb * spec;
    }}

    var alpha = texel.a;
    if (is_trans_pass) {{
        // Realistic carriage glass Fresnel reflection so you see both exterior sky reflection & glowing interior!
        let fresnel = pow(1.0 - abs(dot(n, v)), 3.0) * 0.35;
        let sky_refl = mix(cam.sky_horizon.rgb, cam.sky_zenith.rgb, 0.5) * fresnel;
        lit = lit + sky_refl;
        alpha = clamp(max(texel.a, 0.24) + fresnel * 0.3, 0.22, 0.88);
    }} else {{
        alpha = 1.0;
    }}

    let fogged = apply_distance_fog(lit, in.world_pos, 0.75);
    return vec4<f32>(maybe_encode_srgb(fogged), alpha);
}}

@fragment
fn fs_vehicle_opaque(in: VehicleOut) -> @location(0) vec4<f32> {{
    let texel = textureSample(vehicle_atlas_tex, vehicle_atlas_sampler, in.uv);
    if (texel.a < 0.15) {{
        discard;
    }}
    return shade_vehicle(in, texel, false);
}}

@fragment
fn fs_vehicle_translucent(in: VehicleOut) -> @location(0) vec4<f32> {{
    let texel = textureSample(vehicle_atlas_tex, vehicle_atlas_sampler, in.uv);
    if (texel.a < 0.02) {{
        discard;
    }}
    return shade_vehicle(in, texel, true);
}}
"#
    )
}

/// Pass 3b: Synchronized Textured Sliding APG / PSD / Lift Doors using real MTR JAR textures.
pub fn door_prop_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

{COMMON_SHADOW_AND_HELPERS}

struct DoorInstance {{
    model_0: vec4<f32>,
    model_1: vec4<f32>,
    model_2: vec4<f32>,
    model_3: vec4<f32>,
    uv_rect: vec4<f32>, // u0, v0, u1, v1 in block atlas
    light: vec4<f32>,   // x = sky_light, y = block_light, z = pad, w = pad
}};
@group(1) @binding(0) var<storage, read> doors: array<DoorInstance>;
@group(1) @binding(1) var block_atlas_tex: texture_2d<f32>;
@group(1) @binding(2) var block_atlas_sampler: sampler;

struct BoxVert {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}};

struct DoorOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) light: vec2<f32>,
}};

@vertex
fn vs_door(in: BoxVert, @builtin(instance_index) ii: u32) -> DoorOut {{
    let inst = doors[ii];
    let model = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    let world_p = (model * vec4<f32>(in.pos, 1.0)).xyz;
    let rot = mat3x3<f32>(inst.model_0.xyz, inst.model_1.xyz, inst.model_2.xyz);
    var out: DoorOut;
    out.clip = cam.view_proj * vec4<f32>(world_p - cam.camera_pos.xyz, 1.0);
    out.world_pos = world_p;
    out.normal = normalize(rot * in.normal);
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, in.uv);
    out.light = inst.light.xy;
    return out;
}}

@fragment
fn fs_door(in: DoorOut) -> @location(0) vec4<f32> {{
    let texel = textureSample(block_atlas_tex, block_atlas_sampler, in.uv);
    if (texel.a < 0.08) {{
        discard;
    }}
    let n = normalize(in.normal);
    let l = normalize(cam.sun_dir.xyz);
    let sky_l = clamp(in.light.x, 0.1, 1.0);
    let blk_l = clamp(in.light.y, 0.0, 1.0);
    var lit = texel.rgb;
    if (is_vanilla_mode()) {{
        let v_dir = select(select(select(0.60, 0.80, abs(n.z) > 0.5), 0.50, n.y < -0.5), 1.00, n.y > 0.5);
        lit = texel.rgb * mc_vanilla_light(sky_l, blk_l, clamp(cam.sun_dir.w, 0.18, 1.0)) * v_dir;
    }} else {{
        let sky_factor = clamp(cam.sun_dir.w, 0.14, 1.0);
        let shadow = sample_shadow_pcf(in.world_pos, n);
        let shadow_vis = mix(1.0, shadow, cam.sun_color.w);

        let direct = cam.sun_color.rgb * max(dot(n, l), 0.0) * shadow_vis * sky_l * 0.72;
        let amb = cam.sky_horizon.rgb * 0.45 * sky_l * sky_factor
            + vec3<f32>(1.0, 0.85, 0.62) * pow(blk_l, 1.2) * 1.1
            + vec3<f32>(0.08, 0.09, 0.12);
        lit = texel.rgb * (direct + amb);
    }}
    let fogged = apply_distance_fog(lit, in.world_pos, 0.75);
    return vec4<f32>(maybe_encode_srgb(fogged), texel.a);
}}
"#
    )
}

/// Pass 3c: SSBO Instanced Lift Cabins (237 transparent 3×3 MTR lift cabins!) & Horizon Hook Props.
pub fn instanced_transit_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

{COMMON_SHADOW_AND_HELPERS}

struct TransitInstance {{
    model_0: vec4<f32>,
    model_1: vec4<f32>,
    model_2: vec4<f32>,
    model_3: vec4<f32>,
    color: vec4<f32>,
    accent: vec4<f32>, // rgb = trim/color, w = kind (1=lift cabin, 2=apg, 3=esc, 4=gate)
}};
@group(1) @binding(0) var<storage, read> instances: array<TransitInstance>;

struct BoxVert {{
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}};

struct InstOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) local_pos: vec3<f32>,
    @location(3) color: vec4<f32>,
    @location(4) accent: vec4<f32>,
}};

@vertex
fn vs_instanced(in: BoxVert, @builtin(instance_index) ii: u32) -> InstOut {{
    let inst = instances[ii];
    let model = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    let world_pos = (model * vec4<f32>(in.pos, 1.0)).xyz;
    let rot = mat3x3<f32>(inst.model_0.xyz, inst.model_1.xyz, inst.model_2.xyz);
    var out: InstOut;
    out.clip = cam.view_proj * vec4<f32>(world_pos - cam.camera_pos.xyz, 1.0);
    out.world_pos = world_pos;
    out.normal = normalize(rot * in.normal);
    out.local_pos = in.pos;
    out.color = inst.color;
    out.accent = inst.accent;
    return out;
}}

@fragment
fn fs_instanced(in: InstOut) -> @location(0) vec4<f32> {{
    let kind = u32(in.accent.w + 0.5);
    var base = in.color.rgb;
    var alpha = in.color.a;
    var emissive = vec3<f32>(0.0);

    if (kind == 1u) {{
        // Authentic MTR 4.0.6 `default_transparent` 3x3 glass lift cabin:
        // brushed metallic floor + corner frame pillars + warm LED ceiling light + clear sky glass!
        let is_floor = in.local_pos.y < -0.42;
        let is_ceil = in.local_pos.y > 0.42;
        let is_pillar = (abs(in.local_pos.x) > 0.42 && abs(in.local_pos.z) > 0.42)
            || abs(in.local_pos.y) > 0.45;
        if (is_floor) {{
            base = vec3<f32>(0.42, 0.45, 0.49);
            alpha = 0.96;
        }} else if (is_ceil) {{
            base = vec3<f32>(0.96, 0.94, 0.88);
            emissive = vec3<f32>(0.85, 0.80, 0.68);
            alpha = 0.96;
        }} else if (is_pillar) {{
            base = mix(vec3<f32>(0.76, 0.80, 0.85), in.accent.rgb, 0.45);
            alpha = 0.94;
        }} else {{
            base = vec3<f32>(0.68, 0.88, 0.98);
            emissive = vec3<f32>(0.12, 0.16, 0.20);
            alpha = 0.34;
        }}
    }} else if (kind == 2u) {{
        if (in.local_pos.y < -0.22) {{
            base = vec3<f32>(0.76, 0.79, 0.83);
            alpha = 0.96;
        }} else if (in.local_pos.y > 0.38) {{
            base = in.accent.rgb;
            emissive = in.accent.rgb * 0.28;
            alpha = 0.95;
        }} else {{
            base = vec3<f32>(0.58, 0.82, 0.94);
            alpha = 0.48;
        }}
    }}

    let n = normalize(in.normal);
    let l = normalize(cam.sun_dir.xyz);
    let ndl = max(dot(n, l), 0.0);
    let shadow = sample_shadow_pcf(in.world_pos, n);
    let shadow_vis = mix(1.0, shadow, cam.sun_color.w);
    let sky_scale = max(cam.sun_dir.w, 0.26);
    let lit = base * (cam.sun_color.rgb * ndl * shadow_vis * 0.65 + vec3<f32>(0.46) * sky_scale) + emissive;
    let fogged = apply_distance_fog(lit, in.world_pos, 0.70);
    return vec4<f32>(maybe_encode_srgb(fogged), alpha);
}}
"#
    )
}

/// Pass 4: Real Dynamic MTR/JCM Signage Pass (`D2Array` Texture Atlas).
pub fn signage_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

{COMMON_SHADOW_AND_HELPERS}

struct SignageInstance {{
    model_0: vec4<f32>,
    model_1: vec4<f32>,
    model_2: vec4<f32>,
    model_3: vec4<f32>,
    uv_rect: vec4<f32>,
    sign_meta: vec4<f32>, // x = layer, y = emissive boost, z = is_pids, w = pad
}};
@group(1) @binding(0) var<storage, read> signs: array<SignageInstance>;
@group(1) @binding(1) var sign_tex_array: texture_2d_array<f32>;
@group(1) @binding(2) var sign_sampler: sampler;

struct QuadVert {{
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
}};

struct SignOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) layer: i32,
    @location(3) @interpolate(flat) emissive: f32,
}};

@vertex
fn vs_signage(in: QuadVert, @builtin(instance_index) ii: u32) -> SignOut {{
    let inst = signs[ii];
    let model = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    let world_pos = (model * vec4<f32>(in.pos, 1.0)).xyz;
    var out: SignOut;
    out.clip = cam.view_proj * vec4<f32>(world_pos - cam.camera_pos.xyz, 1.0);
    out.world_pos = world_pos;
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, in.uv);
    out.layer = i32(inst.sign_meta.x + 0.5);
    out.emissive = inst.sign_meta.y;
    return out;
}}

@fragment
fn fs_signage(in: SignOut) -> @location(0) vec4<f32> {{
    let texel = textureSample(sign_tex_array, sign_sampler, in.uv, in.layer);
    if (texel.a < 0.08) {{
        discard;
    }}
    // Crisp backlit MTR/JCM signage stays sharp & readable day and night, gently blooming on bright LEDs!
    let sky_f = clamp(cam.sun_dir.w, 0.20, 1.0);
    let night_lift = mix(1.18, 0.96, sky_f);
    let rgb = texel.rgb * in.emissive * night_lift;
    let fogged = apply_distance_fog(rgb, in.world_pos, 0.42);
    return vec4<f32>(maybe_encode_srgb(fogged), texel.a);
}}
"#
    )
}

/// Legacy single-2D-texture PIDS Signage Shader (used only in Horizon Hook fallback mode when no D2Array is active).
pub fn pids_legacy_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

{COMMON_SHADOW_AND_HELPERS}

struct PidsInstance {{
    model_0: vec4<f32>,
    model_1: vec4<f32>,
    model_2: vec4<f32>,
    model_3: vec4<f32>,
    uv_rect: vec4<f32>,
}};
@group(1) @binding(0) var<storage, read> pids_instances: array<PidsInstance>;
@group(1) @binding(1) var pids_tex: texture_2d<f32>;
@group(1) @binding(2) var pids_sampler: sampler;

struct QuadVert {{
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
}};

struct PidsOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
}};

@vertex
fn vs_pids(in: QuadVert, @builtin(instance_index) ii: u32) -> PidsOut {{
    let inst = pids_instances[ii];
    let model = mat4x4<f32>(inst.model_0, inst.model_1, inst.model_2, inst.model_3);
    let world_pos = (model * vec4<f32>(in.pos, 1.0)).xyz;
    var out: PidsOut;
    out.clip = cam.view_proj * vec4<f32>(world_pos - cam.camera_pos.xyz, 1.0);
    out.world_pos = world_pos;
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, in.uv);
    return out;
}}

@fragment
fn fs_pids(in: PidsOut) -> @location(0) vec4<f32> {{
    let texel = textureSample(pids_tex, pids_sampler, in.uv);
    let rgb = texel.rgb * 1.15;
    let fogged = apply_distance_fog(rgb, in.world_pos, 0.42);
    return vec4<f32>(maybe_encode_srgb(fogged), texel.a);
}}
"#
    )
}

/// Pass 5: HDR Post-Process Pipeline — Soft-Knee Emissive Bloom Extract, 9-Tap Separable Gaussian
/// Blur (H & V), Underwater Vignette, ACES Filmic Tonemapping, and Exact sRGB Output.
pub fn post_process_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;
@group(1) @binding(0) var src_tex: texture_2d<f32>;
@group(1) @binding(1) var bloom_tex: texture_2d<f32>;
@group(1) @binding(2) var pp_sampler: sampler;

struct PpOut {{
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}};

@vertex
fn vs_post(@builtin(vertex_index) vi: u32) -> PpOut {{
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pts[vi];
    var out: PpOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}}

@fragment
fn fs_bloom_extract(in: PpOut) -> @location(0) vec4<f32> {{
    // 4-tap box downsample + soft-knee bright-pass filter (catches HDR emissives, headlights, sun glare!)
    let dims = vec2<f32>(textureDimensions(src_tex, 0));
    let px = 1.0 / max(dims, vec2<f32>(1.0));
    let c0 = textureSample(src_tex, pp_sampler, in.uv + vec2<f32>(-px.x, -px.y)).rgb;
    let c1 = textureSample(src_tex, pp_sampler, in.uv + vec2<f32>( px.x, -px.y)).rgb;
    let c2 = textureSample(src_tex, pp_sampler, in.uv + vec2<f32>(-px.x,  px.y)).rgb;
    let c3 = textureSample(src_tex, pp_sampler, in.uv + vec2<f32>( px.x,  px.y)).rgb;
    let c = (c0 + c1 + c2 + c3) * 0.25;

    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let threshold = 1.18;
    let knee = 0.30;
    let soft = clamp((luma - threshold + knee) / (2.0 * knee), 0.0, 1.0);
    let contrib = max(luma - threshold, 0.0) + soft * soft * knee;
    let weight = contrib / max(luma, 1e-4);
    let bloom = clamp(c * weight, vec3<f32>(0.0), vec3<f32>(4.0));
    return vec4<f32>(bloom, 1.0);
}}

@fragment
fn fs_bloom_blur_h(in: PpOut) -> @location(0) vec4<f32> {{
    let dims = vec2<f32>(textureDimensions(src_tex, 0));
    let step_x = 1.35 / max(dims.x, 1.0);
    let w = array<f32, 5>(0.227027, 0.1945946, 0.1216216, 0.054054, 0.016216);
    var acc = textureSample(src_tex, pp_sampler, in.uv).rgb * w[0];
    for (var i = 1; i < 5; i = i + 1) {{
        let off = vec2<f32>(step_x * f32(i), 0.0);
        acc += textureSample(src_tex, pp_sampler, in.uv + off).rgb * w[i];
        acc += textureSample(src_tex, pp_sampler, in.uv - off).rgb * w[i];
    }}
    return vec4<f32>(acc, 1.0);
}}

@fragment
fn fs_bloom_blur_v(in: PpOut) -> @location(0) vec4<f32> {{
    let dims = vec2<f32>(textureDimensions(src_tex, 0));
    let step_y = 1.35 / max(dims.y, 1.0);
    let w = array<f32, 5>(0.227027, 0.1945946, 0.1216216, 0.054054, 0.016216);
    var acc = textureSample(src_tex, pp_sampler, in.uv).rgb * w[0];
    for (var i = 1; i < 5; i = i + 1) {{
        let off = vec2<f32>(0.0, step_y * f32(i));
        acc += textureSample(src_tex, pp_sampler, in.uv + off).rgb * w[i];
        acc += textureSample(src_tex, pp_sampler, in.uv - off).rgb * w[i];
    }}
    return vec4<f32>(acc, 1.0);
}}

fn aces_filmic(x: vec3<f32>) -> vec3<f32> {{
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}}

@fragment
fn fs_tonemap(in: PpOut) -> @location(0) vec4<f32> {{
    let hdr = textureSample(src_tex, pp_sampler, in.uv).rgb;
    let bloom = textureSample(bloom_tex, pp_sampler, in.uv).rgb;
    let exposure = max(cam.post_params.x, 0.25);
    let bloom_str = clamp(cam.post_params.y, 0.0, 1.0);

    var col = (hdr + bloom * bloom_str) * exposure;

    // Subtle underwater blue-teal tint & soft vignette when camera is submerged
    if (cam.camera_pos.w > 0.5) {{
        let d = length(in.uv - vec2<f32>(0.5));
        col = col * vec3<f32>(0.55, 0.85, 1.05) * (1.0 - d * 0.45);
    }}

    // In Vanilla 1.20.1 mode (`abs(post_params.w) >= 1.5`), bypass ACES filmic desaturation
    // so Minecraft's iconic bright greens, crisp sky blue, and vivid station colors match 1:1!
    var mapped = select(
        aces_filmic(max(col, vec3<f32>(0.0))),
        clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)),
        abs(cam.post_params.w) >= 1.5,
    );
    if (cam.fog_params.w > 0.5) {{
        mapped = pow(mapped, vec3<f32>(1.0 / 2.2));
    }}
    return vec4<f32>(mapped, 1.0);
}}
"#
    )
}

/// Pass 3d: Crisp 3D Block Selection Wireframe Outline (`LineList` pass with subtle HDR accent).
pub fn wireframe_wgsl() -> String {
    format!(
        r#"{CAMERA_UNIFORM_STRUCT}
@group(0) @binding(0) var<uniform> cam: CameraUniform;

struct WireVert {{
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
}};

struct WireOut {{
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
}};

@vertex
fn vs_wireframe(in: WireVert) -> WireOut {{
    var out: WireOut;
    out.clip = cam.view_proj * vec4<f32>(in.pos - cam.camera_pos.xyz, 1.0);
    out.color = in.color;
    return out;
}}

@fragment
fn fs_wireframe(in: WireOut) -> @location(0) vec4<f32> {{
    var rgb = in.color.rgb;
    if (cam.fog_params.w > 0.5) {{
        rgb = pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    }}
    return vec4<f32>(rgb, in.color.a);
}}
"#
    )
}

/// Pass 6 (Scaled Composite & Premultiplied-Alpha HUD Overlay Blit).
pub const SCALED_COMPOSITE_WGSL: &str = r#"
@group(0) @binding(0) var transit_tex: texture_2d<f32>;
@group(0) @binding(1) var transit_sampler: sampler;

struct BlitOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_blit(@builtin(vertex_index) vi: u32) -> BlitOut {
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pts[vi];
    var out: BlitOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_blit(in: BlitOut) -> @location(0) vec4<f32> {
    return textureSample(transit_tex, transit_sampler, in.uv);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_v4_wgsl_shaders_parse_and_validate_with_naga() {
        let owned_shaders: Vec<(&str, String)> = vec![
            ("SHADOW_WORLD_WGSL", shadow_world_wgsl()),
            ("SHADOW_VEHICLE_WGSL", shadow_vehicle_wgsl()),
            ("SKY_WGSL", sky_wgsl()),
            ("WORLD_VOXEL_WGSL", world_voxel_wgsl()),
            ("WATER_WGSL", water_wgsl()),
            ("RAIL_RIBBON_WGSL", rail_ribbon_wgsl()),
            ("VEHICLE_WGSL", vehicle_wgsl()),
            ("DOOR_PROP_WGSL", door_prop_wgsl()),
            ("INSTANCED_TRANSIT_WGSL", instanced_transit_wgsl()),
            ("SIGNAGE_WGSL", signage_wgsl()),
            ("PIDS_LEGACY_WGSL", pids_legacy_wgsl()),
            ("WIREFRAME_WGSL", wireframe_wgsl()),
            ("POST_PROCESS_WGSL", post_process_wgsl()),
            ("SCALED_COMPOSITE_WGSL", SCALED_COMPOSITE_WGSL.to_string()),
            ("VANILLA_CELESTIAL_WGSL", crate::vanilla_passes::vanilla_celestial_wgsl()),
            ("VANILLA_CLOUDS_WGSL", crate::vanilla_passes::vanilla_clouds_wgsl()),
            ("VANILLA_BE_WGSL", crate::vanilla_passes::vanilla_be_wgsl()),
            ("VANILLA_BEACON_WGSL", crate::vanilla_passes::vanilla_beacon_wgsl()),
            ("VANILLA_PLAYER_SKIN_WGSL", crate::vanilla_passes::vanilla_player_skin_wgsl()),
            ("VANILLA_TEXTURED_BOX_WGSL", crate::vanilla_passes::vanilla_textured_box_wgsl()),
        ];

        for (name, src) in &owned_shaders {
            let module = wgpu::naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("{name} parse error:\n{}", e.emit_to_string(src)));
            let mut validator = wgpu::naga::valid::Validator::new(
                wgpu::naga::valid::ValidationFlags::all(),
                wgpu::naga::valid::Capabilities::all(),
            );
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name} validate error:\n{}", e.emit_to_string(src)));
        }
    }
}
