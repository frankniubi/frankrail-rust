//! GPU-ready vertex, part classification, door animation, and compiled vehicle mesh types.
//!
//! Coordinate convention for all compiled vehicle meshes:
//! - Right-handed Y-up, `+Z` forward (leading cab nose at `+Z`, rear/gangway at `-Z`),
//!   `+X` left (port side when looking forward along `+Z`), `-X` right (starboard side).
//! - `Y = 0.0` sits at rail-top height; bogie wheels touch `Y ≈ 0.0`, car floor is around `Y = 1.0`,
//!   and car roof extends to `Y ≈ 3.7–4.2` (matching MTR 4.0.5 `modelYOffset` and `RenderVehicles`).
//! - All triangle faces are emitted with CCW outward-facing winding and unit outward normals.

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// GPU-ready packed vehicle vertex (`36` bytes, `#[repr(C)]`, `Pod + Zeroable`).
///
/// `part_flags` bit layout (32 bits):
/// - Bits `0..=3`   (`PART_KIND_MASK`): `PartKindCode` (0=BodyExterior, 1=BodyInterior,
///   2=Headlight, 3=Taillight, 4=LightEmissive, 5=DoorLeft, 6=DoorRight, 7=GlassTranslucent)
/// - Bit  `4`       (`FLAG_TRANSLUCENT`): translucent/alpha-blended surface
/// - Bit  `5`       (`FLAG_EMISSIVE`): self-illuminated (headlights, taillights, interior lights)
/// - Bit  `6`       (`FLAG_INTERIOR_BRIGHT`): cabin interior surface kept brightly lit in tunnels
/// - Bit  `7`       (`FLAG_DOOR_SLIDE_NEG`): `1` when car-local Z slide is negative (`slide_z < 0`)
/// - Bits `8..=15`  (signed `i8`): quantized car-local Z door slide (`round(slide_z * 32.0)` in blocks)
/// - Bits `16..=23` (signed `i8`): quantized car-local X plug-door pop-out (`round(slide_x * 32.0)`)
/// - Bits `24..=27` (`CONDITION_MASK`): `PartConditionKind` (0=Normal, 1=OnRouteForwards,
///   2=OnRouteBackwards, 3=AtDepot, 4=DoorsClosed, 5=DoorsOpened, 6=ChristmasLight)
/// - Bits `28..=31`: reserved / auxiliary flags (bit 28: `FLAG_HAS_DOOR_SLIDE`, bit 29: `FLAG_AT_DEPOT_ALSO`)
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct VehicleVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub part_flags: u32,
}

impl VehicleVertex {
    #[inline]
    pub fn part_kind_code(&self) -> u32 {
        self.part_flags & part_flags::PART_KIND_MASK
    }

    #[inline]
    pub fn is_door(&self) -> bool {
        let k = self.part_kind_code();
        k == part_flags::KIND_DOOR_LEFT || k == part_flags::KIND_DOOR_RIGHT
    }

    #[inline]
    pub fn is_door_left(&self) -> bool {
        self.part_kind_code() == part_flags::KIND_DOOR_LEFT
    }

    #[inline]
    pub fn is_door_right(&self) -> bool {
        self.part_kind_code() == part_flags::KIND_DOOR_RIGHT
    }

    #[inline]
    pub fn is_headlight(&self) -> bool {
        self.part_kind_code() == part_flags::KIND_HEADLIGHT
    }

    #[inline]
    pub fn is_taillight(&self) -> bool {
        self.part_kind_code() == part_flags::KIND_TAILLIGHT
    }

    #[inline]
    pub fn is_emissive(&self) -> bool {
        (self.part_flags & part_flags::FLAG_EMISSIVE) != 0
    }

    #[inline]
    pub fn is_interior_bright(&self) -> bool {
        (self.part_flags & part_flags::FLAG_INTERIOR_BRIGHT) != 0
    }

    #[inline]
    pub fn is_translucent(&self) -> bool {
        (self.part_flags & part_flags::FLAG_TRANSLUCENT) != 0
    }

    /// Decodes the quantized car-local `(slide_x, slide_z)` displacement in blocks at `door_open = 1.0`.
    #[inline]
    pub fn door_slide_xz(&self) -> (f32, f32) {
        part_flags::decode_door_slide_xz(self.part_flags)
    }

