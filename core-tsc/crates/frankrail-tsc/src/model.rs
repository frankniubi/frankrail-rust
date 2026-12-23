//! MTR 4.0.5/4.0.6 domain model structs and fast zero-copy MessagePack decoders.

use crate::msgpack::{DecodeError, MsgPackReader, Result};
use crate::rail_math::RailMath;
use crate::types::{
    clamp_safe_f64, is_between_pos, kmh_to_m_per_ms, round_decimal, Angle, CircularState,
    GeneratedStatus, LiftDirection, Position, RailShape, RouteType, TransportMode,
};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

pub const ACCELERATION_DEFAULT: f64 = 1.0 / 250_000.0;
pub const MAX_ACCELERATION: f64 = 1.0 / 50_000.0;
pub const MIN_ACCELERATION: f64 = 1.0 / 2_500_000.0;

#[inline]
pub fn round_acceleration(acceleration: f64) -> f64 {
    let temp = round_decimal(acceleration, 8);
    if temp <= 0.0 {
        ACCELERATION_DEFAULT
    } else {
        clamp_safe_f64(temp, MIN_ACCELERATION, MAX_ACCELERATION)
    }
}

#[inline]
pub fn round_rail_length(raw: f64) -> f64 {
    round_decimal(raw, 3)
}

fn decode_position(r: &mut MsgPackReader<'_>) -> Result<Position> {
    let len = r.read_map_len()?;
    let (mut x, mut y, mut z) = (0i64, 0i64, 0i64);
    for _ in 0..len {
        match r.read_str()? {
            "x" => x = r.read_i64()?,
            "y" => y = r.read_i64()?,
            "z" => z = r.read_i64()?,
            _ => r.skip_value()?,
        }
    }
    Ok(Position::new(x, y, z))
}

fn decode_i64_array(r: &mut MsgPackReader<'_>) -> Result<Vec<i64>> {
    let len = r.read_array_len()?;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        out.push(r.read_i64()?);
    }
    Ok(out)
}

