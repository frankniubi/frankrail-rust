//! Core primitive types and utilities matching `org.mtr.core.data` and `org.mtr.core.tool`.

use serde::{Deserialize, Serialize};
use std::fmt;

pub const HOURS_PER_DAY: i64 = 24;
pub const MILLIS_PER_SECOND: i64 = 1000;
pub const MILLIS_PER_MINUTE: i64 = 60 * MILLIS_PER_SECOND;
pub const MILLIS_PER_HOUR: i64 = 60 * MILLIS_PER_MINUTE;
pub const MILLIS_PER_DAY: i64 = HOURS_PER_DAY * MILLIS_PER_HOUR;

/// Immutable `(x, y, z)` integer block position matching `org.mtr.core.data.Position`.
/// Ordering is lexicographical `(x, y, z)` matching Java `Position.compareTo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[repr(C)]
pub struct Position {
    pub x: i64,
    pub y: i64,
    pub z: i64,
}

impl Position {
    #[inline]
    pub const fn new(x: i64, y: i64, z: i64) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub fn from_vector(v: Vector) -> Self {
        Self {
            x: v.x.floor() as i64,
            y: v.y.floor() as i64,
            z: v.z.floor() as i64,
        }
    }

    #[inline]
    pub const fn offset(self, dx: i64, dy: i64, dz: i64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            z: self.z + dz,
        }
    }

    #[inline]
    pub const fn offset_pos(self, other: Self) -> Self {
        self.offset(other.x, other.y, other.z)
    }

    #[inline]
    pub const fn manhattan_distance(self, other: Self) -> i64 {
        (other.x - self.x).abs() + (other.y - self.y).abs() + (other.z - self.z).abs()
    }

    #[inline]
    pub const fn mid(self, other: Self) -> Self {
        Self {
            x: (self.x + other.x) / 2,
            y: (self.y + other.y) / 2,
            z: (self.z + other.z) / 2,
        }
    }

    /// Minecraft 1.20.1 `BlockPos.asLong()` unpacking (26 bits X, 26 bits Z, 12 bits Y).
    #[inline]
    pub const fn from_packed_long(packed: i64) -> Self {
        let x = (packed >> 38) as i32 as i64;
        let y = ((packed << 52) >> 52) as i32 as i64;
        let z = ((packed << 26) >> 38) as i32 as i64;
        Self { x, y, z }
    }

    /// Minecraft 1.20.1 `BlockPos.asLong()` packing.
    #[inline]
    pub const fn to_packed_long(self) -> i64 {
        ((self.x & 0x3FFFFFF) << 38) | ((self.z & 0x3FFFFFF) << 12) | (self.y & 0xFFF)
    }

    /// Canonical TwoPositionsBase hex ID (positions sorted ascending).
    pub fn hex_id_pair(p1: Position, p2: Position) -> String {
        if p1 > p2 {
            Self::hex_id_pair_raw(p2, p1)
        } else {
            Self::hex_id_pair_raw(p1, p2)
        }
    }

    pub fn hex_id_pair_raw(p1: Position, p2: Position) -> String {
        format!(
            "{:016X}-{:016X}-{:016X}-{:016X}-{:016X}-{:016X}",
            p1.x as u64, p1.y as u64, p1.z as u64, p2.x as u64, p2.y as u64, p2.z as u64
        )
    }
}