    #[inline]
    pub fn condition_kind(&self) -> PartConditionKind {
        PartConditionKind::from_code((self.part_flags >> part_flags::CONDITION_SHIFT) & 0xF)
    }

    /// Evaluates animated car-local vertex position given `door_open` in `[0.0, 1.0]`.
    #[inline]
    pub fn animated_pos(&self, door_open: f32) -> [f32; 3] {
        let (sx, sz) = self.door_slide_xz();
        if sx == 0.0 && sz == 0.0 {
            return self.pos;
        }
        let t = door_open.clamp(0.0, 1.0);
        // Plug doors pop outward rapidly in the first 25% of door travel, then slide cleanly along Z.
        let tx = (t * 4.0).min(1.0);
        [
            self.pos[0] + sx * tx,
            self.pos[1],
            self.pos[2] + sz * t,
        ]
    }
}

/// Bit-packing constants and encode/decode helpers for `VehicleVertex::part_flags`.
pub mod part_flags {
    use super::{PartConditionKind, VehiclePartKind};

    pub const PART_KIND_MASK: u32 = 0x0F;

    pub const KIND_BODY_EXTERIOR: u32 = 0;
    pub const KIND_BODY_INTERIOR: u32 = 1;
    pub const KIND_HEADLIGHT: u32 = 2;
    pub const KIND_TAILLIGHT: u32 = 3;
    pub const KIND_LIGHT_EMISSIVE: u32 = 4;
    pub const KIND_DOOR_LEFT: u32 = 5;
    pub const KIND_DOOR_RIGHT: u32 = 6;
    pub const KIND_GLASS_TRANSLUCENT: u32 = 7;

    pub const FLAG_TRANSLUCENT: u32 = 1 << 4;
    pub const FLAG_EMISSIVE: u32 = 1 << 5;
    pub const FLAG_INTERIOR_BRIGHT: u32 = 1 << 6;
    pub const FLAG_DOOR_SLIDE_NEG: u32 = 1 << 7;

    pub const SLIDE_Z_SHIFT: u32 = 8;
    pub const SLIDE_X_SHIFT: u32 = 16;
    pub const CONDITION_SHIFT: u32 = 24;

    pub const FLAG_HAS_DOOR_SLIDE: u32 = 1 << 28;
    pub const FLAG_AT_DEPOT_ALSO: u32 = 1 << 29;

    /// Quantization scale: `1/32` block (0.03125 blocks = 0.5 Blockbench pixel),
    /// covering `-3.96875 .. +3.96875` blocks with exact representation of all MTR door multipliers.
    pub const SLIDE_QUANT_SCALE: f32 = 32.0;

    #[inline]
    pub fn encode(
        kind: VehiclePartKind,
        translucent: bool,
        emissive: bool,
        interior_bright: bool,
        condition: PartConditionKind,
        at_depot_also: bool,
    ) -> u32 {
        let (code, slide_x, slide_z) = match kind {
            VehiclePartKind::BodyExterior => (KIND_BODY_EXTERIOR, 0.0, 0.0),
            VehiclePartKind::BodyInterior => (KIND_BODY_INTERIOR, 0.0, 0.0),
            VehiclePartKind::Headlights => (KIND_HEADLIGHT, 0.0, 0.0),
            VehiclePartKind::Taillights => (KIND_TAILLIGHT, 0.0, 0.0),
            VehiclePartKind::LightEmissive => (KIND_LIGHT_EMISSIVE, 0.0, 0.0),
            VehiclePartKind::DoorLeft { slide_x, slide_z } => (KIND_DOOR_LEFT, slide_x, slide_z),
            VehiclePartKind::DoorRight { slide_x, slide_z } => (KIND_DOOR_RIGHT, slide_x, slide_z),
            VehiclePartKind::GlassTranslucent => (KIND_GLASS_TRANSLUCENT, 0.0, 0.0),
        };

        let mut bits = code & PART_KIND_MASK;
        if translucent {
            bits |= FLAG_TRANSLUCENT;
        }
        if emissive {
            bits |= FLAG_EMISSIVE;
        }
        if interior_bright {
            bits |= FLAG_INTERIOR_BRIGHT;
        }
        if slide_z < 0.0 {
            bits |= FLAG_DOOR_SLIDE_NEG;
        }
        if slide_x.abs() > 1e-4 || slide_z.abs() > 1e-4 {
            bits |= FLAG_HAS_DOOR_SLIDE;
        }

        let qz = (slide_z * SLIDE_QUANT_SCALE).round().clamp(-127.0, 127.0) as i8;
        let qx = (slide_x * SLIDE_QUANT_SCALE).round().clamp(-127.0, 127.0) as i8;
        bits |= ((qz as u8) as u32) << SLIDE_Z_SHIFT;
        bits |= ((qx as u8) as u32) << SLIDE_X_SHIFT;
        bits |= (condition.as_code() & 0xF) << CONDITION_SHIFT;
        if at_depot_also {
            bits |= FLAG_AT_DEPOT_ALSO;
        }
        bits
    }

