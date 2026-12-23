//! Core geometry, rendering, occlusion, and BER metadata types for compiled block models.

use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Vec3};

/// Six cardinal block face directions matching Minecraft's right-handed Y-up coordinate system:
/// `+X = East`, `-X = West`, `+Y = Up`, `-Y = Down`, `+Z = South`, `-Z = North`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Face {
    East = 0,
    West = 1,
    Up = 2,
    Down = 3,
    South = 4,
    North = 5,
}

impl Face {
    pub const ALL: [Face; 6] = [
        Face::East,
        Face::West,
        Face::Up,
        Face::Down,
        Face::South,
        Face::North,
    ];

    /// Parse Minecraft JSON face direction string.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "east" => Some(Self::East),
            "west" => Some(Self::West),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "south" => Some(Self::South),
            "north" => Some(Self::North),
            _ => None,
        }
    }

    /// Single-bit mask in `full_face_mask` (bits 0..=5; `0x3F` = all 6 faces).
    #[inline]
    pub const fn bit(self) -> u8 {
        1u8 << (self as u8)
    }

    #[inline]
    pub const fn opposite(self) -> Self {
        match self {
            Self::East => Self::West,
            Self::West => Self::East,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
            Self::South => Self::North,
            Self::North => Self::South,
        }
    }

    #[inline]
    pub const fn normal_array(self) -> [f32; 3] {
        match self {
            Self::East => [1.0, 0.0, 0.0],
            Self::West => [-1.0, 0.0, 0.0],
            Self::Up => [0.0, 1.0, 0.0],
            Self::Down => [0.0, -1.0, 0.0],
            Self::South => [0.0, 0.0, 1.0],
            Self::North => [0.0, 0.0, -1.0],
        }
    }

    #[inline]
    pub const fn normal(self) -> Vec3 {
        let a = self.normal_array();
        Vec3::new(a[0], a[1], a[2])
    }

    #[inline]
    pub const fn offset(self) -> [i32; 3] {
        match self {
            Self::East => [1, 0, 0],
            Self::West => [-1, 0, 0],
            Self::Up => [0, 1, 0],
            Self::Down => [0, -1, 0],
            Self::South => [0, 0, 1],
            Self::North => [0, 0, -1],
        }
    }

    /// World-space direction of increasing texture `u` on this axis-aligned face
    /// (verified against Minecraft Java `FaceBakery`).
    #[inline]
    pub const fn u_dir(self) -> Vec3 {
        match self {
            Self::North => Vec3::new(-1.0, 0.0, 0.0),
            Self::South => Vec3::new(1.0, 0.0, 0.0),
            Self::West => Vec3::new(0.0, 0.0, 1.0),
            Self::East => Vec3::new(0.0, 0.0, -1.0),
            Self::Up => Vec3::new(1.0, 0.0, 0.0),
            Self::Down => Vec3::new(1.0, 0.0, 0.0),
        }
    }

    /// World-space direction of increasing texture `v` (top-to-bottom) on this axis-aligned face
    /// (verified against Minecraft Java `FaceBakery`).
    #[inline]
    pub const fn v_dir(self) -> Vec3 {
        match self {
            Self::North | Self::South | Self::West | Self::East => Vec3::new(0.0, -1.0, 0.0),
            Self::Up => Vec3::new(0.0, 0.0, 1.0),
            Self::Down => Vec3::new(0.0, 0.0, -1.0),
        }
    }

    /// Snap a unit normal vector to an exact cardinal `Face` if axis-aligned within `eps`.
    pub fn from_normal(n: Vec3, eps: f32) -> Option<Self> {
        let len = n.length();
        if len < 1e-5 {
            return None;
        }
        let u = n / len;
        if (u.x - 1.0).abs() <= eps {
            Some(Self::East)
        } else if (u.x + 1.0).abs() <= eps {
            Some(Self::West)
        } else if (u.y - 1.0).abs() <= eps {
            Some(Self::Up)
        } else if (u.y + 1.0).abs() <= eps {
            Some(Self::Down)
        } else if (u.z - 1.0).abs() <= eps {
            Some(Self::South)
        } else if (u.z + 1.0).abs() <= eps {
            Some(Self::North)
        } else {
            None
        }
    }

    /// Rotate this face by Minecraft blockstate variant rotation (`x` first, then `y`, in degrees).
    /// Matches Minecraft `BlockModelRotation`: `R_y(-y_deg) * R_x(-x_deg)`.
    pub fn rotate_xy(self, x_deg: i32, y_deg: i32) -> Self {
        let rot = variant_rotation_matrix(x_deg, y_deg);
        let n = rot * self.normal();
        Self::from_normal(n, 0.05).unwrap_or(self)
    }
}

