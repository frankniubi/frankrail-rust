//! Real Blockbench `.bbmodel` parser & mesher with exact MTR 4.0.5 + Minecraft 1.20.1 parity.
//!
//! Faithfully implements:
//! - Both Blockbench <5.0 (`outliner` inline groups) and Blockbench 5.0 (`groups` + `outliner` UUID merge),
//! - Hierarchical group transforms (`BlockbenchOutline.add` + `GroupTransformations.create` + `BlockbenchElement`),
//! - Exact Minecraft 1.20.1 `ModelPart.Cuboid` box-UV net (`uv_offset`, `inflate`, `mirror = !shade || mirror_uv`),
//! - Per-face UV + UV rotation fallback when `box_uv == false`,
//! - Zero-thickness double-sided panel preservation while skipping zero-area degenerate faces,
//! - Part classification (`BodyExterior`, `BodyInterior`, `Headlights`, `Taillights`, `LightEmissive`,
//!   `DoorLeft`, `DoorRight`, `GlassTranslucent`),
//! - Exact conversion via `R_x(PI)` from Minecraft Y-down `ModelPart` space into standard right-handed
//!   Y-up `+Z`-forward car-local coordinates (preserving CCW outward triangle winding & unit normals).

use crate::schema::{ModelPropertiesDef, ModelPropertiesPartDef, PositionDefinitionsDef};
use crate::types::{
    part_flags, PartConditionKind, VehiclePartKind, VehicleVertex,
};
use ahash::{AHashMap, AHashSet};
use glam::{Mat3, Mat4, Vec3};
use serde::Deserialize;
use serde_json::Value;

/// Raw parsed Blockbench `.bbmodel` document.
#[derive(Clone, Debug)]
pub struct BbModel {
    pub tex_width: f32,
    pub tex_height: f32,
    pub elements: AHashMap<String, BbElement>,
    /// Merged top-level outliner group trees (Blockbench <5.0 and 5.0 unified).
    pub root_groups: Vec<BbOutlineGroup>,
}

/// One Blockbench cube element.
#[derive(Clone, Debug)]
pub struct BbElement {
    pub uuid: String,
    pub name: String,
    pub from: [f64; 3],
    pub to: [f64; 3],
    pub origin: [f64; 3],
    pub rotation: [f64; 3],
    pub inflate: f64,
    pub uv_offset: [f64; 2],
    pub shade: bool,
    pub mirror_uv: bool,
    pub box_uv: bool,
    pub faces: AHashMap<String, BbFaceUv>,
}

/// Optional per-face UV override (used when `box_uv == false`).
#[derive(Clone, Debug, Default)]
pub struct BbFaceUv {
    pub uv: [f32; 4],
    pub rotation: i32,
}

/// One node in the Blockbench group hierarchy.
#[derive(Clone, Debug, Default)]
pub struct BbOutlineGroup {
    pub uuid: String,
    pub name: String,
    pub origin: [f64; 3],
    pub rotation: [f64; 3],
    pub child_element_uuids: Vec<String>,
    pub child_groups: Vec<BbOutlineGroup>,
}

#[derive(Deserialize)]
struct RawBbModel {
    #[serde(default)]
    resolution: RawResolution,
    #[serde(default)]
    elements: Vec<Value>,
    #[serde(default)]
    outliner: Vec<Value>,
    #[serde(default)]
    groups: Vec<Value>,
}

#[derive(Default, Deserialize)]
struct RawResolution {
    #[serde(default = "default_res")]
    width: f32,
    #[serde(default = "default_res")]
    height: f32,
}

fn default_res() -> f32 {
    16.0
}

#[derive(Clone, Debug, Default)]
struct GroupMeta {
    uuid: String,
    name: String,
    origin: [f64; 3],
    rotation: [f64; 3],
}