    #[inline]
    pub fn decode_door_slide_xz(flags: u32) -> (f32, f32) {
        let qz = ((flags >> SLIDE_Z_SHIFT) & 0xFF) as u8 as i8;
        let qx = ((flags >> SLIDE_X_SHIFT) & 0xFF) as u8 as i8;
        (qx as f32 / SLIDE_QUANT_SCALE, qz as f32 / SLIDE_QUANT_SCALE)
    }
}

/// WGSL helper snippet for decoding `VehicleVertex::part_flags` in a wgpu instanced vertex/fragment shader.
pub const VEHICLE_PART_FLAGS_WGSL: &str = r#"
const VPART_BODY_EXTERIOR: u32 = 0u;
const VPART_BODY_INTERIOR: u32 = 1u;
const VPART_HEADLIGHT: u32 = 2u;
const VPART_TAILLIGHT: u32 = 3u;
const VPART_LIGHT_EMISSIVE: u32 = 4u;
const VPART_DOOR_LEFT: u32 = 5u;
const VPART_DOOR_RIGHT: u32 = 6u;
const VPART_GLASS_TRANSLUCENT: u32 = 7u;

const VFLAG_TRANSLUCENT: u32 = 16u;
const VFLAG_EMISSIVE: u32 = 32u;
const VFLAG_INTERIOR_BRIGHT: u32 = 64u;
const VFLAG_DOOR_SLIDE_NEG: u32 = 128u;
const VFLAG_HAS_DOOR_SLIDE: u32 = 268435456u;

fn vehicle_door_offset(part_flags: u32, door_open_left: f32, door_open_right: f32) -> vec3<f32> {
    if ((part_flags & VFLAG_HAS_DOOR_SLIDE) == 0u) {
        return vec3<f32>(0.0);
    }
    let kind = part_flags & 15u;
    let t = clamp(select(door_open_right, door_open_left, kind == VPART_DOOR_LEFT), 0.0, 1.0);
    let sz_i = extractBits(i32(part_flags), 8u, 8u);
    let sx_i = extractBits(i32(part_flags), 16u, 8u);
    let slide_z = f32(sz_i) / 32.0;
    let slide_x = f32(sx_i) / 32.0;
    return vec3<f32>(slide_x * min(t * 4.0, 1.0), 0.0, slide_z * t);
}
"#;

/// Semantic classification of a vehicle model part/group.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VehiclePartKind {
    /// Lit exterior car body / roof / bogie / gangway exterior.
    BodyExterior,
    /// Bright cabin interior (seats, poles, walls, ceiling).
    BodyInterior,
    /// Emissive front headlights.
    Headlights,
    /// Emissive rear taillights.
    Taillights,
    /// Other emissive light strips / indicators (ceiling lights, door open lamps).
    LightEmissive,
    /// Sliding or plug door on the left (`+X` car-local / port) side.
    DoorLeft { slide_x: f32, slide_z: f32 },
    /// Sliding or plug door on the right (`-X` car-local / starboard) side.
    DoorRight { slide_x: f32, slide_z: f32 },
    /// Tinted / clear translucent glass panels and windscreens.
    GlassTranslucent,
}

/// MTR 4.0.5 `RenderStage` enum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RenderStage {
    #[default]
    Exterior,
    Interior,
    InteriorTranslucent,
    Light,
    AlwaysOnLight,
}

