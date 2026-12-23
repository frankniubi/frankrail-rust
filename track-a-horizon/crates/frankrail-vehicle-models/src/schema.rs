//! Exact MTR 4.0.5 + legacy MTR 3.x vehicle resource JSON schemas.
//!
//! Covers:
//! - Modern MTR 4.0.5 `mtr_custom_resources.json` (`vehicles` array),
//! - Standalone `assets/<ns>/vehicles/*.json` definitions,
//! - Legacy MTR 3.x `custom_trains` (e.g. London Underground Addon & custom resourcepacks),
//! - Modern `ModelProperties` (`assets/*/properties/vehicle/*.json`) and
//!   `PositionDefinitions` (`assets/*/properties/definition/*.json`),
//! - Legacy MTR 3.x `model_properties` JSON (`parts_normal`, `parts_head_1`, `parts_head_1_headlights`, etc.).

use crate::types::{DoorAnimationType, PartConditionKind, RenderStage};
use ahash::AHashMap;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

/// Top-level `mtr_custom_resources.json` payload (handles both MTR 4.0.5 and legacy 3.x).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct MtrCustomResourcesFile {
    #[serde(default)]
    pub vehicles: Vec<VehicleResourceDef>,
    #[serde(default)]
    pub custom_trains: HashMap<String, LegacyCustomTrainDef>,
}

/// MTR 4.0.5 `VehicleResource` definition.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VehicleResourceDef {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default = "default_transport_mode")]
    pub transport_mode: String,
    #[serde(default)]
    pub length: f64,
    #[serde(default)]
    pub width: f64,
    #[serde(default)]
    pub bogie1_position: f64,
    #[serde(default)]
    pub bogie2_position: f64,
    #[serde(default)]
    pub coupling_padding1: f64,
    #[serde(default)]
    pub coupling_padding2: f64,
    #[serde(default)]
    pub has_gangway1: bool,
    #[serde(default)]
    pub has_gangway2: bool,
    #[serde(default)]
    pub has_barrier1: bool,
    #[serde(default)]
    pub has_barrier2: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub models: Vec<VehicleModelRef>,
    #[serde(default)]
    pub bogie1_models: Vec<VehicleModelRef>,
    #[serde(default)]
    pub bogie2_models: Vec<VehicleModelRef>,
}

fn default_transport_mode() -> String {
    "TRAIN".to_string()
}

/// One model layer attached to a `VehicleResourceDef`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VehicleModelRef {
    #[serde(default)]
    pub model_resource: String,
    #[serde(default)]
    pub texture_resource: String,
    #[serde(default)]
    pub model_properties_resource: String,
    #[serde(default)]
    pub position_definitions_resource: String,
    #[serde(default)]
    pub flip_texture_v: bool,
    /// Inline converted properties/positions for legacy `custom_trains` using custom `.bbmodel`/`.obj`.
    #[serde(skip)]
    pub inline_properties: Option<ModelPropertiesDef>,
    #[serde(skip)]
    pub inline_positions: Option<PositionDefinitionsDef>,
}

/// Legacy MTR 3.x `custom_trains` entry (e.g. London Underground Addon).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct LegacyCustomTrainDef {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub base_train_type: String,
    #[serde(default)]
    pub texture_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub model_properties: String,
    #[serde(default)]
    pub door_animation_type: String,
    #[serde(default, rename = "flipV")]
    pub flip_v: bool,
    #[serde(default)]
    pub gangway_connection_id: String,
    #[serde(default)]
    pub has_gangway_connection: bool,
    #[serde(default)]
    pub train_barrier_id: String,
}

/// MTR 4.0.5 `ModelProperties` JSON (`assets/*/properties/vehicle/*.json`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPropertiesDef {
    #[serde(default)]
    pub parts: Vec<ModelPropertiesPartDef>,
    #[serde(default)]
    pub model_y_offset: f64,
}

/// One part rule inside `ModelPropertiesDef`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPropertiesPartDef {
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub position_definitions: Vec<String>,
    #[serde(default)]
    pub condition: String,
    #[serde(default)]
    pub render_stage: String,
    #[serde(default, rename = "type")]
    pub part_type: String,
    #[serde(default)]
    pub door_x_multiplier: f64,
    #[serde(default)]
    pub door_z_multiplier: f64,
    #[serde(default)]
    pub door_animation_type: String,
}