impl BbModel {
    /// Parses a Blockbench `.bbmodel` JSON string.
    pub fn parse_str(json_text: &str) -> Result<Self, String> {
        let raw: RawBbModel =
            serde_json::from_str(json_text).map_err(|e| format!("bbmodel JSON error: {}", e))?;

        let tex_width = if raw.resolution.width > 0.0 {
            raw.resolution.width
        } else {
            16.0
        };
        let tex_height = if raw.resolution.height > 0.0 {
            raw.resolution.height
        } else {
            16.0
        };

        // 1. Parse all cube elements
        let mut elements = AHashMap::with_capacity(raw.elements.len());
        for ev in &raw.elements {
            if let Some(el) = parse_element(ev) {
                elements.insert(el.uuid.clone(), el);
            }
        }

        // 2. Index Blockbench 5.0 `groups` metadata table by UUID
        let mut group_meta_by_uuid: AHashMap<String, GroupMeta> =
            AHashMap::with_capacity(raw.groups.len());
        for gv in &raw.groups {
            if let Some(meta) = parse_group_meta(gv) {
                if !meta.uuid.is_empty() {
                    group_meta_by_uuid.insert(meta.uuid.clone(), meta);
                }
            }
        }

        // 3. Parse outliner tree recursively, hydrating Blockbench 5.0 stub nodes from `groups`
        let mut root_groups = Vec::new();
        let mut loose_elements = Vec::new();
        for ov in &raw.outliner {
            match ov {
                Value::String(uuid) => loose_elements.push(uuid.clone()),
                Value::Object(_) => {
                    if let Some(g) = parse_outline_node(ov, &group_meta_by_uuid) {
                        root_groups.push(g);
                    }
                }
                _ => {}
            }
        }
        if !loose_elements.is_empty() {
            root_groups.push(BbOutlineGroup {
                uuid: String::new(),
                name: "root".to_string(),
                origin: [0.0; 3],
                rotation: [0.0; 3],
                child_element_uuids: loose_elements,
                child_groups: Vec::new(),
            });
        }

        Ok(Self {
            tex_width,
            tex_height,
            elements,
            root_groups,
        })
    }

    /// Returns the list of top-level group names defined in this `.bbmodel`.
    pub fn group_names(&self) -> Vec<&str> {
        self.root_groups.iter().map(|g| g.name.as_str()).collect()
    }
}

fn read_f64_arr3(obj: &serde_json::Map<String, Value>, key: &str) -> [f64; 3] {
    let mut out = [0.0; 3];
    if let Some(arr) = obj.get(key).and_then(Value::as_array) {
        for (i, v) in arr.iter().take(3).enumerate() {
            out[i] = v.as_f64().unwrap_or(0.0);
        }
    }
    out
}

fn read_f64_arr2(obj: &serde_json::Map<String, Value>, key: &str) -> [f64; 2] {
    let mut out = [0.0; 2];
    if let Some(arr) = obj.get(key).and_then(Value::as_array) {
        for (i, v) in arr.iter().take(2).enumerate() {
            out[i] = v.as_f64().unwrap_or(0.0);
        }
    }
    out
}

fn parse_element(v: &Value) -> Option<BbElement> {
    let obj = v.as_object()?;
    let elem_type = obj.get("type").and_then(Value::as_str).unwrap_or("cube");
    if elem_type != "cube" {
        return None;
    }
    let uuid = obj.get("uuid").and_then(Value::as_str)?.to_string();
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let from = read_f64_arr3(obj, "from");
    let to = read_f64_arr3(obj, "to");
    let origin = read_f64_arr3(obj, "origin");
    let rotation = read_f64_arr3(obj, "rotation");
    let inflate = obj.get("inflate").and_then(Value::as_f64).unwrap_or(0.0);
    let uv_offset = read_f64_arr2(obj, "uv_offset");
    let shade = obj.get("shade").and_then(Value::as_bool).unwrap_or(true);
    let mirror_uv = obj
        .get("mirror_uv")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let box_uv = obj.get("box_uv").and_then(Value::as_bool).unwrap_or(true);

    let mut faces = AHashMap::new();
    if let Some(fobj) = obj.get("faces").and_then(Value::as_object) {
        for (dir, fv) in fobj {
            if let Some(fo) = fv.as_object() {
                if let Some(uv_arr) = fo.get("uv").and_then(Value::as_array) {
                    if uv_arr.len() >= 4 {
                        let uv = [
                            uv_arr[0].as_f64().unwrap_or(0.0) as f32,
                            uv_arr[1].as_f64().unwrap_or(0.0) as f32,
                            uv_arr[2].as_f64().unwrap_or(0.0) as f32,
                            uv_arr[3].as_f64().unwrap_or(0.0) as f32,
                        ];
                        let rotation = fo.get("rotation").and_then(Value::as_i64).unwrap_or(0) as i32;
                        faces.insert(dir.to_ascii_lowercase(), BbFaceUv { uv, rotation });
                    }
                }
            }
        }
    }

    Some(BbElement {
        uuid,
        name,
        from,
        to,
        origin,
        rotation,
        inflate,
        uv_offset,
        shade,
        mirror_uv,
        box_uv,
        faces,
    })
}