impl RenderStage {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().as_str() {
            "INTERIOR" => Self::Interior,
            "INTERIOR_TRANSLUCENT" | "EXTERIOR_TRANSLUCENT" => Self::InteriorTranslucent,
            "LIGHT" => Self::Light,
            "ALWAYS_ON_LIGHT" => Self::AlwaysOnLight,
            _ => Self::Exterior,
        }
    }

    #[inline]
    pub fn is_translucent(self) -> bool {
        matches!(self, Self::InteriorTranslucent | Self::AlwaysOnLight)
    }

    #[inline]
    pub fn is_emissive(self) -> bool {
        matches!(self, Self::Light | Self::AlwaysOnLight)
    }

    #[inline]
    pub fn is_interior_bright(self) -> bool {
        matches!(self, Self::Interior | Self::InteriorTranslucent)
    }
}

/// MTR 4.0.5 `PartCondition` enum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PartConditionKind {
    #[default]
    Normal,
    OnRouteForwards,
    OnRouteBackwards,
    AtDepot,
    DoorsClosed,
    DoorsOpened,
    ChristmasLight,
}

impl PartConditionKind {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().as_str() {
            "ON_ROUTE_FORWARDS" | "MOVING_FORWARDS" => Self::OnRouteForwards,
            "ON_ROUTE_BACKWARDS" | "MOVING_BACKWARDS" => Self::OnRouteBackwards,
            "AT_DEPOT" => Self::AtDepot,
            "DOORS_CLOSED" | "DOORS_LEFT_CLOSED" | "DOORS_RIGHT_CLOSED" => Self::DoorsClosed,
            "DOORS_OPENED" | "DOORS_OPEN" | "DOORS_LEFT_OPEN" | "DOORS_RIGHT_OPEN" => {
                Self::DoorsOpened
            }
            "CHRISTMAS_LIGHT_RED"
            | "CHRISTMAS_LIGHT_YELLOW"
            | "CHRISTMAS_LIGHT_GREEN"
            | "CHRISTMAS_LIGHT_BLUE" => Self::ChristmasLight,
            _ => Self::Normal,
        }
    }

    #[inline]
    pub fn as_code(self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::OnRouteForwards => 1,
            Self::OnRouteBackwards => 2,
            Self::AtDepot => 3,
            Self::DoorsClosed => 4,
            Self::DoorsOpened => 5,
            Self::ChristmasLight => 6,
        }
    }

    #[inline]
    pub fn from_code(code: u32) -> Self {
        match code {
            1 => Self::OnRouteForwards,
            2 => Self::OnRouteBackwards,
            3 => Self::AtDepot,
            4 => Self::DoorsClosed,
            5 => Self::DoorsOpened,
            6 => Self::ChristmasLight,
            _ => Self::Normal,
        }
    }
}

/// MTR 4.0.5 `DoorAnimationType` — exact parity with `org.mtr.mod.resource.DoorAnimationType`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DoorAnimationType {
    #[default]
    Standard,
    StandardSlow,
    Constant,
    PlugFast,
    PlugSlow,
    PlugSlow2,
    PlugSlow3,
    Bouncy1,
    Bouncy2,
    Mlr,
    R179,
    R211,
}

