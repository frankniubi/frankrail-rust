//! FrankRail Track B Native Rust JNI Bridge (`frankrail_native.dll` / `libfrankrail_native.so`)
//! Exposes Server, Client, and Render native kernels to Fabric 1.20.1 mod `frankrail-rust-bridge` (0.2.0).

pub mod dyn_tex_cache;
pub mod frustum_cull;
pub mod pathfinder;
pub mod platform_index;
pub mod rail_math;
pub mod rail_section_index;
pub mod rail_tessellator;
pub mod server_sim;
pub mod texture_raster;
pub mod vehicle_transform;

use jni::objects::{JByteArray, JByteBuffer, JClass, JDoubleArray, JFloatArray, JIntArray, JLongArray};
use jni::sys::{jboolean, jbyteArray, jdouble, jfloat, jint, jlong, jlongArray, JNI_TRUE};
use jni::JNIEnv;
use rail_math::RailMathDesc;
use rail_tessellator::{BatchRailInput, PackedRailVertex};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use texture_raster::RouteMapSpec;
use vehicle_transform::CarriageInput;

/// Backward-compatible 0.1.x self-test magic (`"FR\x01\x00"`).
pub const SELF_TEST_MAGIC: jint = 0x4652_0100;
/// 0.2.0 ABI version magic (`"FR\x02\x00"`).
pub const ABI_VERSION_0_2_0: jint = 0x4652_0200;

/// Helper to safely map a Direct ByteBuffer to a typed immutable slice.
unsafe fn direct_buf_as_slice<'a, T>(env: &JNIEnv, buf: &JByteBuffer) -> Option<&'a [T]> {
    let ptr = env.get_direct_buffer_address(buf).ok()?;
    let cap = env.get_direct_buffer_capacity(buf).ok()?;
    let elem_size = std::mem::size_of::<T>();
    if ptr.is_null() || elem_size == 0 || cap < elem_size {
        return None;
    }
    if (ptr as usize) % std::mem::align_of::<T>() != 0 {
        // Fallback safety: alignment mismatch
        return None;
    }
    Some(std::slice::from_raw_parts(ptr as *const T, cap / elem_size))
}

/// Helper to safely map a Direct ByteBuffer to a typed mutable slice.
unsafe fn direct_buf_as_slice_mut<'a, T>(env: &JNIEnv, buf: &JByteBuffer) -> Option<&'a mut [T]> {
    let ptr = env.get_direct_buffer_address(buf).ok()?;
    let cap = env.get_direct_buffer_capacity(buf).ok()?;
    let elem_size = std::mem::size_of::<T>();
    if ptr.is_null() || elem_size == 0 || cap < elem_size {
        return None;
    }
    if (ptr as usize) % std::mem::align_of::<T>() != 0 {
        return None;
    }
    Some(std::slice::from_raw_parts_mut(ptr as *mut T, cap / elem_size))
}

// ============================================================================
// 0. Health / Self-Test / Telemetry
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeSelfTest(
    _env: JNIEnv,
    _class: JClass,
) -> jint {
    let res = catch_unwind(|| {
        // Quick smoke check across all 5 native subsystems
        let desc = RailMathDesc {
            h1: 1.0,
            k1: 0.0,
            r1: 10.0,
            t_start1: 0.0,
            t_end1: 20.0,
            y_start: 64,
            y_end: 64,
            flags: 4 | 8, // is_straight1 | is_straight2
            shape: 0,
            ..Default::default()
        };
        let pts = desc.sample_platform_floor_points();
        if pts.is_empty() {
            return -1;
        }
        let spec = RouteMapSpec {
            width: 128,
            height: 64,
            route_color_rgb: 0x00A859,
            bg_color_rgba: 0xFFFFFFFF,
            station_count: 6,
            current_station_idx: 2,
            interchange_mask: 0b010100,
            flags: 4,
            secondary_color_rgb: 0x2563EB,
        };
        if texture_raster::rasterize_route_map_pixmap(&spec).is_none() {
            return -2;
        }
        // Quick isolated (zero global-state side effect) smoke checks for 0.2.0 kernels:
        let mut rsi = rail_section_index::RailSectionIndex::new();
        rsi.register(1, 0, 4, 0, 1, 4, 0);
        if rsi.query_slice(1, 4, 0) != [1] {
            return -3;
        }
        let mut fr = frustum_cull::FrustumState::default();
        let ident = [
            1.0_f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        fr.set_matrix(&ident, 0.0, 0.0, 0.0, 100.0);
        if !fr.test_aabb_world(-0.5, -0.5, -0.5, 0.5, 0.5, 0.5) {
            return -4;
        }
        let mut pf = pathfinder::PathfinderGraph::new();
        if pf
            .sync_graph(&[0, 10], &[64, 64], &[0, 0], &[0], &[1], &[0], &[0], &[10.0], &[80.0], &[0])
            .is_err()
        {
            return -5;
        }
        let mut out_e = [0i32; 4];
        if pf.find_path(0, 0, 1, 0, false, &mut out_e) != pathfinder::FindPathResult::Found(1) {
            return -6;
        }
        // Keep returning 0x46520100 ("FR\x01\x00") for 100% 0.1.x backward compatibility
        SELF_TEST_MAGIC
    });
    res.unwrap_or(-99)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeGetAbiVersion(
    _env: JNIEnv,
    _class: JClass,
) -> jint {
    ABI_VERSION_0_2_0
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeGetStats(
    env: JNIEnv,
    _class: JClass,
) -> jlongArray {
    let stats: [jlong; 12] = [
        platform_index::STAT_PLATFORM_QUERIES.load(Ordering::Relaxed) as jlong,
        platform_index::STAT_PLATFORM_L1_HITS.load(Ordering::Relaxed) as jlong,
        platform_index::STAT_PLATFORM_SYNCS.load(Ordering::Relaxed) as jlong,
        dyn_tex_cache::STAT_DYN_TEX_LOOKUPS.load(Ordering::Relaxed) as jlong,
        dyn_tex_cache::STAT_DYN_TEX_HITS.load(Ordering::Relaxed) as jlong,
        rail_tessellator::STAT_RAILS_TESSELLATED.load(Ordering::Relaxed) as jlong,
        rail_tessellator::STAT_SEGMENTS_EMITTED.load(Ordering::Relaxed) as jlong,
        vehicle_transform::STAT_VEHICLE_MATRICES.load(Ordering::Relaxed) as jlong,
        texture_raster::STAT_TEXTURES_RASTERIZED.load(Ordering::Relaxed) as jlong,
        texture_raster::STAT_COLOR_STRIPS_RASTERIZED.load(Ordering::Relaxed) as jlong,
        server_sim::STAT_SERVER_TICKS.load(Ordering::Relaxed) as jlong,
        server_sim::STAT_SERVER_VISIBLE_EVENTS.load(Ordering::Relaxed) as jlong,
    ];
    match env.new_long_array(stats.len() as i32) {
        Ok(arr) => {
            let _ = env.set_long_array_region(&arr, 0, &stats);
            arr.into_raw()
        }
        Err(_) => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeGetStatsV2(
    env: JNIEnv,
    _class: JClass,
) -> jlongArray {
    let stats: [jlong; 22] = [
        platform_index::STAT_PLATFORM_QUERIES.load(Ordering::Relaxed) as jlong,
        platform_index::STAT_PLATFORM_L1_HITS.load(Ordering::Relaxed) as jlong,
        platform_index::STAT_PLATFORM_SYNCS.load(Ordering::Relaxed) as jlong,
        dyn_tex_cache::STAT_DYN_TEX_LOOKUPS.load(Ordering::Relaxed) as jlong,
        dyn_tex_cache::STAT_DYN_TEX_HITS.load(Ordering::Relaxed) as jlong,
        rail_tessellator::STAT_RAILS_TESSELLATED.load(Ordering::Relaxed) as jlong,
        rail_tessellator::STAT_SEGMENTS_EMITTED.load(Ordering::Relaxed) as jlong,
        vehicle_transform::STAT_VEHICLE_MATRICES.load(Ordering::Relaxed) as jlong,
        texture_raster::STAT_TEXTURES_RASTERIZED.load(Ordering::Relaxed) as jlong,
        texture_raster::STAT_COLOR_STRIPS_RASTERIZED.load(Ordering::Relaxed) as jlong,
        server_sim::STAT_SERVER_TICKS.load(Ordering::Relaxed) as jlong,
        server_sim::STAT_SERVER_VISIBLE_EVENTS.load(Ordering::Relaxed) as jlong,
        rail_section_index::STAT_RAIL_SECTION_REGISTERS.load(Ordering::Relaxed) as jlong,
        rail_section_index::STAT_RAIL_SECTION_QUERIES.load(Ordering::Relaxed) as jlong,
        rail_section_index::STAT_RAIL_SECTION_HITS.load(Ordering::Relaxed) as jlong,
        frustum_cull::STAT_FRUSTUM_UPDATES.load(Ordering::Relaxed) as jlong,
        frustum_cull::STAT_FRUSTUM_TESTED.load(Ordering::Relaxed) as jlong,
        frustum_cull::STAT_FRUSTUM_CULLED.load(Ordering::Relaxed) as jlong,
        pathfinder::STAT_PF_QUERIES.load(Ordering::Relaxed) as jlong,
        pathfinder::STAT_PF_FOUND.load(Ordering::Relaxed) as jlong,
        server_sim::STAT_SERVER_DELTA_TICKS.load(Ordering::Relaxed) as jlong,
        server_sim::STAT_SERVER_DELTA_EVENTS.load(Ordering::Relaxed) as jlong,
    ];
    match env.new_long_array(stats.len() as i32) {
        Ok(arr) => {
            let _ = env.set_long_array_region(&arr, 0, &stats);
            arr.into_raw()
        }
        Err(_) => std::ptr::null_mut(),
    }
}

// ============================================================================
// 1. Client Native O(1) Spatial Hash Platform Index (`InitClient.findClosePlatform`)
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeSyncPlatforms(
    env: JNIEnv,
    _class: JClass,
    count: jint,
    bounds_buf: JByteBuffer,
    has_rail_buf: JByteBuffer,
    rail_descs_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = count.max(0) as usize;
        if n == 0 {
            platform_index::invalidate_platforms();
            return 0;
        }
        unsafe {
            let bounds = match direct_buf_as_slice::<[i64; 6]>(&env, &bounds_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -1,
            };
            let has_rail = match direct_buf_as_slice::<u8>(&env, &has_rail_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -2,
            };
            let descs = match direct_buf_as_slice::<RailMathDesc>(&env, &rail_descs_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -3,
            };
            platform_index::sync_platforms(bounds, has_rail, descs) as jint
        }
    }))
    .unwrap_or(-99)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeInvalidatePlatforms(
    _env: JNIEnv,
    _class: JClass,
) {
    let _ = catch_unwind(|| {
        platform_index::invalidate_platforms();
    });
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeFindClosePlatform(
    _env: JNIEnv,
    _class: JClass,
    x: jint,
    y: jint,
    z: jint,
    radius: jint,
) -> jint {
    platform_index::find_close_platform(x, y, z, radius)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeFindClosePlatformBatch(
    env: JNIEnv,
    _class: JClass,
    count: jint,
    queries_buf: JByteBuffer,
    results_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = count.max(0) as usize;
        if n == 0 {
            return 0;
        }
        unsafe {
            let queries = match direct_buf_as_slice::<[i32; 4]>(&env, &queries_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -1,
            };
            let out = match direct_buf_as_slice_mut::<i32>(&env, &results_buf) {
                Some(s) if s.len() >= n => &mut s[..n],
                _ => return -2,
            };
            platform_index::find_close_platform_batch(queries, out);
            n as jint
        }
    }))
    .unwrap_or(-99)
}

// ============================================================================
// 2. Client Zero-Alloc DynamicTextureCache Native TTL Slot Table
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeDynTexLookup(
    _env: JNIEnv,
    _class: JClass,
    key_lo: jlong,
    key_hi: jlong,
    now_ms: jlong,
) -> jint {
    dyn_tex_cache::lookup(key_lo as u64, key_hi as u64, now_ms)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeDynTexStore(
    _env: JNIEnv,
    _class: JClass,
    key_lo: jlong,
    key_hi: jlong,
    now_ms: jlong,
    ttl_ms: jlong,
) -> jint {
    dyn_tex_cache::store(key_lo as u64, key_hi as u64, now_ms, ttl_ms)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeDynTexInvalidate(
    _env: JNIEnv,
    _class: JClass,
) {
    dyn_tex_cache::invalidate();
}

// ============================================================================
// 3. Client/Render Parallel Rail Spline Tessellator & Frustum Culler
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeTessellateSingleRail(
    env: JNIEnv,
    _class: JClass,
    desc_buf: JByteBuffer,
    interval: jdouble,
    offset_radius1: jfloat,
    offset_radius2: jfloat,
    out_segments_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let descs = match direct_buf_as_slice::<RailMathDesc>(&env, &desc_buf) {
            Some(s) if !s.is_empty() => s,
            _ => return -2,
        };
        let out_doubles = match direct_buf_as_slice_mut::<f64>(&env, &out_segments_buf) {
            Some(s) => s,
            None => return -3,
        };
        match rail_tessellator::tessellate_single_rail_segments(
            &descs[0],
            interval,
            offset_radius1,
            offset_radius2,
            out_doubles,
        ) {
            Ok(segs) => segs as jint,
            Err(_needed) => -1, // Explicit overflow error code; caller must grow buffer or fall back
        }
    }))
    .unwrap_or(-99)
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeTessellateAndCullBatch(
    env: JNIEnv,
    _class: JClass,
    rail_count: jint,
    rails_buf: JByteBuffer,
    cam_x: jdouble,
    cam_y: jdouble,
    cam_z: jdouble,
    render_dist: jdouble,
    yaw_cos: jfloat,
    yaw_sin: jfloat,
    pitch_cos: jfloat,
    pitch_sin: jfloat,
    interval: jdouble,
    half_width: jfloat,
    y_offset: jfloat,
    use_frustum_planes: jboolean,
    frustum_planes_arr: JDoubleArray,
    out_vbo_buf: JByteBuffer,
    out_summary_arr: JIntArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = rail_count.max(0) as usize;
        if n == 0 {
            return 0;
        }
        let mut planes = [[0.0_f64; 4]; 6];
        if use_frustum_planes == JNI_TRUE && !frustum_planes_arr.is_null() {
            let mut flat = [0.0_f64; 24];
            if env.get_double_array_region(&frustum_planes_arr, 0, &mut flat).is_ok() {
                for i in 0..6 {
                    planes[i] = [flat[i * 4], flat[i * 4 + 1], flat[i * 4 + 2], flat[i * 4 + 3]];
                }
            }
        }
        unsafe {
            let rails = match direct_buf_as_slice::<BatchRailInput>(&env, &rails_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -1,
            };
            let out_verts = match direct_buf_as_slice_mut::<PackedRailVertex>(&env, &out_vbo_buf) {
                Some(s) => s,
                None => return -2,
            };
            let (vis, segs, verts) = rail_tessellator::tessellate_and_cull_batch(
                rails,
                cam_x,
                cam_y,
                cam_z,
                render_dist,
                yaw_cos,
                yaw_sin,
                pitch_cos,
                pitch_sin,
                interval,
                half_width,
                y_offset,
                use_frustum_planes == JNI_TRUE,
                &planes,
                out_verts,
            );
            if !out_summary_arr.is_null() {
                let summary = [vis as jint, segs as jint, verts as jint];
                let _ = env.set_int_array_region(&out_summary_arr, 0, &summary);
            }
            verts as jint
        }
    }))
    .unwrap_or(-99)
}