/// Construct the exact Minecraft `BlockModelRotation` 3x3 matrix (`R_y(-y) * R_x(-x)`).
#[inline]
pub fn variant_rotation_matrix(x_deg: i32, y_deg: i32) -> Mat3 {
    let rx = Mat3::from_rotation_x(-(x_deg as f32).to_radians());
    let ry = Mat3::from_rotation_y(-(y_deg as f32).to_radians());
    ry * rx
}

/// Primary render pass for a baked quad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RenderLayer {
    /// Solid opaque geometry (writes depth, no alpha discard).
    Opaque,
    /// Binary alpha-tested geometry (leaves, glass, iron bars, rails, flowers, APGs).
    Cutout,
    /// Alpha-blended semi-transparent geometry (stained glass, ice, tinted glass, slime, honey).
    Translucent,
    /// Water surface/volume pass (animated shader / refraction / biome tint).
    Water,
    /// Fullbright opaque emissive surface (froglights, sea lantern, glowstone, lava, ceiling lights).
    Emissive,
}

/// Alpha channel classification determined directly from a texture's decoded RGBA pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureAlphaClass {
    /// Every pixel has `alpha == 0` (e.g. `mtr:block/transparent`) — quads can be skipped cleanly!
    FullyTransparent,
    /// Every pixel has `alpha == 255`.
    Opaque,
    /// Pixels are strictly binary transparent/opaque (`alpha == 0` or `alpha == 255`, or negligible edge noise).
    Cutout,
    /// Texture contains genuine semi-transparent pixels (`0 < alpha < 255`).
    Translucent,
}

/// Provenance of a compiled `BakedBlockModel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelOrigin {
    /// Compiled directly from real Minecraft / mod blockstate + JSON model element definitions.
    JsonModel,
    /// Synthesized fluid level geometry (`minecraft:water`, `minecraft:lava`).
    BuiltinFluid,
    /// Synthesized fallback geometry for pure BlockEntityRenderer blocks (`chest`, `mtr:apg_door`, etc.).
    BuiltinBerFallback,
    /// Intentionally invisible block (`air`, `cave_air`, `void_air`, `light`, `barrier`, etc.).
    Invisible,
}

/// Bitmask flagging dynamic BlockEntityRenderer (BER) overlays or special animated transit roles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BerOverlayFlags(pub u32);

