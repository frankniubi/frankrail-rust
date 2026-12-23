//! Authentic Vanilla Minecraft 1.20.1 3D Extruded Fancy Clouds (`clouds.png`)
//! AND 64×64 UV-Mapped Player Rig + First-Person Right Arm Geometry (`steve.png` .. `zuri.png`).

use crate::RgbaImage;
use bytemuck::{Pod, Zeroable};

/// Vertex for 3D extruded Minecraft Fancy Clouds (`Y = 192`, `12 × 4 × 12` blocks per texel).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct CloudVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub shade: f32,
}

/// Build an exact neighbor-culled 3D extruded Minecraft Fancy Cloud sheet from the real
/// `256×256` `assets/minecraft/textures/environment/clouds.png`.
///
/// Each opaque texel (`alpha > 128`) becomes a `12.0 × 4.0 × 12.0` block cloud slab centered
/// over `[-1536, +1536]` in X/Z and `[0.0, 4.0]` in local Y (shader offsets to `Y = 192` +
/// west drift wrapped modulo `3072.0` blocks!). Shared interior faces between adjacent cloud
/// pixels are culled modulo `256` so the tiled cloud layer has zero interior overdraw.
pub fn build_vanilla_3d_cloud_mesh(clouds_img: &RgbaImage) -> (Vec<CloudVertex>, Vec<u32>) {
    let w = clouds_img.width as i32;
    let h = clouds_img.height as i32;
    if w <= 0 || h <= 0 {
        return (Vec::new(), Vec::new());
    }

    let is_cloud = |cx: i32, cz: i32| -> bool {
        let ux = cx.rem_euclid(w) as u32;
        let uz = cz.rem_euclid(h) as u32;
        clouds_img.get_pixel(ux, uz)[3] > 128
    };

    let cell = 12.0f32;
    let thick = 4.0f32;
    let half_x = (w as f32 * cell) * 0.5;
    let half_z = (h as f32 * cell) * 0.5;

    let mut verts: Vec<CloudVertex> = Vec::with_capacity(40_000);
    let mut indices: Vec<u32> = Vec::with_capacity(60_000);

    let mut push_quad = |p0: [f32; 3], p1: [f32; 3], p2: [f32; 3], p3: [f32; 3], n: [f32; 3], shade: f32| {
        let base = verts.len() as u32;
        verts.push(CloudVertex { pos: p0, normal: n, shade });
        verts.push(CloudVertex { pos: p1, normal: n, shade });
        verts.push(CloudVertex { pos: p2, normal: n, shade });
        verts.push(CloudVertex { pos: p3, normal: n, shade });
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    };

    for cz in 0..h {
        for cx in 0..w {
            if !is_cloud(cx, cz) {
                continue;
            }
            let x0 = cx as f32 * cell - half_x;
            let x1 = x0 + cell;
            let z0 = cz as f32 * cell - half_z;
            let z1 = z0 + cell;
            let y0 = 0.0;
            let y1 = thick;

            // Exact vanilla LevelRenderer fancy cloud face brightness:
            // Top = 1.0, East/West = 0.8, North/South = 0.9, Bottom = 0.7
            // Top (+Y)
            push_quad([x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0], [0.0, 1.0, 0.0], 1.00);
            // Bottom (-Y)
            push_quad([x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1], [0.0, -1.0, 0.0], 0.70);

            if !is_cloud(cx - 1, cz) {
                push_quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0], [-1.0, 0.0, 0.0], 0.80);
            }
            if !is_cloud(cx + 1, cz) {
                push_quad([x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [1.0, 0.0, 0.0], 0.80);
            }
            if !is_cloud(cx, cz - 1) {
                push_quad([x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [0.0, 0.0, -1.0], 0.90);
            }
            if !is_cloud(cx, cz + 1) {
                push_quad([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1], [0.0, 0.0, 1.0], 0.90);
            }
        }
    }

    (verts, indices)
}

/// Vertex for 64×64 UV-mapped Minecraft Player Body Parts & First-Person Right Arm.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PlayerSkinVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