impl ModelPropertiesPartDef {
    /// Returns true if this part emits visible 3D mesh geometry (matches `ModelPropertiesPart.writeCache`:
    /// only `NORMAL` or omitted emits geometry; `FLOOR`/`DOORWAY`/`WEATHER_COVER`/`DISPLAY`/`SEAT` are non-mesh).
    #[inline]
    pub fn is_renderable_mesh(&self) -> bool {
        let t = self.part_type.trim();
        t.is_empty() || t.eq_ignore_ascii_case("NORMAL")
    }

    #[inline]
    pub fn is_door(&self) -> bool {
        self.door_x_multiplier != 0.0 || self.door_z_multiplier != 0.0
    }

    #[inline]
    pub fn resolved_render_stage(&self) -> RenderStage {
        RenderStage::from_str_loose(&self.render_stage)
    }

    #[inline]
    pub fn resolved_condition(&self) -> PartConditionKind {
        PartConditionKind::from_str_loose(&self.condition)
    }

    #[inline]
    pub fn resolved_door_animation(&self) -> DoorAnimationType {
        DoorAnimationType::from_str_loose(&self.door_animation_type)
    }
}

/// MTR 4.0.5 `PositionDefinitions` JSON (`assets/*/properties/definition/*.json`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionDefinitionsDef {
    #[serde(default)]
    pub position_definitions: Vec<PositionDefinitionEntry>,
}

