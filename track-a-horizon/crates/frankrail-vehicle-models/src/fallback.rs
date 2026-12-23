//! Detailed procedural fallback transit car mesh (ONLY used if a custom server vehicle ID has
//! no local `.bbmodel` or `.obj` definition).
//!
//! Builds an authentic multi-part modern metro/EMU railcar with:
//! - Sculpted fuselage, tapered cab nose (or gangway ends), underframe skirt,
//! - Twin bogie trucks with wheelsets resting cleanly at `Y = 0.0`,
//! - Roof HVAC units & pantograph/fairings,
//! - Bright `BodyInterior` cabin walls & ceiling light strips (`LightEmissive`),
//! - Recessed tinted `GlassTranslucent` panoramic side windows & cab windscreen,
//! - Animated sliding `DoorLeft` & `DoorRight` door pairs on both sides of the car,
//! - Glowing front `Headlights` and rear `Taillights`,
//! - Crisp procedurally painted 256×256 RGBA livery texture (never a bare flat box!).

use crate::types::{
    part_flags, CompiledVehicleMesh, PartConditionKind, VehicleBounds, VehicleMeshStats,
    VehiclePartKind, VehicleVertex,
};
use glam::Vec3;

/// Builds a detailed procedural fallback railcar mesh for an unknown `vehicle_id`.
pub fn build_procedural_fallback(
    vehicle_id: &str,
    length: f32,
    width: f32,
    livery_rgb: u32,
) -> CompiledVehicleMesh {
    let len = length.clamp(6.0, 28.0);
    let wid = width.clamp(2.2, 3.6);
    let half_l = len * 0.5;
    let half_w = wid * 0.5;
    let lower = vehicle_id.to_ascii_lowercase();
    let is_cab_front = lower.contains("cab_1") || lower.contains("cab_3") || !lower.contains("trailer");
    let is_cab_rear = lower.contains("cab_2") || lower.contains("cab_3");

    let mut vertices: Vec<VehicleVertex> = Vec::with_capacity(2048);
    let mut opaque_indices: Vec<u32> = Vec::with_capacity(3072);
    let mut translucent_indices: Vec<u32> = Vec::with_capacity(512);

    // UV regions inside the 256×256 procedural livery atlas (4×4 grid of 64×64 swatches):
    // (0,0) = main brushed silver/white exterior hull with livery stripe
    // (1,0) = roof metallic gray + ribbed panel
    // (2,0) = dark underframe & bogie steel
    // (3,0) = sliding door panel with accent stripe + window border
    // (0,1) = bright interior cream wall & seating
    // (1,1) = glowing interior ceiling LED light
    // (2,1) = bright warm-white headlight lens
    // (3,1) = bright ruby-red taillight lens
    // (0,2) = tinted blue-gray translucent glass window
    let uv_hull = swatch_uv(0, 0);
    let uv_roof = swatch_uv(1, 0);
    let uv_under = swatch_uv(2, 0);
    let uv_door = swatch_uv(3, 0);
    let uv_interior = swatch_uv(0, 1);
    let uv_ceiling_light = swatch_uv(1, 1);
    let uv_headlight = swatch_uv(2, 1);
    let uv_taillight = swatch_uv(3, 1);
    let uv_glass = swatch_uv(0, 2);

    let ext_flags = part_flags::encode(
        VehiclePartKind::BodyExterior,
        false,
        false,
        false,
        PartConditionKind::Normal,
        false,
    );
    let int_flags = part_flags::encode(
        VehiclePartKind::BodyInterior,
        false,
        false,
        true,
        PartConditionKind::Normal,
        false,
    );
    let light_flags = part_flags::encode(
        VehiclePartKind::LightEmissive,
        false,
        true,
        true,
        PartConditionKind::Normal,
        false,
    );
    let glass_flags = part_flags::encode(
        VehiclePartKind::GlassTranslucent,
        true,
        false,
        true,
        PartConditionKind::Normal,
        false,
    );
    let head_flags = part_flags::encode(
        VehiclePartKind::Headlights,
        true,
        true,
        false,
        PartConditionKind::OnRouteForwards,
        false,
    );
    let tail_flags = part_flags::encode(
        VehiclePartKind::Taillights,
        true,
        true,
        false,
        PartConditionKind::OnRouteBackwards,
        true,
    );

    let nose_len = if is_cab_front { 1.4f32.min(len * 0.18) } else { 0.0 };
    let tail_len = if is_cab_rear { 1.4f32.min(len * 0.18) } else { 0.0 };
    let body_z_min = -half_l + tail_len;
    let body_z_max = half_l - nose_len;

    // 1. Underframe chassis + floor deck (Y = 0.55 .. 1.00)
    push_box(
        &mut vertices,
        &mut opaque_indices,
        [-half_w * 0.94, 0.55, body_z_min],
        [half_w * 0.94, 1.00, body_z_max],
        uv_under,
        ext_flags,
    );
    // Interior floor & bright cabin ceiling + LED light strip
    push_box(
        &mut vertices,
        &mut opaque_indices,
        [-half_w * 0.88, 1.00, body_z_min + 0.15],
        [half_w * 0.88, 1.08, body_z_max - 0.15],
        uv_interior,
        int_flags,
    );
    push_box(
        &mut vertices,
        &mut opaque_indices,
        [-half_w * 0.35, 3.22, body_z_min + 0.4],
        [half_w * 0.35, 3.30, body_z_max - 0.4],
        uv_ceiling_light,
        light_flags,
    );

    // 2. Lower side skirts & upper cantrail beams (leaving panoramic window + door openings!)
    let wall_t = 0.12;
    for side in [-1.0f32, 1.0f32] {
        let x0 = if side > 0.0 { half_w - wall_t } else { -half_w };
        let x1 = if side > 0.0 { half_w } else { -half_w + wall_t };
        // Lower waist wall below windows
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [x0, 0.98, body_z_min],
            [x1, 1.92, body_z_max],
            uv_hull,
            ext_flags,
        );
        // Upper header above windows & doors
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [x0, 3.05, body_z_min],
            [x1, 3.45, body_z_max],
            uv_hull,
            ext_flags,
        );
    }

    // 3. Curved bevel roof + HVAC roof pods
    push_box(
        &mut vertices,
        &mut opaque_indices,
        [-half_w * 0.96, 3.45, body_z_min],
        [half_w * 0.96, 3.68, body_z_max],
        uv_roof,
        ext_flags,
    );
    push_box(
        &mut vertices,
        &mut opaque_indices,
        [-half_w * 0.72, 3.68, body_z_min + 0.25],
        [half_w * 0.72, 3.84, body_z_max - 0.25],
        uv_roof,
        ext_flags,
    );
    let ac_count = ((len / 8.0).round() as usize).clamp(1, 3);
    for i in 0..ac_count {
        let frac = (i as f32 + 0.5) / (ac_count as f32);
        let cz = body_z_min + frac * (body_z_max - body_z_min);
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [-half_w * 0.48, 3.84, cz - 1.3],
            [half_w * 0.48, 4.10, cz + 1.3],
            uv_under,
            ext_flags,
        );
    }

    // 4. Doors (both sides) + pillars + tinted panoramic windows
    let door_pairs = ((len / 6.0).floor() as usize).clamp(1, 4);
    let door_slide_z = 0.75f32;
    let body_span = (body_z_max - body_z_min).max(2.0);
    for i in 0..door_pairs {
        let frac = (i as f32 + 0.5) / (door_pairs as f32);
        let dz = body_z_min + frac * body_span;
        let leaf_w = 0.68f32;
        for side in [-1.0f32, 1.0f32] {
            let dx0 = if side > 0.0 { half_w - 0.06 } else { -half_w - 0.03 };
            let dx1 = if side > 0.0 { half_w + 0.03 } else { -half_w + 0.06 };
            // Front leaf slides toward +Z; Rear leaf slides toward -Z
            let front_kind = if side > 0.0 {
                VehiclePartKind::DoorLeft {
                    slide_x: 0.04,
                    slide_z: door_slide_z,
                }
            } else {
                VehiclePartKind::DoorRight {
                    slide_x: -0.04,
                    slide_z: door_slide_z,
                }
            };
            let rear_kind = if side > 0.0 {
                VehiclePartKind::DoorLeft {
                    slide_x: 0.04,
                    slide_z: -door_slide_z,
                }
            } else {
                VehiclePartKind::DoorRight {
                    slide_x: -0.04,
                    slide_z: -door_slide_z,
                }
            };
            let f_flags = part_flags::encode(
                front_kind,
                false,
                false,
                false,
                PartConditionKind::Normal,
                false,
            );
            let r_flags = part_flags::encode(
                rear_kind,
                false,
                false,
                false,
                PartConditionKind::Normal,
                false,
            );
            push_box(
                &mut vertices,
                &mut opaque_indices,
                [dx0, 1.02, dz + 0.02],
                [dx1, 3.04, dz + leaf_w],
                uv_door,
                f_flags,
            );
            push_box(
                &mut vertices,
                &mut opaque_indices,
                [dx0, 1.02, dz - leaf_w],
                [dx1, 3.04, dz - 0.02],
                uv_door,
                r_flags,
            );
        }
    }

    // Translucent tinted glass band along both sides
    for side in [-1.0f32, 1.0f32] {
        let gx0 = if side > 0.0 { half_w - 0.11 } else { -half_w + 0.07 };
        let gx1 = if side > 0.0 { half_w - 0.07 } else { -half_w + 0.11 };
        push_box(
            &mut vertices,
            &mut translucent_indices,
            [gx0, 1.92, body_z_min + 0.15],
            [gx1, 3.04, body_z_max - 0.15],
            uv_glass,
            glass_flags,
        );
    }

    // 5. Front & rear ends (aerodynamic cab nose + headlights/taillights or flat gangway end)
    // Front (+Z)
    if is_cab_front {
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [-half_w * 0.94, 0.62, body_z_max],
            [half_w * 0.94, 2.05, half_l],
            uv_hull,
            ext_flags,
        );
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [-half_w * 0.88, 2.05, body_z_max],
            [half_w * 0.88, 3.45, half_l - nose_len * 0.30],
            uv_hull,
            ext_flags,
        );
        // Panoramic cab windscreen
        push_box(
            &mut vertices,
            &mut translucent_indices,
            [-half_w * 0.78, 2.10, half_l - nose_len * 0.28],
            [half_w * 0.78, 3.08, half_l - nose_len * 0.20],
            uv_glass,
            glass_flags,
        );
        // Twin glowing headlights + taillights on front nose
        for lx in [-half_w * 0.56, half_w * 0.56] {
            push_box(
                &mut vertices,
                &mut translucent_indices,
                [lx - 0.18, 1.22, half_l - 0.02],
                [lx + 0.18, 1.48, half_l + 0.04],
                uv_headlight,
                head_flags,
            );
            push_box(
                &mut vertices,
                &mut translucent_indices,
                [lx - 0.14, 1.54, half_l - 0.02],
                [lx + 0.14, 1.72, half_l + 0.03],
                uv_taillight,
                tail_flags,
            );
        }
    } else {
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [-half_w, 0.98, body_z_max - 0.15],
            [half_w, 3.45, body_z_max],
            uv_under,
            ext_flags,
        );
    }

    // Rear (-Z)
    if is_cab_rear {
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [-half_w * 0.94, 0.62, -half_l],
            [half_w * 0.94, 2.05, body_z_min],
            uv_hull,
            ext_flags,
        );
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [-half_w * 0.88, 2.05, -half_l + tail_len * 0.30],
            [half_w * 0.88, 3.45, body_z_min],
            uv_hull,
            ext_flags,
        );
        push_box(
            &mut vertices,
            &mut translucent_indices,
            [-half_w * 0.78, 2.10, -half_l + tail_len * 0.20],
            [half_w * 0.78, 3.08, -half_l + tail_len * 0.28],
            uv_glass,
            glass_flags,
        );
        let rear_tail_fwd = part_flags::encode(
            VehiclePartKind::Taillights,
            true,
            true,
            false,
            PartConditionKind::OnRouteForwards,
            true,
        );
        for lx in [-half_w * 0.56, half_w * 0.56] {
            push_box(
                &mut vertices,
                &mut translucent_indices,
                [lx - 0.18, 1.22, -half_l - 0.04],
                [lx + 0.18, 1.48, -half_l + 0.02],
                uv_taillight,
                rear_tail_fwd,
            );
        }
    } else {
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [-half_w, 0.98, body_z_min],
            [half_w, 3.45, body_z_min + 0.15],
            uv_under,
            ext_flags,
        );
    }

    // 6. Twin bogies with wheels resting at Y = 0.02
    let bogie_offset = (len * 0.34).min(half_l - 1.6).max(1.2);
    for &bz in &[bogie_offset, -bogie_offset] {
        // Bogie frame
        push_box(
            &mut vertices,
            &mut opaque_indices,
            [-0.90, 0.28, bz - 1.15],
            [0.90, 0.56, bz + 1.15],
            uv_under,
            ext_flags,
        );
        // 4 wheel blocks
        for &wz in &[-0.78f32, 0.78f32] {
            for &wx in &[-0.76f32, 0.76f32] {
                push_box(
                    &mut vertices,
                    &mut opaque_indices,
                    [wx - 0.08, 0.02, bz + wz - 0.36],
                    [wx + 0.08, 0.74, bz + wz + 0.36],
                    uv_under,
                    ext_flags,
                );
            }
        }
    }

    let mut bounds = VehicleBounds::default();
    for v in &vertices {
        bounds.include(v.pos);
    }
    let stats = VehicleMeshStats::from_mesh(&vertices, &opaque_indices, &translucent_indices);
    let (texture_rgba, texture_w, texture_h) = build_procedural_livery_texture(livery_rgb);

    CompiledVehicleMesh {
        vehicle_id: vehicle_id.to_string(),
        resolved_id: format!("procedural:{}", vehicle_id),
        display_name: format!("Procedural Transit Car ({})", vehicle_id),
        transport_mode: "TRAIN".to_string(),
        color_rgb: livery_rgb & 0x00FF_FFFF,
        is_procedural_fallback: true,
        vertices,
        opaque_indices,
        translucent_indices,
        texture_rgba,
        texture_w,
        texture_h,
        length: len,
        width: wid,
        height: bounds.size().y.max(3.8),
        door_max_open: door_slide_z,
        bogie1_pos: bogie_offset,
        bogie2_pos: -bogie_offset,
        bounds,
        stats,
        source_models: vec!["procedural:fallback_emu".to_string()],
        source_textures: vec!["procedural:fallback_livery".to_string()],
    }
}

