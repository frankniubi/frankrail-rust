//! Client/Render Native Parallel Rail Spline Tessellator & Frustum Culler.
//!
//! 1. Exact MTR `DefaultRailMeshCache.isPageVisible` visibility test + 6-plane frustum culler.
//! 2. Rayon-parallel batch 3D spline tessellation producing packed OpenGL VBO vertices
//!    (`x, y, z, u, v, nx, ny, nz, light` = 36 bytes/vertex, 4 quad vertices/segment)
//!    directly into a Direct ByteBuffer for zero-copy `glBufferData` upload!
//! 3. Single-rail native segment tessellator matching `DefaultRailMeshCache.prepare`
//!    (`10 * f64` per segment + exact page bounds), eliminating Java `Vector` & lambda churn.

use crate::rail_math::RailMathDesc;
use rayon::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

pub static STAT_RAILS_TESSELLATED: AtomicU64 = AtomicU64::new(0);
pub static STAT_SEGMENTS_EMITTED: AtomicU64 = AtomicU64::new(0);
pub static STAT_CULL_BATCHES: AtomicU64 = AtomicU64::new(0);

/// Packed 36-byte OpenGL-ready rail vertex (Position3f + UV2f + Normal3f + PackedLight1u).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PackedRailVertex {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub u: f32,
    pub v: f32,
    pub nx: f32,
    pub ny: f32,
    pub nz: f32,
    pub light: u32,
}

/// Packed rail descriptor with AABB bounds for batch frustum culling + tessellation (176 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct BatchRailInput {
    pub math: RailMathDesc,
    pub min_x: f64,
    pub min_y: f64,
    pub min_z: f64,
    pub max_x: f64,
    pub max_y: f64,
    pub max_z: f64,
}

/// Exact match to `DefaultRailMeshCache.isPageVisible(...)`.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
pub fn is_page_visible(
    min_x: f64,
    min_y: f64,
    min_z: f64,
    max_x: f64,
    max_y: f64,
    max_z: f64,
    cam_x: f64,
    cam_y: f64,
    cam_z: f64,
    render_dist: f64,
    yaw_cos: f32,
    yaw_sin: f32,
    pitch_cos: f32,
    pitch_sin: f32,
) -> bool {
    let clamped_x = min_x.max(max_x.min(cam_x));
    let clamped_z = min_z.max(max_z.min(cam_z));
    let dx = clamped_x - cam_x;
    let dz = clamped_z - cam_z;
    let dist_sq = dx * dx + dz * dz;
    if dist_sq > render_dist * render_dist {
        return false;
    }
    if dist_sq <= 1024.0 {
        return true;
    }
    let fx = (-yaw_sin * pitch_cos) as f64;
    let fy = (-pitch_sin) as f64;
    let fz = (yaw_cos * pitch_cos) as f64;
    let px = if fx >= 0.0 { max_x } else { min_x };
    let py = if fy >= 0.0 { max_y } else { min_y };
    let pz = if fz >= 0.0 { max_z } else { min_z };
    (px - cam_x) * fx + (py - cam_y) * fy + (pz - cam_z) * fz >= 0.0
}

/// Optional 6-plane frustum test (each plane = `[a, b, c, d]` where `ax+by+cz+d >= 0` is inside).
#[inline(always)]
pub fn intersects_frustum_planes(
    min_x: f64,
    min_y: f64,
    min_z: f64,
    max_x: f64,
    max_y: f64,
    max_z: f64,
    planes: &[[f64; 4]; 6],
) -> bool {
    for p in planes {
        let px = if p[0] >= 0.0 { max_x } else { min_x };
        let py = if p[1] >= 0.0 { max_y } else { min_y };
        let pz = if p[2] >= 0.0 { max_z } else { min_z };
        if p[0] * px + p[1] * py + p[2] * pz + p[3] < 0.0 {
            return false;
        }
    }
    true
}

/// Emits 4 packed vertices for one rail quad segment, matching
/// `DefaultRailMeshCache.appendSegmentVertices` exactly.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
pub fn emit_segment_quad(
    out: &mut Vec<PackedRailVertex>,
    origin_x: f64,
    origin_y: f64,
    origin_z: f64,
    x1: f64,
    z1: f64,
    x2: f64,
    z2: f64,
    x3: f64,
    z3: f64,
    x4: f64,
    z4: f64,
    y1: f64,
    y2: f64,
    y_offset: f32,
    light: u32,
) {
    let tex_offset = (((x1 + z1) as i32) % 4) as f32 * 0.25;
    let v0 = 0.1875 + tex_offset;
    let v1 = 0.3125 + tex_offset;

    let lx1 = (x1 - origin_x) as f32;
    let lx2 = (x2 - origin_x) as f32;
    let lx3 = (x3 - origin_x) as f32;
    let lx4 = (x4 - origin_x) as f32;
    let ly1 = (y1 - origin_y) as f32 + y_offset;
    let ly2 = (y2 - origin_y) as f32 + y_offset;
    let lz1 = (z1 - origin_z) as f32;
    let lz2 = (z2 - origin_z) as f32;
    let lz3 = (z3 - origin_z) as f32;
    let lz4 = (z4 - origin_z) as f32;

    out.push(PackedRailVertex {
        x: lx1,
        y: ly1,
        z: lz1,
        u: 0.0,
        v: v1,
        nx: 0.0,
        ny: 1.0,
        nz: 0.0,
        light,
    });
    out.push(PackedRailVertex {
        x: lx2,
        y: ly1 + 0.003125,
        z: lz2,
        u: 1.0,
        v: v1,
        nx: 0.0,
        ny: 1.0,
        nz: 0.0,
        light,
    });
    out.push(PackedRailVertex {
        x: lx3,
        y: ly2,
        z: lz3,
        u: 1.0,
        v: v0,
        nx: 0.0,
        ny: 1.0,
        nz: 0.0,
        light,
    });
    out.push(PackedRailVertex {
        x: lx4,
        y: ly2 + 0.003125,
        z: lz4,
        u: 0.0,
        v: v0,
        nx: 0.0,
        ny: 1.0,
        nz: 0.0,
        light,
    });
}