impl DoorAnimationType {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().as_str() {
            "STANDARD_SLOW" => Self::StandardSlow,
            "CONSTANT" => Self::Constant,
            "PLUG_FAST" => Self::PlugFast,
            "PLUG_SLOW" => Self::PlugSlow,
            "PLUG_SLOW_2" => Self::PlugSlow2,
            "PLUG_SLOW_3" => Self::PlugSlow3,
            "BOUNCY_1" => Self::Bouncy1,
            "BOUNCY_2" => Self::Bouncy2,
            "MLR" => Self::Mlr,
            "R179" => Self::R179,
            "R211" => Self::R211,
            _ => Self::Standard,
        }
    }

    /// Exact port of `DoorAnimationType.getDoorAnimationX(multiplier, flipped, time)` (in Blockbench units).
    pub fn eval_x(self, multiplier: f64, flipped: bool, time: f64) -> f64 {
        if multiplier == 0.0 {
            return 0.0;
        }
        let mag = self.eval_x_abs(multiplier.abs(), time);
        if mag == 0.0 {
            return 0.0;
        }
        let sign = if flipped { -multiplier } else { multiplier };
        mag.copysign(sign)
    }

    /// Exact port of `DoorAnimationType.getDoorAnimationZ(multiplier, flipped, time, opening)` (in Blockbench units).
    pub fn eval_z(self, multiplier: f64, flipped: bool, time: f64, opening: bool) -> f64 {
        if multiplier == 0.0 {
            return 0.0;
        }
        let mag = self.eval_z_abs(multiplier.abs(), time, opening);
        if mag == 0.0 {
            return 0.0;
        }
        let sign = if flipped { -multiplier } else { multiplier };
        mag.copysign(sign)
    }

    fn eval_x_abs(self, multiplier: f64, time: f64) -> f64 {
        match self {
            Self::PlugFast | Self::PlugSlow2 | Self::PlugSlow3 => {
                if time < 0.05 {
                    time * 20.0 * multiplier + 0.05
                } else {
                    multiplier + 0.05
                }
            }
            Self::PlugSlow => smooth_ends(0.05, multiplier + 0.05, 0.0, 0.1, time),
            _ => 0.0,
        }
    }

    fn eval_z_abs(self, door_max: f64, time: f64, opening: bool) -> f64 {
        match self {
            Self::Constant => door_max * (time / 0.5).clamp(0.0, 1.0),
            Self::PlugFast => smooth_ends(-door_max, door_max, -0.5, 0.5, time),
            Self::PlugSlow => {
                if opening {
                    smooth_ends(0.0, door_max, 0.05, 0.5, time)
                } else if time > 0.5 {
                    smooth_ends(2.0, door_max, 0.5, 1.0, time)
                } else if time < 0.3 {
                    smooth_ends(0.0, 2.0, 0.05, 0.3, time)
                } else {
                    2.0
                }
            }
            Self::PlugSlow2 => smooth_ends(-door_max, door_max, -0.75, 0.75, time),
            Self::PlugSlow3 => smooth_ends(-door_max, door_max, -1.0, 1.0, time),
            Self::Bouncy1 => {
                if opening {
                    if time > 0.4 {
                        smooth_ends(door_max - 1.0, door_max - 0.5, 0.4, 0.5, time)
                    } else {
                        smooth_ends(-door_max + 1.0, door_max - 1.0, -0.4, 0.4, time)
                    }
                } else if time > 0.2 {
                    smooth_ends(1.0, door_max - 0.5, 0.2, 0.5, time)
                } else if time > 0.1 {
                    smooth_ends(1.5, 1.0, 0.1, 0.2, time)
                } else {
                    smooth_ends(-1.5, 1.5, -0.1, 0.1, time)
                }
            }
            Self::Bouncy2 => {
                if opening {
                    if time > 0.4 {
                        smooth_ends(door_max - 0.5, door_max, 0.4, 0.5, time)
                    } else {
                        smooth_ends(-door_max + 0.5, door_max - 0.5, -0.4, 0.4, time)
                    }
                } else if time > 0.3 {
                    smooth_ends(1.0, door_max, 0.3, 0.5, time)
                } else if time > 0.1 {
                    smooth_ends(3.0, 1.0, 0.1, 0.3, time)
                } else {
                    smooth_ends(-3.0, 3.0, -0.1, 0.1, time)
                }
            }
            Self::Mlr => {
                if opening {
                    if time < 0.2 {
                        0.0
                    } else if time > 0.7 {
                        door_max
                    } else {
                        (time - 0.2) * 2.0 * door_max
                    }
                } else {
                    let stop = 1.5;
                    if time > 0.25 {
                        ((time - 0.25) * 2.0 * door_max + stop + 1.0).min(door_max)
                    } else if time > 0.2 {
                        smooth_ends(stop, stop + 2.0, 0.2, 0.3, time)
                    } else if time < 0.1 {
                        time / 0.1 * stop
                    } else {
                        stop
                    }
                }
            }
            Self::R179 => {
                if opening {
                    if time > 0.4 {
                        smooth_ends(door_max - 1.0, door_max - 0.5, 0.4, 0.6, time)
                    } else {
                        smooth_ends(-door_max + 1.0, door_max - 1.0, -0.4, 0.4, time)
                    }
                } else if time > 0.2 {
                    smooth_ends(1.0, door_max - 0.5, 0.2, 0.6, time)
                } else {
                    smooth_ends(-1.5, 1.5, -0.4, 0.4, time)
                }
            }
            Self::R211 => {
                if time < 0.2 {
                    0.0
                } else if time > 0.7 {
                    door_max
                } else {
                    (time - 0.2) * 2.0 * door_max
                }
            }
            Self::StandardSlow => {
                if !opening {
                    if time > 0.2 {
                        smooth_ends(1.0, door_max, 0.2, 0.5, time)
                    } else if time > 0.1 {
                        1.0
                    } else {
                        smooth_ends(0.0, 1.0, 0.0, 0.1, time)
                    }
                } else {
                    smooth_ends(0.0, door_max, 0.0, 0.5, time)
                }
            }
            Self::Standard => smooth_ends(0.0, door_max, 0.0, 0.5, time),
        }
    }
}

