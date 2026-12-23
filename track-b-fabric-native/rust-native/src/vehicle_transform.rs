//! Client/Render Native Batch Vehicle / Carriage / Bogie / Door 4x4 Model Matrix Solver.
//!
//! Computes OpenGL column-major 4x4 model matrices for visible MTR carriages, bogies,
//! and animated sliding doors in one flat Rayon-parallel pass directly into a Direct FloatBuffer,
//! avoiding per-carriage Java `MatrixStack` / `Quaternionf` / `Vector3d` allocation churn.

use rayon::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

pub static STAT_VEHICLE_MATRICES: AtomicU64 = AtomicU64::new(0);

/// Input descriptor per carriage (9 f64s = 72 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CarriageInput {
    pub front_x: f64,
    pub front_y: f64,
    pub front_z: f64,
    pub rear_x: f64,
    pub rear_y: f64,
    pub rear_z: f64,
    pub door_left_open: f64,
    pub door_right_open: f64,
    pub door_slide_meters: f64,
}

/// Output: 3 column-major 4x4 OpenGL matrices per carriage:
/// `[0..16]`: carriage body matrix (relative to camera)
/// `[16..32]`: left door matrix (body * translate(0, 0, +door_left_open * door_slide))
/// `[32..48]`: right door matrix (body * translate(0, 0, -door_right_open * door_slide))
#[inline(always)]
fn build_carriage_matrices(c: &CarriageInput, cam_x: f64, cam_y: f64, cam_z: f64, out: &mut [f32; 48]) {
    let mid_x = (c.front_x + c.rear_x) * 0.5 - cam_x;
    let mid_y = (c.front_y + c.rear_y) * 0.5 - cam_y;
    let mid_z = (c.front_z + c.rear_z) * 0.5 - cam_z;

    let dx = c.front_x - c.rear_x;
    let dy = c.front_y - c.rear_y;
    let dz = c.front_z - c.rear_z;

    let horiz_len = (dx * dx + dz * dz).sqrt();
    let yaw = dx.atan2(dz);
    let pitch = dy.atan2(horiz_len.max(1e-9));

    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();

    // Column-major R_y(yaw) * R_x(-pitch):
    // Col 0 (right axis):   ( cy,       0,   -sy, 0 )
    // Col 1 (up axis):      ( sy*sp,   cp, cy*sp, 0 )
    // Col 2 (forward axis): ( sy*cp,  -sp, cy*cp, 0 )
    // Col 3 (translation):  ( mid_x, mid_y, mid_z, 1 )
    let r00 = cy as f32;
    let r10 = 0.0_f32;
    let r20 = (-sy) as f32;

    let r01 = (sy * sp) as f32;
    let r11 = cp as f32;
    let r21 = (cy * sp) as f32;

    let r02 = (sy * cp) as f32;
    let r12 = (-sp) as f32;
    let r22 = (cy * cp) as f32;

    let tx = mid_x as f32;
    let ty = mid_y as f32;
    let tz = mid_z as f32;

    // Matrix 0: Body
    out[0] = r00;  out[1] = r10;  out[2] = r20;  out[3] = 0.0;
    out[4] = r01;  out[5] = r11;  out[6] = r21;  out[7] = 0.0;
    out[8] = r02;  out[9] = r12;  out[10] = r22; out[11] = 0.0;
    out[12] = tx;  out[13] = ty;  out[14] = tz;  out[15] = 1.0;

    // Matrix 1: Left door (local +Z slide along carriage forward axis)
    let dl = (c.door_left_open * c.door_slide_meters) as f32;
    out.copy_within(0..12, 16);
    out[28] = tx + r02 * dl;
    out[29] = ty + r12 * dl;
    out[30] = tz + r22 * dl;
    out[31] = 1.0;

    // Matrix 2: Right door (local -Z slide along carriage forward axis)
    let dr = -(c.door_right_open * c.door_slide_meters) as f32;
    out.copy_within(0..12, 32);
    out[44] = tx + r02 * dr;
    out[45] = ty + r12 * dr;
    out[46] = tz + r22 * dr;
    out[47] = 1.0;
}

/// Solves 4x4 matrices for `inputs.len()` carriages into `out_floats` (`48 * len` floats).
pub fn solve_vehicle_transforms(
    inputs: &[CarriageInput],
    cam_x: f64,
    cam_y: f64,
    cam_z: f64,
    out_floats: &mut [f32],
) -> usize {
    let count = inputs.len().min(out_floats.len() / 48);
    if count == 0 {
        return 0;
    }
    if count >= 128 {
        out_floats[..count * 48]
            .par_chunks_exact_mut(48)
            .zip(inputs[..count].par_iter())
            .for_each(|(chunk, inp)| {
                let arr: &mut [f32; 48] = chunk.try_into().unwrap();
                build_carriage_matrices(inp, cam_x, cam_y, cam_z, arr);
            });
    } else {
        for (chunk, inp) in out_floats[..count * 48]
            .chunks_exact_mut(48)
            .zip(inputs[..count].iter())
        {
            let arr: &mut [f32; 48] = chunk.try_into().unwrap();
            build_carriage_matrices(inp, cam_x, cam_y, cam_z, arr);
        }
    }
    STAT_VEHICLE_MATRICES.fetch_add((count * 3) as u64, Ordering::Relaxed);
    count
}