fn swatch_uv(col: u32, row: u32) -> [f32; 4] {
    let step = 0.25f32;
    let pad = 2.0 / 256.0;
    [
        col as f32 * step + pad,
        row as f32 * step + pad,
        (col + 1) as f32 * step - pad,
        (row + 1) as f32 * step - pad,
    ]
}

fn build_procedural_livery_texture(livery_rgb: u32) -> (Vec<u8>, u32, u32) {
    let w = 256u32;
    let h = 256u32;
    let mut data = vec![255u8; (w * h * 4) as usize];
    let lr = ((livery_rgb >> 16) & 0xFF) as u8;
    let lg = ((livery_rgb >> 8) & 0xFF) as u8;
    let lb = (livery_rgb & 0xFF) as u8;

    let set_px = |buf: &mut [u8], x: u32, y: u32, c: [u8; 4]| {
        let i = ((y * w + x) * 4) as usize;
        buf[i..i + 4].copy_from_slice(&c);
    };

    for sy in 0..64u32 {
        for sx in 0..64u32 {
            // (0,0) Exterior brushed silver hull with crisp livery band in the middle
            let hull = if (22..=36).contains(&sy) {
                [lr, lg, lb, 255]
            } else if sy == 21 || sy == 37 {
                [245, 248, 252, 255]
            } else {
                let shade = 216u8.saturating_sub((sy / 4) as u8);
                [shade, shade.saturating_add(4), shade.saturating_add(10), 255]
            };
            set_px(&mut data, sx, sy, hull);

            // (1,0) Roof metallic gray with subtle ribs
            let rib = if sx % 8 == 0 { 130 } else { 158 };
            set_px(&mut data, 64 + sx, sy, [rib, rib + 3, rib + 7, 255]);

            // (2,0) Underframe / bogie charcoal steel
            let steel = if (sx + sy) % 4 == 0 { 52 } else { 42 };
            set_px(&mut data, 128 + sx, sy, [steel, steel + 2, steel + 5, 255]);

            // (3,0) Sliding door with brushed metal, safety stripe, and dark rubber gasket
            let door = if sx < 3 || sx >= 61 {
                [35, 38, 44, 255]
            } else if (8..=28).contains(&sy) && (10..=54).contains(&sx) {
                [48, 72, 96, 235]
            } else if (36..=44).contains(&sy) {
                [lr, lg, lb, 255]
            } else {
                [198, 204, 212, 255]
            };
            set_px(&mut data, 192 + sx, sy, door);

            // (0,1) Interior warm cream cabin panel
            set_px(&mut data, sx, 64 + sy, [238, 233, 220, 255]);

            // (1,1) Ceiling LED strip (bright warm white)
            set_px(&mut data, 64 + sx, 64 + sy, [255, 252, 240, 255]);

            // (2,1) Glowing headlight lens
            set_px(&mut data, 128 + sx, 64 + sy, [255, 250, 224, 255]);

            // (3,1) Glowing ruby taillight lens
            set_px(&mut data, 192 + sx, 64 + sy, [255, 42, 36, 255]);

            // (0,2) Tinted translucent glass
            let glass_a = if sy < 4 || sy > 60 { 220 } else { 145 };
            set_px(&mut data, sx, 128 + sy, [54, 88, 118, glass_a]);
        }
    }

    (data, w, h)
}