fn decode_string_array(r: &mut MsgPackReader<'_>) -> Result<Vec<String>> {
    let len = r.read_array_len()?;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        out.push(r.read_string_lossy()?);
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StationExit {
    pub name: String,
    pub destinations: Vec<String>,
}

impl StationExit {
    pub fn decode_msgpack(r: &mut MsgPackReader<'_>) -> Result<Self> {
        let len = r.read_map_len()?;
        let mut name = String::new();
        let mut destinations = Vec::new();
        for _ in 0..len {
            match r.read_str()? {
                "name" => name = r.read_string_lossy()?,
                "destinations" => destinations = decode_string_array(r)?,
                _ => r.skip_value()?,
            }
        }
        Ok(Self { name, destinations })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Station {
    pub id: i64,
    pub transport_mode: TransportMode,
    pub name: String,
    pub color: i64,
    pub position1: Position,
    pub position2: Position,
    pub zone1: i64,
    pub zone2: i64,
    pub zone3: i64,
    pub exits: Vec<StationExit>,
}

impl Station {
    pub fn is_valid(&self) -> bool {
        !self.name.is_empty()
    }

    #[inline]
    pub fn in_area(&self, pos: Position, padding: f64) -> bool {
        is_between_pos(pos, self.position1, self.position2, padding)
    }

    #[inline]
    pub fn min_x(&self) -> i64 {
        self.position1.x.min(self.position2.x)
    }
    #[inline]
    pub fn max_x(&self) -> i64 {
        self.position1.x.max(self.position2.x)
    }
    #[inline]
    pub fn min_z(&self) -> i64 {
        self.position1.z.min(self.position2.z)
    }
    #[inline]
    pub fn max_z(&self) -> i64 {
        self.position1.z.max(self.position2.z)
    }

    pub fn intersecting(&self, other: &Station) -> bool {
        self.in_this(other) || other.in_this(self)
    }

    fn in_this(&self, other: &Station) -> bool {
        let (x1, y1, z1) = (other.position1.x, other.position1.y, other.position1.z);
        let (x2, y2, z2) = (other.position2.x, other.position2.y, other.position2.z);
        self.in_area(other.position1, 0.0)
            || self.in_area(other.position2, 0.0)
            || self.in_area(Position::new(x1, y1, z2), 0.0)
            || self.in_area(Position::new(x1, y2, z1), 0.0)
            || self.in_area(Position::new(x1, y2, z2), 0.0)
            || self.in_area(Position::new(x2, y1, z1), 0.0)
            || self.in_area(Position::new(x2, y1, z2), 0.0)
            || self.in_area(Position::new(x2, y2, z1), 0.0)
    }

    pub fn decode_msgpack(buf: &[u8]) -> Result<Self> {
        let mut r = MsgPackReader::new(buf);
        let len = r.read_map_len()?;
        let mut s = Self {
            id: 0,
            transport_mode: TransportMode::Train,
            name: String::new(),
            color: 0,
            position1: Position::default(),
            position2: Position::default(),
            zone1: 0,
            zone2: 0,
            zone3: 0,
            exits: Vec::new(),
        };
        let (mut x_min, mut z_min, mut x_max, mut z_max) = (None, None, None, None);
        for _ in 0..len {
            match r.read_str()? {
                "id" => s.id = r.read_i64()?,
                "transportMode" | "transport_mode" => {
                    s.transport_mode = TransportMode::from_name(r.read_str()?)
                }
                "name" => s.name = r.read_string_lossy()?,
                "color" => s.color = r.read_i64()?,
                "position1" => s.position1 = decode_position(&mut r)?,
                "position2" => s.position2 = decode_position(&mut r)?,
                "zone1" | "zone" => s.zone1 = r.read_i64()?,
                "zone2" => s.zone2 = r.read_i64()?,
                "zone3" => s.zone3 = r.read_i64()?,
                "x_min" => x_min = Some(r.read_i64()?),
                "z_min" => z_min = Some(r.read_i64()?),
                "x_max" => x_max = Some(r.read_i64()?),
                "z_max" => z_max = Some(r.read_i64()?),
                "exits" => {
                    if r.is_array_next() {
                        let n = r.read_array_len()?;
                        s.exits.reserve(n);
                        for _ in 0..n {
                            s.exits.push(StationExit::decode_msgpack(&mut r)?);
                        }
                    } else if r.is_map_next() {
                        let n = r.read_map_len()?;
                        s.exits.reserve(n);
                        for _ in 0..n {
                            let name = r.read_string_lossy()?;
                            let destinations = decode_string_array(&mut r)?;
                            s.exits.push(StationExit { name, destinations });
                        }
                    } else {
                        r.skip_value()?;
                    }
                }
                _ => r.skip_value()?,
            }
        }
        if let (Some(x1), Some(z1), Some(x2), Some(z2)) = (x_min, z_min, x_max, z_max) {
            s.position1 = Position::new(x1, i64::MIN, z1);
            s.position2 = Position::new(x2, i64::MAX, z2);
        }
        Ok(s)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Platform {
    pub id: i64,
    pub transport_mode: TransportMode,
    pub name: String,
    pub color: i64,
    pub position1: Position,
    pub position2: Position,
    pub dwell_time: i64,
    #[serde(skip)]
    pub station_idx: Option<usize>,
    #[serde(skip)]
    pub rail_idx: Option<usize>,
}

impl Platform {
    #[inline]
    pub fn mid_position(&self) -> Position {
        self.position1.mid(self.position2)
    }

    #[inline]
    pub fn effective_dwell_time(&self) -> i64 {
        if self.transport_mode.continuous_movement() {
            1
        } else {
            self.dwell_time.max(1)
        }
    }

    #[inline]
    pub fn close_to(&self, pos: Position, radius: f64) -> bool {
        is_between_pos(pos, self.position1, self.position2, radius)
    }

    #[inline]
    pub fn contains_pos(&self, pos: Position) -> bool {
        self.position1 == pos || self.position2 == pos
    }

    #[inline]
    pub fn other_pos(&self, pos: Position) -> Position {
        if pos == self.position1 {
            self.position2
        } else {
            self.position1
        }
    }

    pub fn decode_msgpack(buf: &[u8]) -> Result<Self> {
        let mut r = MsgPackReader::new(buf);
        let len = r.read_map_len()?;
        let mut p = Self {
            id: 0,
            transport_mode: TransportMode::Train,
            name: String::new(),
            color: 0,
            position1: Position::default(),
            position2: Position::default(),
            dwell_time: 0,
            station_idx: None,
            rail_idx: None,
        };
        for _ in 0..len {
            match r.read_str()? {
                "id" => p.id = r.read_i64()?,
                "transportMode" | "transport_mode" => {
                    p.transport_mode = TransportMode::from_name(r.read_str()?)
                }
                "name" => p.name = r.read_string_lossy()?,
                "color" => p.color = r.read_i64()?,
                "position1" => p.position1 = decode_position(&mut r)?,
                "position2" => p.position2 = decode_position(&mut r)?,
                "pos_1" => p.position1 = Position::from_packed_long(r.read_i64()?),
                "pos_2" => p.position2 = Position::from_packed_long(r.read_i64()?),
                "dwellTime" => p.dwell_time = r.read_i64()?,
                "dwell_time" => p.dwell_time = r.read_i64()? * 500,
                _ => r.skip_value()?,
            }
        }
        Ok(p)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rail {
    pub position1: Position,
    pub angle1: Angle,
    pub position2: Position,
    pub angle2: Angle,
    pub shape: RailShape,
    pub vertical_radius: f64,
    pub styles: Vec<String>,
    pub speed_limit1: i64,
    pub speed_limit2: i64,
    pub is_platform: bool,
    pub is_siding: bool,
    pub can_accelerate: bool,
    pub can_turn_back: bool,
    pub can_connect_remotely: bool,
    pub can_have_signal: bool,
    pub signal_colors: SmallVec<[i64; 4]>,
    pub transport_mode: TransportMode,
    pub styles_migrated_legacy: bool,

    // Derived fields matching org.mtr.core.data.Rail
    pub reverse_positions: bool,
    pub speed_limit1_m_per_ms: f64,
    pub speed_limit2_m_per_ms: f64,
    pub rail_math: RailMath,
}

impl Rail {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        position1: Position,
        angle1: Angle,
        position2: Position,
        angle2: Angle,
        shape: RailShape,
        vertical_radius: f64,
        styles: Vec<String>,
        speed_limit1: i64,
        speed_limit2: i64,
        is_platform: bool,
        is_siding: bool,
        can_accelerate: bool,
        can_turn_back: bool,
        can_connect_remotely: bool,
        can_have_signal: bool,
        signal_colors: SmallVec<[i64; 4]>,
        transport_mode: TransportMode,
        styles_migrated_legacy: bool,
    ) -> Self {
        let reverse_positions = position1 > position2;
        let rail_math = if reverse_positions {
            RailMath::new(position2, angle2, position1, angle1, shape, vertical_radius)
        } else {
            RailMath::new(position1, angle1, position2, angle2, shape, vertical_radius)
        };
        Self {
            position1,
            angle1,
            position2,
            angle2,
            shape,
            vertical_radius,
            styles,
            speed_limit1,
            speed_limit2,
            is_platform,
            is_siding,
            can_accelerate,
            can_turn_back,
            can_connect_remotely,
            can_have_signal,
            signal_colors,
            transport_mode,
            styles_migrated_legacy,
            reverse_positions,
            speed_limit1_m_per_ms: kmh_to_m_per_ms(speed_limit1 as f64),
            speed_limit2_m_per_ms: kmh_to_m_per_ms(speed_limit2 as f64),
            rail_math,
        }
    }

    #[inline]
    pub fn is_valid(&self) -> bool {
        (self.speed_limit1 > 0 || self.speed_limit2 > 0)
            && self.rail_math.is_valid()
            && (!self.is_platform || !self.is_siding)
    }

    #[inline]
    pub fn hex_id(&self) -> String {
        Position::hex_id_pair(self.position1, self.position2)
    }

    #[inline]
    pub fn ordered_positions(&self) -> (Position, Position) {
        if self.reverse_positions {
            (self.position2, self.position1)
        } else {
            (self.position1, self.position2)
        }
    }

    #[inline]
    pub fn get_start_angle(&self, start_pos: Position) -> Angle {
        if self.position1 == start_pos {
            self.angle1
        } else {
            self.angle2
        }
    }

    #[inline]
    pub fn get_start_angle_rev(&self, reversed: bool) -> Angle {
        if self.reverse_positions == reversed {
            self.angle1
        } else {
            self.angle2
        }
    }

    #[inline]
    pub fn get_speed_limit_m_per_ms_from(&self, start_pos: Position) -> f64 {
        if self.position1 == start_pos {
            self.speed_limit1_m_per_ms
        } else {
            self.speed_limit2_m_per_ms
        }
    }

    #[inline]
    pub fn get_speed_limit_kmh_rev(&self, reversed: bool) -> i64 {
        if self.reverse_positions == reversed {
            self.speed_limit1
        } else {
            self.speed_limit2
        }
    }

    #[inline]
    pub fn close_to(&self, pos: Position, radius: f64) -> bool {
        crate::types::is_between_bounds(
            pos,
            self.rail_math.min_x,
            self.rail_math.min_y,
            self.rail_math.min_z,
            self.rail_math.max_x,
            self.rail_math.max_y,
            self.rail_math.max_z,
            radius,
        )
    }

    pub fn decode_msgpack(buf: &[u8]) -> Result<Self> {
        let mut r = MsgPackReader::new(buf);
        let len = r.read_map_len()?;
        let mut position1 = Position::default();
        let mut angle1 = Angle::E;
        let mut position2 = Position::default();
        let mut angle2 = Angle::E;
        let mut shape = RailShape::Quadratic;
        let mut vertical_radius = 0.0;
        let mut styles = Vec::new();
        let mut speed_limit1 = 0i64;
        let mut speed_limit2 = 0i64;
        let mut is_platform = false;
        let mut is_siding = false;
        let mut can_accelerate = false;
        let mut can_turn_back = false;
        let mut can_connect_remotely = false;
        let mut can_have_signal = false;
        let mut signal_colors: SmallVec<[i64; 4]> = SmallVec::new();
        let mut transport_mode = TransportMode::Train;
        let mut styles_migrated_legacy = false;

        for _ in 0..len {
            match r.read_str()? {
                "position1" => position1 = decode_position(&mut r)?,
                "angle1" => angle1 = Angle::from_name(r.read_str()?),
                "position2" => position2 = decode_position(&mut r)?,
                "angle2" => angle2 = Angle::from_name(r.read_str()?),
                "shape" => shape = RailShape::from_name(r.read_str()?),
                "verticalRadius" | "vertical_radius" => vertical_radius = r.read_f64()?,
                "styles" => styles = decode_string_array(&mut r)?,
                "speedLimit1" | "speed_limit1" => speed_limit1 = r.read_i64()?,
                "speedLimit2" | "speed_limit2" => speed_limit2 = r.read_i64()?,
                "isPlatform" | "is_platform" => is_platform = r.read_bool()?,
                "isSiding" | "is_siding" => is_siding = r.read_bool()?,
                "canAccelerate" | "can_accelerate" => can_accelerate = r.read_bool()?,
                "canTurnBack" | "can_turn_back" => can_turn_back = r.read_bool()?,
                "canConnectRemotely" | "can_connect_remotely" => {
                    can_connect_remotely = r.read_bool()?
                }
                "canHaveSignal" | "can_have_signal" => can_have_signal = r.read_bool()?,
                "signalColors" | "signal_colors" => {
                    let n = r.read_array_len()?;
                    signal_colors.reserve(n);
                    for _ in 0..n {
                        signal_colors.push(r.read_i64()?);
                    }
                }
                "transportMode" | "transport_mode" => {
                    transport_mode = TransportMode::from_name(r.read_str()?)
                }
                "stylesMigratedLegacy" | "styles_migrated_legacy" => {
                    styles_migrated_legacy = r.read_bool()?
                }
                _ => r.skip_value()?,
            }
        }

        let mut rail = Self::build(
            position1,
            angle1,
            position2,
            angle2,
            shape,
            vertical_radius,
            styles,
            speed_limit1,
            speed_limit2,
            is_platform,
            is_siding,
            can_accelerate,
            can_turn_back,
            can_connect_remotely,
            can_have_signal,
            signal_colors,
            transport_mode,
            styles_migrated_legacy,
        );
        if !rail.styles_migrated_legacy && rail.styles.is_empty() {
            rail.styles.push("default".to_owned());
            rail.styles_migrated_legacy = true;
        }
        Ok(rail)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutePlatformData {
    pub platform_id: i64,
    pub custom_destination: String,
}

impl RoutePlatformData {
    pub fn decode_msgpack(r: &mut MsgPackReader<'_>) -> Result<Self> {
        let len = r.read_map_len()?;
        let mut platform_id = 0i64;
        let mut custom_destination = String::new();
        for _ in 0..len {
            match r.read_str()? {
                "platformId" | "platform_id" => platform_id = r.read_i64()?,
                "customDestination" | "custom_destination" => {
                    custom_destination = r.read_string_lossy()?
                }
                _ => r.skip_value()?,
            }
        }
        Ok(Self {
            platform_id,
            custom_destination,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Route {
    pub id: i64,
    pub transport_mode: TransportMode,
    pub name: String,
    pub color: i64,
    pub route_type: RouteType,
    pub route_number: String,
    pub hidden: bool,
    pub circular_state: CircularState,
    pub route_platform_data: Vec<RoutePlatformData>,
}

impl Route {
    pub fn is_valid(&self) -> bool {
        !self.name.is_empty()
    }

    pub fn decode_msgpack(buf: &[u8]) -> Result<Self> {
        let mut r = MsgPackReader::new(buf);
        let len = r.read_map_len()?;
        let mut route = Self {
            id: 0,
            transport_mode: TransportMode::Train,
            name: String::new(),
            color: 0,
            route_type: RouteType::Normal,
            route_number: String::new(),
            hidden: false,
            circular_state: CircularState::None,
            route_platform_data: Vec::new(),
        };
        let mut legacy_platform_ids: Option<Vec<i64>> = None;
        let mut legacy_custom_dests: Option<Vec<String>> = None;
        let mut legacy_is_lrt = false;
        let mut legacy_lrt_num: Option<String> = None;

        for _ in 0..len {
            match r.read_str()? {
                "id" => route.id = r.read_i64()?,
                "transportMode" | "transport_mode" => {
                    route.transport_mode = TransportMode::from_name(r.read_str()?)
                }
                "name" => route.name = r.read_string_lossy()?,
                "color" => route.color = r.read_i64()?,
                "routeType" | "route_type" => route.route_type = RouteType::from_name(r.read_str()?),
                "routeNumber" => route.route_number = r.read_string_lossy()?,
                "hidden" | "is_route_hidden" => route.hidden = r.read_bool()?,
                "circularState" | "circular_state" => {
                    route.circular_state = CircularState::from_name(r.read_str()?)
                }
                "routePlatformData" => {
                    let n = r.read_array_len()?;
                    route.route_platform_data.reserve(n);
                    for _ in 0..n {
                        route
                            .route_platform_data
                            .push(RoutePlatformData::decode_msgpack(&mut r)?);
                    }
                }
                "platform_ids" => legacy_platform_ids = Some(decode_i64_array(&mut r)?),
                "custom_destinations" => legacy_custom_dests = Some(decode_string_array(&mut r)?),
                "is_light_rail_route" => legacy_is_lrt = r.read_bool()?,
                "light_rail_route_number" => legacy_lrt_num = Some(r.read_string_lossy()?),
                _ => r.skip_value()?,
            }
        }
        if route.route_platform_data.is_empty() {
            if let Some(pids) = legacy_platform_ids {
                let dests = legacy_custom_dests.unwrap_or_default();
                for (i, pid) in pids.into_iter().enumerate() {
                    route.route_platform_data.push(RoutePlatformData {
                        platform_id: pid,
                        custom_destination: dests.get(i).cloned().unwrap_or_default(),
                    });
                }
            }
        }
        if route.route_number.is_empty() && legacy_is_lrt {
            if let Some(n) = legacy_lrt_num {
                route.route_number = n;
            }
        }
        Ok(route)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathData {
    pub saved_rail_base_id: i64,
    pub dwell_time: i64,
    pub stop_index: i64,
    pub start_distance: f64,
    pub end_distance: f64,
    pub start_position: Position,
    pub start_angle: Angle,
    pub end_position: Position,
    pub end_angle: Angle,
    pub shape: RailShape,
    pub vertical_radius: f64,
    pub speed_limit: i64,
    pub reverse_positions: bool,
    /// Resolved index into `WorldData::rails` (None for virtual airplane cruising arcs).
    #[serde(skip)]
    pub rail_idx: Option<usize>,
    /// Precomputed rail length (either resolved rail's `rail_math.get_length()` or `end_distance - start_distance`).
    #[serde(skip)]
    pub cached_rail_length: f64,
}

impl PathData {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        saved_rail_base_id: i64,
        dwell_time: i64,
        stop_index: i64,
        start_distance: f64,
        end_distance: f64,
        start_position: Position,
        start_angle: Angle,
        end_position: Position,
        end_angle: Angle,
        rail_idx: Option<usize>,
        rail_length: f64,
        speed_limit: i64,
    ) -> Self {
        let reverse_positions = start_position > end_position;
        Self {
            saved_rail_base_id,
            dwell_time,
            stop_index,
            start_distance,
            end_distance,
            start_position,
            start_angle,
            end_position,
            end_angle,
            shape: RailShape::Quadratic,
            vertical_radius: 0.0,
            speed_limit,
            reverse_positions,
            rail_idx,
            cached_rail_length: rail_length,
        }
    }

    #[inline]
    pub fn ordered_positions(&self) -> (Position, Position) {
        if self.reverse_positions {
            (self.end_position, self.start_position)
        } else {
            (self.start_position, self.end_position)
        }
    }

    #[inline]
    pub fn is_same_rail(&self, other: &PathData) -> bool {
        self.start_position == other.start_position && self.end_position == other.end_position
    }

    #[inline]
    pub fn is_opposite_rail(&self, other: &PathData) -> bool {
        self.start_position == other.end_position && self.end_position == other.start_position
    }

    #[inline]
    pub fn speed_limit_kmh(&self) -> i64 {
        self.speed_limit.max(1)
    }

    #[inline]
    pub fn speed_limit_m_per_ms(&self) -> f64 {
        kmh_to_m_per_ms(self.speed_limit_kmh() as f64)
    }

    pub fn decode_msgpack(r: &mut MsgPackReader<'_>) -> Result<Self> {
        let len = r.read_map_len()?;
        let mut pd = Self {
            saved_rail_base_id: 0,
            dwell_time: 0,
            stop_index: 0,
            start_distance: 0.0,
            end_distance: 0.0,
            start_position: Position::default(),
            start_angle: Angle::E,
            end_position: Position::default(),
            end_angle: Angle::E,
            shape: RailShape::Quadratic,
            vertical_radius: 0.0,
            speed_limit: 0,
            reverse_positions: false,
            rail_idx: None,
            cached_rail_length: 0.0,
        };
        for _ in 0..len {
            match r.read_str()? {
                "savedRailBaseId" => pd.saved_rail_base_id = r.read_i64()?,
                "dwellTime" => pd.dwell_time = r.read_i64()?,
                "stopIndex" => pd.stop_index = r.read_i64()?,
                "startDistance" => pd.start_distance = r.read_f64()?,
                "endDistance" => pd.end_distance = r.read_f64()?,
                "startPosition" => pd.start_position = decode_position(r)?,
                "startAngle" => pd.start_angle = Angle::from_name(r.read_str()?),
                "endPosition" => pd.end_position = decode_position(r)?,
                "endAngle" => pd.end_angle = Angle::from_name(r.read_str()?),
                "shape" => pd.shape = RailShape::from_name(r.read_str()?),
                "verticalRadius" => pd.vertical_radius = r.read_f64()?,
                "speedLimit" => pd.speed_limit = r.read_i64()?,
                _ => r.skip_value()?,
            }
        }
        pd.reverse_positions = pd.start_position > pd.end_position;
        pd.cached_rail_length = (pd.end_distance - pd.start_distance).max(0.0);
        Ok(pd)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Depot {
    pub id: i64,
    pub transport_mode: TransportMode,
    pub name: String,
    pub color: i64,
    pub position1: Position,
    pub position2: Position,
    pub route_ids: Vec<i64>,
    pub last_generated_millis: i64,
    pub last_generated_status: GeneratedStatus,
    pub last_generated_failed_start_id: i64,
    pub last_generated_failed_end_id: i64,
    pub last_generated_failed_siding_count: i64,
    pub use_real_time: bool,
    pub frequencies: Vec<i64>,
    pub real_time_departures: Vec<i64>,
    pub repeat_infinitely: bool,
    pub cruising_altitude: i64,
    pub path: Vec<PathData>,
}

impl Depot {
    pub fn is_valid(&self) -> bool {
        !self.name.is_empty()
    }

    #[inline]
    pub fn in_area(&self, pos: Position, padding: f64) -> bool {
        is_between_pos(pos, self.position1, self.position2, padding)
    }

    pub fn decode_msgpack(buf: &[u8]) -> Result<Self> {
        let mut r = MsgPackReader::new(buf);
        let len = r.read_map_len()?;
        let mut d = Self {
            id: 0,
            transport_mode: TransportMode::Train,
            name: String::new(),
            color: 0,
            position1: Position::default(),
            position2: Position::default(),
            route_ids: Vec::new(),
            last_generated_millis: 0,
            last_generated_status: GeneratedStatus::None,
            last_generated_failed_start_id: 0,
            last_generated_failed_end_id: 0,
            last_generated_failed_siding_count: 0,
            use_real_time: false,
            frequencies: Vec::new(),
            real_time_departures: Vec::new(),
            repeat_infinitely: false,
            cruising_altitude: 0,
            path: Vec::new(),
        };
        let (mut x_min, mut z_min, mut x_max, mut z_max) = (None, None, None, None);

        for _ in 0..len {
            match r.read_str()? {
                "id" => d.id = r.read_i64()?,
                "transportMode" | "transport_mode" => {
                    d.transport_mode = TransportMode::from_name(r.read_str()?)
                }
                "name" => d.name = r.read_string_lossy()?,
                "color" => d.color = r.read_i64()?,
                "position1" => d.position1 = decode_position(&mut r)?,
                "position2" => d.position2 = decode_position(&mut r)?,
                "x_min" => x_min = Some(r.read_i64()?),
                "z_min" => z_min = Some(r.read_i64()?),
                "x_max" => x_max = Some(r.read_i64()?),
                "z_max" => z_max = Some(r.read_i64()?),
                "routeIds" | "route_ids" => d.route_ids = decode_i64_array(&mut r)?,
                "lastGeneratedMillis" => d.last_generated_millis = r.read_i64()?,
                "lastGeneratedStatus" => {
                    d.last_generated_status = GeneratedStatus::from_name(r.read_str()?)
                }
                "lastGeneratedFailedStartId" => d.last_generated_failed_start_id = r.read_i64()?,
                "lastGeneratedFailedEndId" => d.last_generated_failed_end_id = r.read_i64()?,
                "lastGeneratedFailedSidingCount" => {
                    d.last_generated_failed_siding_count = r.read_i64()?
                }
                "useRealTime" | "use_real_time" => d.use_real_time = r.read_bool()?,
                "frequencies" => d.frequencies = decode_i64_array(&mut r)?,
                "realTimeDepartures" | "real_time_departures" | "departures" => {
                    d.real_time_departures = decode_i64_array(&mut r)?
                }
                "repeatInfinitely" | "repeat_infinitely" => d.repeat_infinitely = r.read_bool()?,
                "cruisingAltitude" | "cruising_altitude" => d.cruising_altitude = r.read_i64()?,
                "path" => {
                    let n = r.read_array_len()?;
                    d.path.reserve(n);
                    for _ in 0..n {
                        d.path.push(PathData::decode_msgpack(&mut r)?);
                    }
                }
                _ => r.skip_value()?,
            }
        }
        if let (Some(x1), Some(z1), Some(x2), Some(z2)) = (x_min, z_min, x_max, z_max) {
            d.position1 = Position::new(x1, i64::MIN, z1);
            d.position2 = Position::new(x2, i64::MAX, z2);
        }
        Ok(d)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VehicleCar {
    pub vehicle_id: String,
    pub length: f64,
    pub width: f64,
    pub bogie1_position: f64,
    pub bogie2_position: f64,
    pub coupling_padding1: f64,
    pub coupling_padding2: f64,
}

impl VehicleCar {
    #[inline]
    pub fn total_length(&self, first_car: bool, last_car: bool) -> f64 {
        let p1 = if first_car { 0.0 } else { self.coupling_padding1 };
        let p2 = if last_car { 0.0 } else { self.coupling_padding2 };
        p1 + self.length + p2
    }

    pub fn decode_msgpack(r: &mut MsgPackReader<'_>) -> Result<Self> {
        let len = r.read_map_len()?;
        let mut vc = Self {
            vehicle_id: String::new(),
            length: 0.0,
            width: 0.0,
            bogie1_position: 0.0,
            bogie2_position: 0.0,
            coupling_padding1: 0.0,
            coupling_padding2: 0.0,
        };
        for _ in 0..len {
            match r.read_str()? {
                "vehicleId" => vc.vehicle_id = r.read_string_lossy()?,
                "length" => vc.length = r.read_f64()?,
                "width" => vc.width = r.read_f64()?,
                "bogie1Position" => vc.bogie1_position = r.read_f64()?,
                "bogie2Position" => vc.bogie2_position = r.read_f64()?,
                "couplingPadding1" => vc.coupling_padding1 = r.read_f64()?,
                "couplingPadding2" => vc.coupling_padding2 = r.read_f64()?,
                _ => r.skip_value()?,
            }
        }
        Ok(vc)
    }
}

pub fn total_vehicle_length(cars: &[VehicleCar]) -> f64 {
    let n = cars.len();
    let mut sum = 0.0;
    for (i, c) in cars.iter().enumerate() {
        sum += c.total_length(i == 0, i + 1 == n);
    }
    sum
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VehicleRecord {
    pub id: i64,
    pub transport_mode: TransportMode,
    pub name: String,
    pub color: i64,
    pub speed: f64,
    pub rail_progress: f64,
    pub elapsed_dwell_time: i64,
    pub next_stopping_index_ato: i64,
    pub next_stopping_index_manual: i64,
    pub reversed: bool,
    pub departure_index: i64,
    pub siding_departure_time: i64,
}

impl VehicleRecord {
    pub fn decode_msgpack(r: &mut MsgPackReader<'_>) -> Result<Self> {
        let len = r.read_map_len()?;
        let mut v = Self {
            id: 0,
            transport_mode: TransportMode::Train,
            name: String::new(),
            color: 0,
            speed: 0.0,
            rail_progress: 0.0,
            elapsed_dwell_time: 0,
            next_stopping_index_ato: 0,
            next_stopping_index_manual: 0,
            reversed: false,
            departure_index: -1,
            siding_departure_time: -1,
        };
        for _ in 0..len {
            match r.read_str()? {
                "id" => v.id = r.read_i64()?,
                "transportMode" => v.transport_mode = TransportMode::from_name(r.read_str()?),
                "name" => v.name = r.read_string_lossy()?,
                "color" => v.color = r.read_i64()?,
                "speed" => v.speed = r.read_f64()?,
                "railProgress" => v.rail_progress = r.read_f64()?,
                "elapsedDwellTime" => v.elapsed_dwell_time = r.read_i64()?,
                "nextStoppingIndexAto" => v.next_stopping_index_ato = r.read_i64()?,
                "nextStoppingIndexManual" => v.next_stopping_index_manual = r.read_i64()?,
                "reversed" => v.reversed = r.read_bool()?,
                "departureIndex" => v.departure_index = r.read_i64()?,
                "sidingDepartureTime" => v.siding_departure_time = r.read_i64()?,
                _ => r.skip_value()?,
            }
        }
        Ok(v)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Siding {
    pub id: i64,
    pub transport_mode: TransportMode,
    pub name: String,
    pub color: i64,
    pub position1: Position,
    pub position2: Position,
    pub rail_length: f64,
    pub vehicle_cars: Vec<VehicleCar>,
    pub max_vehicles: i64,
    pub delayed_vehicle_speed_increase_pct: i64,
    pub delayed_vehicle_reduce_dwell_pct: i64,
    pub early_vehicle_increase_dwell: bool,
    pub max_manual_speed: f64,
    pub manual_to_automatic_time: i64,
    pub acceleration: f64,
    pub deceleration: f64,
    pub path_siding_to_main: Vec<PathData>,
    pub path_main_to_siding: Vec<PathData>,
    pub vehicles: Vec<VehicleRecord>,
    #[serde(skip)]
    pub depot_idx: Option<usize>,
    #[serde(skip)]
    pub rail_idx: Option<usize>,
}

impl Siding {
    #[inline]
    pub fn mid_position(&self) -> Position {
        self.position1.mid(self.position2)
    }

    #[inline]
    pub fn is_manual(&self) -> bool {
        self.max_vehicles < 0
    }

    #[inline]
    pub fn is_unlimited(&self) -> bool {
        self.max_vehicles == 0
    }

    #[inline]
    pub fn effective_max_vehicles(&self) -> i64 {
        if self.is_manual() {
            1
        } else {
            self.max_vehicles
        }
    }

    #[inline]
    pub fn contains_pos(&self, pos: Position) -> bool {
        self.position1 == pos || self.position2 == pos
    }

    #[inline]
    pub fn other_pos(&self, pos: Position) -> Position {
        if pos == self.position1 {
            self.position2
        } else {
            self.position1
        }
    }

    pub fn decode_msgpack(buf: &[u8]) -> Result<Self> {
        let mut r = MsgPackReader::new(buf);
        let len = r.read_map_len()?;
        let mut s = Self {
            id: 0,
            transport_mode: TransportMode::Train,
            name: String::new(),
            color: 0,
            position1: Position::default(),
            position2: Position::default(),
            rail_length: 0.0,
            vehicle_cars: Vec::new(),
            max_vehicles: 0,
            delayed_vehicle_speed_increase_pct: 0,
            delayed_vehicle_reduce_dwell_pct: 0,
            early_vehicle_increase_dwell: false,
            max_manual_speed: 0.0,
            manual_to_automatic_time: 0,
            acceleration: ACCELERATION_DEFAULT,
            deceleration: ACCELERATION_DEFAULT,
            path_siding_to_main: Vec::new(),
            path_main_to_siding: Vec::new(),
            vehicles: Vec::new(),
            depot_idx: None,
            rail_idx: None,
        };
        for _ in 0..len {
            match r.read_str()? {
                "id" => s.id = r.read_i64()?,
                "transportMode" | "transport_mode" => {
                    s.transport_mode = TransportMode::from_name(r.read_str()?)
                }
                "name" => s.name = r.read_string_lossy()?,
                "color" => s.color = r.read_i64()?,
                "position1" => s.position1 = decode_position(&mut r)?,
                "position2" => s.position2 = decode_position(&mut r)?,
                "pos_1" => s.position1 = Position::from_packed_long(r.read_i64()?),
                "pos_2" => s.position2 = Position::from_packed_long(r.read_i64()?),
                "railLength" | "rail_length" => s.rail_length = r.read_f64()?,
                "vehicleCars" => {
                    let n = r.read_array_len()?;
                    s.vehicle_cars.reserve(n);
                    for _ in 0..n {
                        s.vehicle_cars.push(VehicleCar::decode_msgpack(&mut r)?);
                    }
                }
                "maxVehicles" => s.max_vehicles = r.read_i64()?,
                "delayedVehicleSpeedIncreasePercentage" => {
                    s.delayed_vehicle_speed_increase_pct = r.read_i64()?
                }
                "delayedVehicleReduceDwellTimePercentage" => {
                    s.delayed_vehicle_reduce_dwell_pct = r.read_i64()?
                }
                "earlyVehicleIncreaseDwellTime" => s.early_vehicle_increase_dwell = r.read_bool()?,
                "maxManualSpeed" => s.max_manual_speed = r.read_f64()?,
                "manualToAutomaticTime" => s.manual_to_automatic_time = r.read_i64()?,
                "acceleration" => s.acceleration = r.read_f64()?,
                "deceleration" => s.deceleration = r.read_f64()?,
                "acceleration_constant" => {
                    let a = r.read_f64()? / 2500.0;
                    s.acceleration = a;
                    s.deceleration = a;
                }
                "pathSidingToMainRoute" => {
                    let n = r.read_array_len()?;
                    s.path_siding_to_main.reserve(n);
                    for _ in 0..n {
                        s.path_siding_to_main.push(PathData::decode_msgpack(&mut r)?);
                    }
                }
                "pathMainRouteToSiding" => {
                    let n = r.read_array_len()?;
                    s.path_main_to_siding.reserve(n);
                    for _ in 0..n {
                        s.path_main_to_siding.push(PathData::decode_msgpack(&mut r)?);
                    }
                }
                "vehicles" => {
                    let n = r.read_array_len()?;
                    s.vehicles.reserve(n);
                    for _ in 0..n {
                        s.vehicles.push(VehicleRecord::decode_msgpack(&mut r)?);
                    }
                }
                _ => r.skip_value()?,
            }
        }
        s.acceleration = if s.transport_mode.continuous_movement() {
            MAX_ACCELERATION
        } else {
            round_acceleration(s.acceleration)
        };
        s.deceleration = if s.transport_mode.continuous_movement() {
            MAX_ACCELERATION
        } else {
            round_acceleration(s.deceleration)
        };
        Ok(s)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiftFloor {
    pub position: Position,
    pub number: String,
    pub description: String,
}

impl LiftFloor {
    pub fn decode_msgpack(r: &mut MsgPackReader<'_>) -> Result<Self> {
        let len = r.read_map_len()?;
        let mut lf = Self {
            position: Position::default(),
            number: String::new(),
            description: String::new(),
        };
        for _ in 0..len {
            match r.read_str()? {
                "position" => lf.position = decode_position(r)?,
                "number" => lf.number = r.read_string_lossy()?,
                "description" => lf.description = r.read_string_lossy()?,
                _ => r.skip_value()?,
            }
        }
        Ok(lf)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiftInstruction {
    pub floor: i64,
    pub direction: LiftDirection,
}

impl LiftInstruction {
    pub fn decode_msgpack(r: &mut MsgPackReader<'_>) -> Result<Self> {
        let len = r.read_map_len()?;
        let mut floor = 0i64;
        let mut direction = LiftDirection::None;
        for _ in 0..len {
            match r.read_str()? {
                "floor" => floor = r.read_i64()?,
                "direction" => direction = LiftDirection::from_name(r.read_str()?),
                _ => r.skip_value()?,
            }
        }
        Ok(Self { floor, direction })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lift {
    pub id: i64,
    pub transport_mode: TransportMode,
    pub name: String,
    pub color: i64,
    pub height: f64,
    pub width: f64,
    pub depth: f64,
    pub offset_x: f64,
    pub offset_y: f64,
    pub offset_z: f64,
    pub is_double_sided: bool,
    pub style: String,
    pub angle: Angle,
    pub rail_progress: f64,
    pub speed: f64,
    pub stopping_cool_down: i64,
    pub floors: Vec<LiftFloor>,
    pub instructions: Vec<LiftInstruction>,
    #[serde(skip)]
    pub distances: Vec<i64>,
}

impl Lift {
    pub fn is_valid(&self) -> bool {
        !self.floors.is_empty()
    }

    pub fn recompute_distances(&mut self) {
        self.distances.clear();
        let mut dist = 0i64;
        for i in 0..self.floors.len() {
            if i == 0 {
                self.distances.push(0);
            } else {
                dist += self.floors[i]
                    .position
                    .manhattan_distance(self.floors[i - 1].position);
                self.distances.push(dist);
            }
        }
    }

    pub fn tick(&mut self, millis_elapsed: i64) {
        const MAX_SPEED: f64 = 10.0 / 1000.0;
        const DOOR_OPEN_TIME: i64 = 2000;
        const DOOR_MOVE_TIME: i64 = 1600;
        const DOOR_DELAY: i64 = 500;
        const STOPPING_TIME: i64 = DOOR_MOVE_TIME * 2 + DOOR_OPEN_TIME + DOOR_DELAY;

        if self.stopping_cool_down > 0 {
            self.stopping_cool_down = (self.stopping_cool_down - millis_elapsed).max(0);
        } else {
            let dt = millis_elapsed as f64;
            if self.instructions.is_empty() {
                let sgn = if self.speed > 0.0 {
                    1.0
                } else if self.speed < 0.0 {
                    -1.0
                } else {
                    0.0
                };
                self.speed = (self.speed.abs() - ACCELERATION_DEFAULT * dt).max(0.0) * sgn;
            } else {
                let floor_idx = self.instructions[0].floor;
                let next_progress = self.get_progress(floor_idx) as f64;
                let diff = next_progress - self.rail_progress;
                let diff_sgn = if diff > 0.0 {
                    1.0
                } else if diff < 0.0 {
                    -1.0
                } else {
                    0.0
                };
                let speed_sgn = if self.speed > 0.0 {
                    1.0
                } else if self.speed < 0.0 {
                    -1.0
                } else {
                    0.0
                };

                if self.speed * self.speed / 2.0 / ACCELERATION_DEFAULT > diff.abs() {
                    self.speed =
                        (self.speed.abs() - ACCELERATION_DEFAULT * dt).max(ACCELERATION_DEFAULT)
                            * speed_sgn;
                } else {
                    self.speed = clamp_safe_f64(
                        self.speed + ACCELERATION_DEFAULT * dt * diff_sgn,
                        -MAX_SPEED,
                        MAX_SPEED,
                    );
                }

                if (self.rail_progress - next_progress).abs() <= (self.speed * dt).abs() {
                    self.rail_progress = next_progress;
                    self.speed = 0.0;
                    self.instructions.remove(0);
                    self.stopping_cool_down = STOPPING_TIME;
                }
            }
            let max_prog = self.get_progress(i64::MAX) as f64;
            self.rail_progress = clamp_safe_f64(self.rail_progress + self.speed * dt, 0.0, max_prog);
        }
    }

    #[inline]
    fn get_progress(&self, floor: i64) -> i64 {
        if self.distances.is_empty() {
            0
        } else {
            let idx = floor.clamp(0, (self.distances.len() - 1) as i64) as usize;
            self.distances[idx]
        }
    }

    pub fn decode_msgpack(buf: &[u8]) -> Result<Self> {
        let mut r = MsgPackReader::new(buf);
        let len = r.read_map_len()?;
        let mut l = Self {
            id: 0,
            transport_mode: TransportMode::Train,
            name: String::new(),
            color: 0,
            height: 0.0,
            width: 0.0,
            depth: 0.0,
            offset_x: 0.0,
            offset_y: 0.0,
            offset_z: 0.0,
            is_double_sided: false,
            style: String::new(),
            angle: Angle::E,
            rail_progress: 0.0,
            speed: 0.0,
            stopping_cool_down: 0,
            floors: Vec::new(),
            instructions: Vec::new(),
            distances: Vec::new(),
        };
        for _ in 0..len {
            match r.read_str()? {
                "id" => l.id = r.read_i64()?,
                "transportMode" | "transport_mode" => {
                    l.transport_mode = TransportMode::from_name(r.read_str()?)
                }
                "name" => l.name = r.read_string_lossy()?,
                "color" => l.color = r.read_i64()?,
                "height" => l.height = r.read_f64()?,
                "lift_height" => l.height = r.read_i64()? as f64 / 2.0,
                "width" => l.width = r.read_f64()?,
                "lift_width" => l.width = r.read_i64()? as f64,
                "depth" => l.depth = r.read_f64()?,
                "lift_depth" => l.depth = r.read_i64()? as f64,
                "offsetX" => l.offset_x = r.read_f64()?,
                "lift_offset_x" => l.offset_x = r.read_i64()? as f64 / 2.0,
                "offsetY" => l.offset_y = r.read_f64()?,
                "lift_offset_y" => l.offset_y = r.read_i64()? as f64,
                "offsetZ" => l.offset_z = r.read_f64()?,
                "lift_offset_z" => l.offset_z = r.read_i64()? as f64 / 2.0,
                "isDoubleSided" | "is_double_sided" => l.is_double_sided = r.read_bool()?,
                "style" | "lift_style" => l.style = r.read_string_lossy()?,
                "angle" => l.angle = Angle::from_name(r.read_str()?),
                "facing" => l.angle = Angle::from_angle(r.read_i64()? as f32 - 90.0),
                "railProgress" => l.rail_progress = r.read_f64()?,
                "speed" => l.speed = r.read_f64()?,
                "stoppingCoolDown" => l.stopping_cool_down = r.read_i64()?,
                "floors" => {
                    let n = r.read_array_len()?;
                    l.floors.reserve(n);
                    for _ in 0..n {
                        if r.is_map_next() {
                            l.floors.push(LiftFloor::decode_msgpack(&mut r)?);
                        } else {
                            let packed = r.read_i64()?;
                            l.floors.push(LiftFloor {
                                position: Position::from_packed_long(packed),
                                number: String::new(),
                                description: String::new(),
                            });
                        }
                    }
                }
                "instructions" => {
                    let n = r.read_array_len()?;
                    l.instructions.reserve(n);
                    for _ in 0..n {
                        l.instructions.push(LiftInstruction::decode_msgpack(&mut r)?);
                    }
                }
                _ => r.skip_value()?,
            }
        }
        l.recompute_distances();
        Ok(l)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Settings {
    pub last_simulation_millis: i64,
}

impl Settings {
    /// Milliseconds in one real-world day (`86,400,000 ms`), matching Java `Settings.getLastSimulationMillis()`.
    pub const MILLIS_PER_DAY: i64 = 86_400_000;

    /// Aligns saved `last_simulation_millis` to the current real-world day at reference Unix epoch
    /// timestamp `now_millis`, matching `org.mtr.core.data.Settings.getLastSimulationMillis()` bytecode:
    /// `if saved == 0 { now } else { now - (now - saved) % 86_400_000 }`.
    #[inline]
    pub fn aligned_last_simulation_millis(&self, now_millis: i64) -> i64 {
        if self.last_simulation_millis == 0 {
            now_millis
        } else {
            now_millis - (now_millis - self.last_simulation_millis) % Self::MILLIS_PER_DAY
        }
    }

    /// Wall-clock variant using `SystemTime::now()`, identical to Java `Settings.getLastSimulationMillis()`.
    #[inline]
    pub fn get_last_simulation_millis(&self) -> i64 {
        let now_millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(self.last_simulation_millis);
        self.aligned_last_simulation_millis(now_millis)
    }

    pub fn decode_msgpack(buf: &[u8]) -> Result<Self> {
        let mut r = MsgPackReader::new(buf);
        let len = r.read_map_len()?;
        let mut last_simulation_millis = 0i64;
        for _ in 0..len {
            match r.read_str()? {
                "lastSimulationMillis" | "last_simulation_millis" => {
                    last_simulation_millis = r.read_i64()?
                }
                _ => r.skip_value()?,
            }
        }
        Ok(Self {
            last_simulation_millis,
        })
    }
}

/// Optional legacy/custom signal block file (for worlds with `signal-blocks/` files).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalBlockFile {
    pub id: String,
    pub color: i64,
    pub positions: Vec<(Position, Position)>,
}

impl SignalBlockFile {
    pub fn decode_msgpack(id: String, buf: &[u8]) -> Result<Self> {
        let mut r = MsgPackReader::new(buf);
        let len = r.read_map_len()?;
        let mut color = 0i64;
        let positions = Vec::new();
        for _ in 0..len {
            match r.read_str()? {
                "color" => color = r.read_i64()?,
                _ => r.skip_value()?,
            }
        }
        Ok(Self {
            id,
            color,
            positions,
        })
    }
}

/// Helper to check whether bytes look like JSON text rather than raw MessagePack.
#[inline]
pub fn looks_like_json(buf: &[u8]) -> bool {
    let trimmed = buf
        .iter()
        .copied()
        .find(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
    trimmed == Some(b'{')
}

/// Convenience wrapper returning a descriptive `DecodeError` on empty files.
#[inline]
pub fn ensure_non_empty(buf: &[u8]) -> Result<()> {
    if buf.is_empty() {
        Err(DecodeError::UnexpectedEof(0))
    } else {
        Ok(())
    }
}