// ============================================================================
// 4. Client/Render Batch Vehicle / Carriage / Door 4x4 Transform Matrix Solver
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeSolveVehicleTransforms(
    env: JNIEnv,
    _class: JClass,
    count: jint,
    carriages_buf: JByteBuffer,
    cam_x: jdouble,
    cam_y: jdouble,
    cam_z: jdouble,
    out_matrices_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = count.max(0) as usize;
        if n == 0 {
            return 0;
        }
        unsafe {
            let inputs = match direct_buf_as_slice::<CarriageInput>(&env, &carriages_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -1,
            };
            let out = match direct_buf_as_slice_mut::<f32>(&env, &out_matrices_buf) {
                Some(s) => s,
                None => return -2,
            };
            vehicle_transform::solve_vehicle_transforms(inputs, cam_x, cam_y, cam_z, out) as jint
        }
    }))
    .unwrap_or(-99)
}

// ============================================================================
// 5. Server/Client Native 2D Texture Rasterizer (`tiny-skia` + PNG)
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeRasterizeColorStrip(
    env: JNIEnv,
    _class: JClass,
    route_colors_rgb: JIntArray,
    out_abgr: JIntArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let len = match env.get_array_length(&route_colors_rgb) {
            Ok(l) => l.max(0) as usize,
            Err(_) => return -1,
        };
        let mut colors = vec![0i32; len];
        if len > 0 && env.get_int_array_region(&route_colors_rgb, 0, &mut colors).is_err() {
            return -2;
        }
        let out_len = len.max(1);
        let mut abgr = vec![0i32; out_len];
        let written = texture_raster::rasterize_color_strip_abgr(&colors, &mut abgr);
        if env.set_int_array_region(&out_abgr, 0, &abgr[..written]).is_err() {
            return -3;
        }
        written as jint
    }))
    .unwrap_or(-99)
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeRasterizeRouteMapRgba(
    env: JNIEnv,
    _class: JClass,
    width: jint,
    height: jint,
    route_color_rgb: jint,
    bg_color_rgba: jint,
    station_count: jint,
    current_station_idx: jint,
    interchange_mask: jlong,
    flags: jint,
    secondary_color_rgb: jint,
    out_rgba_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let spec = RouteMapSpec {
            width: width.max(16) as u32,
            height: height.max(16) as u32,
            route_color_rgb: route_color_rgb as u32,
            bg_color_rgba: bg_color_rgba as u32,
            station_count: station_count.max(2) as u32,
            current_station_idx: current_station_idx.max(0) as u32,
            interchange_mask: interchange_mask as u64,
            flags: flags as u32,
            secondary_color_rgb: secondary_color_rgb as u32,
        };
        let pm = match texture_raster::rasterize_route_map_pixmap(&spec) {
            Some(p) => p,
            None => return -1,
        };
        unsafe {
            let out = match direct_buf_as_slice_mut::<u8>(&env, &out_rgba_buf) {
                Some(s) => s,
                None => return -2,
            };
            let data = pm.data();
            if out.len() < data.len() {
                return -3;
            }
            out[..data.len()].copy_from_slice(data);
            data.len() as jint
        }
    }))
    .unwrap_or(-99)
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeRasterizeRouteMapPng(
    env: JNIEnv,
    _class: JClass,
    width: jint,
    height: jint,
    route_color_rgb: jint,
    bg_color_rgba: jint,
    station_count: jint,
    current_station_idx: jint,
    interchange_mask: jlong,
    flags: jint,
    secondary_color_rgb: jint,
) -> jbyteArray {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let spec = RouteMapSpec {
            width: width.max(16) as u32,
            height: height.max(16) as u32,
            route_color_rgb: route_color_rgb as u32,
            bg_color_rgba: bg_color_rgba as u32,
            station_count: station_count.max(2) as u32,
            current_station_idx: current_station_idx.max(0) as u32,
            interchange_mask: interchange_mask as u64,
            flags: flags as u32,
            secondary_color_rgb: secondary_color_rgb as u32,
        };
        let pm = texture_raster::rasterize_route_map_pixmap(&spec)?;
        let png = texture_raster::encode_rgba_to_png(pm.width(), pm.height(), pm.data())?;
        env.byte_array_from_slice(&png).ok().map(|a| a.into_raw())
    }));
    res.ok().flatten().unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeRasterizeRouteMapsBatch(
    env: JNIEnv,
    _class: JClass,
    count: jint,
    specs_buf: JByteBuffer,
    encode_png: jboolean,
    out_summary_arr: JLongArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = count.max(0) as usize;
        if n == 0 {
            return 0;
        }
        unsafe {
            let specs = match direct_buf_as_slice::<RouteMapSpec>(&env, &specs_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -1,
            };
            let (done, total_bytes, checksum) =
                texture_raster::rasterize_route_maps_batch(specs, encode_png == JNI_TRUE);
            if !out_summary_arr.is_null() {
                let summary = [done as jlong, total_bytes as jlong, checksum as jlong];
                let _ = env.set_long_array_region(&out_summary_arr, 0, &summary);
            }
            done as jint
        }
    }))
    .unwrap_or(-99)
}

// ============================================================================
// 6. Server-side Native Rail/Signal Occupancy, Batch Tick & Vehicle Intervals
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerCreateSim(
    _env: JNIEnv,
    _class: JClass,
) -> jlong {
    server_sim::create_simulator()
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerDestroySim(
    _env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
) {
    server_sim::destroy_simulator(sim_id);
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerSyncRails(
    env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
    rail_count: jint,
    bounds_buf: JByteBuffer,
    sig_offsets_buf: JByteBuffer,
    sig_colors_buf: JByteBuffer,
    sig_colors_count: jint,
    adj_offsets_buf: JByteBuffer,
    adj_targets_buf: JByteBuffer,
    adj_targets_count: jint,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = rail_count.max(0) as usize;
        unsafe {
            let bounds = if n == 0 {
                &[][..]
            } else {
                match direct_buf_as_slice::<[i64; 6]>(&env, &bounds_buf) {
                    Some(s) if s.len() >= n => &s[..n],
                    _ => return -1,
                }
            };
            let sig_offsets = if !sig_offsets_buf.is_null() {
                direct_buf_as_slice::<i32>(&env, &sig_offsets_buf)
                    .filter(|s| s.len() >= n + 1)
                    .map(|s| &s[..n + 1])
                    .unwrap_or(&[])
            } else {
                &[]
            };
            let sc_len = sig_colors_count.max(0) as usize;
            let sig_colors = if sc_len > 0 && !sig_colors_buf.is_null() {
                direct_buf_as_slice::<i64>(&env, &sig_colors_buf)
                    .filter(|s| s.len() >= sc_len)
                    .map(|s| &s[..sc_len])
                    .unwrap_or(&[])
            } else {
                &[]
            };
            let adj_offsets = if !adj_offsets_buf.is_null() {
                direct_buf_as_slice::<i32>(&env, &adj_offsets_buf)
                    .filter(|s| s.len() >= n + 1)
                    .map(|s| &s[..n + 1])
                    .unwrap_or(&[])
            } else {
                &[]
            };
            let at_len = adj_targets_count.max(0) as usize;
            let adj_targets = if at_len > 0 && !adj_targets_buf.is_null() {
                direct_buf_as_slice::<i32>(&env, &adj_targets_buf)
                    .filter(|s| s.len() >= at_len)
                    .map(|s| &s[..at_len])
                    .unwrap_or(&[])
            } else {
                &[]
            };

            server_sim::with_sim_write(sim_id, |sim| {
                sim.sync_rails(bounds, sig_offsets, sig_colors, adj_offsets, adj_targets) as jint
            })
            .unwrap_or(-10)
        }
    }))
    .unwrap_or(-99)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerFilterClientRails(
    env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
    client_count: jint,
    clients_buf: JByteBuffer,
    out_pairs_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let cc = client_count.max(0) as usize;
        if cc == 0 {
            return 0;
        }
        unsafe {
            let clients = match direct_buf_as_slice::<[i64; 4]>(&env, &clients_buf) {
                Some(s) if s.len() >= cc => &s[..cc],
                _ => return -1,
            };
            let out_pairs = match direct_buf_as_slice_mut::<i32>(&env, &out_pairs_buf) {
                Some(s) => s,
                None => return -2,
            };
            server_sim::with_sim_read(sim_id, |sim| match sim.filter_rails_for_clients(clients, out_pairs) {
                Ok(n) => n as jint,
                Err(code) => code as jint,
            })
            .unwrap_or(-10)
        }
    }))
    .unwrap_or(-99)
}