#[inline]
fn smooth_ends(start_val: f64, end_val: f64, start_t: f64, end_t: f64, t: f64) -> f64 {
    if t < start_t {
        return start_val;
    }
    if t > end_t {
        return end_val;
    }
    let dt = end_t - start_t;
    let dv = end_val - start_val;
    dv * (1.0 - (PI * (t - start_t) / dt).cos()) * 0.5 + start_val
}

/// Axis-aligned bounding box of a compiled vehicle mesh in car-local blocks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleBounds {
    pub min: Vec3,
    pub max: Vec3,
}

impl Default for VehicleBounds {
    fn default() -> Self {
        Self {
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
        }
    }
}

impl VehicleBounds {
    #[inline]
    pub fn include(&mut self, p: [f32; 3]) {
        let v = Vec3::from_array(p);
        self.min = self.min.min(v);
        self.max = self.max.max(v);
    }

    #[inline]
    pub fn is_valid(&self) -> bool {
        self.min.is_finite() && self.max.is_finite() && self.min.x <= self.max.x
    }

    #[inline]
    pub fn size(&self) -> Vec3 {
        if self.is_valid() {
            self.max - self.min
        } else {
            Vec3::ZERO
        }
    }
}

/// Summary vertex/triangle counts broken down by semantic part kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VehicleMeshStats {
    pub total_vertices: usize,
    pub opaque_triangles: usize,
    pub translucent_triangles: usize,
    pub body_exterior_verts: usize,
    pub body_interior_verts: usize,
    pub door_left_verts: usize,
    pub door_right_verts: usize,
    pub headlight_verts: usize,
    pub taillight_verts: usize,
    pub light_emissive_verts: usize,
    pub glass_translucent_verts: usize,
}

impl VehicleMeshStats {
    pub fn from_mesh(
        vertices: &[VehicleVertex],
        opaque_indices: &[u32],
        translucent_indices: &[u32],
    ) -> Self {
        let mut s = Self {
            total_vertices: vertices.len(),
            opaque_triangles: opaque_indices.len() / 3,
            translucent_triangles: translucent_indices.len() / 3,
            ..Default::default()
        };
        for v in vertices {
            match v.part_kind_code() {
                part_flags::KIND_BODY_EXTERIOR => s.body_exterior_verts += 1,
                part_flags::KIND_BODY_INTERIOR => s.body_interior_verts += 1,
                part_flags::KIND_HEADLIGHT => s.headlight_verts += 1,
                part_flags::KIND_TAILLIGHT => s.taillight_verts += 1,
                part_flags::KIND_LIGHT_EMISSIVE => s.light_emissive_verts += 1,
                part_flags::KIND_DOOR_LEFT => s.door_left_verts += 1,
                part_flags::KIND_DOOR_RIGHT => s.door_right_verts += 1,
                part_flags::KIND_GLASS_TRANSLUCENT => s.glass_translucent_verts += 1,
                _ => {}
            }
        }
        s
    }

    #[inline]
    pub fn total_triangles(&self) -> usize {
        self.opaque_triangles + self.translucent_triangles
    }
}

/// Normalized UV sub-rectangle `[u_min, v_min, u_max, v_max]` inside a packed texture atlas.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AtlasUvRect {
    pub u_min: f32,
    pub v_min: f32,
    pub u_max: f32,
    pub v_max: f32,
    pub px_x: u32,
    pub px_y: u32,
    pub px_w: u32,
    pub px_h: u32,
}