/// Immutable `(x, y, z)` double vector matching `org.mtr.core.tool.Vector`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[repr(C)]
pub struct Vector {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vector {
    #[inline]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub fn add(self, dx: f64, dy: f64, dz: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            z: self.z + dz,
        }
    }

    #[inline]
    pub fn add_vec(self, other: Self) -> Self {
        self.add(other.x, other.y, other.z)
    }

    #[inline]
    pub fn rotate_x(self, angle: f64) -> Self {
        let cos = angle.cos();
        let sin = angle.sin();
        Self {
            x: self.x,
            y: self.y * cos + self.z * sin,
            z: self.z * cos - self.y * sin,
        }
    }

    #[inline]
    pub fn rotate_y(self, angle: f64) -> Self {
        let cos = angle.cos();
        let sin = angle.sin();
        Self {
            x: self.x * cos + self.z * sin,
            y: self.y,
            z: self.z * cos - self.x * sin,
        }
    }

    #[inline]
    pub fn rotate_z(self, angle: f64) -> Self {
        let cos = angle.cos();
        let sin = angle.sin();
        Self {
            x: self.x * cos + self.y * sin,
            y: self.y * cos - self.x * sin,
            z: self.z,
        }
    }

    #[inline]
    pub fn distance_to(self, other: Self) -> f64 {
        let dx = other.x - self.x;
        let dy = other.y - self.y;
        let dz = other.z - self.z;
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    #[inline]
    pub fn normalize(self) -> Self {
        let len = (self.x * self.x + self.y * self.y + self.z * self.z).sqrt();
        if len < 1e-4 {
            Self::new(0.0, 0.0, 0.0)
        } else {
            Self::new(self.x / len, self.y / len, self.z / len)
        }
    }
}

/// 16 compass directions at 22.5-degree increments matching `org.mtr.core.tool.Angle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum Angle {
    #[default]
    E = 0,
    SEE = 1,
    SE = 2,
    SSE = 3,
    S = 4,
    SSW = 5,
    SW = 6,
    SWW = 7,
    W = 8,
    NWW = 9,
    NW = 10,
    NNW = 11,
    N = 12,
    NNE = 13,
    NE = 14,
    NEE = 15,
}

#[derive(Debug, Clone, Copy)]
pub struct AngleTrig {
    pub degrees: f32,
    pub radians: f64,
    pub sin: f64,
    pub cos: f64,
    pub tan: f64,
    pub half_tan: f64,
}

static ANGLE_TABLE: std::sync::LazyLock<[AngleTrig; 16]> = std::sync::LazyLock::new(|| {
    let raw_deg: [f32; 16] = [
        0.0, 22.5, 45.0, 67.5, 90.0, 112.5, 135.0, 157.5, 180.0, 202.5, 225.0, 247.5, 270.0,
        292.5, 315.0, 337.5,
    ];
    let mut table = [AngleTrig {
        degrees: 0.0,
        radians: 0.0,
        sin: 0.0,
        cos: 1.0,
        tan: 0.0,
        half_tan: 0.0,
    }; 16];
    for i in 0..16 {
        let deg = Angle::normalize_angle(raw_deg[i]);
        let rad = (deg as f64).to_radians();
        table[i] = AngleTrig {
            degrees: deg,
            radians: rad,
            sin: rad.sin(),
            cos: rad.cos(),
            tan: rad.tan(),
            half_tan: (rad / 2.0).tan(),
        };
    }
    table
});

impl Angle {
    pub const ALL: [Angle; 16] = [
        Angle::E,
        Angle::SEE,
        Angle::SE,
        Angle::SSE,
        Angle::S,
        Angle::SSW,
        Angle::SW,
        Angle::SWW,
        Angle::W,
        Angle::NWW,
        Angle::NW,
        Angle::NNW,
        Angle::N,
        Angle::NNE,
        Angle::NE,
        Angle::NEE,
    ];

    #[inline]
    pub fn from_u8(v: u8) -> Self {
        Self::ALL[(v & 15) as usize]
    }

