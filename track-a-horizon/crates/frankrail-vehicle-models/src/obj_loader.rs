//! Pure-Rust Wavefront `.obj` + `.mtl` parser & mesher matching MTR 4.0.5 `OptimizedModel.ObjModel`.
//!
//! Supports:
//! - `v`, `vt`, `vn` attributes,
//! - `f` faces with triangles, quads, and arbitrary n-gons (fan triangulated), positive and negative
//!   relative indices, and all index syntaxes (`v`, `v/vt`, `v//vn`, `v/vt/vn`),
//! - `g` and `o` object/group splitting (matching MTR `modelProperties` part names like doors,
//!   headlights, interior, exterior),
//! - `mtllib` and `usemtl` material binding (`map_Kd`, `Kd`, `d`, `Tr`),
//! - `flipTextureV` (`v = 1.0 - v`),
//! - Exact MTR `ModelPropertiesPart.addObjModelPosition` placement + `R_x(PI)` car-local conversion.

use crate::bbmodel::{classify_part, EmittedSubMesh};
use crate::resources::{resolve_sibling_resource, ResourceArchive};
use crate::schema::{ModelPropertiesDef, ModelPropertiesPartDef, PositionDefinitionsDef};
use crate::types::{part_flags, PartConditionKind, VehiclePartKind, VehicleVertex};
use ahash::{AHashMap, AHashSet};
use glam::Vec3;

/// Parsed `.mtl` material definition.
#[derive(Clone, Debug)]
pub struct MtlMaterial {
    pub name: String,
    /// Diffuse texture path (`map_Kd`), raw from `.mtl`.
    pub map_kd: Option<String>,
    /// Diffuse RGB tint (`Kd`), default `[1.0, 1.0, 1.0]`.
    pub kd: [f32; 3],
    /// Opacity (`d`, or `1.0 - Tr`), default `1.0`.
    pub alpha: f32,
}

impl Default for MtlMaterial {
    fn default() -> Self {
        Self {
            name: String::new(),
            map_kd: None,
            kd: [1.0, 1.0, 1.0],
            alpha: 1.0,
        }
    }
}