/// Range inside the combined player rig vertex/index buffer for one articulated body part.
#[derive(Clone, Copy, Debug)]
pub struct RigPartRange {
    pub index_start: u32,
    pub index_count: u32,
}

/// Complete articulated Minecraft 1.20.1 64×64 UV-mapped player rig (base + 2nd skin overlay layer).
///
/// Local coordinate convention for every body part:
/// - `+Z` is **FORWARD** (eyes/chest front face toward `+Z`, matching `yaw = 0` facing `+Z`!).
/// - `+Y` is **UP** (1 pixel = `1.0 / 16.0` blocks = `0.0625 m`, total standing height `1.80 m` = `28.8`..`32` px scaled `0.9375` like MC `PlayerRenderer`!).
/// - Pivot points match vanilla `HumanoidModel`:
///   - `head`: pivot at neck bottom `(0, 0, 0)`, box `[-4..+4, 0..+8, -4..+4]` px
///   - `torso`: pivot at shoulder top `(0, 0, 0)`, box `[-4..+4, -12..0, -2..+2]` px
///   - `left_arm`: pivot at left shoulder `(0, 0, 0)`, box `[-2..+2, -10..+2, -2..+2]` px
///   - `right_arm`: pivot at right shoulder `(0, 0, 0)`, box `[-2..+2, -10..+2, -2..+2]` px
///   - `left_leg`: pivot at left hip `(0, 0, 0)`, box `[-2..+2, -12..0, -2..+2]` px
///   - `right_leg`: pivot at right hip `(0, 0, 0)`, box `[-2..+2, -12..0, -2..+2]` px
#[derive(Clone, Debug)]
pub struct PlayerRigMeshes {
    pub vertices: Vec<PlayerSkinVertex>,
    pub indices: Vec<u32>,
    pub head: RigPartRange,
    pub torso: RigPartRange,
    pub left_arm: RigPartRange,
    pub right_arm: RigPartRange,
    pub left_leg: RigPartRange,
    pub right_leg: RigPartRange,
    pub skin_atlas_cols: u32,
}