impl BerOverlayFlags {
    pub const NONE: Self = Self(0);
    /// Sliding APG / PSD / Lift doors (`mtr:apg_door`, `mtr:psd_door*`, `mtr:lift_door_*`).
    pub const DYNAMIC_SLIDING_DOOR: Self = Self(1 << 0);
    /// Dynamic railway directional signage (`mtr:railway_sign_*`, `mtrsignage:*`, `londonunderground:*_sign*`, `clicksigns:*`).
    pub const DYNAMIC_RAILWAY_SIGN: Self = Self(1 << 1);
    /// Dynamic platform route-map boards (`mtr:route_sign_*`).
    pub const DYNAMIC_ROUTE_SIGN: Self = Self(1 << 2);
    /// Dynamic PIDS / arrival displays (`mtr:pids_*`, `jsblock:*pids*`, `jsblock:departure_*`).
    pub const DYNAMIC_PIDS: Self = Self(1 << 3);
    /// Dynamic station name plates (`mtr:station_name_*`, `jsblock:station_name_*`, `jsblock:kcr_name_sign*`).
    pub const DYNAMIC_STATION_NAME: Self = Self(1 << 4);
    /// Animated escalator steps / moving handrails (`mtr:escalator_step`, `mtr:escalator_side`).
    pub const DYNAMIC_ESCALATOR: Self = Self(1 << 5);
    /// Lift floor indicator panels / call buttons / tracks (`mtr:lift_panel_*`, `mtr:lift_buttons_*`, `mtr:lift_track_*`).
    pub const DYNAMIC_LIFT_COMPONENT: Self = Self(1 << 6);
    /// Animated station clock (`mtr:clock`).
    pub const DYNAMIC_CLOCK: Self = Self(1 << 7);
    /// MTR rail / boat / airplane spline node (`mtr:rail`, `mtr:boat_node`, `mtr:airplane_node`).
    pub const DYNAMIC_RAIL_NODE: Self = Self(1 << 8);
    /// Vanilla BlockEntityRenderer block (`chest`, `banner`, `sign`, `bed`, `shulker_box`, `skull`, `beacon`, `conduit`, etc.).
    pub const VANILLA_BER: Self = Self(1 << 9);
    /// Set when the block ALSO has authentic static JSON element geometry (not pure-BER).
    pub const HAS_STATIC_JSON_GEOMETRY: Self = Self(1 << 15);

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// True if this block carries any dynamic BER overlay flag (ignoring `HAS_STATIC_JSON_GEOMETRY`).
    #[inline]
    pub const fn has_ber_overlay(self) -> bool {
        (self.0 & !Self::HAS_STATIC_JSON_GEOMETRY.0) != 0
    }
}

/// Single baked vertex in block-local `[0..1]` space (may extend beyond `[0..1]` for oversized models).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct BakedVertex {
    pub pos: [f32; 3],
    /// Final atlas-space UV in `[0..1]`, ready for direct GPU vertex upload.
    pub uv: [f32; 2],
    pub normal: [f32; 3],
    /// Unmapped tile-local UV in `[0..1]` (before remapping into the texture atlas tile rect).
    pub local_uv: [f32; 2],
}

/// Single baked quad with 4 vertices in CCW front-facing order: triangles `(0, 1, 2)` and `(0, 2, 3)`.
#[derive(Clone, Debug)]
pub struct BakedQuad {
    pub vertices: [BakedVertex; 4],
    /// Rotated neighbor cull face (`None` means never culled by an adjacent block).
    pub cull_face: Option<Face>,
    /// Cardinal outward direction if this quad is axis-aligned (for directional lighting & smooth Voxel AO).
    pub face: Option<Face>,
    pub render_layer: RenderLayer,
    /// Minecraft tint index (`-1` = untinted, `0` = primary grass/foliage/water tint, etc.).
    pub tint_index: i8,
    /// Whether Minecraft directional face shading applies.
    pub shade: bool,
    /// Packed atlas tile slot index in `AtlasData`.
    pub tile_index: u16,
    /// True if this quad is self-lit (emissive fullbright).
    pub emissive: bool,
    /// True iff this quad is axis-aligned, flush on its unit cube face boundary, and covers the entire `[0..1]x[0..1]` face.
    pub is_full_face: bool,
}

/// Complete compiled, cached block model ready for chunk meshing and physics collision.
#[derive(Clone, Debug)]
pub struct BakedBlockModel {
    pub quads: Vec<BakedQuad>,
    /// 6-bit occlusion mask (`Face::bit()`). Bit `f` is 1 ONLY if this block has an opaque,
    /// non-cutout, non-translucent quad covering the entire `[0..1]x[0..1]` unit face `f`.
    /// `0x3F` = full solid cube; `0x00` = panes, bars, lanterns, fences, glass, leaves, plants.
    pub full_face_mask: u8,
    /// Exact sub-block AABB collision shapes `[min_x, min_y, min_z, max_x, max_y, max_z]` in local block coordinates.
    pub collision_boxes: Vec<[f32; 6]>,
    pub ambient_occlusion: bool,
    pub is_invisible: bool,
    pub is_escalator: bool,
    pub is_climbable: bool,
    pub is_liquid: bool,
    pub emissive: bool,
    pub light_emission: u8,
    pub ber_flags: BerOverlayFlags,
    pub origin: ModelOrigin,
    /// Number of geometric elements (JSON cuboids or builtin parts) that produced this model.
    pub element_count: u16,
}