/// Disjoint offset separating `nativeServerFilterClientsAll` buffer-overflow returns from
/// non-overflow JNI error codes (`-1`, `-2`, `-10`, `-99`).
/// Any overflow requiring `needed >= 1` pairs encodes as `-(SERVER_FILTER_OVERFLOW_OFFSET + needed)` (`<= -1025`),
/// strictly disjoint from `[-99, -1]` and clamped away from `i32::MIN`.
pub const SERVER_FILTER_OVERFLOW_OFFSET: usize = 1024;

#[inline]
pub fn encode_server_filter_overflow(needed: usize) -> jint {
    let clamped = needed
        .saturating_add(SERVER_FILTER_OVERFLOW_OFFSET)
        .min(i32::MAX as usize);
    -(clamped as jint)
}

/// Unlimited-player client-rail proximity filter (supports arbitrary player counts: 32, 64, 500+!).
/// Writes flat `(rail_idx, client_idx)` pairs into `out_pairs_buf`.
/// Returns:
/// - `>= 0`: exact pair count written on success
/// - `<= -(SERVER_FILTER_OVERFLOW_OFFSET + 1)` (`<= -1025`): buffer overflow; required pairs = `(-ret) - 1024`
/// - `[-99, -1]`: non-overflow JNI error (`-1` bad clientsBuf, `-2` bad outPairsBuf, `-10` unknown simId, `-99` panic)
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerFilterClientsAll(
    env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
    client_count: jint,
    clients_buf: JByteBuffer,
    out_pairs_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let cc = client_count.max(0) as usize;
        if cc == 0 {
            return 0;
        }
        unsafe {
            let clients = match direct_buf_as_slice::<[i64; 4]>(&env, &clients_buf) {
                Some(s) if s.len() >= cc => &s[..cc],
                _ => return -1,
            };
            let out_pairs = match direct_buf_as_slice_mut::<i32>(&env, &out_pairs_buf) {
                Some(s) => s,
                None => return -2,
            };
            server_sim::with_sim_read(sim_id, |sim| {
                match sim.filter_rails_for_clients_all(clients, out_pairs) {
                    Ok(n) => n as jint,
                    Err(needed) => encode_server_filter_overflow(needed),
                }
            })
            .unwrap_or(-10)
        }
    }))
    .unwrap_or(-99)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerReserveSignalBlock(
    _env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
    start_rail: jint,
    vehicle_id: jlong,
    color: jlong,
    currently_blocked: jboolean,
) -> jint {
    server_sim::with_sim_write(sim_id, |sim| {
        sim.reserve_signal_block(
            start_rail.max(0) as usize,
            vehicle_id,
            color,
            currently_blocked == JNI_TRUE,
        ) as jint
    })
    .unwrap_or(-10)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerTickBatch(
    env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
    millis_elapsed: jlong,
    client_count: jint,
    clients_buf: JByteBuffer,
    out_events_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        let cc = client_count.max(0) as usize;
        let clients = if cc == 0 || clients_buf.is_null() {
            &[][..]
        } else {
            match direct_buf_as_slice::<[i64; 4]>(&env, &clients_buf) {
                Some(s) if s.len() >= cc => &s[..cc],
                _ => return -1,
            }
        };
        let out_events = if out_events_buf.is_null() {
            &mut [][..]
        } else {
            match direct_buf_as_slice_mut::<i32>(&env, &out_events_buf) {
                Some(s) => s,
                None => return -2,
            }
        };
        server_sim::with_sim_write(sim_id, |sim| {
            sim.tick_batch(millis_elapsed, clients, out_events) as jint
        })
        .unwrap_or(-10)
    }))
    .unwrap_or(-99)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerResetVehicleSegments(
    _env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
) {
    let _ = server_sim::with_sim_write(sim_id, |sim| sim.reset_vehicle_segments());
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerAddVehicleSegments(
    env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
    count: jint,
    rail_indices_buf: JByteBuffer,
    starts_buf: JByteBuffer,
    ends_buf: JByteBuffer,
    vehicle_ids_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = count.max(0) as usize;
        if n == 0 {
            return 0;
        }
        unsafe {
            let ridx = match direct_buf_as_slice::<i32>(&env, &rail_indices_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -1,
            };
            let starts = match direct_buf_as_slice::<f64>(&env, &starts_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -2,
            };
            let ends = match direct_buf_as_slice::<f64>(&env, &ends_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -3,
            };
            let vids = match direct_buf_as_slice::<i64>(&env, &vehicle_ids_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -4,
            };
            server_sim::with_sim_write(sim_id, |sim| {
                sim.add_vehicle_segments_batch(ridx, starts, ends, vids) as jint
            })
            .unwrap_or(-10)
        }
    }))
    .unwrap_or(-99)
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerSolveVehicleOverlaps(
    env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
    count: jint,
    rail_indices_buf: JByteBuffer,
    starts_buf: JByteBuffer,
    ends_buf: JByteBuffer,
    reverse_flags_buf: JByteBuffer,
    vehicle_ids_buf: JByteBuffer,
    out_overlaps_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = count.max(0) as usize;
        if n == 0 {
            return 0;
        }
        unsafe {
            let ridx = match direct_buf_as_slice::<i32>(&env, &rail_indices_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -1,
            };
            let starts = match direct_buf_as_slice::<f64>(&env, &starts_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -2,
            };
            let ends = match direct_buf_as_slice::<f64>(&env, &ends_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -3,
            };
            let rev = match direct_buf_as_slice::<u8>(&env, &reverse_flags_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -4,
            };
            let vids = match direct_buf_as_slice::<i64>(&env, &vehicle_ids_buf) {
                Some(s) if s.len() >= n => &s[..n],
                _ => return -5,
            };
            let out = match direct_buf_as_slice_mut::<f64>(&env, &out_overlaps_buf) {
                Some(s) if s.len() >= n => &mut s[..n],
                _ => return -6,
            };
            server_sim::with_sim_read(sim_id, |sim| {
                sim.solve_vehicle_overlaps_batch(ridx, starts, ends, rev, vids, out) as jint
            })
            .unwrap_or(-10)
        }
    }))
    .unwrap_or(-99)
}

// ============================================================================
// 7. Client/Render O(1) Light-Section Invalidation Index (0.2.0)
// ============================================================================

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeRailSectionRegister(
    _env: JNIEnv,
    _class: JClass,
    id: jint,
    min_sec_x: jint,
    min_sec_y: jint,
    min_sec_z: jint,
    max_sec_x: jint,
    max_sec_y: jint,
    max_sec_z: jint,
) {
    let _ = catch_unwind(|| {
        rail_section_index::register(
            id, min_sec_x, min_sec_y, min_sec_z, max_sec_x, max_sec_y, max_sec_z,
        );
    });
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeRailSectionUnregister(
    _env: JNIEnv,
    _class: JClass,
    id: jint,
) {
    let _ = catch_unwind(|| {
        rail_section_index::unregister(id);
    });
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeRailSectionClear(
    _env: JNIEnv,
    _class: JClass,
) {
    let _ = catch_unwind(|| {
        rail_section_index::clear();
    });
}

/// Zero-allocation O(1) light-section query.
/// Returns affected rail count (`>= 0`), `-(1024 + needed)` on overflow (`<= -1025`),
/// or `-1` null `outIds`, `-2` JNI array error, `-99` panic.
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeRailSectionQuery(
    env: JNIEnv,
    _class: JClass,
    sec_x: jint,
    sec_y: jint,
    sec_z: jint,
    out_ids: JIntArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        if out_ids.is_null() {
            return -1;
        }
        let cap = match env.get_array_length(&out_ids) {
            Ok(l) => l.max(0) as usize,
            Err(_) => return -2,
        };
        rail_section_index::with_query_slice(sec_x, sec_y, sec_z, |ids| {
            let needed = ids.len();
            if needed == 0 {
                return 0;
            }
            if needed > cap {
                return encode_server_filter_overflow(needed);
            }
            if env.set_int_array_region(&out_ids, 0, ids).is_err() {
                return -2;
            }
            needed as jint
        })
    }))
    .unwrap_or(-99)
}

// ============================================================================
// 8. Client/Render 6-Plane Gribb-Hartmann Camera Frustum + Distance Culler (0.2.0)
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeFrustumSetMatrix(
    env: JNIEnv,
    _class: JClass,
    m: JFloatArray,
    cam_x: jdouble,
    cam_y: jdouble,
    cam_z: jdouble,
    max_dist_sq: jdouble,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if m.is_null() {
            return;
        }
        let len = match env.get_array_length(&m) {
            Ok(l) if l >= 16 => l,
            _ => return,
        };
        let _ = len;
        let mut mat = [0.0_f32; 16];
        if env.get_float_array_region(&m, 0, &mut mat).is_ok() {
            frustum_cull::set_matrix(&mat, cam_x, cam_y, cam_z, max_dist_sq);
        }
    }));
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeFrustumGetPlanes(
    env: JNIEnv,
    _class: JClass,
    out_planes_24: JFloatArray,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if out_planes_24.is_null() {
            return;
        }
        if let Ok(len) = env.get_array_length(&out_planes_24) {
            if len >= 24 {
                let snap = frustum_cull::snapshot();
                let _ = env.set_float_array_region(&out_planes_24, 0, &snap.planes_f32);
            }
        }
    }));
}

