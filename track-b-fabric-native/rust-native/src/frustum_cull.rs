//! Fast 6-Plane Gribb-Hartmann Camera Frustum + Distance Culler.
//!
//! Eliminates off-screen & distant BlockEntity / PSD / APG / Sign / Vehicle render overhead
//! (`15–20%` Render Thread leaf in `cert011-on-1.jfr`) via:
//! 1. Once-per-frame Gribb-Hartmann extraction of 6 normalized planes from a column-major 4×4
//!    camera-relative `proj * modelView` matrix (matching Minecraft 1.20.1 `LevelRenderer` / `Frustum`).
//! 2. Zero-allocation batch AABB culling (`test_aabb_batch_world` / `test_aabb_batch_relative`).
//! 3. Zero-JNI-per-BE inline plane export (`get_planes`) returning 24 floats `[nx, ny, nz, d] * 6`
//!    in order: Left, Right, Bottom, Top, Near, Far.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

pub static STAT_FRUSTUM_UPDATES: AtomicU64 = AtomicU64::new(0);
pub static STAT_FRUSTUM_TESTED: AtomicU64 = AtomicU64::new(0);
pub static STAT_FRUSTUM_CULLED: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub struct FrustumState {
    pub initialized: bool,
    /// 6 normalized planes `[nx, ny, nz, d]` in order: Left, Right, Bottom, Top, Near, Far.
    /// Point/box is inside when `nx*x + ny*y + nz*z + d >= 0` (camera-relative coordinates).
    pub planes_f64: [[f64; 4]; 6],
    pub planes_f32: [f32; 24],
    pub cam_x: f64,
    pub cam_y: f64,
    pub cam_z: f64,
    /// Squared distance threshold (`f64::INFINITY` when disabled via `max_dist_sq <= 0`).
    pub max_dist_sq: f64,
}

impl Default for FrustumState {
    fn default() -> Self {
        let default_plane = [0.0_f64, 0.0, 0.0, 1.0];
        let mut planes_f32 = [0.0_f32; 24];
        for i in 0..6 {
            planes_f32[i * 4 + 3] = 1.0;
        }
        Self {
            initialized: false,
            planes_f64: [default_plane; 6],
            planes_f32,
            cam_x: 0.0,
            cam_y: 0.0,
            cam_z: 0.0,
            max_dist_sq: f64::INFINITY,
        }
    }
}

impl FrustumState {
    #[inline]
    fn normalize_plane(a: f64, b: f64, c: f64, d: f64) -> [f64; 4] {
        let len = (a * a + b * b + c * c).sqrt();
        if len > 1e-12 && len.is_finite() && d.is_finite() {
            let inv = 1.0 / len;
            [a * inv, b * inv, c * inv, d * inv]
        } else {
            // Degenerate plane: conservatively pass all geometry
            [0.0, 0.0, 0.0, 1.0]
        }
    }