/// Emit a Minecraft-format UV-unwrapped box into `(verts, indices)`.
///
/// Standard Minecraft 64×64 box UV net starting at pixel `(u, v)` for dimensions `(dx, dy, dz)` px:
/// - Top    (`+Y`): `[u + dz,          v,      dx, dz]`
/// - Bottom (`-Y`): `[u + dz + dx,     v,      dx, dz]`
/// - Right  (`-X`): `[u,               v + dz, dz, dy]`  (model's right side when facing `+Z`)
/// - Front  (`+Z`): `[u + dz,          v + dz, dx, dy]`
/// - Left   (`+X`): `[u + dz + dx,     v + dz, dz, dy]`
/// - Back   (`-Z`): `[u + dz + dx + dz,v + dz, dx, dy]`
#[allow(clippy::too_many_arguments)]
fn emit_mc_skin_box(
    verts: &mut Vec<PlayerSkinVertex>,
    indices: &mut Vec<u32>,
    min_px: [f32; 3],
    size_px: [f32; 3],
    inflate_px: f32,
    uv_origin: [f32; 2],
    tex_box: [f32; 3],
    skin_atlas_cols: u32,
) {
    // Vanilla PlayerRenderer scales 1/16 * 0.9375 so player height = 32 * 0.05859375 = 1.875m (eyes ~1.62m)
    let scale = (1.0f32 / 16.0) * 0.9375;
    let x0 = (min_px[0] - inflate_px) * scale;
    let y0 = (min_px[1] - inflate_px) * scale;
    let z0 = (min_px[2] - inflate_px) * scale;
    let x1 = (min_px[0] + size_px[0] + inflate_px) * scale;
    let y1 = (min_px[1] + size_px[1] + inflate_px) * scale;
    let z1 = (min_px[2] + size_px[2] + inflate_px) * scale;

    let u = uv_origin[0];
    let v = uv_origin[1];
    let dx = tex_box[0];
    let dy = tex_box[1];
    let dz = tex_box[2];
    let atlas_w = (64 * skin_atlas_cols.max(1)) as f32;
    let atlas_h = 64.0f32;

    let uv_rect = |pu0: f32, pv0: f32, pu1: f32, pv1: f32| -> ([f32; 2], [f32; 2], [f32; 2], [f32; 2]) {
        // Inset slightly by 0.08 texel to prevent bilinear bleeding across UV islands
        let eps = 0.08;
        let su0 = (pu0 + eps) / atlas_w;
        let su1 = (pu1 - eps) / atlas_w;
        let sv0 = (pv0 + eps) / atlas_h;
        let sv1 = (pv1 - eps) / atlas_h;
        ([su0, sv1], [su1, sv1], [su1, sv0], [su0, sv0])
    };

    let mut quad = |p: [[f32; 3]; 4], n: [f32; 3], t: ([f32; 2], [f32; 2], [f32; 2], [f32; 2])| {
        let base = verts.len() as u32;
        verts.push(PlayerSkinVertex { pos: p[0], normal: n, uv: t.0 });
        verts.push(PlayerSkinVertex { pos: p[1], normal: n, uv: t.1 });
        verts.push(PlayerSkinVertex { pos: p[2], normal: n, uv: t.2 });
        verts.push(PlayerSkinVertex { pos: p[3], normal: n, uv: t.3 });
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    };

    // Front (+Z): bottom-left (-X, y0) -> bottom-right (+X, y0) -> top-right (+X, y1) -> top-left (-X, y1)
    let front_uv = uv_rect(u + dz, v + dz, u + dz + dx, v + dz + dy);
    quad(
        [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
        [0.0, 0.0, 1.0],
        front_uv,
    );

    // Back (-Z)
    let back_uv = uv_rect(u + dz + dx + dz, v + dz, u + dz + dx + dz + dx, v + dz + dy);
    quad(
        [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]],
        [0.0, 0.0, -1.0],
        back_uv,
    );

    // Model's Right side (-X)
    let right_uv = uv_rect(u, v + dz, u + dz, v + dz + dy);
    quad(
        [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]],
        [-1.0, 0.0, 0.0],
        right_uv,
    );

    // Model's Left side (+X)
    let left_uv = uv_rect(u + dz + dx, v + dz, u + dz + dx + dz, v + dz + dy);
    quad(
        [[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]],
        [1.0, 0.0, 0.0],
        left_uv,
    );

    // Top (+Y): back edge (z0) at v, front edge (z1) at v + dz
    let top_uv = uv_rect(u + dz, v, u + dz + dx, v + dz);
    quad(
        [[x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0]],
        [0.0, 1.0, 0.0],
        top_uv,
    );

    // Bottom (-Y)
    let bot_uv = uv_rect(u + dz + dx, v, u + dz + dx + dx, v + dz);
    quad(
        [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]],
        [0.0, -1.0, 0.0],
        bot_uv,
    );
}