fn parse_group_meta(v: &Value) -> Option<GroupMeta> {
    let obj = v.as_object()?;
    Some(GroupMeta {
        uuid: obj
            .get("uuid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        name: obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        origin: read_f64_arr3(obj, "origin"),
        rotation: read_f64_arr3(obj, "rotation"),
    })
}

fn parse_outline_node(
    v: &Value,
    group_meta: &AHashMap<String, GroupMeta>,
) -> Option<BbOutlineGroup> {
    let obj = v.as_object()?;
    let uuid = obj
        .get("uuid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let meta = group_meta.get(&uuid);

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| meta.map(|m| m.name.clone()))
        .unwrap_or_default();

    let origin = if obj.contains_key("origin") {
        read_f64_arr3(obj, "origin")
    } else if let Some(m) = meta {
        m.origin
    } else {
        [0.0; 3]
    };

    let rotation = if obj.contains_key("rotation") {
        read_f64_arr3(obj, "rotation")
    } else if let Some(m) = meta {
        m.rotation
    } else {
        [0.0; 3]
    };

    let mut child_element_uuids = Vec::new();
    let mut child_groups = Vec::new();
    if let Some(children) = obj.get("children").and_then(Value::as_array) {
        for ch in children {
            match ch {
                Value::String(u) => child_element_uuids.push(u.clone()),
                Value::Object(_) => {
                    if let Some(sub) = parse_outline_node(ch, group_meta) {
                        child_groups.push(sub);
                    }
                }
                _ => {}
            }
        }
    }

    Some(BbOutlineGroup {
        uuid,
        name,
        origin,
        rotation,
        child_element_uuids,
        child_groups,
    })
}

/// Exact port of `org.mtr.mod.resource.GroupTransformations`.
#[derive(Clone, Debug, Default)]
struct GroupTransformChain {
    steps: Vec<GroupStep>,
}

#[derive(Clone, Copy, Debug)]
struct GroupStep {
    pivot_x: f32,
    pivot_y: f32,
    pivot_z: f32,
    rot_x: f32,
    rot_y: f32,
    rot_z: f32,
}

impl GroupTransformChain {
    fn with_added(&self, origin: [f64; 3], rotation_deg: [f64; 3]) -> Self {
        let mut next = self.clone();
        next.steps.push(GroupStep {
            pivot_x: -(origin[0] as f32),
            pivot_y: -(origin[1] as f32),
            pivot_z: origin[2] as f32,
            rot_x: (-rotation_deg[0]).to_radians() as f32,
            rot_y: (-rotation_deg[1]).to_radians() as f32,
            rot_z: (rotation_deg[2]).to_radians() as f32,
        });
        next
    }

    /// Computes the exact ModelPart-space 4x4 matrix (in blocks, i.e., divided by 16)
    /// matching `GroupTransformations.create(ModelPartExtension, modelYOffset)`.
    fn to_model_part_matrix(&self, model_y_offset: f32) -> Mat4 {
        let mut mat = Mat4::IDENTITY;
        let mut combined_x = 0.0f32;
        let mut combined_y = 0.0f32;
        let mut combined_z = 0.0f32;
        let mut offset = model_y_offset * 16.0;

        for s in &self.steps {
            let tx = (s.pivot_x - combined_x) / 16.0;
            let ty = (s.pivot_y - combined_y - offset) / 16.0;
            let tz = (s.pivot_z - combined_z) / 16.0;
            mat *= Mat4::from_translation(Vec3::new(tx, ty, tz));
            if s.rot_z != 0.0 {
                mat *= Mat4::from_rotation_z(s.rot_z);
            }
            if s.rot_y != 0.0 {
                mat *= Mat4::from_rotation_y(s.rot_y);
            }
            if s.rot_x != 0.0 {
                mat *= Mat4::from_rotation_x(s.rot_x);
            }
            combined_x += s.pivot_x;
            combined_y += s.pivot_y;
            combined_z += s.pivot_z;
            offset = 0.0;
        }
        mat
    }
}

/// Pre-meshed triangle soup for a single top-level `.bbmodel` group in Minecraft `ModelPart` space (blocks).
#[derive(Clone, Debug, Default)]
pub struct PrebuiltBbPart {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

/// Builds a lookup of `group_name -> PrebuiltBbPart` in Minecraft `ModelPart` block coordinates
/// for the given `model_y_offset` (matching `DynamicVehicleModel` constructor).
pub fn prebuild_bbmodel_parts(
    model: &BbModel,
    model_y_offset: f32,
) -> AHashMap<String, PrebuiltBbPart> {
    let mut parts: AHashMap<String, PrebuiltBbPart> = AHashMap::with_capacity(model.root_groups.len());
    let mut consumed_uuids: AHashSet<String> = AHashSet::with_capacity(model.elements.len());

    for root in &model.root_groups {
        let mut mesh = PrebuiltBbPart::default();
        collect_group_geometry(
            model,
            root,
            None,
            &GroupTransformChain::default(),
            model_y_offset,
            &mut consumed_uuids,
            &mut mesh,
        );
        if !mesh.indices.is_empty() {
            parts.insert(root.name.clone(), mesh);
        }
    }

    parts
}

/// Exact port of `DynamicVehicleModel.iterateChildren` + `BlockbenchOutline.add` + `BlockbenchElement.setModelPart`.
fn collect_group_geometry(
    model: &BbModel,
    group: &BbOutlineGroup,
    prev_group: Option<&BbOutlineGroup>,
    parent_chain: &GroupTransformChain,
    model_y_offset: f32,
    consumed_uuids: &mut AHashSet<String>,
    out: &mut PrebuiltBbPart,
) {
    let (rel_origin, rot_deg) = match prev_group {
        None => (group.origin, [0.0, 0.0, 0.0]),
        Some(prev) => (
            [
                group.origin[0] - prev.origin[0],
                group.origin[1] - prev.origin[1],
                group.origin[2] - prev.origin[2],
            ],
            group.rotation,
        ),
    };
    let new_chain = parent_chain.with_added(rel_origin, rot_deg);

    for uuid in &group.child_element_uuids {
        if !consumed_uuids.insert(uuid.clone()) {
            continue;
        }
        if let Some(el) = model.elements.get(uuid) {
            emit_bb_element(model, el, &new_chain, model_y_offset, out);
        }
    }

    // Matches DynamicVehicleModel.java line 155 verbatim (`parent_chain` passed to child outlines)
    for child in &group.child_groups {
        collect_group_geometry(
            model,
            child,
            Some(group),
            parent_chain,
            model_y_offset,
            consumed_uuids,
            out,
        );
    }
}

fn emit_bb_element(
    model: &BbModel,
    el: &BbElement,
    group_chain: &GroupTransformChain,
    model_y_offset: f32,
    out: &mut PrebuiltBbPart,
) {
    let origin_x = -(el.origin[0] as f32);
    let origin_y = -(el.origin[1] as f32) - model_y_offset * 16.0;
    let origin_z = el.origin[2] as f32;

    let elem_chain = group_chain.with_added(el.origin, el.rotation);
    let mat = elem_chain.to_model_part_matrix(model_y_offset);
    let normal_mat = Mat3::from_mat4(mat);

    let x = -(el.to[0] as f32) - origin_x;
    let y = -(el.to[1] as f32) - origin_y - model_y_offset * 16.0;
    let z = (el.from[2] as f32) - origin_z;

    let size_x = (el.to[0] - el.from[0]).round() as f32;
    let size_y = (el.to[1] - el.from[1]).round() as f32;
    let size_z = (el.to[2] - el.from[2]).round() as f32;

    let inflate = el.inflate as f32;
    let mirror = !el.shade || el.mirror_uv;

    let mut x0 = x - inflate;
    let y0 = y - inflate;
    let z0 = z - inflate;
    let mut x1 = x + size_x + inflate;
    let y1 = y + size_y + inflate;
    let z1 = z + size_z + inflate;

    if mirror {
        std::mem::swap(&mut x0, &mut x1);
    }

    // 8 cuboid corners in ModelPart block space (divided by 16)
    let p = [
        Vec3::new(x0, y0, z0) / 16.0, // 0
        Vec3::new(x1, y0, z0) / 16.0, // 1
        Vec3::new(x1, y1, z0) / 16.0, // 2
        Vec3::new(x0, y1, z0) / 16.0, // 3
        Vec3::new(x0, y0, z1) / 16.0, // 4
        Vec3::new(x1, y0, z1) / 16.0, // 5
        Vec3::new(x1, y1, z1) / 16.0, // 6
        Vec3::new(x0, y1, z1) / 16.0, // 7
    ];

    let tw = model.tex_width;
    let th = model.tex_height;
    let u = el.uv_offset[0] as f32;
    let v = el.uv_offset[1] as f32;
    let w = size_x;
    let h = size_y;
    let d = size_z;

    // Exact Minecraft 1.20.1 ModelPart.Cuboid 6 faces:
    // (corner indices, box_uv [u1, v1, u2, v2], per-face bb key, local outward normal before mirror)
    let faces: [([usize; 4], [f32; 4], &str, Vec3); 6] = [
        // DOWN in MC Y-down (top in world Y-up)
        ([5, 4, 0, 1], [u + d, v, u + d + w, v + d], "up", Vec3::NEG_Y),
        // UP in MC Y-down (bottom in world Y-up)
        (
            [2, 3, 7, 6],
            [u + d + w, v + d, u + d + w + w, v],
            "down",
            Vec3::Y,
        ),
        // WEST (-X)
        (
            [0, 4, 7, 3],
            [u, v + d, u + d, v + d + h],
            "east",
            Vec3::NEG_X,
        ),
        // NORTH (-Z)
        (
            [1, 0, 3, 2],
            [u + d, v + d, u + d + w, v + d + h],
            "north",
            Vec3::NEG_Z,
        ),
        // EAST (+X)
        (
            [5, 1, 2, 6],
            [u + d + w, v + d, u + d + w + d, v + d + h],
            "west",
            Vec3::X,
        ),
        // SOUTH (+Z)
        (
            [4, 5, 6, 7],
            [u + d + w + d, v + d, u + d + w + d + w, v + d + h],
            "south",
            Vec3::Z,
        ),
    ];

    for (corners, box_uv_rect, face_key, base_normal) in faces {
        let mut pts = [
            p[corners[0]],
            p[corners[1]],
            p[corners[2]],
            p[corners[3]],
        ];

        // Compute quad UVs (Minecraft ModelPart.Quad assigns [u2,v1], [u1,v1], [u1,v2], [u2,v2])
        let mut uvs = if !el.box_uv {
            if let Some(fuv) = el.faces.get(face_key) {
                per_face_uvs(fuv, tw, th)
            } else {
                continue;
            }
        } else {
            let [u1, v1, u2, v2] = box_uv_rect;
            [
                [u2 / tw, v1 / th],
                [u1 / tw, v1 / th],
                [u1 / tw, v2 / th],
                [u2 / tw, v2 / th],
            ]
        };

        let mut local_n = base_normal;
        if mirror {
            pts.reverse();
            uvs.reverse();
            local_n.x = -local_n.x;
        }

        // Transform corners by group+element matrix
        let tpts = [
            mat.transform_point3(pts[0]),
            mat.transform_point3(pts[1]),
            mat.transform_point3(pts[2]),
            mat.transform_point3(pts[3]),
        ];

        // Skip zero-area degenerate faces (e.g. thin edge faces of 0-thickness planes)
        let e1 = tpts[1] - tpts[0];
        let e2 = tpts[2] - tpts[0];
        let e3 = tpts[3] - tpts[0];
        let area1 = e1.cross(e2).length_squared();
        let area2 = e2.cross(e3).length_squared();
        if area1 < 1e-12 && area2 < 1e-12 {
            continue;
        }

        let n = (normal_mat * local_n).normalize_or_zero();
        let n_arr = if n.length_squared() > 0.5 {
            n.to_array()
        } else {
            let fallback_n = (e1.cross(e2) + e2.cross(e3)).normalize_or_zero();
            if fallback_n.length_squared() > 0.5 {
                fallback_n.to_array()
            } else {
                [0.0, 1.0, 0.0]
            }
        };

        let base_idx = out.positions.len() as u32;
        for i in 0..4 {
            out.positions.push(tpts[i].to_array());
            out.normals.push(n_arr);
            out.uvs.push(uvs[i]);
        }
        out.indices.extend_from_slice(&[
            base_idx,
            base_idx + 1,
            base_idx + 2,
            base_idx,
            base_idx + 2,
            base_idx + 3,
        ]);
    }
}

fn per_face_uvs(fuv: &BbFaceUv, tw: f32, th: f32) -> [[f32; 2]; 4] {
    let [u1, v1, u2, v2] = fuv.uv;
    let mut uvs = [
        [u2 / tw, v1 / th],
        [u1 / tw, v1 / th],
        [u1 / tw, v2 / th],
        [u2 / tw, v2 / th],
    ];
    let steps = (fuv.rotation.rem_euclid(360) / 90) as usize;
    uvs.rotate_right(steps % 4);
    uvs
}

/// Output buffer for assembling one vehicle sub-model into car-local space before atlas UV remapping.
#[derive(Clone, Debug, Default)]
pub struct EmittedSubMesh {
    pub texture_resource: String,
    pub vertices: Vec<VehicleVertex>,
    pub opaque_indices: Vec<u32>,
    pub translucent_indices: Vec<u32>,
    pub max_door_slide_z: f32,
}

/// Classifies a part name + `ModelPropertiesPartDef` into `VehiclePartKind` and computes its exact
/// car-local door slide `(slide_x, slide_z)` in blocks.
pub fn classify_part(
    part_name: &str,
    rule: &ModelPropertiesPartDef,
    flipped: bool,
    mean_car_x: f32,
) -> (VehiclePartKind, bool, bool, bool) {
    let stage = rule.resolved_render_stage();
    let lower = part_name.to_ascii_lowercase();
    let translucent = stage.is_translucent()
        || lower.contains("translucent")
        || lower.contains("glass_panel")
        || lower.contains("windscreen_glass");
    let emissive = stage.is_emissive();
    let interior_bright = stage.is_interior_bright();

    if rule.is_door() {
        let anim = rule.resolved_door_animation();
        // Exact MTR door travel at full open (`time = 1.0`, `opening = true`) in ModelPart space:
        let dx_mp = (anim.eval_x(rule.door_x_multiplier, flipped, 1.0) / 16.0) as f32;
        let dz_mp = (anim.eval_z(rule.door_z_multiplier, flipped, 1.0, true) / 16.0) as f32;
        // Convert via R_x(PI): (x, y, z) -> (+x, -y, -z)
        let slide_x = dx_mp;
        let slide_z = -dz_mp;
        // Port/left side of car (+X car-local) => DoorLeft; Starboard/right side (-X) => DoorRight
        let kind = if mean_car_x >= 0.0 {
            VehiclePartKind::DoorLeft { slide_x, slide_z }
        } else {
            VehiclePartKind::DoorRight { slide_x, slide_z }
        };
        return (kind, translucent, emissive, interior_bright);
    }

    if lower.contains("headlight") || lower.contains("front_light") {
        return (VehiclePartKind::Headlights, translucent, true, false);
    }
    if lower.contains("tail_light")
        || lower.contains("taillight")
        || lower.contains("rear_light")
        || lower.contains("back_light")
    {
        return (VehiclePartKind::Taillights, translucent, true, false);
    }
    if emissive {
        return (VehiclePartKind::LightEmissive, translucent, true, interior_bright);
    }
    if translucent {
        return (VehiclePartKind::GlassTranslucent, true, false, interior_bright);
    }
    if interior_bright {
        return (VehiclePartKind::BodyInterior, false, false, true);
    }
    (VehiclePartKind::BodyExterior, false, false, false)
}

/// Evaluates a parsed `.bbmodel` against its MTR `ModelPropertiesDef` and `PositionDefinitionsDef`,
/// emitting car-local Y-up `+Z`-forward vertices into `EmittedSubMesh`.
///
/// `extra_car_z_offset`: additional Z offset in car-local blocks (e.g. `-bogie1_position` for bogie models).
pub fn mesh_bbmodel_with_properties(
    model: &BbModel,
    texture_resource: &str,
    props: &ModelPropertiesDef,
    pos_defs: &PositionDefinitionsDef,
    extra_car_z_offset: f32,
) -> EmittedSubMesh {
    let mut out = EmittedSubMesh {
        texture_resource: texture_resource.to_string(),
        ..Default::default()
    };

    let y_off = props.model_y_offset as f32;
    let prebuilt = prebuild_bbmodel_parts(model, y_off);
    if prebuilt.is_empty() {
        return out;
    }

    // If properties has no parts (matches `ModelProperties.addPartsIfEmpty`), emit all top-level groups once at origin.
    let fallback_rules: Vec<ModelPropertiesPartDef>;
    let rules: &[ModelPropertiesPartDef] = if props.parts.is_empty() {
        fallback_rules = vec![ModelPropertiesPartDef {
            names: prebuilt.keys().cloned().collect(),
            position_definitions: vec![String::new()],
            condition: "NORMAL".to_string(),
            render_stage: "EXTERIOR".to_string(),
            part_type: "NORMAL".to_string(),
            ..Default::default()
        }];
        &fallback_rules
    } else {
        &props.parts
    };

    let pos_lookup = pos_defs.build_lookup();

    // Detect duplicate (part_name, pos_def_name) entries where MTR lists `AT_DEPOT` alongside
    // `ON_ROUTE_BACKWARDS` for the exact same `tail_lights` geometry (prevents coplanar Z-fighting!).
    let mut non_depot_keys: AHashSet<(String, String)> = AHashSet::new();
    let mut depot_keys: AHashSet<(String, String)> = AHashSet::new();
    for rule in rules {
        if !rule.is_renderable_mesh() {
            continue;
        }
        let cond = rule.resolved_condition();
        for name in &rule.names {
            for pd in &rule.position_definitions {
                if cond == PartConditionKind::AtDepot {
                    depot_keys.insert((name.clone(), pd.clone()));
                } else if cond == PartConditionKind::OnRouteBackwards
                    || cond == PartConditionKind::OnRouteForwards
                {
                    non_depot_keys.insert((name.clone(), pd.clone()));
                }
            }
        }
    }

    for rule in rules {
        if !rule.is_renderable_mesh() {
            continue;
        }
        let cond = rule.resolved_condition();

        for part_name in &rule.names {
            let Some(part_mesh) = prebuilt.get(part_name) else {
                continue;
            };
            if part_mesh.indices.is_empty() {
                continue;
            }

            let pd_names: Vec<&str> = if rule.position_definitions.is_empty() {
                vec![""]
            } else {
                rule.position_definitions.iter().map(String::as_str).collect()
            };

            for pd_name in pd_names {
                // Skip pure `AT_DEPOT` duplicate when the exact same part/pos is already emitted
                // under `ON_ROUTE_BACKWARDS`/`ON_ROUTE_FORWARDS` (we set `FLAG_AT_DEPOT_ALSO` instead).
                if cond == PartConditionKind::AtDepot
                    && non_depot_keys.contains(&(part_name.clone(), pd_name.to_string()))
                {
                    continue;
                }
                let at_depot_also = cond == PartConditionKind::AtDepot
                    || (cond == PartConditionKind::OnRouteBackwards
                        && depot_keys.contains(&(part_name.clone(), pd_name.to_string())));

                // Collect placements (x, y, z, flipped) in ModelPart BB units
                let mut placements: Vec<(f32, f32, f32, bool)> = Vec::new();
                if pd_name.is_empty() && !pos_lookup.contains_key("") {
                    placements.push((0.0, 0.0, 0.0, false));
                } else if let Some(entry) = pos_lookup.get(pd_name) {
                    for p in &entry.positions {
                        placements.push((p.x as f32, p.y as f32, p.z as f32, false));
                    }
                    for p in &entry.positions_flipped {
                        // Matches ModelPropertiesPart.iteratePositions: `-position.getX()`
                        placements.push((-(p.x as f32), p.y as f32, p.z as f32, true));
                    }
                } else if props.parts.is_empty() {
                    placements.push((0.0, 0.0, 0.0, false));
                }

                for (px_bb, py_bb, pz_bb, flipped) in placements {
                    let tx = px_bb / 16.0;
                    let ty = py_bb / 16.0;
                    let tz = pz_bb / 16.0;

                    // Compute mean X in car-local space to accurately distinguish DoorLeft (+X) vs DoorRight (-X)
                    let mut sum_x = 0.0f32;
                    for pos in &part_mesh.positions {
                        let x_mp = if flipped { -pos[0] } else { pos[0] } + tx;
                        sum_x += x_mp;
                    }
                    let mean_car_x = sum_x / (part_mesh.positions.len().max(1) as f32);

                    let (kind, translucent, emissive, interior_bright) =
                        classify_part(part_name, rule, flipped, mean_car_x);

                    if let VehiclePartKind::DoorLeft { slide_z, .. }
                    | VehiclePartKind::DoorRight { slide_z, .. } = kind
                    {
                        out.max_door_slide_z = out.max_door_slide_z.max(slide_z.abs());
                    }

                    let flags = part_flags::encode(
                        kind,
                        translucent,
                        emissive,
                        interior_bright,
                        cond,
                        at_depot_also,
                    );

                    // Tiny +0.0012 outward bias for ON_ROUTE_FORWARDS lights vs ON_ROUTE_BACKWARDS
                    // so forward headlights cleanly win depth test even in shaders without condition filtering.
                    let normal_bias = match cond {
                        PartConditionKind::OnRouteForwards => 0.0012f32,
                        PartConditionKind::OnRouteBackwards => -0.0004f32,
                        _ => 0.0f32,
                    };

                    let base_v = out.vertices.len() as u32;
                    for i in 0..part_mesh.positions.len() {
                        let p0 = part_mesh.positions[i];
                        let n0 = part_mesh.normals[i];

                        // Apply ModelPropertiesPart placement: translate(tx,ty,tz) * (flipped ? R_y(PI) : I)
                        let (x_mp, y_mp, z_mp, nx_mp, ny_mp, nz_mp) = if flipped {
                            (-p0[0] + tx, p0[1] + ty, -p0[2] + tz, -n0[0], n0[1], -n0[2])
                        } else {
                            (p0[0] + tx, p0[1] + ty, p0[2] + tz, n0[0], n0[1], n0[2])
                        };

                        // Apply RenderVehicles R_x(PI): (x, y, z) -> (+x, -y, -z) (det = +1, CCW preserved!)
                        let nx = nx_mp;
                        let ny = -ny_mp;
                        let nz = -nz_mp;
                        let x_car = x_mp + nx * normal_bias;
                        let y_car = -y_mp + ny * normal_bias;
                        let z_car = -z_mp + extra_car_z_offset + nz * normal_bias;

                        out.vertices.push(VehicleVertex {
                            pos: [x_car, y_car, z_car],
                            normal: [nx, ny, nz],
                            uv: part_mesh.uvs[i],
                            part_flags: flags,
                        });
                    }

                    let target_indices = if translucent {
                        &mut out.translucent_indices
                    } else {
                        &mut out.opaque_indices
                    };
                    for &idx in &part_mesh.indices {
                        target_indices.push(base_v + idx);
                    }
                }
            }
        }
    }

    out
}