/// Tessellates a single rail into flat `10 * f64` segments (`x1,z1,x2,z2,x3,z3,x4,z4,y1,y2`),
/// writing into `out_doubles`. Returns `Ok(seg_count)` on success, or `Err(total_needed_segs)`
/// if `out_doubles` capacity is exceeded (NEVER silently truncates segments!).
pub fn tessellate_single_rail_segments(
    desc: &RailMathDesc,
    interval: f64,
    offset_radius1: f32,
    offset_radius2: f32,
    out_doubles: &mut [f64],
) -> Result<usize, usize> {
    let max_segs = out_doubles.len() / 10;
    let mut seg_count = 0usize;
    let mut overflow = false;
    desc.render(
        interval,
        offset_radius1,
        offset_radius2,
        |x1, z1, x2, z2, x3, z3, x4, z4, y1, y2| {
            if seg_count < max_segs {
                let base = seg_count * 10;
                out_doubles[base] = x1;
                out_doubles[base + 1] = z1;
                out_doubles[base + 2] = x2;
                out_doubles[base + 3] = z2;
                out_doubles[base + 4] = x3;
                out_doubles[base + 5] = z3;
                out_doubles[base + 6] = x4;
                out_doubles[base + 7] = z4;
                out_doubles[base + 8] = y1;
                out_doubles[base + 9] = y2;
            } else {
                overflow = true;
            }
            seg_count += 1;
        },
    );
    if overflow {
        return Err(seg_count);
    }
    STAT_RAILS_TESSELLATED.fetch_add(1, Ordering::Relaxed);
    STAT_SEGMENTS_EMITTED.fetch_add(seg_count as u64, Ordering::Relaxed);
    Ok(seg_count)
}

/// Rayon-parallel batch frustum/distance culling + rail spline tessellation directly
/// into a caller-supplied off-heap vertex slice ready for OpenGL VBO upload.
/// Returns `(visible_rails, total_segments, vertices_written)`.
#[allow(clippy::too_many_arguments)]
pub fn tessellate_and_cull_batch(
    rails: &[BatchRailInput],
    cam_x: f64,
    cam_y: f64,
    cam_z: f64,
    render_dist: f64,
    yaw_cos: f32,
    yaw_sin: f32,
    pitch_cos: f32,
    pitch_sin: f32,
    interval: f64,
    half_width: f32,
    y_offset: f32,
    use_frustum_planes: bool,
    frustum_planes: &[[f64; 4]; 6],
    out_vertices: &mut [PackedRailVertex],
) -> (usize, usize, usize) {
    STAT_CULL_BATCHES.fetch_add(1, Ordering::Relaxed);

    // Parallel filter + per-rail tessellation into local vertex chunks
    let per_rail: Vec<(usize, Vec<PackedRailVertex>)> = rails
        .par_iter()
        .filter_map(|r| {
            if !is_page_visible(
                r.min_x,
                r.min_y,
                r.min_z,
                r.max_x,
                r.max_y,
                r.max_z,
                cam_x,
                cam_y,
                cam_z,
                render_dist,
                yaw_cos,
                yaw_sin,
                pitch_cos,
                pitch_sin,
            ) {
                return None;
            }
            if use_frustum_planes
                && !intersects_frustum_planes(
                    r.min_x,
                    r.min_y,
                    r.min_z,
                    r.max_x,
                    r.max_y,
                    r.max_z,
                    frustum_planes,
                )
            {
                return None;
            }
            let est_segs = ((r.math.get_length() / interval.max(0.1)) as usize).saturating_add(4);
            let mut verts = Vec::with_capacity(est_segs * 4);
            let mut segs = 0usize;
            let light = r.math.light;
            r.math.render(
                interval,
                -half_width,
                half_width,
                |x1, z1, x2, z2, x3, z3, x4, z4, y1, y2| {
                    emit_segment_quad(
                        &mut verts,
                        cam_x,
                        cam_y,
                        cam_z,
                        x1,
                        z1,
                        x2,
                        z2,
                        x3,
                        z3,
                        x4,
                        z4,
                        y1,
                        y2,
                        y_offset,
                        light,
                    );
                    segs += 1;
                },
            );
            Some((segs, verts))
        })
        .collect();

    let visible_rails = per_rail.len();
    let mut total_segs = 0usize;
    let mut cursor = 0usize;
    let cap = out_vertices.len();

    for (segs, verts) in &per_rail {
        total_segs += *segs;
        let remain = cap.saturating_sub(cursor);
        let to_copy = verts.len().min(remain);
        if to_copy > 0 {
            out_vertices[cursor..cursor + to_copy].copy_from_slice(&verts[..to_copy]);
            cursor += to_copy;
        }
    }

    STAT_RAILS_TESSELLATED.fetch_add(visible_rails as u64, Ordering::Relaxed);
    STAT_SEGMENTS_EMITTED.fetch_add(total_segs as u64, Ordering::Relaxed);
    (visible_rails, total_segs, cursor)
}