/// Zero-allocation stack-chunked batch AABB culling (world-space `[minX,minY,minZ,maxX,maxY,maxZ] * count`).
/// Writes `1` (visible) / `0` (culled) into `outMask[..count]`.
/// Returns visible count (`>= 0`), or `-1` bad `aabbs`, `-2` bad `outMask`, `-3` JNI transfer error, `-99` panic.
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeFrustumTestAabbBatch(
    env: JNIEnv,
    _class: JClass,
    aabbs: JFloatArray,
    count: jint,
    out_mask: JByteArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = count.max(0) as usize;
        if n == 0 {
            return 0;
        }
        if aabbs.is_null() {
            return -1;
        }
        if out_mask.is_null() {
            return -2;
        }
        let aabbs_len = match env.get_array_length(&aabbs) {
            Ok(l) if l >= 0 && (l as usize) >= n.saturating_mul(6) => l as usize,
            _ => return -1,
        };
        let mask_len = match env.get_array_length(&out_mask) {
            Ok(l) if l >= 0 && (l as usize) >= n => l as usize,
            _ => return -2,
        };
        let _ = (aabbs_len, mask_len);

        // Snapshot frustum onto stack (240 bytes, Copy) so lock is released before JNI copies!
        let fr = frustum_cull::snapshot();
        const CHUNK: usize = 256;
        let mut aabb_chunk = [0.0_f32; CHUNK * 6];
        let mut mask_chunk = [0_i8; CHUNK];
        let mut visible_total = 0usize;
        let mut offset = 0usize;

        while offset < n {
            let take = (n - offset).min(CHUNK);
            if env
                .get_float_array_region(&aabbs, (offset * 6) as i32, &mut aabb_chunk[..take * 6])
                .is_err()
            {
                return -3;
            }
            visible_total += fr.test_aabb_batch_world(&aabb_chunk[..take * 6], take, &mut mask_chunk[..take]);
            if env
                .set_byte_array_region(&out_mask, offset as i32, &mask_chunk[..take])
                .is_err()
            {
                return -3;
            }
            offset += take;
        }

        frustum_cull::record_batch_stats(n, visible_total);
        visible_total as jint
    }))
    .unwrap_or(-99)
}

/// Optional high-precision batch AABB culler for pre-subtracted camera-relative `[rx0,ry0,rz0,rx1,ry1,rz1] * count`
/// (avoids float32 world-coord precision loss beyond +/-1,000,000 blocks).
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeFrustumTestRelativeAabbBatch(
    env: JNIEnv,
    _class: JClass,
    rel_aabbs: JFloatArray,
    count: jint,
    out_mask: JByteArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = count.max(0) as usize;
        if n == 0 {
            return 0;
        }
        if rel_aabbs.is_null() {
            return -1;
        }
        if out_mask.is_null() {
            return -2;
        }
        match env.get_array_length(&rel_aabbs) {
            Ok(l) if l >= 0 && (l as usize) >= n.saturating_mul(6) => {}
            _ => return -1,
        }
        match env.get_array_length(&out_mask) {
            Ok(l) if l >= 0 && (l as usize) >= n => {}
            _ => return -2,
        }

        let fr = frustum_cull::snapshot();
        const CHUNK: usize = 256;
        let mut aabb_chunk = [0.0_f32; CHUNK * 6];
        let mut mask_chunk = [0_i8; CHUNK];
        let mut visible_total = 0usize;
        let mut offset = 0usize;

        while offset < n {
            let take = (n - offset).min(CHUNK);
            if env
                .get_float_array_region(&rel_aabbs, (offset * 6) as i32, &mut aabb_chunk[..take * 6])
                .is_err()
            {
                return -3;
            }
            visible_total +=
                fr.test_aabb_batch_relative(&aabb_chunk[..take * 6], take, &mut mask_chunk[..take]);
            if env
                .set_byte_array_region(&out_mask, offset as i32, &mask_chunk[..take])
                .is_err()
            {
                return -3;
            }
            offset += take;
        }

        frustum_cull::record_batch_stats(n, visible_total);
        visible_total as jint
    }))
    .unwrap_or(-99)
}

// ============================================================================
// 9. Dense-ID Directed Rail-Graph Dijkstra Pathfinder (0.2.0)
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativePathfinderCreate(
    _env: JNIEnv,
    _class: JClass,
) -> jlong {
    catch_unwind(pathfinder::create_pathfinder).unwrap_or(-1)
}

#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativePathfinderDestroy(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let _ = catch_unwind(|| {
        pathfinder::destroy_pathfinder(handle);
    });
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativePathfinderSyncGraph(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    node_x: JLongArray,
    node_y: JLongArray,
    node_z: JLongArray,
    edge_from: JIntArray,
    edge_to: JIntArray,
    edge_from_angle: JIntArray,
    edge_to_angle: JIntArray,
    edge_len: JDoubleArray,
    edge_speed: JDoubleArray,
    edge_one_way: JByteArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        if node_x.is_null() || node_y.is_null() || node_z.is_null() {
            return -1;
        }
        if edge_from.is_null()
            || edge_to.is_null()
            || edge_from_angle.is_null()
            || edge_to_angle.is_null()
            || edge_len.is_null()
            || edge_speed.is_null()
            || edge_one_way.is_null()
        {
            return -2;
        }

        let n_nodes = match (
            env.get_array_length(&node_x),
            env.get_array_length(&node_y),
            env.get_array_length(&node_z),
        ) {
            (Ok(lx), Ok(ly), Ok(lz)) if lx >= 0 && lx == ly && ly == lz => lx as usize,
            _ => return -1,
        };
        let n_edges = match (
            env.get_array_length(&edge_from),
            env.get_array_length(&edge_to),
            env.get_array_length(&edge_from_angle),
            env.get_array_length(&edge_to_angle),
            env.get_array_length(&edge_len),
            env.get_array_length(&edge_speed),
            env.get_array_length(&edge_one_way),
        ) {
            (Ok(l0), Ok(l1), Ok(l2), Ok(l3), Ok(l4), Ok(l5), Ok(l6))
                if l0 >= 0
                    && l0 == l1
                    && l1 == l2
                    && l2 == l3
                    && l3 == l4
                    && l4 == l5
                    && l5 == l6 =>
            {
                l0 as usize
            }
            _ => return -2,
        };

        let mut nx = vec![0i64; n_nodes];
        let mut ny = vec![0i64; n_nodes];
        let mut nz = vec![0i64; n_nodes];
        if n_nodes > 0
            && (env.get_long_array_region(&node_x, 0, &mut nx).is_err()
                || env.get_long_array_region(&node_y, 0, &mut ny).is_err()
                || env.get_long_array_region(&node_z, 0, &mut nz).is_err())
        {
            return -3;
        }

        let mut ef = vec![0i32; n_edges];
        let mut et = vec![0i32; n_edges];
        let mut efa = vec![0i32; n_edges];
        let mut eta = vec![0i32; n_edges];
        let mut el = vec![0.0_f64; n_edges];
        let mut es = vec![0.0_f64; n_edges];
        let mut eow_i8 = vec![0i8; n_edges];
        if n_edges > 0
            && (env.get_int_array_region(&edge_from, 0, &mut ef).is_err()
                || env.get_int_array_region(&edge_to, 0, &mut et).is_err()
                || env.get_int_array_region(&edge_from_angle, 0, &mut efa).is_err()
                || env.get_int_array_region(&edge_to_angle, 0, &mut eta).is_err()
                || env.get_double_array_region(&edge_len, 0, &mut el).is_err()
                || env.get_double_array_region(&edge_speed, 0, &mut es).is_err()
                || env.get_byte_array_region(&edge_one_way, 0, &mut eow_i8).is_err())
        {
            return -3;
        }
        let eow: Vec<u8> = eow_i8.into_iter().map(|b| b as u8).collect();

        pathfinder::STAT_PF_SYNCS.fetch_add(1, Ordering::Relaxed);
        pathfinder::with_pf_write(handle, |pf| {
            match pf.sync_graph(&nx, &ny, &nz, &ef, &et, &efa, &eta, &el, &es, &eow) {
                Ok(cnt) => cnt as jint,
                Err(code) => code,
            }
        })
        .unwrap_or(-10)
    }))
    .unwrap_or(-99)
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativePathfinderFindPath(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    start_node: jint,
    start_angle: jint,
    end_node: jint,
    end_angle: jint,
    allow_turnback: jboolean,
    out_edge_indices: JIntArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        if out_edge_indices.is_null() {
            return -2;
        }
        let cap = match env.get_array_length(&out_edge_indices) {
            Ok(l) => l.max(0) as usize,
            Err(_) => return -2,
        };

        pathfinder::STAT_PF_QUERIES.fetch_add(1, Ordering::Relaxed);
        let mut jni_copy_err = false;
        let res = pathfinder::with_pf_read(handle, |pf| {
            pf.find_path_with(
                start_node,
                start_angle,
                end_node,
                end_angle,
                allow_turnback == JNI_TRUE,
                |path| {
                    if path.len() > cap {
                        return Err(path.len());
                    }
                    if !path.is_empty()
                        && env.set_int_array_region(&out_edge_indices, 0, path).is_err()
                    {
                        jni_copy_err = true;
                    }
                    Ok(())
                },
            )
        });
        if jni_copy_err {
            return -2;
        }
        match res {
            None => -10,
            Some(pathfinder::FindPathResult::NotFound) => -1,
            Some(pathfinder::FindPathResult::Overflow(needed)) => {
                encode_server_filter_overflow(needed)
            }
            Some(pathfinder::FindPathResult::Found(len)) => {
                pathfinder::STAT_PF_FOUND.fetch_add(1, Ordering::Relaxed);
                len as jint
            }
        }
    }))
    .unwrap_or(-99)
}

// ============================================================================
// 10. Server-side Rail Dirty Flags & Visibility Delta Tracking (0.2.0)
// ============================================================================

/// Syncs per-rail dirty flags (`0` = clean, non-zero = dirty) into the native simulator.
/// Zero heap allocation for `railCount <= 16,384` (stack buffer fast path).
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerSyncRailDirtyFlags(
    env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
    rail_count: jint,
    dirty_flags: JByteArray,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let n = rail_count.max(0) as usize;
        if n == 0 {
            return server_sim::with_sim_write(sim_id, |sim| sim.sync_rail_dirty_flags(&[]) as jint)
                .unwrap_or(-10);
        }
        if dirty_flags.is_null() {
            return -1;
        }
        match env.get_array_length(&dirty_flags) {
            Ok(l) if l >= 0 && (l as usize) >= n => {}
            _ => return -1,
        }

        const STACK_CAP: usize = 16_384;
        if n <= STACK_CAP {
            let mut raw = [0i8; STACK_CAP];
            if env.get_byte_array_region(&dirty_flags, 0, &mut raw[..n]).is_err() {
                return -2;
            }
            // Safe zero-copy view of initialized i8 slice as u8 (same size & alignment)
            let bytes: &[u8] = unsafe { std::slice::from_raw_parts(raw.as_ptr() as *const u8, n) };
            server_sim::with_sim_write(sim_id, |sim| sim.sync_rail_dirty_flags(bytes) as jint)
                .unwrap_or(-10)
        } else {
            let mut raw = vec![0i8; n];
            if env.get_byte_array_region(&dirty_flags, 0, &mut raw).is_err() {
                return -2;
            }
            let bytes: &[u8] = unsafe { std::slice::from_raw_parts(raw.as_ptr() as *const u8, n) };
            server_sim::with_sim_write(sim_id, |sim| sim.sync_rail_dirty_flags(bytes) as jint)
                .unwrap_or(-10)
        }
    }))
    .unwrap_or(-99)
}