    #[inline]
    pub fn trig(self) -> &'static AngleTrig {
        &ANGLE_TABLE[self as usize]
    }

    #[inline]
    pub fn angle_degrees(self) -> f32 {
        self.trig().degrees
    }

    #[inline]
    pub fn angle_radians(self) -> f64 {
        self.trig().radians
    }

    #[inline]
    pub fn sin(self) -> f64 {
        self.trig().sin
    }

    #[inline]
    pub fn cos(self) -> f64 {
        self.trig().cos
    }

    #[inline]
    pub fn tan(self) -> f64 {
        self.trig().tan
    }

    #[inline]
    pub fn half_tan(self) -> f64 {
        self.trig().half_tan
    }

    #[inline]
    pub const fn opposite(self) -> Self {
        Self::ALL[((self as usize) + 8) & 15]
    }

    #[inline]
    pub const fn closest_45(self) -> Self {
        match self {
            Angle::NNW | Angle::NNE => Angle::N,
            Angle::NEE | Angle::SEE => Angle::E,
            Angle::SSE | Angle::SSW => Angle::S,
            Angle::SWW | Angle::NWW => Angle::W,
            other => other,
        }
    }

    #[inline]
    pub fn add(self, other: Angle) -> Self {
        Self::from_angle(self.angle_degrees() + other.angle_degrees())
    }

    #[inline]
    pub fn sub(self, other: Angle) -> Self {
        Self::from_angle(self.angle_degrees() - other.angle_degrees())
    }

    #[inline]
    pub const fn is_parallel(self, other: Angle) -> bool {
        (self as u8) == (other as u8) || (self as u8) == (other.opposite() as u8)
    }

    #[inline]
    pub fn similar_facing_deg(angle1: f32, angle2: f32) -> bool {
        Self::normalize_angle(angle1 - angle2).abs() < 90.0
    }

    #[inline]
    pub fn get_quadrant(angle_degrees: f32, include_225: bool) -> usize {
        let factor = if include_225 { 1.0f32 } else { 2.0f32 };
        let val = (Self::normalize_angle(angle_degrees) + 360.0) / 22.5 / factor;
        let rounded = java_round_f32(val);
        let modulus = if include_225 { 16 } else { 8 };
        (rounded.rem_euclid(modulus)) as usize
    }

    #[inline]
    pub fn from_angle(angle_degrees: f32) -> Self {
        Self::ALL[Self::get_quadrant(angle_degrees, true)]
    }

    #[inline]
    pub fn normalize_angle(angle_degrees: f32) -> f32 {
        let mut additional = 0i32;
        while angle_degrees + (additional as f32) < -180.0 {
            additional += 360;
        }
        while angle_degrees + (additional as f32) >= 180.0 {
            additional -= 360;
        }
        angle_degrees + (additional as f32)
    }

    pub fn from_name(s: &str) -> Self {
        match s {
            "E" => Angle::E,
            "SEE" => Angle::SEE,
            "SE" => Angle::SE,
            "SSE" => Angle::SSE,
            "S" => Angle::S,
            "SSW" => Angle::SSW,
            "SW" => Angle::SW,
            "SWW" => Angle::SWW,
            "W" => Angle::W,
            "NWW" => Angle::NWW,
            "NW" => Angle::NW,
            "NNW" => Angle::NNW,
            "N" => Angle::N,
            "NNE" => Angle::NNE,
            "NE" => Angle::NE,
            "NEE" => Angle::NEE,
            _ => Angle::E,
        }
    }
}

impl fmt::Display for Angle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Angle::E => "E",
            Angle::SEE => "SEE",
            Angle::SE => "SE",
            Angle::SSE => "SSE",
            Angle::S => "S",
            Angle::SSW => "SSW",
            Angle::SW => "SW",
            Angle::SWW => "SWW",
            Angle::W => "W",
            Angle::NWW => "NWW",
            Angle::NW => "NW",
            Angle::NNW => "NNW",
            Angle::N => "N",
            Angle::NNE => "NNE",
            Angle::NE => "NE",
            Angle::NEE => "NEE",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum TransportMode {
    #[default]
    Train = 0,
    Boat = 1,
    CableCar = 2,
    Airplane = 3,
    Bus = 4,
}

impl TransportMode {
    pub fn from_name(s: &str) -> Self {
        match s {
            "TRAIN" => Self::Train,
            "BOAT" => Self::Boat,
            "CABLE_CAR" => Self::CableCar,
            "AIRPLANE" => Self::Airplane,
            "BUS" => Self::Bus,
            _ => Self::Train,
        }
    }

    #[inline]
    pub const fn max_length(self) -> usize {
        match self {
            Self::Train => i32::MAX as usize,
            Self::Boat | Self::CableCar | Self::Airplane | Self::Bus => 1,
        }
    }