    /// Extracts 6 normalized Gribb-Hartmann planes from a column-major 4×4 `proj * view` matrix
    /// (OpenGL / JOML `Matrix4f.get(float[16])` layout, camera-relative space).
    ///
    /// Plane order: `0=Left, 1=Right, 2=Bottom, 3=Top, 4=Near, 5=Far`.
    pub fn set_matrix(
        &mut self,
        m: &[f32; 16],
        cam_x: f64,
        cam_y: f64,
        cam_z: f64,
        max_dist_sq: f64,
    ) {
        if !m.iter().all(|v| v.is_finite())
            || !cam_x.is_finite()
            || !cam_y.is_finite()
            || !cam_z.is_finite()
        {
            *self = Self::default();
            return;
        }

        // Rows of column-major 4x4 matrix M:
        // col c is m[c*4 + r], so row r is [m[r], m[4+r], m[8+r], m[12+r]]
        let r0 = [m[0] as f64, m[4] as f64, m[8] as f64, m[12] as f64];
        let r1 = [m[1] as f64, m[5] as f64, m[9] as f64, m[13] as f64];
        let r2 = [m[2] as f64, m[6] as f64, m[10] as f64, m[14] as f64];
        let r3 = [m[3] as f64, m[7] as f64, m[11] as f64, m[15] as f64];

        let planes = [
            // 0: Left   (r3 + r0)
            Self::normalize_plane(r3[0] + r0[0], r3[1] + r0[1], r3[2] + r0[2], r3[3] + r0[3]),
            // 1: Right  (r3 - r0)
            Self::normalize_plane(r3[0] - r0[0], r3[1] - r0[1], r3[2] - r0[2], r3[3] - r0[3]),
            // 2: Bottom (r3 + r1)
            Self::normalize_plane(r3[0] + r1[0], r3[1] + r1[1], r3[2] + r1[2], r3[3] + r1[3]),
            // 3: Top    (r3 - r1)
            Self::normalize_plane(r3[0] - r1[0], r3[1] - r1[1], r3[2] - r1[2], r3[3] - r1[3]),
            // 4: Near   (r3 + r2)
            Self::normalize_plane(r3[0] + r2[0], r3[1] + r2[1], r3[2] + r2[2], r3[3] + r2[3]),
            // 5: Far    (r3 - r2)
            Self::normalize_plane(r3[0] - r2[0], r3[1] - r2[1], r3[2] - r2[2], r3[3] - r2[3]),
        ];

        self.planes_f64 = planes;
        for i in 0..6 {
            let p = planes[i];
            self.planes_f32[i * 4] = p[0] as f32;
            self.planes_f32[i * 4 + 1] = p[1] as f32;
            self.planes_f32[i * 4 + 2] = p[2] as f32;
            self.planes_f32[i * 4 + 3] = p[3] as f32;
        }
        self.cam_x = cam_x;
        self.cam_y = cam_y;
        self.cam_z = cam_z;
        self.max_dist_sq = if max_dist_sq.is_finite() && max_dist_sq > 0.0 {
            max_dist_sq
        } else {
            f64::INFINITY
        };
        self.initialized = true;
    }

    /// Tests a single camera-relative AABB `[rx0..rx1, ry0..ry1, rz0..rz1]` against both
    /// squared distance threshold and all 6 normalized frustum planes (p-vertex test).
    #[inline(always)]
    pub fn test_aabb_relative_f64(
        &self,
        rx0: f64,
        ry0: f64,
        rz0: f64,
        rx1: f64,
        ry1: f64,
        rz1: f64,
    ) -> bool {
        if !self.initialized {
            return true;
        }
        // Distance squared from camera origin (0,0,0) to closest point on AABB
        if self.max_dist_sq.is_finite() {
            let cx = if rx0 > 0.0 {
                rx0
            } else if rx1 < 0.0 {
                rx1
            } else {
                0.0
            };
            let cy = if ry0 > 0.0 {
                ry0
            } else if ry1 < 0.0 {
                ry1
            } else {
                0.0
            };
            let cz = if rz0 > 0.0 {
                rz0
            } else if rz1 < 0.0 {
                rz1
            } else {
                0.0
            };
            if cx * cx + cy * cy + cz * cz > self.max_dist_sq {
                return false;
            }
        }
        // 6-plane positive-vertex (p-vertex) intersection test
        for p in &self.planes_f64 {
            let px = if p[0] >= 0.0 { rx1 } else { rx0 };
            let py = if p[1] >= 0.0 { ry1 } else { ry0 };
            let pz = if p[2] >= 0.0 { rz1 } else { rz0 };
            if p[0] * px + p[1] * py + p[2] * pz + p[3] < 0.0 {
                return false;
            }
        }
        true
    }

    /// Tests a single world-space AABB `[min_x..max_x, min_y..max_y, min_z..max_z]` by subtracting `(cam_x, cam_y, cam_z)`.
    #[inline(always)]
    pub fn test_aabb_world(
        &self,
        min_x: f32,
        min_y: f32,
        min_z: f32,
        max_x: f32,
        max_y: f32,
        max_z: f32,
    ) -> bool {
        if !self.initialized {
            return true;
        }
        let x0 = min_x.min(max_x) as f64 - self.cam_x;
        let y0 = min_y.min(max_y) as f64 - self.cam_y;
        let z0 = min_z.min(max_z) as f64 - self.cam_z;
        let x1 = min_x.max(max_x) as f64 - self.cam_x;
        let y1 = min_y.max(max_y) as f64 - self.cam_y;
        let z1 = min_z.max(max_z) as f64 - self.cam_z;
        self.test_aabb_relative_f64(x0, y0, z0, x1, y1, z1)
    }