/// Per-client rail-visibility delta filter emitting ONLY `ADDED` (0), `DIRTY` (1), and `REMOVED` (2)
/// events as `(rail_idx, (op << 30) | client_idx)` pairs into `outEventsBuf`.
/// Overflow returns `-(1024 + requiredEvents)` (`<= -1025`) without mutating cached visibility state.
#[no_mangle]
pub extern "system" fn Java_ai_frankrail_rustbridge_NativeBridge_nativeServerFilterClientsDelta(
    env: JNIEnv,
    _class: JClass,
    sim_id: jlong,
    client_count: jint,
    client_ids: JLongArray,
    clients_buf: JByteBuffer,
    out_events_buf: JByteBuffer,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        let cc = client_count.max(0) as usize;
        if cc == 0 {
            return server_sim::with_sim_write(sim_id, |sim| {
                sim.filter_rails_for_clients_delta(&[], &[], &mut []).unwrap_or(0) as jint
            })
            .unwrap_or(-10);
        }
        if client_ids.is_null() {
            return -3;
        }
        match env.get_array_length(&client_ids) {
            Ok(l) if l >= 0 && (l as usize) >= cc => {}
            _ => return -3,
        }

        const STACK_CLIENTS: usize = 256;
        let mut stack_ids = [0i64; STACK_CLIENTS];
        let mut heap_ids: Vec<i64> = Vec::new();
        let ids_slice: &[i64] = if cc <= STACK_CLIENTS {
            if env.get_long_array_region(&client_ids, 0, &mut stack_ids[..cc]).is_err() {
                return -3;
            }
            &stack_ids[..cc]
        } else {
            heap_ids.resize(cc, 0);
            if env.get_long_array_region(&client_ids, 0, &mut heap_ids).is_err() {
                return -3;
            }
            &heap_ids
        };

        unsafe {
            let clients = match direct_buf_as_slice::<[i64; 4]>(&env, &clients_buf) {
                Some(s) if s.len() >= cc => &s[..cc],
                _ => return -1,
            };
            let out_events = match direct_buf_as_slice_mut::<i32>(&env, &out_events_buf) {
                Some(s) => s,
                None => return -2,
            };
            server_sim::with_sim_write(sim_id, |sim| {
                match sim.filter_rails_for_clients_delta(ids_slice, clients, out_events) {
                    Ok(n) => n as jint,
                    Err(needed) => encode_server_filter_overflow(needed),
                }
            })
            .unwrap_or(-10)
        }
    }))
    .unwrap_or(-99)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes unit tests that mutate the global `platform_index` singleton concurrently.
    static PLATFORM_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn test_rail_math_and_platform_index_exact() {
        let _lock = PLATFORM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d0 = RailMathDesc {
            h1: 1.0,
            k1: 0.0,
            r1: 100.0,
            t_start1: 10.0,
            t_end1: 50.0,
            y_start: 64,
            y_end: 64,
            flags: 4 | 8,
            shape: 0,
            ..Default::default()
        };
        let d1 = RailMathDesc {
            h1: 1.0,
            k1: 0.0,
            r1: 105.0,
            t_start1: 10.0,
            t_end1: 50.0,
            y_start: 64,
            y_end: 64,
            flags: 4 | 8,
            shape: 0,
            ..Default::default()
        };
        let bounds = [[10, 64, 100, 50, 64, 100], [10, 64, 105, 50, 64, 105]];
        let has_rail = [1u8, 1u8];
        let descs = [d0, d1];
        assert_eq!(platform_index::sync_platforms(&bounds, &has_rail, &descs), 2);
        assert_eq!(platform_index::find_close_platform(25, 64, 101, 5), 0);
        assert_eq!(platform_index::find_close_platform(25, 64, 104, 5), 1);
        assert_eq!(platform_index::find_close_platform(250, 64, 250, 5), -1);
    }

    #[test]
    fn test_rail_tessellator_and_culler() {
        let math = RailMathDesc {
            h1: 1.0,
            k1: 0.0,
            r1: 0.0,
            t_start1: 0.0,
            t_end1: 32.0,
            y_start: 70,
            y_end: 74,
            flags: 4 | 8,
            shape: 0,
            light: 0x00F0_00F0,
            ..Default::default()
        };
        let batch = vec![BatchRailInput {
            math,
            min_x: 0.0,
            min_y: 70.0,
            min_z: -1.0,
            max_x: 32.0,
            max_y: 74.0,
            max_z: 1.0,
        }];
        let mut verts = vec![PackedRailVertex::default(); 512];
        let planes = [[0.0; 4]; 6];
        let (vis, segs, vcount) = rail_tessellator::tessellate_and_cull_batch(
            &batch, 16.0, 72.0, 0.0, 128.0, 1.0, 0.0, 1.0, 0.0, 0.5, 0.5, 0.065, false, &planes,
            &mut verts,
        );
        assert_eq!(vis, 1);
        assert_eq!(segs, 64);
        assert_eq!(vcount, 256);
        assert_eq!(verts[0].light, 0x00F0_00F0);
    }

    #[test]
    fn test_vehicle_transforms_and_server_sim() {
        let inp = vec![CarriageInput {
            front_x: 10.0,
            front_y: 65.0,
            front_z: 20.0,
            rear_x: 10.0,
            rear_y: 65.0,
            rear_z: 0.0,
            door_left_open: 1.0,
            door_right_open: 0.5,
            door_slide_meters: 0.8,
        }];
        let mut mats = vec![0.0_f32; 48];
        assert_eq!(
            vehicle_transform::solve_vehicle_transforms(&inp, 0.0, 65.0, 0.0, &mut mats),
            1
        );
        assert!((mats[12] - 10.0).abs() < 1e-5);
        assert!((mats[14] - 10.0).abs() < 1e-5);
        assert!((mats[30] - 10.8).abs() < 1e-5);
        assert!((mats[46] - 9.6).abs() < 1e-5);

        let sim = server_sim::create_simulator();
        server_sim::with_sim_write(sim, |s| {
            let bounds = [[0, 64, 0, 20, 64, 0], [20, 64, 0, 40, 64, 0]];
            let sig_off = [0, 1, 2];
            let sig_col = [0xFF0000i64, 0xFF0000i64];
            let adj_off = [0, 1, 2];
            let adj_tgt = [1, 0];
            assert_eq!(s.sync_rails(&bounds, &sig_off, &sig_col, &adj_off, &adj_tgt), 2);
            assert_eq!(s.reserve_signal_block(0, 42, 0xFF0000, true), 2);

            s.add_vehicle_segments_batch(&[0], &[5.0], &[15.0], &[100]);
            let mut ov = [0.0_f64; 2];
            s.solve_vehicle_overlaps_batch(&[0, 0], &[2.0, 2.0], &[10.0, 10.0], &[0, 0], &[200, 100], &mut ov);
            assert!((ov[0] - 3.0).abs() < 1e-9);
            assert!((ov[1] - (-1.0)).abs() < 1e-9);
        });
        server_sim::destroy_simulator(sim);
    }

    #[test]
    fn test_abi_struct_sizes() {
        assert_eq!(std::mem::size_of::<RailMathDesc>(), 120);
        assert_eq!(std::mem::size_of::<BatchRailInput>(), 168);
        assert_eq!(std::mem::size_of::<PackedRailVertex>(), 36);
        assert_eq!(std::mem::size_of::<CarriageInput>(), 72);
        assert_eq!(std::mem::size_of::<RouteMapSpec>(), 40);
    }

    #[test]
    fn test_texture_rasterizer_and_png() {
        let mut abgr = [0i32; 2];
        assert_eq!(texture_raster::rasterize_color_strip_abgr(&[0x112233, 0xFF00AA], &mut abgr), 2);
        assert_eq!(abgr[0], 0xFF33_2211_u32 as i32);
        assert_eq!(abgr[1], 0xFFAA_00FF_u32 as i32);

        let spec = RouteMapSpec {
            width: 256,
            height: 128,
            route_color_rgb: 0x00A859,
            bg_color_rgba: 0xFFFFFFFF,
            station_count: 10,
            current_station_idx: 4,
            interchange_mask: 0b0100101000,
            flags: 4,
            secondary_color_rgb: 0xE11D48,
        };
        let pm = texture_raster::rasterize_route_map_pixmap(&spec).unwrap();
        let png = texture_raster::encode_rgba_to_png(pm.width(), pm.height(), pm.data()).unwrap();
        assert!(png.len() > 200);
        assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature
    }

    #[test]
    fn test_tessellate_single_rail_overflow_returns_err() {
        let math = RailMathDesc {
            h1: 1.0,
            k1: 0.0,
            r1: 0.0,
            t_start1: 0.0,
            t_end1: 32.0,
            y_start: 70,
            y_end: 70,
            flags: 4 | 8,
            shape: 0,
            ..Default::default()
        };
        // 32m rail at 0.5m interval requires 64 segments (640 doubles).
        // Supplying capacity for only 10 segments (100 doubles) MUST return Err(64), NEVER truncate!
        let mut small_buf = vec![0.0_f64; 100];
        assert_eq!(
            rail_tessellator::tessellate_single_rail_segments(&math, 0.5, -0.5, 0.5, &mut small_buf),
            Err(64)
        );
        // Supplying exact 64 segments succeeds cleanly
        let mut exact_buf = vec![0.0_f64; 640];
        assert_eq!(
            rail_tessellator::tessellate_single_rail_segments(&math, 0.5, -0.5, 0.5, &mut exact_buf),
            Ok(64)
        );
    }

    #[test]
    fn test_server_sim_64_clients_no_truncation_and_resync() {
        let sim = server_sim::create_simulator();
        server_sim::with_sim_write(sim, |s| {
            // Place 64 distinct rails spaced 500 blocks apart along X, each matched by exactly 1 of 64 clients!
            let mut bounds = Vec::with_capacity(64);
            let mut clients = Vec::with_capacity(64);
            for i in 0..64i64 {
                let x0 = i * 500;
                bounds.push([x0, 64, 0, x0 + 20, 64, 0]);
                clients.push([x0 + 10, 64, 0, 50]);
            }
            assert_eq!(s.sync_rails(&bounds, &[], &[], &[], &[]), 64);

            // Too-small buffer MUST return Err(64), never silently drop client #32..#63
            let mut tiny_out = vec![0i32; 40]; // fits 20 pairs
            assert_eq!(s.filter_rails_for_clients_all(&clients, &mut tiny_out), Err(64));

            // Properly sized buffer returns ALL 64 (rail_idx, client_idx) pairs including client #31, #32, #63!
            let mut full_out = vec![0i32; 64 * 2];
            assert_eq!(s.filter_rails_for_clients_all(&clients, &mut full_out), Ok(64));
            for i in 0..64 {
                assert_eq!(full_out[i * 2], i as i32, "rail mismatch at client {}", i);
                assert_eq!(full_out[i * 2 + 1], i as i32, "client_idx mismatch at client {}", i);
            }

            // Legacy 31-client mask method MUST reject >31 clients with Err(-3), never silently truncate
            assert_eq!(s.filter_rails_for_clients(&clients, &mut full_out), Err(-3));

            // Same-count replacement test: move rail #63 from x=31500 to x=999000 while keeping total count=64
            bounds[63] = [999_000, 64, 0, 999_020, 64, 0];
            assert_eq!(s.sync_rails(&bounds, &[], &[], &[], &[]), 64);
            assert_eq!(s.filter_rails_for_clients_all(&clients, &mut full_out), Ok(63));
            // Moving client #63 to x=999010 immediately finds moved rail #63
            clients[63] = [999_010, 64, 0, 50];
            assert_eq!(s.filter_rails_for_clients_all(&clients, &mut full_out), Ok(64));
            assert_eq!(full_out[63 * 2], 63);
            assert_eq!(full_out[63 * 2 + 1], 63);
        });
        server_sim::destroy_simulator(sim);
    }

    #[test]
    fn test_platform_same_count_replacement_updates_index() {
        let _lock = PLATFORM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d_a = RailMathDesc {
            h1: 1.0, k1: 0.0, r1: 100.0, t_start1: 0.0, t_end1: 20.0,
            y_start: 64, y_end: 64, flags: 4 | 8, shape: 0, ..Default::default()
        };
        let d_b = RailMathDesc {
            h1: 1.0, k1: 0.0, r1: 500.0, t_start1: 0.0, t_end1: 20.0,
            y_start: 64, y_end: 64, flags: 4 | 8, shape: 0, ..Default::default()
        };
        // Initial sync: 1 platform at z=100 -> populates L1 cache at (10,64,100)
        assert_eq!(platform_index::sync_platforms(&[[0, 64, 100, 20, 64, 100]], &[1], &[d_a]), 1);
        assert_eq!(platform_index::find_close_platform(10, 64, 100, 5), 0);
        // Same-count replacement (still 1 platform, now at z=500): old L1 entry MUST NOT return 0!
        assert_eq!(platform_index::sync_platforms(&[[0, 64, 500, 20, 64, 500]], &[1], &[d_b]), 1);
        assert_eq!(platform_index::find_close_platform(10, 64, 100, 5), -1);
        assert_eq!(platform_index::find_close_platform(10, 64, 500, 5), 0);

        // Y-only p2.y replacement (same count, same X/Z/y1, p2.y extended from 64 -> 72):
        assert_eq!(platform_index::sync_platforms(&[[0, 64, 500, 20, 72, 500]], &[0], &[d_b]), 1);
        assert_eq!(platform_index::find_close_platform(10, 71, 500, 2), 0);
        // Shrinking p2.y back to 64 immediately invalidates L1 at y=71:
        assert_eq!(platform_index::sync_platforms(&[[0, 64, 500, 20, 64, 500]], &[0], &[d_b]), 1);
        assert_eq!(platform_index::find_close_platform(10, 71, 500, 2), -1);
    }

    #[test]
    fn test_server_filter_overflow_encoding_disjoint_from_jni_errors() {
        // Every non-overflow JNI error code MUST remain strictly > -SERVER_FILTER_OVERFLOW_OFFSET
        for err_code in [-1i32, -2, -3, -10, -99] {
            assert!(
                err_code >= -(SERVER_FILTER_OVERFLOW_OFFSET as i32),
                "JNI error {} collided with overflow band",
                err_code
            );
        }
        // Overflow for needed = 1..=1_000_000 encodes unambiguously <= -1025 and round-trips exact count
        for needed in [1usize, 2, 10, 64, 99, 1024, 4262, 1_000_000] {
            let encoded = encode_server_filter_overflow(needed);
            assert!(encoded < -(SERVER_FILTER_OVERFLOW_OFFSET as i32));
            assert_ne!(encoded, i32::MIN);
            let decoded = ((-encoded) as usize) - SERVER_FILTER_OVERFLOW_OFFSET;
            assert_eq!(decoded, needed);
        }
        // Extreme overflow clamps cleanly without wrapping to i32::MIN
        let extreme = encode_server_filter_overflow(usize::MAX);
        assert_eq!(extreme, -i32::MAX);
        assert_ne!(extreme, i32::MIN);
    }

    #[test]
    fn test_abi_version_and_self_test_constants() {
        assert_eq!(SELF_TEST_MAGIC, 0x4652_0100);
        assert_eq!(ABI_VERSION_0_2_0, 0x4652_0200);
    }

    #[test]
    fn test_rail_section_index_register_query_reregister_unregister_overflow() {
        let mut idx = rail_section_index::RailSectionIndex::new();

        // Register 10 rails overlapping section (2, 4, -3) -> tests inline (<=6) -> heap spill (>6)
        for id in 1..=10 {
            // Also pass intentionally reversed min/max on odd IDs to verify normalization
            if id % 2 == 1 {
                idx.register(id, 3, 4, -2, 1, 4, -4);
            } else {
                idx.register(id, 1, 4, -4, 3, 4, -2);
            }
        }
        assert_eq!(idx.entry_count(), 10);

        // Overflow returns Err(10) -> encodes unambiguously as -(1024 + 10) = -1034
        let mut small = [0i32; 4];
        let err = idx.query_into(2, 4, -3, &mut small).unwrap_err();
        assert_eq!(err, 10);
        assert_eq!(encode_server_filter_overflow(err), -1034);

        // Full query returns all 10 unique IDs
        let mut full = [0i32; 16];
        let n = idx.query_into(2, 4, -3, &mut full).unwrap();
        assert_eq!(n, 10);
        let mut sorted = full[..n].to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, (1..=10).collect::<Vec<i32>>());

        // Empty section returns 0 immediately
        assert_eq!(idx.query_into(99, 4, 99, &mut full).unwrap(), 0);

        // Re-register ID 5 at a new section (10, 5, 10) -> removed from old sections, zero duplicates!
        idx.register(5, 10, 5, 10, 10, 5, 10);
        assert!(!idx.query_slice(2, 4, -3).contains(&5));
        assert_eq!(idx.query_slice(2, 4, -3).len(), 9);
        assert_eq!(idx.query_slice(10, 5, 10), &[5]);

        // Idempotent re-register with same bounds keeps exact single entry
        idx.register(5, 10, 5, 10, 10, 5, 10);
        assert_eq!(idx.query_slice(10, 5, 10), &[5]);

        // Unregister removes empty section buckets cleanly
        assert!(idx.unregister(5));
        assert!(!idx.unregister(5));
        assert!(idx.query_slice(10, 5, 10).is_empty());

        // Clear wipes everything cleanly
        idx.clear();
        assert_eq!(idx.entry_count(), 0);
        assert_eq!(idx.section_count(), 0);
        assert!(idx.query_slice(2, 4, -3).is_empty());
    }

    #[test]
    fn test_frustum_cull_gribb_hartmann_planes_and_batch() {
        // Standard OpenGL perspective matrix (column-major):
        // FOV_y = 90 deg (f = 1.0), aspect = 1.0, near = 1.0, far = 200.0, looking along -Z
        let near = 1.0_f32;
        let far = 200.0_f32;
        let proj_col_major: [f32; 16] = [
            1.0, 0.0, 0.0, 0.0, // col 0
            0.0, 1.0, 0.0, 0.0, // col 1
            0.0, 0.0, -(far + near) / (far - near), -1.0, // col 2
            0.0, 0.0, -(2.0 * far * near) / (far - near), 0.0, // col 3
        ];

        // Uninitialized frustum conservatively passes all geometry
        let mut fr = frustum_cull::FrustumState::default();
        let mut mask = [0i8; 8];
        let cam_x = 500.0_f64;
        let cam_y = 70.0_f64;
        let cam_z = -300.0_f64;

        let world_aabbs: [f32; 8 * 6] = [
            // 0: Directly ahead at rel z = -20..-18 -> VISIBLE
            499.0, 69.0, -320.0, 501.0, 71.0, -318.0,
            // 1: Behind camera at rel z = +5..+8 -> CULLED (near plane)
            499.0, 69.0, -295.0, 501.0, 71.0, -292.0,
            // 2: Far to the left at rel x = -50..-48, z = -10..-8 -> CULLED (left plane; |x| > |z|)
            450.0, 69.0, -310.0, 452.0, 71.0, -308.0,
            // 3: Far to the right at rel x = +50..+52, z = -10..-8 -> CULLED (right plane)
            550.0, 69.0, -310.0, 552.0, 71.0, -308.0,
            // 4: Far above at rel y = +50..+52, z = -10..-8 -> CULLED (top plane)
            499.0, 120.0, -310.0, 501.0, 122.0, -308.0,
            // 5: Inside frustum cone at rel z = -150..-148, but beyond maxDist = 100 -> CULLED (distance)
            499.0, 69.0, -450.0, 501.0, 71.0, -448.0,
            // 6: Straddling left frustum edge at rel x = -12..-8, z = -10..-9 -> VISIBLE
            488.0, 69.0, -310.0, 492.0, 71.0, -309.0,
            // 7: Large box enclosing camera (rel -2..+2, -2..+2, -3..+3) -> VISIBLE
            498.0, 68.0, -303.0, 502.0, 72.0, -297.0,
        ];
        assert_eq!(fr.test_aabb_batch_world(&world_aabbs, 8, &mut mask), 8);

        // Configure frustum with maxDist = 100 (maxDistSq = 10000)
        fr.set_matrix(&proj_col_major, cam_x, cam_y, cam_z, 100.0 * 100.0);

        // Verify all 6 extracted planes have unit-length normals
        for i in 0..6 {
            let p = fr.planes_f64[i];
            let norm = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            assert!((norm - 1.0).abs() < 1e-9, "plane {} normal not unit length: {}", i, norm);
        }

        let vis = fr.test_aabb_batch_world(&world_aabbs, 8, &mut mask);
        assert_eq!(vis, 3);
        assert_eq!(mask, [1, 0, 0, 0, 0, 0, 1, 1]);

        // Verify camera-relative batch matches world batch bit-for-bit
        let mut rel_aabbs = [0.0_f32; 8 * 6];
        for i in 0..8 {
            let b = i * 6;
            rel_aabbs[b] = (world_aabbs[b] as f64 - cam_x) as f32;
            rel_aabbs[b + 1] = (world_aabbs[b + 1] as f64 - cam_y) as f32;
            rel_aabbs[b + 2] = (world_aabbs[b + 2] as f64 - cam_z) as f32;
            rel_aabbs[b + 3] = (world_aabbs[b + 3] as f64 - cam_x) as f32;
            rel_aabbs[b + 4] = (world_aabbs[b + 4] as f64 - cam_y) as f32;
            rel_aabbs[b + 5] = (world_aabbs[b + 5] as f64 - cam_z) as f32;
        }
        let mut rel_mask = [0i8; 8];
        assert_eq!(fr.test_aabb_batch_relative(&rel_aabbs, 8, &mut rel_mask), 3);
        assert_eq!(rel_mask, mask);

        // With distance culling disabled (maxDistSq = 0), box #5 (at z=-150 < far=200) becomes visible!
        fr.set_matrix(&proj_col_major, cam_x, cam_y, cam_z, 0.0);
        assert_eq!(fr.test_aabb_batch_world(&world_aabbs, 8, &mut mask), 4);
        assert_eq!(mask[5], 1);

        // Non-finite matrix resets safely to conservative pass-all
        let mut bad_mat = proj_col_major;
        bad_mat[0] = f32::NAN;
        fr.set_matrix(&bad_mat, cam_x, cam_y, cam_z, 100.0);
        assert_eq!(fr.test_aabb_batch_world(&world_aabbs, 8, &mut mask), 8);
    }

    #[test]
    fn test_pathfinder_shortest_path_angles_oneway_turnback_overflow() {
        use pathfinder::{FindPathResult, PathfinderGraph, EDGE_FLAG_CAN_TURN_BACK, EDGE_FLAG_ONE_WAY};

        // 1. Shortest-time route (2 fast hops @ 300 km/h) beats 1 slow direct hop (@ 40 km/h)
        //    AND enforces angle continuity (cannot take sharp 90-degree S edge from E arrival!)
        //    Nodes: 0(0,64,0), 1(100,64,0), 2(200,64,0), 3(100,64,50)
        //    Edge 0: 0 -> 2 direct slow: len=200, speed=40 (18,000 ms), E(0)->E(0), bidir
        //    Edge 1: 0 -> 1 fast leg 1:  len=110, speed=300 (1,320 ms), E(0)->E(0), bidir
        //    Edge 2: 1 -> 2 fast leg 2:  len=110, speed=300 (1,320 ms), E(0)->E(0), bidir
        //    Edge 3: 1 -> 3 sharp 90deg: len=50,  speed=300 (600 ms),   S(4)->S(4), bidir (unreachable from E!)
        //    Edge 4: 0 -> 3 curve E->S:  len=120, speed=120 (3,600 ms), E(0)->S(4), bidir
        let mut pf = PathfinderGraph::new();
        let nx = [0, 100, 200, 100];
        let ny = [64, 64, 64, 64];
        let nz = [0, 0, 0, 50];
        let ef = [0, 0, 1, 1, 0];
        let et = [2, 1, 2, 3, 3];
        let efa = [0, 0, 0, 4, 0];
        let eta = [0, 0, 0, 4, 4];
        let el = [200.0, 110.0, 110.0, 50.0, 120.0];
        let es = [40.0, 300.0, 300.0, 300.0, 120.0];
        let eow = [0u8, 0, 0, 0, 0];
        assert_eq!(pf.sync_graph(&nx, &ny, &nz, &ef, &et, &efa, &eta, &el, &es, &eow), Ok(5));

        let mut out = [0i32; 8];
        // Fast 2-hop express [1, 2] beats direct slow [0]
        assert_eq!(pf.find_path(0, 0, 2, 0, false, &mut out), FindPathResult::Found(2));
        assert_eq!(&out[..2], &[1, 2]);

        // Overflow encoding check: 1-slot buffer MUST return Overflow(2) -> -(1024 + 2) = -1026
        let mut tiny = [0i32; 1];
        assert_eq!(pf.find_path(0, 0, 2, 0, false, &mut tiny), FindPathResult::Overflow(2));
        assert_eq!(encode_server_filter_overflow(2), -1026);

        // Angle continuity: going 0(E) -> 3(S) CANNOT take 0->1(E) then sharp 1->3(S); must take curve edge 4!
        assert_eq!(pf.find_path(0, 0, 3, 4, false, &mut out), FindPathResult::Found(1));
        assert_eq!(&out[..1], &[4]);

        // Bidirectional curved reversal: starting at 3 heading N(12) = opposite(S),
        // reverse of edge 4 arrives at 0 heading W(8) = opposite(E)!
        assert_eq!(pf.find_path(3, 12, 0, 8, false, &mut out), FindPathResult::Found(1));
        assert_eq!(&out[..1], &[4]);

        // 2. One-way & Turnback rules:
        //    0 --edge0(one-way E->E)--> 1 --edge1(bidir E->E)--> 2
        let nx2 = [0, 50, 100];
        let ny2 = [64, 64, 64];
        let nz2 = [0, 0, 0];
        let ef2 = [0, 1];
        let et2 = [1, 2];
        let efa2 = [0, 0];
        let eta2 = [0, 0];
        let el2 = [50.0, 50.0];
        let es2 = [80.0, 80.0];
        let eow2 = [EDGE_FLAG_ONE_WAY, 0u8];
        assert_eq!(pf.sync_graph(&nx2, &ny2, &nz2, &ef2, &et2, &efa2, &eta2, &el2, &es2, &eow2), Ok(2));

        // One-way edge 0 blocks reverse 1(W) -> 0(W) even with allow_turnback = true!
        assert_eq!(pf.find_path(1, 8, 0, 8, true, &mut out), FindPathResult::NotFound);

        // Bidirectional edge 1 without turnback flag: 0(E) -> 1(W) fails when allow_turnback=false
        assert_eq!(pf.find_path(0, 0, 1, 8, false, &mut out), FindPathResult::NotFound);
        // With query-level allow_turnback=true: reverses at node 2 back to 1(W) -> [0, 1, 1]
        assert_eq!(pf.find_path(0, 0, 1, 8, true, &mut out), FindPathResult::Found(3));
        assert_eq!(&out[..3], &[0, 1, 1]);

        // With MTR per-rail EDGE_FLAG_CAN_TURN_BACK on edge 1: succeeds even with allow_turnback=false!
        let eow2_tb = [EDGE_FLAG_ONE_WAY, EDGE_FLAG_CAN_TURN_BACK];
        assert_eq!(
            pf.sync_graph(&nx2, &ny2, &nz2, &ef2, &et2, &efa2, &eta2, &el2, &es2, &eow2_tb),
            Ok(2)
        );
        assert_eq!(pf.find_path(0, 0, 1, 8, false, &mut out), FindPathResult::Found(3));
        assert_eq!(&out[..3], &[0, 1, 1]);

        // 3. Dense 2,000-node hub stress test (verifies zero timeouts & scratch reuse)
        let n_hub = 2_000usize;
        let hx: Vec<i64> = (0..n_hub).map(|i| (i as i64) * 20).collect();
        let hy = vec![64i64; n_hub];
        let hz = vec![0i64; n_hub];
        let mut hef = Vec::with_capacity(n_hub * 2);
        let mut het = Vec::with_capacity(n_hub * 2);
        let mut hefa = Vec::with_capacity(n_hub * 2);
        let mut heta = Vec::with_capacity(n_hub * 2);
        let mut hel = Vec::with_capacity(n_hub * 2);
        let mut hes = Vec::with_capacity(n_hub * 2);
        let mut heow = Vec::with_capacity(n_hub * 2);
        for i in 0..(n_hub - 1) {
            hef.push(i as i32);
            het.push((i + 1) as i32);
            hefa.push(0);
            heta.push(0);
            hel.push(20.0);
            hes.push(80.0);
            heow.push(0);
            if i + 5 < n_hub {
                // Express bypass jump every node
                hef.push(i as i32);
                het.push((i + 5) as i32);
                hefa.push(0);
                heta.push(0);
                hel.push(100.0);
                hes.push(250.0);
                heow.push(0);
            }
        }
        assert!(pf.sync_graph(&hx, &hy, &hz, &hef, &het, &hefa, &heta, &hel, &hes, &heow).is_ok());
        let mut big_out = vec![0i32; 2048];
        let t0 = std::time::Instant::now();
        let res = pf.find_path(0, 0, (n_hub - 1) as i32, 0, false, &mut big_out);
        let elapsed_us = t0.elapsed().as_micros();
        match res {
            FindPathResult::Found(len) => {
                // 1999 = 399 * 5 + 4 -> 399 express jumps + 4 local hops = 403 edges!
                assert_eq!(len, 403);
            }
            other => panic!("expected Found(403), got {:?}", other),
        }
        assert!(elapsed_us < 50_000, "dense 2k-node pathfinder too slow: {} us", elapsed_us);
    }

    #[test]
    fn test_server_sim_spatial_grid_exact_parity_and_bench_12468() {
        // Deterministic LCG generating a realistic 12,468-rail world matching jcmbench spread
        let mut seed: u64 = 0x5EED_CAFE_1246_8001;
        let mut next_u64 = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed
        };

        const N_RAILS: usize = 12_468;
        let mut bounds = Vec::with_capacity(N_RAILS);
        for i in 0..N_RAILS {
            let x0 = ((next_u64() % 4000) as i64) - 2000;
            let y0 = ((next_u64() % 120) as i64) + 8;
            let z0 = ((next_u64() % 4000) as i64) - 2000;
            // Include 10 long spanning rails (>1,200 blocks) to exercise overflow_rails path too
            let span = if i < 10 { 1400 } else { 15 + ((next_u64() % 65) as i64) };
            let dx = if (next_u64() & 1) == 0 { span } else { -span };
            let dz = if (next_u64() & 1) == 0 { span / 2 } else { -(span / 2) };
            bounds.push([x0, y0, z0, x0 + dx, y0 + 2, z0 + dz]);
        }

        let sim = server_sim::create_simulator();
        server_sim::with_sim_write(sim, |s| {
            assert_eq!(s.sync_rails(&bounds, &[], &[], &[], &[]), N_RAILS);

            for &n_clients in &[1usize, 4, 64, 128] {
                let mut clients = Vec::with_capacity(n_clients);
                for c in 0..n_clients {
                    let b = bounds[(c * 97) % N_RAILS];
                    let cx = (b[0] + b[3]) / 2;
                    let cy = (b[1] + b[4]) / 2;
                    let cz = (b[2] + b[5]) / 2;
                    clients.push([cx, cy, cz, 128]);
                }

                let mut out_fast = vec![0i32; N_RAILS * n_clients * 2];
                let mut out_ref = vec![0i32; N_RAILS * n_clients * 2];

                let cnt_fast = s.filter_rails_for_clients_all(&clients, &mut out_fast).unwrap();
                let cnt_ref = s.filter_rails_for_clients_all_brute_ref(&clients, &mut out_ref).unwrap();
                assert_eq!(cnt_fast, cnt_ref, "count mismatch for {} clients", n_clients);

                // Verify pairs are strictly grouped by rail_idx (each rail_idx appears in one contiguous run)
                let mut seen_rails = rustc_hash::FxHashSet::default();
                let mut prev_r = -1i32;
                let mut fast_set: Vec<(i32, i32)> = Vec::with_capacity(cnt_fast);
                for i in 0..cnt_fast {
                    let r = out_fast[i * 2];
                    let c = out_fast[i * 2 + 1];
                    if r != prev_r {
                        assert!(
                            seen_rails.insert(r),
                            "rail {} was not grouped contiguously for {} clients!",
                            r,
                            n_clients
                        );
                        prev_r = r;
                    }
                    fast_set.push((r, c));
                }
                let mut ref_set: Vec<(i32, i32)> = (0..cnt_ref)
                    .map(|i| (out_ref[i * 2], out_ref[i * 2 + 1]))
                    .collect();
                fast_set.sort_unstable();
                ref_set.sort_unstable();
                assert_eq!(fast_set, ref_set, "exact pair set mismatch for {} clients", n_clients);

                // Benchmark 4 clients and 64 clients before (0.1.1 brute) vs after (0.2.0 spatial grid)
                if n_clients == 4 || n_clients == 64 {
                    let iters = 200;
                    // Warmup
                    for _ in 0..10 {
                        let _ = s.filter_rails_for_clients_all_brute_ref(&clients, &mut out_ref);
                        let _ = s.filter_rails_for_clients_all(&clients, &mut out_fast);
                    }
                    let t_ref = std::time::Instant::now();
                    let mut sink = 0usize;
                    for _ in 0..iters {
                        sink += s.filter_rails_for_clients_all_brute_ref(&clients, &mut out_ref).unwrap();
                    }
                    let us_ref = (t_ref.elapsed().as_nanos() as f64) / 1000.0 / (iters as f64);

                    let t_fast = std::time::Instant::now();
                    for _ in 0..iters {
                        sink += s.filter_rails_for_clients_all(&clients, &mut out_fast).unwrap();
                    }
                    let us_fast = (t_fast.elapsed().as_nanos() as f64) / 1000.0 / (iters as f64);
                    assert!(sink > 0);
                    eprintln!(
                        "[BENCH server_sim {}c x {} rails] 0.1.1_linear={:.2} us -> 0.2.0_grid={:.2} us ({:.2}x speedup, pairs={})",
                        n_clients, N_RAILS, us_ref, us_fast, us_ref / us_fast.max(0.01), cnt_fast
                    );
                }
            }
        });
        server_sim::destroy_simulator(sim);
    }

    #[test]
    fn test_server_sim_dirty_flags_and_visibility_delta_tracking() {
        use server_sim::{DELTA_OP_ADDED, DELTA_OP_DIRTY, DELTA_OP_REMOVED};

        let sim = server_sim::create_simulator();
        server_sim::with_sim_write(sim, |s| {
            // 4 rails: rails 0,1 near x=0; rails 2,3 near x=1000
            let bounds = [
                [0, 64, 0, 20, 64, 0],
                [10, 64, 5, 30, 64, 5],
                [1000, 64, 0, 1020, 64, 0],
                [1010, 64, 5, 1030, 64, 5],
            ];
            assert_eq!(s.sync_rails(&bounds, &[], &[], &[], &[]), 4);

            let cids = [1001i64];
            let clients_near_0 = [[10, 64, 0, 50]];
            let mut ev = [0i32; 32];

            // Tick 1 (overflow check first): 1-pair buffer MUST return Err(2) WITHOUT mutating cache!
            let mut tiny = [0i32; 2];
            assert_eq!(s.filter_rails_for_clients_delta(&cids, &clients_near_0, &mut tiny), Err(2));

            // Retry with adequate buffer gets BOTH ADDED events (rails 0, 1)
            let n1 = s.filter_rails_for_clients_delta(&cids, &clients_near_0, &mut ev).unwrap();
            assert_eq!(n1, 2);
            assert_eq!((ev[0], (ev[1] as u32) >> 30, ev[1] & 0x3FFF_FFFF), (0, DELTA_OP_ADDED, 0));
            assert_eq!((ev[2], (ev[3] as u32) >> 30, ev[3] & 0x3FFF_FFFF), (1, DELTA_OP_ADDED, 0));

            // Tick 2 (steady-state, zero dirty flags): emits ZERO events!
            let n2 = s.filter_rails_for_clients_delta(&cids, &clients_near_0, &mut ev).unwrap();
            assert_eq!(n2, 0);

            // Tick 3: mark rail 1 (visible) and rail 3 (invisible) dirty -> emits ONLY 1 DIRTY event (rail 1)
            assert_eq!(s.sync_rail_dirty_flags(&[0, 1, 0, 1]), 2);
            let n3 = s.filter_rails_for_clients_delta(&cids, &clients_near_0, &mut ev).unwrap();
            assert_eq!(n3, 1);
            assert_eq!((ev[0], (ev[1] as u32) >> 30, ev[1] & 0x3FFF_FFFF), (1, DELTA_OP_DIRTY, 0));

            // Clear dirty flags & move client to x=1010 -> REMOVED(0,1) + ADDED(2,3) = 4 events!
            assert_eq!(s.sync_rail_dirty_flags(&[0, 0, 0, 0]), 0);
            let clients_near_1000 = [[1010, 64, 0, 50]];
            let n4 = s.filter_rails_for_clients_delta(&cids, &clients_near_1000, &mut ev).unwrap();
            assert_eq!(n4, 4);
            let mut ops: Vec<(i32, u32)> = (0..n4)
                .map(|i| (ev[i * 2], (ev[i * 2 + 1] as u32) >> 30))
                .collect();
            ops.sort_unstable();
            assert_eq!(
                ops,
                vec![
                    (0, DELTA_OP_REMOVED),
                    (1, DELTA_OP_REMOVED),
                    (2, DELTA_OP_ADDED),
                    (3, DELTA_OP_ADDED),
                ]
            );

            // Disconnect client (0 clients), then reconnect -> re-emits ADDED(2,3)!
            assert_eq!(s.filter_rails_for_clients_delta(&[], &[], &mut ev).unwrap(), 0);
            let n5 = s.filter_rails_for_clients_delta(&cids, &clients_near_1000, &mut ev).unwrap();
            assert_eq!(n5, 2);
            assert_eq!((ev[0], (ev[1] as u32) >> 30), (2, DELTA_OP_ADDED));
            assert_eq!((ev[2], (ev[3] as u32) >> 30), (3, DELTA_OP_ADDED));
        });
        server_sim::destroy_simulator(sim);
    }

    #[test]
    fn test_rail_section_index_extreme_coords_and_span_guard() {
        let mut idx = rail_section_index::RailSectionIndex::new();
        // Negative extreme coordinates (zero hash aliasing)
        idx.register(42, -100_000, -16, -200_000, -99_999, -15, -199_999);
        assert_eq!(idx.query_slice(-100_000, -16, -200_000), &[42]);
        assert_eq!(idx.query_slice(-99_999, -15, -199_999), &[42]);
        assert!(idx.query_slice(-100_001, -16, -200_000).is_empty());

        // Pathological huge span (> MAX_SECTIONS_PER_ENTRY) is safely ignored without OOM/panic
        idx.register(999, -1_000_000, -100, -1_000_000, 1_000_000, 100, 1_000_000);
        assert_eq!(idx.entry_count(), 1);
        assert!(idx.query_slice(0, 0, 0).is_empty());

        // Global singleton round-trip
        rail_section_index::clear();
        rail_section_index::register(77, 5, 4, -7, 6, 4, -7);
        let found = rail_section_index::with_query_slice(6, 4, -7, |s| s.to_vec());
        assert_eq!(found, vec![77]);
        rail_section_index::unregister(77);
        let empty = rail_section_index::with_query_slice(6, 4, -7, |s| s.to_vec());
        assert!(empty.is_empty());
    }

    #[test]
    fn test_frustum_cull_rotated_camera_and_3024_be_batch_perf() {
        // Column-major M = P * V for camera rotated 90 deg right (looking along +X; +Z is right, +Y is up)
        // Verifies non-diagonal off-axis Gribb-Hartmann column-major row extraction!
        let near = 1.0_f32;
        let far = 200.0_f32;
        let a = -(far + near) / (far - near);
        let b = -(2.0 * far * near) / (far - near);
        let m_rot_pos_x: [f32; 16] = [
            0.0, 0.0, -a, 1.0, // col 0
            0.0, 1.0, 0.0, 0.0, // col 1
            1.0, 0.0, 0.0, 0.0, // col 2
            0.0, 0.0, b, 0.0, // col 3
        ];

        let mut fr = frustum_cull::FrustumState::default();
        fr.set_matrix(&m_rot_pos_x, 100.0, 64.0, 200.0, 150.0 * 150.0);

        let boxes: [f32; 6 * 6] = [
            // 0: Ahead along +X (rel +20, 0, 0) -> VISIBLE
            119.0, 63.0, 199.0, 121.0, 65.0, 201.0,
            // 1: Behind along -X (rel -10, 0, 0) -> CULLED (Near)
            89.0, 63.0, 199.0, 91.0, 65.0, 201.0,
            // 2: Far left along -Z (rel +20, 0, -80) -> CULLED (Left)
            119.0, 63.0, 119.0, 121.0, 65.0, 121.0,
            // 3: Far right along +Z (rel +20, 0, +80) -> CULLED (Right)
            119.0, 63.0, 279.0, 121.0, 65.0, 281.0,
            // 4: Ahead along +X beyond maxDist=150 (rel +170, 0, 0) -> CULLED (Dist)
            269.0, 63.0, 199.0, 271.0, 65.0, 201.0,
            // 5: Ahead along +X beyond far=200 (rel +250, 0, 0) -> CULLED (Far & Dist)
            349.0, 63.0, 199.0, 351.0, 65.0, 201.0,
        ];
        let mut mask = [0i8; 6];
        assert_eq!(fr.test_aabb_batch_world(&boxes, 6, &mut mask), 1);
        assert_eq!(mask, [1, 0, 0, 0, 0, 0]);

        // Benchmark 3,024 BlockEntity AABBs (matching cert011-on-1.jfr PSD/APG/sign count)
        const N_BE: usize = 3_024;
        let mut aabbs = Vec::with_capacity(N_BE * 6);
        for i in 0..N_BE {
            let fx = ((i % 64) as f32) * 8.0 - 150.0;
            let fz = ((i / 64) as f32) * 8.0 - 100.0;
            aabbs.extend_from_slice(&[fx, 64.0, fz, fx + 1.0, 66.0, fz + 1.0]);
        }
        let mut big_mask = vec![0i8; N_BE];
        let iters = 500;
        let t0 = std::time::Instant::now();
        let mut vis_sum = 0usize;
        for _ in 0..iters {
            vis_sum += fr.test_aabb_batch_world(&aabbs, N_BE, &mut big_mask);
        }
        let us = (t0.elapsed().as_nanos() as f64) / 1000.0 / (iters as f64);
        assert!(vis_sum > 0 && vis_sum < N_BE * iters);
        eprintln!(
            "[BENCH frustum_cull 3024 BEs] {:.2} us/frame (visible={}/{})",
            us,
            vis_sum / iters,
            N_BE
        );
    }

    #[test]
    fn test_pathfinder_parallel_edges_disconnected_and_unconstrained_angles() {
        use pathfinder::{FindPathResult, PathfinderGraph};

        let mut pf = PathfinderGraph::new();
        // Nodes: 0, 1 (connected by 3 parallel edges), 2 (disconnected island)
        // Edge 0: 0->1 slow (40 km/h), len=100
        // Edge 1: 0->1 blocked (0 km/h), len=100 -> must be skipped!
        // Edge 2: 0->1 express (240 km/h), len=100 -> must win!
        let nx = [0, 100, 999];
        let ny = [64, 64, 64];
        let nz = [0, 0, 0];
        let ef = [0, 0, 0];
        let et = [1, 1, 1];
        let efa = [0, 0, 0];
        let eta = [0, 0, 0];
        let el = [100.0, 100.0, 100.0];
        let es = [40.0, 0.0, 240.0];
        let eow = [0u8, 0, 0];
        assert_eq!(pf.sync_graph(&nx, &ny, &nz, &ef, &et, &efa, &eta, &el, &es, &eow), Ok(3));

        let mut out = [0i32; 8];
        // Unconstrained startAngle=-1 and endAngle=-1 selects fastest parallel edge #2!
        assert_eq!(pf.find_path(0, -1, 1, -1, false, &mut out), FindPathResult::Found(1));
        assert_eq!(out[0], 2);

        // Disconnected node returns NotFound
        assert_eq!(pf.find_path(0, -1, 2, -1, true, &mut out), FindPathResult::NotFound);

        // Same start/end node with matching angle -> 0 edges
        assert_eq!(pf.find_path(0, 0, 0, 0, false, &mut out), FindPathResult::Found(0));
        // Same start/end node with opposite angle and allow_turnback=false -> NotFound (no loop)
        assert_eq!(pf.find_path(0, 0, 0, 8, false, &mut out), FindPathResult::NotFound);
    }

    #[test]
    fn test_server_sim_extreme_i64_and_negative_radius_fallback() {
        let sim = server_sim::create_simulator();
        server_sim::with_sim_write(sim, |s| {
            // Coordinates beyond I32_COORD_LIMIT trigger exact i64 fallback seamlessly
            let big = 2_000_000_000_i64;
            let bounds = [
                [big, 64, big, big + 100, 64, big + 100],
                [-big - 100, 64, -big - 100, -big, 64, -big],
            ];
            assert_eq!(s.sync_rails(&bounds, &[], &[], &[], &[]), 2);
            let clients = [
                [big + 50, 64, big + 50, 10],
                [big + 50, 64, big + 50, -20], // negative radius still matches wide 100x100 rail!
                [-big - 50, 64, -big - 50, 10],
            ];
            let mut out_fast = [0i32; 32];
            let mut out_ref = [0i32; 32];
            let cf = s.filter_rails_for_clients_all(&clients, &mut out_fast).unwrap();
            let cr = s.filter_rails_for_clients_all_brute_ref(&clients, &mut out_ref).unwrap();
            assert_eq!(cf, cr);
            let mut sf: Vec<_> = (0..cf).map(|i| (out_fast[i * 2], out_fast[i * 2 + 1])).collect();
            let mut sr: Vec<_> = (0..cr).map(|i| (out_ref[i * 2], out_ref[i * 2 + 1])).collect();
            sf.sort_unstable();
            sr.sort_unstable();
            assert_eq!(sf, sr);
        });
        server_sim::destroy_simulator(sim);
    }
}