impl BakedBlockModel {
    /// True iff all 6 unit cube faces are fully occluded by opaque quads (`full_face_mask == 0x3F`).
    #[inline]
    pub const fn is_full_opaque_cube(&self) -> bool {
        self.full_face_mask == 0x3F
    }

    /// True iff this block completely occludes an adjacent neighbor's face looking into `face`.
    #[inline]
    pub const fn occludes_face(&self, face: Face) -> bool {
        (self.full_face_mask & face.bit()) != 0
    }

    #[inline]
    pub fn has_geometry(&self) -> bool {
        !self.quads.is_empty()
    }

    /// True if this model has geometry that is NOT a simple full unit cube
    /// (e.g. slabs, stairs, panes, bars, lanterns, fences, walls, rails, escalators, APGs, flowers, carpets).
    pub fn is_non_cube_geometry(&self) -> bool {
        if self.quads.is_empty() {
            return false;
        }
        if self.full_face_mask != 0x3F || self.element_count > 1 {
            return true;
        }
        // Check if any vertex lies strictly inside (0,1) or outside [0,1]
        self.quads.iter().any(|q| {
            !q.is_full_face
                || q.vertices.iter().any(|v| {
                    v.pos.iter().any(|&c| {
                        let a = c.abs();
                        let b = (c - 1.0).abs();
                        a > 1e-3 && b > 1e-3
                    })
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_face_rotate_xy_bijection_and_signs() {
        // Variant y=90 is clockwise viewed from +Y: East -> South -> West -> North -> East
        assert_eq!(Face::East.rotate_xy(0, 90), Face::South);
        assert_eq!(Face::South.rotate_xy(0, 90), Face::West);
        assert_eq!(Face::West.rotate_xy(0, 90), Face::North);
        assert_eq!(Face::North.rotate_xy(0, 90), Face::East);
        assert_eq!(Face::Up.rotate_xy(0, 90), Face::Up);
        assert_eq!(Face::Down.rotate_xy(0, 90), Face::Down);

        // Variant x=90 matches Minecraft piston: North -> Down -> South -> Up -> North
        assert_eq!(Face::North.rotate_xy(90, 0), Face::Down);
        assert_eq!(Face::Down.rotate_xy(90, 0), Face::South);
        assert_eq!(Face::South.rotate_xy(90, 0), Face::Up);
        assert_eq!(Face::Up.rotate_xy(90, 0), Face::North);

        // Order check: x=90 then y=90 maps Up -> North -> East (matches oak_log axis=x!)
        assert_eq!(Face::Up.rotate_xy(90, 90), Face::East);

        // Every (x, y) rotation must be a bijection on Face::ALL
        for x in [0, 90, 180, 270] {
            for y in [0, 90, 180, 270] {
                let mut mask = 0u8;
                for f in Face::ALL {
                    mask |= f.rotate_xy(x, y).bit();
                }
                assert_eq!(mask, 0x3F, "rotation ({x}, {y}) must biject all 6 faces");
            }
        }
    }

    #[test]
    fn test_ber_overlay_flags() {
        let f = BerOverlayFlags::DYNAMIC_PIDS.union(BerOverlayFlags::HAS_STATIC_JSON_GEOMETRY);
        assert!(f.contains(BerOverlayFlags::DYNAMIC_PIDS));
        assert!(f.contains(BerOverlayFlags::HAS_STATIC_JSON_GEOMETRY));
        assert!(f.has_ber_overlay());
        assert!(!BerOverlayFlags::HAS_STATIC_JSON_GEOMETRY.has_ber_overlay());
    }
}