    /// Batch-tests `count` world-space AABBs (`[minX,minY,minZ,maxX,maxY,maxZ] * count`),
    /// writing `1` (visible) or `0` (culled) into `out_mask[..count]`. Returns visible count.
    #[inline]
    pub fn test_aabb_batch_world(&self, aabbs: &[f32], count: usize, out_mask: &mut [i8]) -> usize {
        let n = count.min(aabbs.len() / 6).min(out_mask.len());
        if !self.initialized {
            out_mask[..n].fill(1);
            return n;
        }
        let mut visible = 0usize;
        for i in 0..n {
            let b = i * 6;
            let vis = self.test_aabb_world(
                aabbs[b],
                aabbs[b + 1],
                aabbs[b + 2],
                aabbs[b + 3],
                aabbs[b + 4],
                aabbs[b + 5],
            );
            out_mask[i] = if vis { 1 } else { 0 };
            visible += vis as usize;
        }
        visible
    }

    /// Batch-tests `count` camera-relative AABBs (`[rx0,ry0,rz0,rx1,ry1,rz1] * count`),
    /// writing `1` (visible) or `0` (culled) into `out_mask[..count]`. Returns visible count.
    #[inline]
    pub fn test_aabb_batch_relative(&self, rel_aabbs: &[f32], count: usize, out_mask: &mut [i8]) -> usize {
        let n = count.min(rel_aabbs.len() / 6).min(out_mask.len());
        if !self.initialized {
            out_mask[..n].fill(1);
            return n;
        }
        let mut visible = 0usize;
        for i in 0..n {
            let b = i * 6;
            let rx0 = rel_aabbs[b].min(rel_aabbs[b + 3]) as f64;
            let ry0 = rel_aabbs[b + 1].min(rel_aabbs[b + 4]) as f64;
            let rz0 = rel_aabbs[b + 2].min(rel_aabbs[b + 5]) as f64;
            let rx1 = rel_aabbs[b].max(rel_aabbs[b + 3]) as f64;
            let ry1 = rel_aabbs[b + 1].max(rel_aabbs[b + 4]) as f64;
            let rz1 = rel_aabbs[b + 2].max(rel_aabbs[b + 5]) as f64;
            let vis = self.test_aabb_relative_f64(rx0, ry0, rz0, rx1, ry1, rz1);
            out_mask[i] = if vis { 1 } else { 0 };
            visible += vis as usize;
        }
        visible
    }
}

static GLOBAL_FRUSTUM: OnceLock<RwLock<FrustumState>> = OnceLock::new();

#[inline]
fn global_frustum() -> &'static RwLock<FrustumState> {
    GLOBAL_FRUSTUM.get_or_init(|| RwLock::new(FrustumState::default()))
}

pub fn set_matrix(m: &[f32; 16], cam_x: f64, cam_y: f64, cam_z: f64, max_dist_sq: f64) {
    STAT_FRUSTUM_UPDATES.fetch_add(1, Ordering::Relaxed);
    let mut guard = global_frustum().write().unwrap_or_else(|e| e.into_inner());
    guard.set_matrix(m, cam_x, cam_y, cam_z, max_dist_sq);
}

/// Copies the current `FrustumState` (240 bytes, `Copy`) onto the caller's stack
/// so JNI array transfers execute lock-free with zero heap allocation.
#[inline]
pub fn snapshot() -> FrustumState {
    let guard = global_frustum().read().unwrap_or_else(|e| e.into_inner());
    *guard
}

#[inline]
pub fn record_batch_stats(tested: usize, visible: usize) {
    STAT_FRUSTUM_TESTED.fetch_add(tested as u64, Ordering::Relaxed);
    STAT_FRUSTUM_CULLED.fetch_add(tested.saturating_sub(visible) as u64, Ordering::Relaxed);
}