/// One material sub-group inside an OBJ group.
#[derive(Clone, Debug, Default)]
pub struct ObjMaterialMesh {
    pub material_name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

/// One named `g`/`o` group inside an `.obj` file.
#[derive(Clone, Debug, Default)]
pub struct ObjGroup {
    pub name: String,
    pub meshes: Vec<ObjMaterialMesh>,
}

/// Parsed Wavefront `.obj` document with optional `.mtl` library list.
#[derive(Clone, Debug, Default)]
pub struct ObjModel {
    pub mtl_libs: Vec<String>,
    pub groups: AHashMap<String, ObjGroup>,
    pub group_order: Vec<String>,
    pub total_vertices: usize,
    pub total_triangles: usize,
}

/// Parses a Wavefront `.mtl` file into `material_name -> MtlMaterial`.
pub fn parse_mtl(text: &str) -> AHashMap<String, MtlMaterial> {
    let mut mats: AHashMap<String, MtlMaterial> = AHashMap::new();
    let mut current: Option<MtlMaterial> = None;

    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(cmd) = parts.next() else {
            continue;
        };
        match cmd {
            "newmtl" => {
                if let Some(m) = current.take() {
                    if !m.name.is_empty() {
                        mats.insert(m.name.clone(), m);
                    }
                }
                let name = line["newmtl".len()..].trim().to_string();
                current = Some(MtlMaterial {
                    name,
                    ..Default::default()
                });
            }
            "map_Kd" | "map_kd" => {
                if let Some(m) = current.as_mut() {
                    // Handle optional flags like `-s 1 1 1 tex.png` by taking the last token or path tail
                    let rest = line[cmd.len()..].trim();
                    let tex = parse_mtl_texture_path(rest);
                    if !tex.is_empty() {
                        m.map_kd = Some(tex.to_string());
                    }
                }
            }
            "Kd" => {
                if let Some(m) = current.as_mut() {
                    let vals: Vec<f32> = parts.filter_map(|s| s.parse::<f32>().ok()).collect();
                    if vals.len() >= 3 {
                        m.kd = [vals[0], vals[1], vals[2]];
                    }
                }
            }
            "d" => {
                if let Some(m) = current.as_mut() {
                    if let Some(d) = parts.next().and_then(|s| s.parse::<f32>().ok()) {
                        m.alpha = d.clamp(0.0, 1.0);
                    }
                }
            }
            "Tr" => {
                if let Some(m) = current.as_mut() {
                    if let Some(tr) = parts.next().and_then(|s| s.parse::<f32>().ok()) {
                        m.alpha = (1.0 - tr).clamp(0.0, 1.0);
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(m) = current.take() {
        if !m.name.is_empty() {
            mats.insert(m.name.clone(), m);
        }
    }

    mats
}

fn parse_mtl_texture_path(rest: &str) -> &str {
    // Skip any `-flag args...` options before the filename
    if !rest.starts_with('-') {
        return rest.trim();
    }
    rest.split_whitespace().last().unwrap_or("")
}

impl ObjModel {
    /// Parses a Wavefront `.obj` string into named groups & per-material triangle meshes.
    /// Positions remain in standard `.obj` Y-up coordinates; if `flip_v` is true, `v = 1.0 - v`.
    pub fn parse_str(text: &str, flip_v: bool) -> Result<Self, String> {
        let mut raw_pos: Vec<[f32; 3]> = Vec::new();
        let mut raw_uv: Vec<[f32; 2]> = Vec::new();
        let mut raw_norm: Vec<[f32; 3]> = Vec::new();

        let mut mtl_libs: Vec<String> = Vec::new();
        // (group_name -> (material_name -> ObjMaterialMesh))
        let mut group_mats: AHashMap<String, AHashMap<String, ObjMaterialMesh>> = AHashMap::new();
        let mut group_order: Vec<String> = Vec::new();
        let mut seen_groups: AHashSet<String> = AHashSet::new();

        let mut cur_group = "default".to_string();
        let mut cur_mat = String::new();

        let mut face_verts: Vec<(Option<usize>, Option<usize>, Option<usize>)> =
            Vec::with_capacity(8);

        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let mut it = line.split_whitespace();
            let Some(cmd) = it.next() else {
                continue;
            };
            match cmd {
                "v" => {
                    let x = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
                    let y = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
                    let z = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
                    if x.is_finite() && y.is_finite() && z.is_finite() {
                        raw_pos.push([x, y, z]);
                    } else {
                        raw_pos.push([0.0, 0.0, 0.0]);
                    }
                }
                "vt" => {
                    let u = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
                    let v_raw = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
                    let u = if u.is_finite() { u } else { 0.0 };
                    let v = if v_raw.is_finite() {
                        if flip_v { 1.0 - v_raw } else { v_raw }
                    } else {
                        0.0
                    };
                    raw_uv.push([u, v]);
                }
                "vn" => {
                    let x = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
                    let y = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(1.0);
                    let z = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
                    let n = Vec3::new(x, y, z).normalize_or_zero();
                    if n.length_squared() > 0.5 {
                        raw_norm.push(n.to_array());
                    } else {
                        raw_norm.push([0.0, 1.0, 0.0]);
                    }
                }
                "g" | "o" => {
                    let rest = line[cmd.len()..].trim();
                    cur_group = if rest.is_empty() {
                        "default".to_string()
                    } else {
                        // MTR ObjModelLoader uses the first group token / full trimmed name
                        rest.split_whitespace().next().unwrap_or("default").to_string()
                    };
                }
                "mtllib" => {
                    let rest = line["mtllib".len()..].trim();
                    if !rest.is_empty() {
                        mtl_libs.push(rest.to_string());
                    }
                }
                "usemtl" => {
                    cur_mat = line["usemtl".len()..].trim().to_string();
                }
                "f" => {
                    face_verts.clear();
                    for tok in it {
                        if let Some(parsed) = parse_face_token(
                            tok,
                            raw_pos.len(),
                            raw_uv.len(),
                            raw_norm.len(),
                        ) {
                            face_verts.push(parsed);
                        }
                    }
                    if face_verts.len() < 3 {
                        continue;
                    }

                    if seen_groups.insert(cur_group.clone()) {
                        group_order.push(cur_group.clone());
                    }
                    let mat_map = group_mats.entry(cur_group.clone()).or_default();
                    let mesh = mat_map
                        .entry(cur_mat.clone())
                        .or_insert_with(|| ObjMaterialMesh {
                            material_name: cur_mat.clone(),
                            ..Default::default()
                        });

                    // Fan triangulation for triangles, quads, and arbitrary n-gons
                    let v0 = face_verts[0];
                    for k in 1..(face_verts.len() - 1) {
                        let tri = [v0, face_verts[k], face_verts[k + 1]];
                        let (Some(i0), Some(i1), Some(i2)) = (tri[0].0, tri[1].0, tri[2].0) else {
                            continue;
                        };
                        let p0 = raw_pos[i0];
                        let p1 = raw_pos[i1];
                        let p2 = raw_pos[i2];

                        // Skip degenerate zero-area triangles
                        let e1 = Vec3::from_array(p1) - Vec3::from_array(p0);
                        let e2 = Vec3::from_array(p2) - Vec3::from_array(p0);
                        let face_n = e1.cross(e2);
                        if face_n.length_squared() < 1e-14 {
                            continue;
                        }
                        let default_n = face_n.normalize().to_array();

                        let base = mesh.positions.len() as u32;
                        for (pi, ti, ni) in tri {
                            mesh.positions.push(raw_pos[pi.unwrap()]);
                            mesh.uvs.push(ti.map(|idx| raw_uv[idx]).unwrap_or([0.0, 0.0]));
                            mesh.normals.push(ni.map(|idx| raw_norm[idx]).unwrap_or(default_n));
                        }
                        mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
                    }
                }
                _ => {}
            }
        }

        let mut groups = AHashMap::with_capacity(group_mats.len());
        let mut total_vertices = 0usize;
        let mut total_triangles = 0usize;
        for (gname, mat_map) in group_mats {
            let mut meshes: Vec<ObjMaterialMesh> = mat_map
                .into_values()
                .filter(|m| !m.indices.is_empty())
                .collect();
            meshes.sort_by(|a, b| a.material_name.cmp(&b.material_name));
            for m in &meshes {
                total_vertices += m.positions.len();
                total_triangles += m.indices.len() / 3;
            }
            if !meshes.is_empty() {
                groups.insert(
                    gname.clone(),
                    ObjGroup {
                        name: gname,
                        meshes,
                    },
                );
            }
        }
        group_order.retain(|g| groups.contains_key(g));

        Ok(Self {
            mtl_libs,
            groups,
            group_order,
            total_vertices,
            total_triangles,
        })
    }

    pub fn group_names(&self) -> &[String] {
        &self.group_order
    }
}

fn resolve_obj_index(raw: isize, len: usize) -> Option<usize> {
    if raw == 0 || len == 0 {
        return None;
    }
    let idx = if raw > 0 {
        (raw - 1) as isize
    } else {
        (len as isize) + raw
    };
    if idx >= 0 && (idx as usize) < len {
        Some(idx as usize)
    } else {
        None
    }
}

fn parse_face_token(
    tok: &str,
    pos_len: usize,
    uv_len: usize,
    norm_len: usize,
) -> Option<(Option<usize>, Option<usize>, Option<usize>)> {
    let mut parts = tok.split('/');
    let p_str = parts.next()?;
    let p_idx = p_str
        .parse::<isize>()
        .ok()
        .and_then(|v| resolve_obj_index(v, pos_len))?;
    let uv_idx = parts
        .next()
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<isize>().ok())
        .and_then(|v| resolve_obj_index(v, uv_len));
    let n_idx = parts
        .next()
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<isize>().ok())
        .and_then(|v| resolve_obj_index(v, norm_len));
    Some((Some(p_idx), uv_idx, n_idx))
}

/// Evaluates a parsed `.obj` (+ its `.mtl` material textures) against MTR `ModelPropertiesDef` &
/// `PositionDefinitionsDef`, returning one `EmittedSubMesh` per referenced texture resource.
pub fn mesh_obj_with_properties(
    obj: &ObjModel,
    model_resource: &str,
    default_texture_resource: &str,
    archive: &ResourceArchive,
    props: &ModelPropertiesDef,
    pos_defs: &PositionDefinitionsDef,
    extra_car_z_offset: f32,
) -> Vec<EmittedSubMesh> {
    if obj.groups.is_empty() {
        return Vec::new();
    }

    // Load referenced `.mtl` libraries from archive
    let mut materials: AHashMap<String, MtlMaterial> = AHashMap::new();
    for mtl_rel in &obj.mtl_libs {
        let mtl_res = resolve_sibling_resource(model_resource, mtl_rel, Some("mtl"));
        if let Some(mtl_text) = archive.read_text(&mtl_res, Some("mtl")) {
            for (k, v) in parse_mtl(&mtl_text) {
                materials.insert(k, v);
            }
        }
    }

    let fallback_rules: Vec<ModelPropertiesPartDef>;
    let rules: &[ModelPropertiesPartDef] = if props.parts.is_empty() {
        fallback_rules = vec![ModelPropertiesPartDef {
            names: obj.group_order.clone(),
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
    let y_off = props.model_y_offset as f32;

    let mut submeshes_by_tex: AHashMap<String, EmittedSubMesh> = AHashMap::new();

    for rule in rules {
        if !rule.is_renderable_mesh() {
            continue;
        }
        let cond = rule.resolved_condition();

        for part_name in &rule.names {
            let Some(group) = obj.groups.get(part_name) else {
                continue;
            };

            let pd_names: Vec<&str> = if rule.position_definitions.is_empty() {
                vec![""]
            } else {
                rule.position_definitions.iter().map(String::as_str).collect()
            };

            for pd_name in pd_names {
                let mut placements: Vec<(f32, f32, f32, bool)> = Vec::new();
                if pd_name.is_empty() && !pos_lookup.contains_key("") {
                    placements.push((0.0, 0.0, 0.0, false));
                } else if let Some(entry) = pos_lookup.get(pd_name) {
                    for p in &entry.positions {
                        placements.push((p.x as f32, p.y as f32, p.z as f32, false));
                    }
                    for p in &entry.positions_flipped {
                        placements.push((-(p.x as f32), p.y as f32, p.z as f32, true));
                    }
                } else if props.parts.is_empty() {
                    placements.push((0.0, 0.0, 0.0, false));
                }

                for (px_bb, py_bb, pz_bb, flipped) in placements {
                    let tx = px_bb / 16.0;
                    let ty = py_bb / 16.0 - y_off;
                    let tz = pz_bb / 16.0;

                    for mat_mesh in &group.meshes {
                        if mat_mesh.indices.is_empty() {
                            continue;
                        }

                        // Resolve material texture (matches ModelResourceLoader.java:
                        // empty -> default/white, "default.png" -> vehicle texture, else sibling png)
                        let mat_info = materials.get(&mat_mesh.material_name);
                        let tex_res = match mat_info.and_then(|m| m.map_kd.as_deref()) {
                            None | Some("") | Some("default.png") => {
                                default_texture_resource.to_string()
                            }
                            Some(rel) => resolve_sibling_resource(model_resource, rel, Some("png")),
                        };
                        let mat_translucent = mat_info.is_some_and(|m| m.alpha < 0.98);

                        // Compute mean car-local X for DoorLeft vs DoorRight classification
                        let mut sum_x = 0.0f32;
                        for p in &mat_mesh.positions {
                            // MTR ObjModel applies R_x(180) on load: (x, -y, -z),
                            // then translate(tx, ty, tz), then if flipped R_y(180),
                            // then RenderVehicles R_x(180): back to Y-up!
                            let (x_mp, _, _) = obj_point_to_mp(*p, tx, ty, tz, flipped);
                            sum_x += x_mp;
                        }
                        let mean_car_x = sum_x / (mat_mesh.positions.len().max(1) as f32);

                        let (kind, stage_trans, emissive, interior_bright) =
                            classify_part(part_name, rule, flipped, mean_car_x);
                        let translucent = stage_trans || mat_translucent;

                        let flags = part_flags::encode(
                            kind,
                            translucent,
                            emissive,
                            interior_bright,
                            cond,
                            cond == PartConditionKind::AtDepot,
                        );

                        let sub = submeshes_by_tex.entry(tex_res.clone()).or_insert_with(|| {
                            EmittedSubMesh {
                                texture_resource: tex_res,
                                ..Default::default()
                            }
                        });

                        if let VehiclePartKind::DoorLeft { slide_z, .. }
                        | VehiclePartKind::DoorRight { slide_z, .. } = kind
                        {
                            sub.max_door_slide_z = sub.max_door_slide_z.max(slide_z.abs());
                        }

                        let base_v = sub.vertices.len() as u32;
                        for i in 0..mat_mesh.positions.len() {
                            let (x_mp, y_mp, z_mp) =
                                obj_point_to_mp(mat_mesh.positions[i], tx, ty, tz, flipped);
                            let (nx_mp, ny_mp, nz_mp) =
                                obj_normal_to_mp(mat_mesh.normals[i], flipped);

                            // RenderVehicles R_x(PI): (x, y, z) -> (+x, -y, -z)
                            sub.vertices.push(VehicleVertex {
                                pos: [x_mp, -y_mp, -z_mp + extra_car_z_offset],
                                normal: [nx_mp, -ny_mp, -nz_mp],
                                uv: mat_mesh.uvs[i],
                                part_flags: flags,
                            });
                        }

                        let target = if translucent {
                            &mut sub.translucent_indices
                        } else {
                            &mut sub.opaque_indices
                        };
                        for &idx in &mat_mesh.indices {
                            target.push(base_v + idx);
                        }
                    }
                }
            }
        }
    }

    let mut out: Vec<EmittedSubMesh> = submeshes_by_tex.into_values().collect();
    out.sort_by(|a, b| a.texture_resource.cmp(&b.texture_resource));
    out
}

/// Exact port of `OptimizedModel.ObjModel`:
/// 1. On load: `R_x(180°)` -> `(x, -y, -z)`
/// 2. `addTransformation`: `translate(tx, ty, tz)`, then if `flipped`: `R_y(180°)` -> `(-x, y, -z)`.
#[inline]
fn obj_point_to_mp(p: [f32; 3], tx: f32, ty: f32, tz: f32, flipped: bool) -> (f32, f32, f32) {
    let x1 = p[0] + tx;
    let y1 = -p[1] + ty;
    let z1 = -p[2] + tz;
    if flipped {
        (-x1, y1, -z1)
    } else {
        (x1, y1, z1)
    }
}

#[inline]
fn obj_normal_to_mp(n: [f32; 3], flipped: bool) -> (f32, f32, f32) {
    let x1 = n[0];
    let y1 = -n[1];
    let z1 = -n[2];
    if flipped {
        (-x1, y1, -z1)
    } else {
        (x1, y1, z1)
    }
}