fn push_box(
    verts: &mut Vec<VehicleVertex>,
    indices: &mut Vec<u32>,
    min: [f32; 3],
    max: [f32; 3],
    uv_rect: [f32; 4],
    flags: u32,
) {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let [u0, v0, u1, v1] = uv_rect;

    // 6 CCW outward-facing quads
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        // +Y
        (
            [0.0, 1.0, 0.0],
            [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
        ),
        // -Y
        (
            [0.0, -1.0, 0.0],
            [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
        ),
        // +X
        (
            [1.0, 0.0, 0.0],
            [[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]],
        ),
        // -X
        (
            [-1.0, 0.0, 0.0],
            [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]],
        ),
        // +Z
        (
            [0.0, 0.0, 1.0],
            [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
        ),
        // -Z
        (
            [0.0, 0.0, -1.0],
            [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]],
        ),
    ];
    let quad_uvs = [[u0, v1], [u1, v1], [u1, v0], [u0, v0]];

    for (n, corners) in faces {
        let base = verts.len() as u32;
        for i in 0..4 {
            let p = corners[i];
            debug_assert!(Vec3::from_array(p).is_finite());
            verts.push(VehicleVertex {
                pos: p,
                normal: n,
                uv: quad_uvs[i],
                part_flags: flags,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}