impl AtlasUvRect {
    /// Remaps a source UV coordinate `(u, v)` in `[0, 1]` into this atlas sub-rectangle.
    /// Wraps tiled UVs gently via fract when outside `[-0.01, 1.01]` and clamps to texel centers.
    #[inline]
    pub fn remap_uv(&self, u: f32, v: f32) -> [f32; 2] {
        let uu = if !(-0.01..=1.01).contains(&u) {
            u.rem_euclid(1.0)
        } else {
            u.clamp(0.0, 1.0)
        };
        let vv = if !(-0.01..=1.01).contains(&v) {
            v.rem_euclid(1.0)
        } else {
            v.clamp(0.0, 1.0)
        };
        [
            self.u_min + uu * (self.u_max - self.u_min),
            self.v_min + vv * (self.v_max - self.v_min),
        ]
    }
}

/// Complete GPU-ready compiled 3D vehicle car mesh with packed RGBA8 livery texture.
#[derive(Clone, Debug)]
pub struct CompiledVehicleMesh {
    /// Requested vehicle ID (e.g. `"sp1900_small_cab_1"`).
    pub vehicle_id: String,
    /// Actual registry ID resolved to (equals `vehicle_id` on exact match).
    pub resolved_id: String,
    /// Display name from MTR resource metadata.
    pub display_name: String,
    /// Transport mode (`"TRAIN"`, `"BOAT"`, `"CABLE_CAR"`, `"AIRPLANE"`).
    pub transport_mode: String,
    /// Default livery RGB hex color (`0xRRGGBB`).
    pub color_rgb: u32,
    /// True only when no authentic local `.bbmodel`/`.obj` definition matched and the procedural fallback was generated.
    pub is_procedural_fallback: bool,

    /// Interleaved GPU vertex buffer (`36` bytes/vertex, `Pod + Zeroable`).
    pub vertices: Vec<VehicleVertex>,
    /// Triangle indices for opaque & alpha-cutout (`alpha >= 0.1`) parts (body, interior, doors, bogies, ceiling lights).
    pub opaque_indices: Vec<u32>,
    /// Triangle indices for alpha-blended translucent parts (tinted glass, glowing headlight/taillight halos).
    pub translucent_indices: Vec<u32>,

    /// Composite RGBA8 livery texture (main hull + door overlays + bogies packed into one texture).
    pub texture_rgba: Vec<u8>,
    pub texture_w: u32,
    pub texture_h: u32,

    /// Car physical & bogie dimensions in blocks (car-local coordinates).
    pub length: f32,
    pub width: f32,
    pub height: f32,
    /// Maximum door slide displacement in blocks (car-local Z axis).
    pub door_max_open: f32,
    /// Front bogie Z position in car-local blocks (`+Z` forward).
    pub bogie1_pos: f32,
    /// Rear bogie Z position in car-local blocks (`-Z` backward).
    pub bogie2_pos: f32,

    /// Exact computed mesh AABB in car-local coordinates.
    pub bounds: VehicleBounds,
    /// Breakdown of vertex/triangle counts per semantic part kind.
    pub stats: VehicleMeshStats,
    /// Source model resource identifiers used to build this mesh.
    pub source_models: Vec<String>,
    /// Source texture resource identifiers packed into `texture_rgba`.
    pub source_textures: Vec<String>,
}

/// Compilation knobs for `VehicleLibrary`.
#[derive(Clone, Copy, Debug)]
pub struct CompileOptions {
    /// Maximum width/height in pixels for any single source texture tile before packing into a
    /// vehicle's composite texture (e.g. `1024` keeps 4096×4096 A320 liveries crisp yet VRAM-friendly;
    /// set `0` for full native resolution).
    pub max_texture_dim: u32,
    /// Whether to merge `bogie1Models` and `bogie2Models` at `bogie1_pos`/`bogie2_pos` into the car mesh.
    pub include_bogies: bool,
    /// Whether to include `door_overlay*` sub-models (authentic Hong Kong / MTR route-line door stickers).
    pub include_overlays: bool,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            max_texture_dim: 1024,
            include_bogies: true,
            include_overlays: true,
        }
    }
}