impl PositionDefinitionsDef {
    pub fn build_lookup(&self) -> AHashMap<String, &PositionDefinitionEntry> {
        let mut map = AHashMap::with_capacity(self.position_definitions.len());
        for def in &self.position_definitions {
            map.insert(def.name.clone(), def);
        }
        map
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionDefinitionEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub positions: Vec<PartPosition>,
    #[serde(default)]
    pub positions_flipped: Vec<PartPosition>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct PartPosition {
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub z: f64,
}

/// Parses an MTR hex color string (with or without leading `#` or `0x`) into `0xRRGGBB`.
pub fn parse_mtr_color(raw: &str) -> u32 {
    let trimmed = raw
        .trim()
        .trim_start_matches('#')
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    if trimmed.is_empty() {
        return 0x6688AA;
    }
    u32::from_str_radix(trimmed, 16).unwrap_or(0x6688AA) & 0x00FF_FFFF
}

/// Variation suffix tuple matching `LegacyVehicleResource.Variation` in MTR 4.0.5.
pub const LEGACY_VARIATIONS: [(&str, &str, usize, usize); 4] = [
    ("trailer", " (Trailer)", 1, 3),
    ("cab_1", " Cab (Forwards)", 0, 3),
    ("cab_2", " Cab (Backwards)", 2, 3),
    ("cab_3", " Cab (Double)", 0, 1),
];

/// Converts a legacy MTR 3.x `custom_trains` entry into up to 4 MTR 4.0.5 `VehicleResourceDef` variants,
/// mirroring `org.mtr.legacy.resource.LegacyVehicleResource.convert`.
pub fn convert_legacy_train<F>(
    legacy_id: &str,
    entry: &LegacyCustomTrainDef,
    existing_vehicles: &AHashMap<String, VehicleResourceDef>,
    read_text: F,
) -> Vec<VehicleResourceDef>
where
    F: Fn(&str) -> Option<String>,
{
    let id_lower = legacy_id.to_ascii_lowercase();
    let base_type = entry.base_train_type.trim().to_ascii_lowercase();
    let mut out = Vec::new();

    for (var_idx, &(var_key, var_desc, car_num, total_cars)) in
        LEGACY_VARIATIONS.iter().enumerate()
    {
        // Try resolving base_train_type against already-registered MTR 4.0.5 vehicles
        let candidate_base = if base_type.starts_with("light_rail") {
            if base_type.ends_with("_rht") || base_type.ends_with("_lht") {
                base_type.clone()
            } else {
                format!("{}_lht", base_type)
            }
        } else {
            format!("{}_{}", base_type, var_key)
        };

        if let Some(base_veh) = existing_vehicles
            .get(&candidate_base)
            .or_else(|| existing_vehicles.get(&base_type))
        {
            let mut cloned = base_veh.clone();
            cloned.id = format!("mtr_custom_train_{}_{}", id_lower, var_key);
            if !entry.name.is_empty() {
                cloned.name = format!("{}{}", entry.name, var_desc);
            }
            if !entry.color.is_empty() {
                cloned.color = entry.color.clone();
            }
            if !entry.texture_id.is_empty() {
                for m in &mut cloned.models {
                    if !m.texture_resource.contains("overlay") {
                        m.texture_resource = entry.texture_id.clone();
                    }
                }
            }
            out.push(cloned);
            continue;
        }

        // Otherwise, custom legacy model + legacy model_properties JSON
        if entry.model.is_empty() || entry.model_properties.is_empty() {
            continue;
        }
        let Some(props_text) = read_text(&entry.model_properties) else {
            continue;
        };
        let Ok(props_val) = serde_json::from_str::<Value>(&props_text) else {
            continue;
        };

        let (transport_mode, length, width) = extract_legacy_dimensions(&props_val, &base_type);
        if length <= 0.0 || width <= 0.0 {
            continue;
        }
        let door_max = props_val
            .get("door_max")
            .and_then(Value::as_f64)
            .unwrap_or(14.0);
        let bogie_pos = if length < 10.0 { 0.0 } else { length * 0.34 };

        let mut is_obj = false;
        let mut reversed = false;
        let mut models = Vec::new();
        let split: Vec<&str> = entry.model.split('|').collect();
        let mut j = 0usize;
        while j < split.len() {
            let model_res = split[j].trim();
            let conds: Vec<&str> = if j + 1 < split.len() {
                split[j + 1].split(';').collect()
            } else {
                Vec::new()
            };
            let allowed = if conds.len() < 2 {
                true
            } else {
                legacy_matches_filter(conds[1], car_num, total_cars)
                    <= legacy_matches_filter(conds[0], car_num, total_cars)
            };
            if allowed && !model_res.is_empty() {
                if model_res.ends_with(".obj") {
                    is_obj = true;
                }
                if conds.len() >= 3 && conds[2].trim() == "reversed" {
                    reversed = true;
                }
                models.push(VehicleModelRef {
                    model_resource: model_res.to_string(),
                    texture_resource: entry.texture_id.clone(),
                    model_properties_resource: String::new(),
                    position_definitions_resource: String::new(),
                    flip_texture_v: entry.flip_v,
                    inline_properties: None,
                    inline_positions: None,
                });
            }
            j += 2;
        }

        if models.is_empty() {
            continue;
        }

        let (inline_props, inline_pos) = convert_legacy_model_properties(
            &props_val,
            car_num,
            total_cars,
            is_obj,
            reversed,
            door_max,
            &entry.door_animation_type,
        );
        for m in &mut models {
            m.inline_properties = Some(inline_props.clone());
            m.inline_positions = Some(inline_pos.clone());
        }

        out.push(VehicleResourceDef {
            id: format!("mtr_custom_train_{}_{}", id_lower, var_key),
            name: format!("{}{}", entry.name, var_desc),
            color: entry.color.clone(),
            transport_mode,
            length,
            width,
            bogie1_position: -bogie_pos,
            bogie2_position: bogie_pos,
            coupling_padding1: if (var_idx & 0b01) == 0 { 0.0 } else { 1.0 },
            coupling_padding2: if (var_idx & 0b10) == 0 { 0.0 } else { 1.0 },
            has_gangway1: (!entry.gangway_connection_id.is_empty()
                || entry.has_gangway_connection)
                && (var_idx & 0b01) == 0,
            has_gangway2: (!entry.gangway_connection_id.is_empty()
                || entry.has_gangway_connection)
                && (var_idx & 0b10) == 0,
            has_barrier1: !entry.train_barrier_id.is_empty() && (var_idx & 0b01) == 0,
            has_barrier2: !entry.train_barrier_id.is_empty() && (var_idx & 0b10) == 0,
            tags: Vec::new(),
            models,
            bogie1_models: Vec::new(),
            bogie2_models: Vec::new(),
        });
    }

    out
}

fn extract_legacy_dimensions(props: &Value, base_type: &str) -> (String, f64, f64) {
    if let (Some(tm), Some(len), Some(w)) = (
        props.get("transport_mode").and_then(Value::as_str),
        props.get("length").and_then(Value::as_f64),
        props.get("width").and_then(Value::as_f64),
    ) {
        return (tm.to_ascii_uppercase(), len + 1.0, w);
    }
    let norm = if let Some(rest) = base_type.strip_prefix("base_") {
        format!("train_{}", rest)
    } else {
        base_type.to_string()
    };
    let upper = norm.to_ascii_uppercase().replace("CABLE_CAR", "CABLE-CAR");
    let parts: Vec<&str> = upper.split('_').collect();
    if parts.len() >= 3 {
        let mode = parts[0].replace("CABLE-CAR", "CABLE_CAR");
        let len = parts[1].parse::<f64>().unwrap_or(0.0);
        let width = parts[2].parse::<f64>().unwrap_or(0.0);
        if len > 0.0 && width > 0.0 {
            return (mode, len + 1.0, width);
        }
    }
    ("TRAIN".to_string(), 0.0, 0.0)
}

fn convert_legacy_model_properties(
    props: &Value,
    car_num: usize,
    total_cars: usize,
    is_obj: bool,
    reversed: bool,
    door_max: f64,
    door_anim: &str,
) -> (ModelPropertiesDef, PositionDefinitionsDef) {
    let mut parts_out = Vec::new();
    let mut pos_defs_out = Vec::new();
    let mut def_counter = 0usize;

    let sections: &[(&str, Option<&str>, Option<&str>, Option<&str>)] = &[
        ("parts_normal", Some("NORMAL"), None, None),
        ("parts_head_1", Some("NORMAL"), Some("1"), Some("%1")),
        ("parts_head_2", Some("NORMAL"), Some("-1"), Some("%1")),
        (
            "parts_head_1_headlights",
            Some("ON_ROUTE_FORWARDS"),
            Some("1"),
            Some("%1"),
        ),
        (
            "parts_head_2_headlights",
            Some("ON_ROUTE_BACKWARDS"),
            Some("-1"),
            Some("%1"),
        ),
        (
            "parts_head_1_tail_lights",
            Some("ON_ROUTE_BACKWARDS"),
            Some("1"),
            Some("%1"),
        ),
        (
            "parts_head_2_tail_lights",
            Some("ON_ROUTE_FORWARDS"),
            Some("-1"),
            Some("%1"),
        ),
        ("parts_end_1", Some("NORMAL"), Some("%1"), Some("1")),
        ("parts_end_2", Some("NORMAL"), Some("%1"), Some("-1")),
        ("parts_door_opened", Some("DOORS_OPENED"), None, None),
        ("parts_door_closed", Some("DOORS_CLOSED"), None, None),
        ("parts", None, None, None),
    ];

    for &(key, cond_ovr, wl_ovr, bl_ovr) in sections {
        let Some(arr) = props.get(key).and_then(Value::as_array) else {
            continue;
        };
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let wl = wl_ovr.unwrap_or_else(|| {
                obj.get("whitelisted_cars")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            });
            let bl = bl_ovr.unwrap_or_else(|| {
                obj.get("blacklisted_cars")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            });
            if legacy_matches_filter(bl, car_num, total_cars)
                > legacy_matches_filter(wl, car_num, total_cars)
            {
                continue;
            }
            let part_name = obj
                .get("name")
                .or_else(|| obj.get("part_name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if part_name.is_empty() {
                continue;
            }
            let stage = obj
                .get("stage")
                .and_then(Value::as_str)
                .unwrap_or("EXTERIOR")
                .to_ascii_uppercase();
            let condition = if let Some(c) = cond_ovr {
                c.to_string()
            } else {
                let raw_c = obj
                    .get("render_condition")
                    .and_then(Value::as_str)
                    .unwrap_or("NORMAL");
                format!("{:?}", PartConditionKind::from_str_loose(raw_c)).to_ascii_uppercase()
            };
            let part_type = if obj.contains_key("display") {
                "DISPLAY".to_string()
            } else {
                "NORMAL".to_string()
            };
            let mirror = obj.get("mirror").and_then(Value::as_bool).unwrap_or(false);
            let (door_x, door_z_raw) = if let Some(doff) = obj.get("door_offset").and_then(Value::as_str) {
                match doff.to_ascii_uppercase().as_str() {
                    "LEFT_NEGATIVE" => (if mirror { -1.0 } else { 1.0 }, -door_max),
                    "RIGHT_NEGATIVE" => (if mirror { 1.0 } else { -1.0 }, -door_max),
                    "LEFT_POSITIVE" => (if mirror { -1.0 } else { 1.0 }, door_max),
                    "RIGHT_POSITIVE" => (if mirror { 1.0 } else { -1.0 }, door_max),
                    _ => (0.0, 0.0),
                }
            } else {
                let dx = match obj
                    .get("door_offset_x")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_uppercase()
                    .as_str()
                {
                    "LEFT" | "LEFT_NEGATIVE" | "RIGHT" | "RIGHT_NEGATIVE" => -1.0,
                    _ => 0.0,
                };
                let dz = match obj
                    .get("door_offset_z")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_uppercase()
                    .as_str()
                {
                    "LEFT_NEGATIVE" | "RIGHT_NEGATIVE" => -door_max,
                    "LEFT" | "RIGHT" => door_max,
                    _ => 0.0,
                };
                (dx, dz)
            };
            let door_z = if is_obj { -door_z_raw } else { door_z_raw };

            let mut positions = Vec::new();
            let mut positions_flipped = Vec::new();
            extract_legacy_positions(
                obj.get("positions"),
                reversed,
                if mirror {
                    &mut positions_flipped
                } else {
                    &mut positions
                },
            );
            extract_legacy_positions(
                obj.get("positions_flipped"),
                reversed,
                &mut positions_flipped,
            );
            if reversed {
                std::mem::swap(&mut positions, &mut positions_flipped);
            }

            let def_name = format!("legacy_def_{}", def_counter);
            def_counter += 1;
            pos_defs_out.push(PositionDefinitionEntry {
                name: def_name.clone(),
                positions,
                positions_flipped,
            });

            parts_out.push(ModelPropertiesPartDef {
                names: vec![part_name],
                position_definitions: vec![def_name],
                condition,
                render_stage: stage,
                part_type,
                door_x_multiplier: door_x,
                door_z_multiplier: door_z,
                door_animation_type: door_anim.to_string(),
            });
        }
    }

    (
        ModelPropertiesDef {
            parts: parts_out,
            model_y_offset: 1.0,
        },
        PositionDefinitionsDef {
            position_definitions: pos_defs_out,
        },
    )
}

fn extract_legacy_positions(val: Option<&Value>, reversed: bool, out: &mut Vec<PartPosition>) {
    let Some(arr) = val.and_then(Value::as_array) else {
        return;
    };
    for pair in arr {
        if let Some(coords) = pair.as_array() {
            if coords.len() >= 2 {
                let x = coords[0].as_f64().unwrap_or(0.0);
                let z = coords[1].as_f64().unwrap_or(0.0) * if reversed { -1.0 } else { 1.0 };
                out.push(PartPosition { x, y: 0.0, z });
            }
        }
    }
}

fn legacy_matches_filter(filter_csv: &str, current_car: usize, total_cars: usize) -> i32 {
    let filters: Vec<&str> = filter_csv.split(',').collect();
    let mut strength = if filters.is_empty() || (filters.len() == 1 && filters[0].is_empty()) {
        1
    } else {
        0
    };
    for f in filters {
        let f = f.trim();
        if f.is_empty() {
            continue;
        }
        if let Some(rest) = f.strip_prefix('%') {
            let mut sp = rest.split('+');
            if let Some(mult) = sp.next().and_then(|s| s.parse::<usize>().ok()) {
                let add = sp.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
                if mult > 0 && (current_car + 1 + add).is_multiple_of(mult) {
                    strength = 2;
                }
            }
        } else if let Ok(car) = f.parse::<isize>() {
            if car == (current_car as isize) + 1 || car == (current_car as isize) - (total_cars as isize) {
                return 3;
            }
        }
    }
    strength
}