/// Build the full 64×64 UV-mapped Vanilla 1.20.1 Player Rig (inner skin + outer hat/jacket/sleeve/pants layers).
pub fn build_vanilla_player_rig_meshes(skin_atlas_cols: u32) -> PlayerRigMeshes {
    let mut vertices = Vec::with_capacity(512);
    let mut indices = Vec::with_capacity(768);

    // 1. Head (8x8x8) + Hat layer (UV 32,0, +0.45 px inflate)
    let head_start = indices.len() as u32;
    emit_mc_skin_box(&mut vertices, &mut indices, [-4.0, 0.0, -4.0], [8.0, 8.0, 8.0], 0.0, [0.0, 0.0], [8.0, 8.0, 8.0], skin_atlas_cols);
    emit_mc_skin_box(&mut vertices, &mut indices, [-4.0, 0.0, -4.0], [8.0, 8.0, 8.0], 0.45, [32.0, 0.0], [8.0, 8.0, 8.0], skin_atlas_cols);
    let head = RigPartRange { index_start: head_start, index_count: indices.len() as u32 - head_start };

    // 2. Torso (8x12x4) + Jacket layer (UV 16,32, +0.25 px inflate)
    let torso_start = indices.len() as u32;
    emit_mc_skin_box(&mut vertices, &mut indices, [-4.0, -12.0, -2.0], [8.0, 12.0, 4.0], 0.0, [16.0, 16.0], [8.0, 12.0, 4.0], skin_atlas_cols);
    emit_mc_skin_box(&mut vertices, &mut indices, [-4.0, -12.0, -2.0], [8.0, 12.0, 4.0], 0.25, [16.0, 32.0], [8.0, 12.0, 4.0], skin_atlas_cols);
    let torso = RigPartRange { index_start: torso_start, index_count: indices.len() as u32 - torso_start };

    // 3. Left Arm (+X side, UV 32,48 + Left Sleeve UV 48,48)
    let la_start = indices.len() as u32;
    emit_mc_skin_box(&mut vertices, &mut indices, [-2.0, -10.0, -2.0], [4.0, 12.0, 4.0], 0.0, [32.0, 48.0], [4.0, 12.0, 4.0], skin_atlas_cols);
    emit_mc_skin_box(&mut vertices, &mut indices, [-2.0, -10.0, -2.0], [4.0, 12.0, 4.0], 0.25, [48.0, 48.0], [4.0, 12.0, 4.0], skin_atlas_cols);
    let left_arm = RigPartRange { index_start: la_start, index_count: indices.len() as u32 - la_start };

    // 4. Right Arm (-X side, UV 40,16 + Right Sleeve UV 40,32) — also used for First-Person Right Arm!
    let ra_start = indices.len() as u32;
    emit_mc_skin_box(&mut vertices, &mut indices, [-2.0, -10.0, -2.0], [4.0, 12.0, 4.0], 0.0, [40.0, 16.0], [4.0, 12.0, 4.0], skin_atlas_cols);
    emit_mc_skin_box(&mut vertices, &mut indices, [-2.0, -10.0, -2.0], [4.0, 12.0, 4.0], 0.25, [40.0, 32.0], [4.0, 12.0, 4.0], skin_atlas_cols);
    let right_arm = RigPartRange { index_start: ra_start, index_count: indices.len() as u32 - ra_start };

    // 5. Left Leg (+X side, UV 16,48 + Left Pants UV 0,48)
    let ll_start = indices.len() as u32;
    emit_mc_skin_box(&mut vertices, &mut indices, [-2.0, -12.0, -2.0], [4.0, 12.0, 4.0], 0.0, [16.0, 48.0], [4.0, 12.0, 4.0], skin_atlas_cols);
    emit_mc_skin_box(&mut vertices, &mut indices, [-2.0, -12.0, -2.0], [4.0, 12.0, 4.0], 0.25, [0.0, 48.0], [4.0, 12.0, 4.0], skin_atlas_cols);
    let left_leg = RigPartRange { index_start: ll_start, index_count: indices.len() as u32 - ll_start };

    // 6. Right Leg (-X side, UV 0,16 + Right Pants UV 0,32)
    let rl_start = indices.len() as u32;
    emit_mc_skin_box(&mut vertices, &mut indices, [-2.0, -12.0, -2.0], [4.0, 12.0, 4.0], 0.0, [0.0, 16.0], [4.0, 12.0, 4.0], skin_atlas_cols);
    emit_mc_skin_box(&mut vertices, &mut indices, [-2.0, -12.0, -2.0], [4.0, 12.0, 4.0], 0.25, [0.0, 32.0], [4.0, 12.0, 4.0], skin_atlas_cols);
    let right_leg = RigPartRange { index_start: rl_start, index_count: indices.len() as u32 - rl_start };

    PlayerRigMeshes {
        vertices,
        indices,
        head,
        torso,
        left_arm,
        right_arm,
        left_leg,
        right_leg,
        skin_atlas_cols,
    }
}