    #[inline]
    pub const fn continuous_movement(self) -> bool {
        matches!(self, Self::CableCar)
    }

    #[inline]
    pub const fn stopping_space(self) -> f64 {
        match self {
            Self::Airplane => 16.0,
            _ => 8.0,
        }
    }

    #[inline]
    pub const fn default_speed_kmh(self) -> i64 {
        if self.continuous_movement() {
            2
        } else {
            20
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum RailShape {
    #[default]
    Quadratic = 0,
    TwoRadii = 1,
    Cable = 2,
}

impl RailShape {
    pub fn from_name(s: &str) -> Self {
        match s {
            "QUADRATIC" => Self::Quadratic,
            "TWO_RADII" => Self::TwoRadii,
            "CABLE" => Self::Cable,
            _ => Self::Quadratic,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum RouteType {
    #[default]
    Normal = 0,
    LightRail = 1,
    HighSpeed = 2,
}

impl RouteType {
    pub fn from_name(s: &str) -> Self {
        match s {
            "LIGHT_RAIL" => Self::LightRail,
            "HIGH_SPEED" => Self::HighSpeed,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum CircularState {
    #[default]
    None = 0,
    Clockwise = 1,
    Anticlockwise = 2,
}

impl CircularState {
    pub fn from_name(s: &str) -> Self {
        match s {
            "CLOCKWISE" => Self::Clockwise,
            "ANTICLOCKWISE" => Self::Anticlockwise,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum GeneratedStatus {
    #[default]
    None = 0,
    Successful = 1,
    NoSidings = 2,
    TwoPlatformsRequired = 3,
    PathNotFound = 4,
}

impl GeneratedStatus {
    pub fn from_name(s: &str) -> Self {
        match s {
            "SUCCESSFUL" => Self::Successful,
            "NO_SIDINGS" => Self::NoSidings,
            "TWO_PLATFORMS_REQUIRED" => Self::TwoPlatformsRequired,
            "PATH_NOT_FOUND" => Self::PathNotFound,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum LiftDirection {
    #[default]
    None = 0,
    Up = 1,
    Down = 2,
}

impl LiftDirection {
    pub fn from_name(s: &str) -> Self {
        match s {
            "UP" => Self::Up,
            "DOWN" => Self::Down,
            _ => Self::None,
        }
    }

    #[inline]
    pub fn from_difference(diff: f64) -> Self {
        if diff > 0.0 {
            Self::Up
        } else if diff < 0.0 {
            Self::Down
        } else {
            Self::None
        }
    }
}

/// Java `Math.round(double)` semantics: `floor(x + 0.5)`.
#[inline]
pub fn java_round_f64(x: f64) -> i64 {
    if x.is_nan() {
        0
    } else {
        (x + 0.5).floor() as i64
    }
}

/// Java `Math.round(float)` semantics: `floor(x + 0.5)`.
#[inline]
pub fn java_round_f32(x: f32) -> i32 {
    if x.is_nan() {
        0
    } else {
        (x + 0.5).floor() as i32
    }
}

#[inline]
pub fn round_decimal(value: f64, decimal_places: u32) -> f64 {
    let mut factor = 1i64;
    for _ in 0..decimal_places {
        factor *= 10;
    }
    (java_round_f64(value * factor as f64) as f64) / (factor as f64)
}

#[inline]
pub fn clamp_safe_f64(value: f64, min: f64, max: f64) -> f64 {
    value.max(min).min(max)
}

#[inline]
pub fn clamp_safe_i64(value: i64, min: i64, max: i64) -> i64 {
    value.max(min).min(max)
}

#[inline]
pub fn is_between(value: f64, v1: f64, v2: f64, padding: f64) -> bool {
    value >= v1.min(v2) - padding && value <= v1.max(v2) + padding
}

#[inline]
pub fn is_between_pos(pos: Position, p1: Position, p2: Position, padding: f64) -> bool {
    is_between(pos.x as f64, p1.x as f64, p2.x as f64, padding)
        && is_between(pos.y as f64, p1.y as f64, p2.y as f64, padding)
        && is_between(pos.z as f64, p1.z as f64, p2.z as f64, padding)
}

#[inline]
pub fn is_between_bounds(
    pos: Position,
    min_x: i64,
    min_y: i64,
    min_z: i64,
    max_x: i64,
    max_y: i64,
    max_z: i64,
    padding: f64,
) -> bool {
    is_between(pos.x as f64, min_x as f64, max_x as f64, padding)
        && is_between(pos.y as f64, min_y as f64, max_y as f64, padding)
        && is_between(pos.z as f64, min_z as f64, max_z as f64, padding)
}

#[inline]
pub fn is_intersecting(v1: f64, v2: f64, v3: f64, v4: f64) -> bool {
    is_between(v3, v1, v2, 0.0)
        || is_between(v4, v1, v2, 0.0)
        || is_between(v1, v3, v4, 0.0)
        || is_between(v2, v3, v4, 0.0)
}

#[inline]
pub fn kmh_to_m_per_ms(kmh: f64) -> f64 {
    kmh / 3600.0
}

#[inline]
pub fn get_value_from_percentage(percentage: f64, value1: f64, value2: f64) -> f64 {
    let p = clamp_safe_f64(percentage, 0.0, 1.0);
    value1 * (1.0 - p) + value2 * p
}

#[inline]
pub fn circular_clamp_i64(mut value: i64, min: i64, max: i64, total: i64) -> i64 {
    if total <= 0 {
        return value;
    }
    if value < min {
        let steps = (min - value + total - 1) / total;
        value += steps * total;
    }
    if value > max {
        let steps = (value - max + total - 1) / total;
        value -= steps * total;
    }
    value
}

#[inline]
pub fn circular_clamp_f64(mut value: f64, min: f64, max: f64, total: f64) -> f64 {
    if total <= 0.0 || !value.is_finite() {
        return value;
    }
    while value < min {
        value += total;
    }
    while value > max {
        value -= total;
    }
    value
}

#[inline]
pub fn circular_difference_i64(v1: i64, v2: i64, total: i64) -> i64 {
    let half = total / 2;
    v1 - circular_clamp_i64(v2, v1 - half, v1 + half, total)
}

#[inline]
pub fn hex_id_i64(id: i64) -> String {
    format!("{:016X}", id as u64)
}

/// Exact port of `Utilities.getIndexFromConditionalList` binary search.
/// Returns the largest index `i` such that `predicate(list[i])` is true, or `None`.
#[inline]
pub fn binary_search_conditional<T, F>(list: &[T], mut matches: F) -> Option<usize>
where
    F: FnMut(&T) -> bool,
{
    if list.is_empty() {
        return None;
    }
    let list_size = list.len() as isize;
    let mut index = list_size / 2;
    let mut low_index: isize = -1;
    let mut high_index: isize = list_size;

    loop {
        if matches(&list[index as usize]) {
            low_index = index;
        } else {
            high_index = index;
        }
        if low_index + 1 == high_index {
            return if low_index < 0 {
                None
            } else {
                Some(low_index as usize)
            };
        }
        index = ((low_index + high_index) / 2).clamp(0, list_size - 1);
    }
}

#[cfg(test)]
mod bus_mode_tests {
    use super::TransportMode;

    #[test]
    fn bus_transport_mode_matches_java_tsc() {
        assert_eq!(TransportMode::Train as usize, 0);
        assert_eq!(TransportMode::Boat as usize, 1);
        assert_eq!(TransportMode::CableCar as usize, 2);
        assert_eq!(TransportMode::Airplane as usize, 3);
        assert_eq!(TransportMode::Bus as usize, 4);
        assert_eq!(TransportMode::from_name("BUS"), TransportMode::Bus);
        assert_eq!(TransportMode::Bus.max_length(), 1);
        assert!(!TransportMode::Bus.continuous_movement());
        assert_eq!(TransportMode::Bus.stopping_space(), 8.0);
        assert_eq!(TransportMode::Bus.default_speed_kmh(), 20);
    }
}
