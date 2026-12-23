//! Semantic binding layer (`SignageRegistry`, `WorldSignBinding`, `ResolvedSignBoard`) connecting
//! extracted Minecraft 1.20.1 signage BlockEntities directly to live `frankrail-tsc` stations,
//! platforms, routes, interchanges, exits, and real-time vehicle arrivals.

use crate::icons::IconPack;
use crate::nbt_extract::{
    BlockHalf, CardinalFacing, DestinationSignNbt, ExitBoardNbt, PidsNbt, PidsVariant,
    RailwaySignNbt, RouteSignNbt, SignageBlockEntity, StationNameSignNbt,
    StationNameStyle,
};
use ahash::{AHashMap, AHashSet};
use frankrail_tsc::model::{PathData, Platform, Route, Station};
use frankrail_tsc::types::{binary_search_conditional, Position};
use frankrail_tsc::{Simulator, SpatialIndex, WorldData};
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};

/// Canonical deduplication key for a resolved sign board texture tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BoardKey(pub u64);

/// High-level visual signage category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SignBoardKind {
    RailwaySign,
    RouteMap,
    DestinationSign,
    Pids,
    StationName,
    ExitBoard,
    RoadSign,
}

/// Cleanly parsed bilingual label (`中文` primary + `English` secondary).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct BilingualText {
    pub primary: String,
    pub secondary: String,
}

impl BilingualText {
    /// Parse MTR's `"中文|English||InternalSuffix"` syntax cleanly.
    pub fn from_mtr(raw: &str) -> Self {
        let cleaned = raw.split("||").next().unwrap_or(raw).trim();
        if cleaned.is_empty() {
            return Self::default();
        }
        let parts: Vec<&str> = cleaned
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        match parts.len() {
            0 => Self::default(),
            1 => {
                // Handle single-line strings like "第一城、第二城. To City One, City Two" or "出口 A 都會城"
                Self {
                    primary: parts[0].to_owned(),
                    secondary: String::new(),
                }
            }
            _ => Self {
                primary: parts[0].to_owned(),
                secondary: parts[1].to_owned(),
            },
        }
    }

    pub fn is_empty(&self) -> bool {
        self.primary.is_empty() && self.secondary.is_empty()
    }

    /// Single-line joined representation (`"中文 | English"` or just primary).
    pub fn joined(&self) -> String {
        if self.secondary.is_empty() {
            self.primary.clone()
        } else if self.primary.is_empty() {
            self.secondary.clone()
        } else {
            format!("{} | {}", self.primary, self.secondary)
        }
    }
}

/// Per-world-position binding from a physical block `(x, y, z)` to its deduplicated board tile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldSignBinding {
    pub pos: [i32; 3],
    pub facing: CardinalFacing,
    pub half: BlockHalf,
    pub block_id: String,
    pub kind: SignBoardKind,
    pub board_key: BoardKey,
    pub world_width_blocks: f32,
    pub world_height_blocks: f32,
    /// True when this sign's tile updates dynamically as `frankrail-tsc` vehicles tick.
    pub is_dynamic: bool,
    /// Containing or nearest MTR `Station` index in `WorldData::stations`.
    pub station_idx: Option<usize>,
    /// Bound `Platform` IDs (explicit NBT IDs or spatially resolved nearest platform).
    pub bound_platform_ids: Vec<i64>,
}

// ---------------------------------------------------------------------------
// Type A: Resolved MTR Railway Sign
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedLineBadge {
    pub color_rgb: [u8; 3],
    pub name: BilingualText,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedPlatformBadge {
    pub platform_name: String,
    pub color_rgb: [u8; 3],
    pub destination: BilingualText,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedExitBadge {
    pub code: String,
    pub destinations: Vec<BilingualText>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedStationBadge {
    pub color_rgb: [u8; 3],
    pub name: BilingualText,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RailwaySignItemKind {
    Icon {
        texture_key: String,
        flip_x: bool,
        small: bool,
        label: Option<BilingualText>,
        flip_text: bool,
    },
    Lines {
        lines: Vec<ResolvedLineBadge>,
        align_right: bool,
    },
    Platforms {
        platforms: Vec<ResolvedPlatformBadge>,
        align_right: bool,
    },
    Exits {
        exits: Vec<ResolvedExitBadge>,
        align_right: bool,
    },
    Stations {
        stations: Vec<ResolvedStationBadge>,
        align_right: bool,
    },
    FreeText {
        text: BilingualText,
        align_right: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RailwaySignSpan {
    /// Start slot index (`0..slot_count`).
    pub start_slot: u8,
    /// Number of horizontal slots covered (`1..=slot_count`).
    pub span_slots: u8,
    pub kind: RailwaySignItemKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedRailwaySign {
    pub slot_count: u8,
    pub block_width: u8,
    pub background_rgb: [u8; 3],
    pub spans: Vec<RailwaySignSpan>,
    pub station_name_hint: BilingualText,
}

// ---------------------------------------------------------------------------
// Type B: Resolved MTR Route Map (standing / wall metal / light)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RouteStopState {
    Past,
    Current,
    Upcoming,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RouteStopNode {
    pub station_name: BilingualText,
    pub state: RouteStopState,
    /// Up to 4 connecting interchange line colors `[R, G, B]` at this station.
    pub interchange_colors: Vec<[u8; 3]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedRouteStrip {
    pub route_name: BilingualText,
    pub route_color: [u8; 3],
    pub destination: BilingualText,
    pub stops: Vec<RouteStopNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedRouteMap {
    pub light_style: bool,
    pub platform_name: String,
    pub platform_color: [u8; 3],
    pub station_name: BilingualText,
    pub custom_header: BilingualText,
    pub strips: Vec<ResolvedRouteStrip>,
}

// ---------------------------------------------------------------------------
// Type C: Resolved Destination Station Sign
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DestinationEntry {
    pub station_name: BilingualText,
    pub station_color: [u8; 3],
    pub route_colors: Vec<[u8; 3]>,
    pub eta_seconds: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedDestinationSign {
    pub header: BilingualText,
    pub source_station: BilingualText,
    pub style: String,
    pub show_eta: bool,
    pub destinations: Vec<DestinationEntry>,
}

// ---------------------------------------------------------------------------
// Type D: Resolved Live MTR / JCM PIDS Board
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PidsTheme {
    MtrClassicDark,
    MtrHsrSingleArrival,
    JcmRvLcd,
    JcmLcd,
    JcmPids1a,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LiveArrivalRow {
    pub route_name: BilingualText,
    pub destination: BilingualText,
    pub route_color: [u8; 3],
    pub platform_name: String,
    pub eta_seconds: u32,
    pub car_count: u8,
    pub is_arriving: bool,
    pub is_live: bool,
}

impl LiveArrivalRow {
    /// Display-quantized ETA bucket matching authentic MTR/JCM PIDS behavior:
    /// exact seconds when `< 60s` (or arriving), whole minutes when `>= 60s`.
    #[inline]
    pub fn display_eta_bucket(&self) -> u32 {
        if !self.is_live {
            u32::MAX
        } else if self.is_arriving || self.eta_seconds <= 10 {
            0
        } else if self.eta_seconds < 60 {
            self.eta_seconds
        } else {
            // Distinct bucket above 60 representing whole minutes
            1000 + (self.eta_seconds / 60)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedPidsBoard {
    pub theme: PidsTheme,
    pub max_rows: u8,
    pub station_name: BilingualText,
    pub platform_name: String,
    pub primary_color: [u8; 3],
    pub bound_platform_ids: Vec<i64>,
    pub hide_platform_number: bool,
    pub display_page: i32,
    pub custom_messages: Vec<String>,
    pub hide_arrival: Vec<bool>,
    pub arrivals: Vec<LiveArrivalRow>,
}

impl ResolvedPidsBoard {
    /// Fast 64-bit fingerprint of the *visually displayed* dynamic state (quantized ETA buckets
    /// so unchanged minute-level arrivals never trigger redundant tile re-rasterization).
    pub fn dynamic_fingerprint(&self, clock_bucket_sec: u64) -> u64 {
        let mut h = ahash::AHasher::default();
        self.theme.hash(&mut h);
        self.max_rows.hash(&mut h);
        self.station_name.hash(&mut h);
        self.platform_name.hash(&mut h);
        self.primary_color.hash(&mut h);
        self.hide_platform_number.hash(&mut h);
        self.display_page.hash(&mut h);
        self.custom_messages.hash(&mut h);
        self.hide_arrival.hash(&mut h);
        for arr in &self.arrivals {
            arr.route_name.hash(&mut h);
            arr.destination.hash(&mut h);
            arr.route_color.hash(&mut h);
            arr.platform_name.hash(&mut h);
            arr.car_count.hash(&mut h);
            arr.is_live.hash(&mut h);
            arr.display_eta_bucket().hash(&mut h);
        }
        clock_bucket_sec.hash(&mut h);
        h.finish()
    }
}

// ---------------------------------------------------------------------------
// Types E, F, G: Station Name, Exit Board, Road Sign
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedStationName {
    pub style: StationNameStyle,
    pub station_name: BilingualText,
    pub station_color: [u8; 3],
    pub metal: bool,
    pub color_index: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedExitBoard {
    pub header: BilingualText,
    pub show_header: bool,
    pub station_name: BilingualText,
    pub exits: Vec<ResolvedExitBadge>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedRoadSign {
    pub template: String,
    pub alignment: i32,
    pub texture_index: i32,
    pub lines: Vec<String>,
}

/// Unified deduplicated resolved sign board ready for rasterization.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResolvedSignBoard {
    RailwaySign(ResolvedRailwaySign),
    RouteMap(ResolvedRouteMap),
    DestinationSign(ResolvedDestinationSign),
    Pids(ResolvedPidsBoard),
    StationName(ResolvedStationName),
    ExitBoard(ResolvedExitBoard),
    RoadSign(ResolvedRoadSign),
}

impl ResolvedSignBoard {
    pub fn kind(&self) -> SignBoardKind {
        match self {
            Self::RailwaySign(_) => SignBoardKind::RailwaySign,
            Self::RouteMap(_) => SignBoardKind::RouteMap,
            Self::DestinationSign(_) => SignBoardKind::DestinationSign,
            Self::Pids(_) => SignBoardKind::Pids,
            Self::StationName(_) => SignBoardKind::StationName,
            Self::ExitBoard(_) => SignBoardKind::ExitBoard,
            Self::RoadSign(_) => SignBoardKind::RoadSign,
        }
    }

    pub fn is_dynamic(&self) -> bool {
        matches!(self, Self::Pids(_))
            || matches!(self, Self::DestinationSign(d) if d.show_eta)
    }

    pub fn compute_key(&self) -> BoardKey {
        let mut h = ahash::AHasher::default();
        self.hash(&mut h);
        BoardKey(h.finish())
    }
}

/// Summary metrics for `SignageRegistry`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RegistryStats {
    pub total_world_bindings: usize,
    pub bound_to_station: usize,
    pub bound_to_platform: usize,
    pub unique_boards_total: usize,
    pub unique_railway_signs: usize,
    pub unique_route_maps: usize,
    pub unique_destination_signs: usize,
    pub unique_pids_boards: usize,
    pub unique_station_names: usize,
    pub unique_exit_boards: usize,
    pub unique_road_signs: usize,
    pub watched_platforms: usize,
}

/// Complete registry mapping every world signage BlockEntity to its resolved deduplicated board
/// and keeping live PIDS arrivals synchronized with `frankrail_tsc::Simulator`.
pub struct SignageRegistry {
    pub bindings: Vec<WorldSignBinding>,
    pub pos_to_binding: AHashMap<[i32; 3], usize>,
    pub boards: AHashMap<BoardKey, ResolvedSignBoard>,
    pub board_order: Vec<BoardKey>,
    pub dynamic_board_keys: Vec<BoardKey>,
    /// Set of platform IDs watched by at least one live PIDS board.
    watched_platforms: AHashSet<i64>,
    /// Cached fallback schedule info per watched platform (when no vehicle is currently en-route).
    platform_defaults: AHashMap<i64, LiveArrivalRow>,
    pub stats: RegistryStats,
}

impl SignageRegistry {
    /// Build a complete `SignageRegistry` by binding extracted chunk BlockEntities against
    /// live `frankrail-tsc` `WorldData`, `SpatialIndex`, and loaded `IconPack`.
    pub fn build(
        entities: Vec<SignageBlockEntity>,
        world: &WorldData,
        spatial: &SpatialIndex,
        icons: &IconPack,
    ) -> Self {
        let ctx = BindingContext::new(world, spatial, icons);
        let mut bindings = Vec::with_capacity(entities.len());
        let mut pos_to_binding = AHashMap::with_capacity(entities.len());
        let mut boards: AHashMap<BoardKey, ResolvedSignBoard> = AHashMap::new();
        let mut board_order = Vec::new();
        let mut dynamic_board_keys = Vec::new();
        let mut watched_platforms = AHashSet::new();
        let mut stats = RegistryStats::default();

        for ent in &entities {
            let pos = ent.pos();
            let station_idx = ctx.find_station_for_pos(pos);

            let (board, world_w, world_h, half, block_id, bound_plats) = match ent {
                SignageBlockEntity::RailwaySign(rs) => {
                    let resolved = ctx.resolve_railway_sign(rs, station_idx);
                    (
                        ResolvedSignBoard::RailwaySign(resolved),
                        rs.face_width_blocks,
                        0.55,
                        BlockHalf::Single,
                        rs.block_id.clone(),
                        Vec::new(),
                    )
                }
                SignageBlockEntity::RouteSign(rs) => {
                    let (resolved, pids) = ctx.resolve_route_map(rs, station_idx);
                    (
                        ResolvedSignBoard::RouteMap(resolved),
                        1.0,
                        1.9,
                        rs.half,
                        rs.block_id.clone(),
                        pids,
                    )
                }
                SignageBlockEntity::DestinationSign(ds) => {
                    let resolved = ctx.resolve_destination_sign(ds, station_idx);
                    (
                        ResolvedSignBoard::DestinationSign(resolved),
                        (ds.width.max(1) as f32).min(6.0),
                        (ds.height.max(1) as f32).min(4.0),
                        BlockHalf::Single,
                        ds.block_id.clone(),
                        Vec::new(),
                    )
                }
                SignageBlockEntity::Pids(p) => {
                    let (resolved, pids) = ctx.resolve_pids(p, station_idx);
                    let (w, h) = p.variant.world_size_blocks();
                    for &pid in &pids {
                        watched_platforms.insert(pid);
                    }
                    (
                        ResolvedSignBoard::Pids(resolved),
                        w,
                        h,
                        p.half,
                        p.block_id.clone(),
                        pids,
                    )
                }
                SignageBlockEntity::StationName(sn) => {
                    let resolved = ctx.resolve_station_name(sn, station_idx);
                    let h = match sn.style {
                        StationNameStyle::Entrance
                        | StationNameStyle::Wall
                        | StationNameStyle::WallGray => 0.75,
                        _ => 2.0,
                    };
                    (
                        ResolvedSignBoard::StationName(resolved),
                        1.8,
                        h,
                        sn.half,
                        sn.block_id.clone(),
                        Vec::new(),
                    )
                }
                SignageBlockEntity::ExitBoard(eb) => {
                    let resolved = ctx.resolve_exit_board(eb, station_idx);
                    (
                        ResolvedSignBoard::ExitBoard(resolved),
                        (eb.board_width.max(1) as f32).min(6.0),
                        (eb.board_height.max(1) as f32).min(4.0),
                        BlockHalf::Single,
                        "mtrsignage:exit_board".to_owned(),
                        Vec::new(),
                    )
                }
                SignageBlockEntity::RoadSign(rs) => {
                    let resolved = ResolvedRoadSign {
                        template: rs.template.clone(),
                        alignment: rs.alignment,
                        texture_index: rs.texture_index,
                        lines: rs.texts.clone(),
                    };
                    (
                        ResolvedSignBoard::RoadSign(resolved),
                        3.5,
                        2.5,
                        BlockHalf::Single,
                        "clicksigns:road_sign".to_owned(),
                        Vec::new(),
                    )
                }
            };

            let kind = board.kind();
            let is_dynamic = board.is_dynamic();
            let key = board.compute_key();

            if !boards.contains_key(&key) {
                match kind {
                    SignBoardKind::RailwaySign => stats.unique_railway_signs += 1,
                    SignBoardKind::RouteMap => stats.unique_route_maps += 1,
                    SignBoardKind::DestinationSign => stats.unique_destination_signs += 1,
                    SignBoardKind::Pids => stats.unique_pids_boards += 1,
                    SignBoardKind::StationName => stats.unique_station_names += 1,
                    SignBoardKind::ExitBoard => stats.unique_exit_boards += 1,
                    SignBoardKind::RoadSign => stats.unique_road_signs += 1,
                }
                board_order.push(key);
                if is_dynamic {
                    dynamic_board_keys.push(key);
                }
                boards.insert(key, board);
            }

            if station_idx.is_some() {
                stats.bound_to_station += 1;
            }
            if !bound_plats.is_empty() {
                stats.bound_to_platform += 1;
            }

            let idx = bindings.len();
            pos_to_binding.insert(pos, idx);
            bindings.push(WorldSignBinding {
                pos,
                facing: ent.facing(),
                half,
                block_id,
                kind,
                board_key: key,
                world_width_blocks: world_w,
                world_height_blocks: world_h,
                is_dynamic,
                station_idx,
                bound_platform_ids: bound_plats,
            });
        }

        let mut platform_defaults = AHashMap::with_capacity(watched_platforms.len());
        for &pid in &watched_platforms {
            if let Some(def) = ctx.default_arrival_for_platform(pid) {
                platform_defaults.insert(pid, def);
            }
        }

        stats.total_world_bindings = bindings.len();
        stats.unique_boards_total = boards.len();
        stats.watched_platforms = watched_platforms.len();

        Self {
            bindings,
            pos_to_binding,
            boards,
            board_order,
            dynamic_board_keys,
            watched_platforms,
            platform_defaults,
            stats,
        }
    }

    /// Look up the world binding at block coordinates `(x, y, z)`.
    pub fn binding_at(&self, pos: [i32; 3]) -> Option<&WorldSignBinding> {
        self.pos_to_binding
            .get(&pos)
            .and_then(|&idx| self.bindings.get(idx))
    }

    /// Recompute real-time arrivals directly from `frankrail_tsc::Simulator` for every watched
    /// platform, update all dynamic PIDS boards, and return the `BoardKey`s whose content changed.
    pub fn refresh_live_arrivals(&mut self, sim: &Simulator) -> Vec<BoardKey> {
        let mut live_by_platform: AHashMap<i64, Vec<LiveArrivalRow>> =
            AHashMap::with_capacity(self.watched_platforms.len());

        for siding in &sim.sidings {
            if siding.vehicles.is_empty() || siding.path.is_empty() {
                continue;
            }
            let model_siding = &sim.world.sidings[siding.siding_idx];
            let car_count = model_siding.vehicle_cars.len().clamp(1, 24) as u8;
            let depot_route_indices: &[usize] = siding
                .depot_idx
                .and_then(|di| sim.world.depot_routes.get(di))
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            for v in &siding.vehicles {
                if !v.is_on_route(siding.default_position) {
                    continue;
                }
                let start_idx = binary_search_conditional(&siding.path, |pd: &PathData| {
                    v.rail_progress >= pd.start_distance
                })
                .unwrap_or(0);

                // Smooth segment-based travel time estimate (avoids wild ETA jitter while accelerating/stopping)
                let cur_speed_mps = (v.speed * 1000.0).max(8.0);
                let mut accum_time_s = 0.0f64;
                let mut cursor_dist = v.rail_progress;

                for (step_offset, pd) in siding.path[start_idx..].iter().enumerate() {
                    let seg_len = (pd.end_distance - cursor_dist).max(0.0);
                    let seg_spd = if step_offset == 0 {
                        cur_speed_mps.max(pd.speed_limit_m_per_ms() * 650.0)
                    } else {
                        (pd.speed_limit_m_per_ms() * 820.0).clamp(12.0, 75.0)
                    };
                    accum_time_s += seg_len / seg_spd;
                    cursor_dist = pd.end_distance;

                    let pid = pd.saved_rail_base_id;
                    if pid != 0 && self.watched_platforms.contains(&pid) {
                        let rem_dist = (pd.end_distance - v.rail_progress).max(0.0);
                        let is_arriving = rem_dist < 2.0 && v.speed < 0.001;
                        let eta_s = if is_arriving {
                            0
                        } else {
                            accum_time_s.round() as u32
                        };

                        if eta_s <= 3600 {
                            let (rname, dest, color, pname) =
                                resolve_vehicle_platform_info(&sim.world, depot_route_indices, pid);
                            let entry = live_by_platform.entry(pid).or_default();
                            entry.push(LiveArrivalRow {
                                route_name: rname,
                                destination: dest,
                                route_color: color,
                                platform_name: pname,
                                eta_seconds: eta_s,
                                car_count,
                                is_arriving,
                                is_live: true,
                            });
                        }
                    }
                    if step_offset > 0 && pd.dwell_time > 100 {
                        accum_time_s += (pd.dwell_time as f64 / 1000.0).min(45.0);
                    }
                }
            }
        }

        for list in live_by_platform.values_mut() {
            list.sort_by_key(|a| a.eta_seconds);
            list.truncate(4);
        }

        let mut changed = Vec::new();
        for &key in &self.dynamic_board_keys {
            let Some(ResolvedSignBoard::Pids(pids)) = self.boards.get_mut(&key) else {
                continue;
            };
            let prev_fp = pids.dynamic_fingerprint(0);
            let mut merged: Vec<LiveArrivalRow> = Vec::new();
            for &pid in &pids.bound_platform_ids {
                if let Some(arrs) = live_by_platform.get(&pid) {
                    merged.extend(arrs.iter().cloned());
                }
            }
            merged.sort_by_key(|a| a.eta_seconds);
            merged.truncate((pids.max_rows as usize).max(2));

            if merged.is_empty() {
                for &pid in &pids.bound_platform_ids {
                    if let Some(def) = self.platform_defaults.get(&pid) {
                        merged.push(def.clone());
                    }
                }
                merged.truncate((pids.max_rows as usize).max(2));
            }

            pids.arrivals = merged;
            if pids.dynamic_fingerprint(0) != prev_fp {
                changed.push(key);
            }
        }

        changed
    }
}

// ---------------------------------------------------------------------------
// Internal Binding Context & Helpers
// ---------------------------------------------------------------------------

struct BindingContext<'a> {
    world: &'a WorldData,
    spatial: &'a SpatialIndex,
    icons: &'a IconPack,
    routes_by_color: AHashMap<u32, Vec<usize>>,
    station_routes: Vec<Vec<usize>>,
}

impl<'a> BindingContext<'a> {
    fn new(world: &'a WorldData, spatial: &'a SpatialIndex, icons: &'a IconPack) -> Self {
        let mut routes_by_color: AHashMap<u32, Vec<usize>> = AHashMap::new();
        for (ri, r) in world.routes.iter().enumerate() {
            let c24 = (r.color as u32) & 0x00FF_FFFF;
            routes_by_color.entry(c24).or_default().push(ri);
        }

        let mut station_routes = vec![Vec::new(); world.stations.len()];
        for (si, plats) in world.station_platforms.iter().enumerate() {
            let mut seen = AHashSet::new();
            for &pi in plats {
                for &ri in &world.platform_routes[pi] {
                    if seen.insert(ri) {
                        station_routes[si].push(ri);
                    }
                }
            }
        }

        Self {
            world,
            spatial,
            icons,
            routes_by_color,
            station_routes,
        }
    }

    fn find_station_for_pos(&self, pos: [i32; 3]) -> Option<usize> {
        let p = Position::new(pos[0] as i64, pos[1] as i64, pos[2] as i64);
        // 1. Exact station area containment
        for (si, st) in self.world.stations.iter().enumerate() {
            if st.in_area(p, 0.0) {
                return Some(si);
            }
        }
        // 2. Fallback: nearest platform within 32 blocks -> its station
        if let Some(hit) = self.spatial.find_close_platform(p, 32)
            && let Some(&pi) = self.world.platform_id_to_idx.get(&hit.platform_id)
            && let Some(si) = self.world.platforms[pi].station_idx
        {
            return Some(si);
        }
        // 3. Fallback: nearest station box within 24 blocks XZ padding
        let mut best: Option<(i64, usize)> = None;
        for (si, st) in self.world.stations.iter().enumerate() {
            let cx = (st.min_x() + st.max_x()) / 2;
            let cz = (st.min_z() + st.max_z()) / 2;
            if p.x >= st.min_x() - 24
                && p.x <= st.max_x() + 24
                && p.z >= st.min_z() - 24
                && p.z <= st.max_z() + 24
            {
                let d = (p.x - cx).abs() + (p.z - cz).abs();
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, si));
                }
            }
        }
        best.map(|(_, si)| si)
    }

    fn route_for_color(&self, color24: u32, station_idx: Option<usize>) -> Option<&'a Route> {
        // Prefer a non-hidden route passing through this station
        if let Some(si) = station_idx {
            if let Some(&ri) = self.station_routes[si].iter().find(|&&ri| {
                !self.world.routes[ri].hidden
                    && ((self.world.routes[ri].color as u32) & 0x00FF_FFFF) == color24
            }) {
                return Some(&self.world.routes[ri]);
            }
            if let Some(&ri) = self.station_routes[si]
                .iter()
                .find(|&&ri| ((self.world.routes[ri].color as u32) & 0x00FF_FFFF) == color24)
            {
                return Some(&self.world.routes[ri]);
            }
        }
        // Global fallback by color
        let list = self.routes_by_color.get(&color24)?;
        list.iter()
            .copied()
            .find(|&ri| !self.world.routes[ri].hidden)
            .or_else(|| list.first().copied())
            .map(|ri| &self.world.routes[ri])
    }

    fn platform_primary_color_and_dest(&self, pi: usize) -> ([u8; 3], BilingualText) {
        let plat = &self.world.platforms[pi];
        let route_idx = self.world.platform_routes[pi]
            .iter()
            .copied()
            .find(|&ri| !self.world.routes[ri].hidden)
            .or_else(|| self.world.platform_routes[pi].first().copied());
        if let Some(ri) = route_idx {
            let r = &self.world.routes[ri];
            let col = if r.color != 0 {
                rgb_from_i64(r.color)
            } else {
                station_rgb(self.world, plat.station_idx)
            };
            let dest = route_destination_for_platform(self.world, r, plat.id);
            (col, dest)
        } else {
            (
                station_rgb(self.world, plat.station_idx),
                BilingualText::default(),
            )
        }
    }

    fn resolve_railway_sign(
        &self,
        rs: &RailwaySignNbt,
        station_idx: Option<usize>,
    ) -> ResolvedRailwaySign {
        let n = rs.slot_count as usize;
        let mut spans = Vec::new();
        let mut background_rgb = [16u8, 28, 52]; // Classic MTR deep navy

        // Compute MTR slot expansion: text/line/platform/exit/station items expand into adjacent blank slots
        let mut occupied = vec![false; n];
        for i in 0..n {
            if !rs.slots[i].is_empty() || !rs.custom_texts[i].is_empty() {
                occupied[i] = true;
            }
        }

        let mut i = 0;
        while i < n {
            let raw_slot = rs.slots[i].trim();
            let raw_custom = rs.custom_texts[i].trim();
            if raw_slot.is_empty() && raw_custom.is_empty() {
                i += 1;
                continue;
            }

            let align_right = raw_slot.ends_with("_flipped")
                || self
                    .icons
                    .resolve_sign(raw_slot)
                    .is_some_and(|d| d.flip_custom_text);

            let is_expandable = matches!(
                raw_slot,
                "line"
                    | "line_flipped"
                    | "platform"
                    | "platform_flipped"
                    | "exit_letter"
                    | "exit_letter_flipped"
                    | "station"
                    | "station_flipped"
                    | "free_text"
                    | "free_text_flipped"
            ) || !raw_custom.is_empty()
                || self
                    .icons
                    .resolve_sign(raw_slot)
                    .is_some_and(|d| d.custom_text.is_some());

            // Expand into adjacent empty slots (rightward normally, leftward when flipped!)
            let (start_slot, span_slots) = if is_expandable {
                if align_right {
                    let mut left = i;
                    while left > 0 && !occupied[left - 1] {
                        left -= 1;
                        occupied[left] = true;
                    }
                    (left as u8, (i - left + 1) as u8)
                } else {
                    let mut right = i;
                    while right + 1 < n && !occupied[right + 1] {
                        right += 1;
                        occupied[right] = true;
                    }
                    (i as u8, (right - i + 1) as u8)
                }
            } else {
                (i as u8, 1u8)
            };

            let item_kind = match raw_slot {
                "line" | "line_flipped" => {
                    let lines = self.decode_selected_lines(&rs.selected_ids, station_idx);
                    RailwaySignItemKind::Lines { lines, align_right }
                }
                "platform" | "platform_flipped" => {
                    let platforms = self.decode_selected_platforms(&rs.selected_ids);
                    RailwaySignItemKind::Platforms {
                        platforms,
                        align_right,
                    }
                }
                "exit_letter" | "exit_letter_flipped" => {
                    let exits = self.decode_selected_exits(&rs.selected_ids, station_idx);
                    RailwaySignItemKind::Exits { exits, align_right }
                }
                "station" | "station_flipped" => {
                    let stations = self.decode_selected_stations(&rs.selected_ids);
                    RailwaySignItemKind::Stations {
                        stations,
                        align_right,
                    }
                }
                "free_text" | "free_text_flipped" | "" => RailwaySignItemKind::FreeText {
                    text: BilingualText::from_mtr(raw_custom),
                    align_right,
                },
                other => {
                    if let Some(def) = self.icons.resolve_sign(other) {
                        if let Some(bg) = def.background_rgb {
                            background_rgb = bg;
                        }
                        let label = if !raw_custom.is_empty() {
                            Some(BilingualText::from_mtr(raw_custom))
                        } else {
                            def.custom_text.as_deref().map(BilingualText::from_mtr)
                        };
                        RailwaySignItemKind::Icon {
                            texture_key: def.texture_key.clone(),
                            flip_x: def.flip_texture,
                            small: def.small,
                            label,
                            flip_text: def.flip_custom_text,
                        }
                    } else if !raw_custom.is_empty() {
                        RailwaySignItemKind::FreeText {
                            text: BilingualText::from_mtr(raw_custom),
                            align_right,
                        }
                    } else {
                        // Clean fallback text from stripped custom sign name
                        let clean = other
                            .strip_prefix("mtr_custom_sign_")
                            .unwrap_or(other)
                            .trim_end_matches(|c: char| c.is_ascii_digit());
                        RailwaySignItemKind::FreeText {
                            text: BilingualText::from_mtr(clean),
                            align_right,
                        }
                    }
                }
            };

            spans.push(RailwaySignSpan {
                start_slot,
                span_slots,
                kind: item_kind,
            });
            i += 1;
        }

        // Sort spans left-to-right
        spans.sort_by_key(|s| s.start_slot);

        // Only attach station hint on blank boards so identical configured signs deduplicate across stations!
        let station_name_hint = if spans.is_empty() {
            station_idx
                .map(|si| BilingualText::from_mtr(&self.world.stations[si].name))
                .unwrap_or_default()
        } else {
            BilingualText::default()
        };

        ResolvedRailwaySign {
            slot_count: rs.slot_count,
            block_width: rs.block_width,
            background_rgb,
            spans,
            station_name_hint,
        }
    }

    fn decode_selected_lines(
        &self,
        selected_ids: &[i64],
        station_idx: Option<usize>,
    ) -> Vec<ResolvedLineBadge> {
        let mut out = Vec::new();
        let mut seen_colors = AHashSet::new();
        for &id in selected_ids {
            // Route colors in MTR are 24-bit RGB values in [1, 0xFFFFFF]
            if !(1..=0x00FF_FFFF).contains(&id) {
                continue;
            }
            let c24 = id as u32;
            if let Some(route) = self.route_for_color(c24, station_idx) {
                if seen_colors.insert(c24) {
                    out.push(ResolvedLineBadge {
                        color_rgb: rgb_from_u32(c24),
                        name: BilingualText::from_mtr(&route.name),
                    });
                }
            } else if id > 0xFFFF && seen_colors.insert(c24) {
                // High 24-bit color (not a 1..2 byte ASCII exit letter!) with no exact route match
                out.push(ResolvedLineBadge {
                    color_rgb: rgb_from_u32(c24),
                    name: BilingualText::from_mtr("铁路线|Rail Line"),
                });
            }
        }
        out
    }

    fn decode_selected_platforms(&self, selected_ids: &[i64]) -> Vec<ResolvedPlatformBadge> {
        let mut out = Vec::new();
        for &id in selected_ids {
            if let Some(&pi) = self.world.platform_id_to_idx.get(&id) {
                let plat = &self.world.platforms[pi];
                let (color_rgb, destination) = self.platform_primary_color_and_dest(pi);
                out.push(ResolvedPlatformBadge {
                    platform_name: plat.name.clone(),
                    color_rgb,
                    destination,
                });
            }
        }
        out
    }

    fn decode_selected_exits(
        &self,
        selected_ids: &[i64],
        station_idx: Option<usize>,
    ) -> Vec<ResolvedExitBadge> {
        let station_exits = station_idx.map(|si| &self.world.stations[si].exits);
        let mut out = Vec::new();
        let mut seen = AHashSet::new();

        for &id in selected_ids {
            if let Some(code) = decode_exit_letter_id(id) {
                // Skip if this integer is actually a route color (unless station explicitly has this exit)
                let matched_exit = station_exits.and_then(|list| {
                    list.iter()
                        .find(|e| e.name.eq_ignore_ascii_case(&code))
                });
                if matched_exit.is_none()
                    && (1..=0x00FF_FFFF).contains(&id)
                    && self.routes_by_color.contains_key(&(id as u32))
                {
                    continue;
                }
                if seen.insert(code.clone()) {
                    let destinations = matched_exit
                        .map(|e| {
                            e.destinations
                                .iter()
                                .take(2)
                                .map(|d| BilingualText::from_mtr(d))
                                .collect()
                        })
                        .unwrap_or_default();
                    out.push(ResolvedExitBadge { code, destinations });
                }
            }
        }
        out
    }

    fn decode_selected_stations(&self, selected_ids: &[i64]) -> Vec<ResolvedStationBadge> {
        let mut out = Vec::new();
        for &id in selected_ids {
            if let Some(&si) = self.world.station_id_to_idx.get(&id) {
                let st = &self.world.stations[si];
                out.push(ResolvedStationBadge {
                    color_rgb: rgb_from_i64(st.color),
                    name: BilingualText::from_mtr(&st.name),
                });
            }
        }
        out
    }

    fn resolve_route_map(
        &self,
        rs: &RouteSignNbt,
        station_idx: Option<usize>,
    ) -> (ResolvedRouteMap, Vec<i64>) {
        // Resolve platform IDs (or spatial fallback if NBT has platform_id == 0)
        let mut pids: Vec<i64> = rs
            .platform_ids
            .iter()
            .copied()
            .filter(|pid| self.world.platform_id_to_idx.contains_key(pid))
            .collect();
        if pids.is_empty() {
            let p = Position::new(rs.pos[0] as i64, rs.pos[1] as i64, rs.pos[2] as i64);
            if let Some(hit) = self.spatial.find_close_platform(p, 32) {
                pids.push(hit.platform_id);
            }
        }

        let primary_pi = pids
            .first()
            .and_then(|pid| self.world.platform_id_to_idx.get(pid).copied());

        let (platform_name, eff_station_idx, platform_color) = if let Some(pi) = primary_pi {
            let plat = &self.world.platforms[pi];
            let (col, _) = self.platform_primary_color_and_dest(pi);
            (plat.name.clone(), plat.station_idx.or(station_idx), col)
        } else {
            (
                String::new(),
                station_idx,
                station_rgb(self.world, station_idx),
            )
        };

        let station_name = eff_station_idx
            .map(|si| BilingualText::from_mtr(&self.world.stations[si].name))
            .unwrap_or_else(|| BilingualText::from_mtr("车站|Station"));

        let mut strips = Vec::new();
        let mut seen_route_colors = AHashSet::new();
        if let Some(pi) = primary_pi {
            let pid = self.world.platforms[pi].id;
            // Collect up to 2 distinct non-hidden routes serving this platform
            let mut route_indices: Vec<usize> = self.world.platform_routes[pi]
                .iter()
                .copied()
                .filter(|&ri| !self.world.routes[ri].hidden)
                .collect();
            if route_indices.is_empty() {
                route_indices = self.world.platform_routes[pi].clone();
            }

            for ri in route_indices {
                let route = &self.world.routes[ri];
                let c24 = (route.color as u32) & 0x00FF_FFFF;
                if !seen_route_colors.insert((c24, route.route_platform_data.len())) {
                    continue;
                }
                if let Some(strip) = self.build_route_strip(route, pid) {
                    strips.push(strip);
                    if strips.len() >= 2 {
                        break;
                    }
                }
            }
        }

        let map = ResolvedRouteMap {
            light_style: rs.light_style,
            platform_name,
            platform_color,
            station_name,
            custom_header: BilingualText::from_mtr(&rs.custom_platform_header),
            strips,
        };
        (map, pids)
    }

    fn build_route_strip(&self, route: &Route, current_pid: i64) -> Option<ResolvedRouteStrip> {
        if route.route_platform_data.is_empty() {
            return None;
        }
        let route_color = rgb_from_i64(route.color);
        let route_c24 = (route.color as u32) & 0x00FF_FFFF;
        let current_idx = route
            .route_platform_data
            .iter()
            .position(|rp| rp.platform_id == current_pid)
            .unwrap_or(0);

        let mut stops = Vec::with_capacity(route.route_platform_data.len());
        for (idx, rpd) in route.route_platform_data.iter().enumerate() {
            let Some(&pi) = self.world.platform_id_to_idx.get(&rpd.platform_id) else {
                continue;
            };
            let Some(si) = self.world.platforms[pi].station_idx else {
                continue;
            };
            let st = &self.world.stations[si];
            let state = if idx < current_idx {
                RouteStopState::Past
            } else if idx == current_idx {
                RouteStopState::Current
            } else {
                RouteStopState::Upcoming
            };

            // Gather distinct interchange line colors at this station (excluding current route color)
            let mut interchanges = Vec::new();
            let mut seen_ic = AHashSet::new();
            for &other_ri in &self.station_routes[si] {
                let other = &self.world.routes[other_ri];
                if other.hidden {
                    continue;
                }
                let oc24 = (other.color as u32) & 0x00FF_FFFF;
                if oc24 != 0 && oc24 != route_c24 && seen_ic.insert(oc24) {
                    interchanges.push(rgb_from_u32(oc24));
                    if interchanges.len() >= 4 {
                        break;
                    }
                }
            }

            stops.push(RouteStopNode {
                station_name: BilingualText::from_mtr(&st.name),
                state,
                interchange_colors: interchanges,
            });
        }

        let destination = route_destination_for_platform(self.world, route, current_pid);
        Some(ResolvedRouteStrip {
            route_name: BilingualText::from_mtr(&route.name),
            route_color,
            destination,
            stops,
        })
    }

    fn resolve_destination_sign(
        &self,
        ds: &DestinationSignNbt,
        station_idx: Option<usize>,
    ) -> ResolvedDestinationSign {
        let src_si = self
            .world
            .station_id_to_idx
            .get(&ds.source_station_id)
            .copied()
            .or(station_idx);
        let source_station = src_si
            .map(|si| BilingualText::from_mtr(&self.world.stations[si].name))
            .unwrap_or_default();

        let src_route_set: AHashSet<usize> = src_si
            .map(|si| self.station_routes[si].iter().copied().collect())
            .unwrap_or_default();

        let mut destinations = Vec::new();
        for &sid in &ds.destination_station_ids {
            if let Some(&dsi) = self.world.station_id_to_idx.get(&sid) {
                let st = &self.world.stations[dsi];
                let mut rcolors = Vec::new();
                let mut seen = AHashSet::new();
                for &ri in &self.station_routes[dsi] {
                    if !src_route_set.is_empty() && !src_route_set.contains(&ri) {
                        continue;
                    }
                    let r = &self.world.routes[ri];
                    let c24 = (r.color as u32) & 0x00FF_FFFF;
                    if c24 != 0 && seen.insert(c24) {
                        rcolors.push(rgb_from_u32(c24));
                        if rcolors.len() >= 4 {
                            break;
                        }
                    }
                }
                if rcolors.is_empty() {
                    rcolors.push(rgb_from_i64(st.color));
                }
                destinations.push(DestinationEntry {
                    station_name: BilingualText::from_mtr(&st.name),
                    station_color: rgb_from_i64(st.color),
                    route_colors: rcolors,
                    eta_seconds: None,
                });
            }
        }

        let header = if ds.custom_header.trim().is_empty() {
            BilingualText::from_mtr("目的地|Destinations")
        } else {
            BilingualText::from_mtr(&ds.custom_header)
        };

        ResolvedDestinationSign {
            header,
            source_station,
            style: ds.style.clone(),
            show_eta: ds.show_eta,
            destinations,
        }
    }

    fn resolve_pids(
        &self,
        p: &PidsNbt,
        station_idx: Option<usize>,
    ) -> (ResolvedPidsBoard, Vec<i64>) {
        let theme = match p.variant {
            PidsVariant::MtrSingleArrival1 => PidsTheme::MtrHsrSingleArrival,
            PidsVariant::JcmPids1a => PidsTheme::JcmPids1a,
            PidsVariant::JcmLcdPids => PidsTheme::JcmLcd,
            PidsVariant::JcmRvPids
            | PidsVariant::JcmRvSil1
            | PidsVariant::JcmRvSil2
            | PidsVariant::JcmProjector => {
                if p.preset_id == "lcd_pids" {
                    PidsTheme::JcmLcd
                } else if p.preset_id == "pids_1a" {
                    PidsTheme::JcmPids1a
                } else {
                    PidsTheme::JcmRvLcd
                }
            }
            _ => PidsTheme::MtrClassicDark,
        };

        // Valid explicit platform IDs from NBT
        let mut bound_pids: Vec<i64> = p
            .platform_ids
            .iter()
            .copied()
            .filter(|pid| self.world.platform_id_to_idx.contains_key(pid))
            .collect();

        // Check if this PIDS is purely custom static messages (e.g. street name / wayfinding)
        let has_custom_msgs = p.custom_messages.iter().any(|m| !m.trim().is_empty());
        let all_hidden = !p.hide_arrival.is_empty() && p.hide_arrival.iter().all(|&h| h);

        if bound_pids.is_empty() && !(has_custom_msgs && all_hidden) {
            let pos = Position::new(p.pos[0] as i64, p.pos[1] as i64, p.pos[2] as i64);
            if let Some(hit) = self.spatial.find_close_platform(pos, 48) {
                bound_pids.push(hit.platform_id);
            } else if let Some(si) = station_idx
                && let Some(&first_pi) = self.world.station_platforms[si].first()
            {
                bound_pids.push(self.world.platforms[first_pi].id);
            }
        }

        let primary_pi = bound_pids
            .first()
            .and_then(|pid| self.world.platform_id_to_idx.get(pid).copied());

        let (platform_name, eff_si, primary_color) = if let Some(pi) = primary_pi {
            let plat = &self.world.platforms[pi];
            let (col, _) = self.platform_primary_color_and_dest(pi);
            (plat.name.clone(), plat.station_idx.or(station_idx), col)
        } else {
            (
                String::new(),
                station_idx,
                station_rgb(self.world, station_idx),
            )
        };

        let station_name = eff_si
            .map(|si| BilingualText::from_mtr(&self.world.stations[si].name))
            .unwrap_or_else(|| BilingualText::from_mtr("傅鐵車站|FrankRail Station"));

        let max_rows = p.variant.max_rows() as u8;
        let mut initial_arrivals = Vec::new();
        for &pid in &bound_pids {
            if let Some(def) = self.default_arrival_for_platform(pid) {
                initial_arrivals.push(def);
            }
        }
        initial_arrivals.truncate((max_rows as usize).max(2));

        // Canonicalize custom_messages & hide_arrival so boards with empty defaults deduplicate!
        let mut custom_messages: Vec<String> = p
            .custom_messages
            .iter()
            .take(4)
            .map(|s| s.trim().to_owned())
            .collect();
        while custom_messages.last().is_some_and(|s| s.is_empty()) {
            custom_messages.pop();
        }
        let mut hide_arrival: Vec<bool> = p.hide_arrival.iter().copied().take(4).collect();
        while hide_arrival.last().copied() == Some(false) {
            hide_arrival.pop();
        }

        let board = ResolvedPidsBoard {
            theme,
            max_rows,
            station_name,
            platform_name,
            primary_color,
            bound_platform_ids: bound_pids.clone(),
            hide_platform_number: p.hide_platform_number,
            display_page: p.display_page,
            custom_messages,
            hide_arrival,
            arrivals: initial_arrivals,
        };
        (board, bound_pids)
    }

    fn default_arrival_for_platform(&self, pid: i64) -> Option<LiveArrivalRow> {
        let &pi = self.world.platform_id_to_idx.get(&pid)?;
        let plat = &self.world.platforms[pi];
        let ri = self.world.platform_routes[pi]
            .iter()
            .copied()
            .find(|&ri| !self.world.routes[ri].hidden)
            .or_else(|| self.world.platform_routes[pi].first().copied());
        let (route_name, destination, route_color) = if let Some(ri) = ri {
            let r = &self.world.routes[ri];
            (
                BilingualText::from_mtr(&r.name),
                route_destination_for_platform(self.world, r, pid),
                if r.color != 0 {
                    rgb_from_i64(r.color)
                } else {
                    station_rgb(self.world, plat.station_idx)
                },
            )
        } else {
            (
                BilingualText::from_mtr("本地列车|Local Service"),
                plat.station_idx
                    .map(|si| BilingualText::from_mtr(&self.world.stations[si].name))
                    .unwrap_or_default(),
                station_rgb(self.world, plat.station_idx),
            )
        };
        Some(LiveArrivalRow {
            route_name,
            destination,
            route_color,
            platform_name: plat.name.clone(),
            eta_seconds: 0,
            car_count: 6,
            is_arriving: false,
            is_live: false,
        })
    }

    fn resolve_station_name(
        &self,
        sn: &StationNameSignNbt,
        station_idx: Option<usize>,
    ) -> ResolvedStationName {
        let (station_name, station_color) = if let Some(si) = station_idx {
            let st = &self.world.stations[si];
            (BilingualText::from_mtr(&st.name), rgb_from_i64(st.color))
        } else {
            (
                BilingualText::from_mtr("傅鐵|FrankRail"),
                [42, 118, 198],
            )
        };
        ResolvedStationName {
            style: sn.style,
            station_name,
            station_color,
            metal: sn.metal,
            color_index: sn.color_index,
        }
    }

    fn resolve_exit_board(
        &self,
        eb: &ExitBoardNbt,
        station_idx: Option<usize>,
    ) -> ResolvedExitBoard {
        let (station_name, exits) = if let Some(si) = station_idx {
            let st = &self.world.stations[si];
            let list: Vec<ResolvedExitBadge> = if eb.all_exits || eb.selected_exits.is_empty() {
                st.exits
                    .iter()
                    .take(6)
                    .map(|e| ResolvedExitBadge {
                        code: e.name.clone(),
                        destinations: e
                            .destinations
                            .iter()
                            .take(2)
                            .map(|d| BilingualText::from_mtr(d))
                            .collect(),
                    })
                    .collect()
            } else {
                eb.selected_exits
                    .iter()
                    .map(|code| {
                        let dests = st
                            .exits
                            .iter()
                            .find(|e| e.name.eq_ignore_ascii_case(code))
                            .map(|e| {
                                e.destinations
                                    .iter()
                                    .take(2)
                                    .map(|d| BilingualText::from_mtr(d))
                                    .collect()
                            })
                            .unwrap_or_default();
                        ResolvedExitBadge {
                            code: code.clone(),
                            destinations: dests,
                        }
                    })
                    .collect()
            };
            (BilingualText::from_mtr(&st.name), list)
        } else {
            let list = eb
                .selected_exits
                .iter()
                .map(|code| ResolvedExitBadge {
                    code: code.clone(),
                    destinations: Vec::new(),
                })
                .collect();
            (BilingualText::default(), list)
        };

        ResolvedExitBoard {
            header: BilingualText::from_mtr(&eb.header_text),
            show_header: eb.show_header,
            station_name,
            exits,
        }
    }
}

/// Decode MTR's big-endian ASCII exit letter encoding (`67 -> "C"`, `17717 -> "E5"`, `16689 -> "A1"`).
pub fn decode_exit_letter_id(id: i64) -> Option<String> {
    if id <= 0 {
        return None;
    }
    let bytes = id.to_be_bytes();
    let start = bytes.iter().position(|&b| b != 0)?;
    let slice = &bytes[start..];
    if slice.is_empty() || slice.len() > 4 {
        return None;
    }
    if !slice
        .iter()
        .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    // First character of an exit code is always an ASCII letter (A..Z)
    if !slice[0].is_ascii_uppercase() {
        return None;
    }
    std::str::from_utf8(slice).ok().map(str::to_owned)
}

fn rgb_from_u32(c24: u32) -> [u8; 3] {
    if c24 == 0 {
        return [48, 128, 204];
    }
    [
        ((c24 >> 16) & 0xFF) as u8,
        ((c24 >> 8) & 0xFF) as u8,
        (c24 & 0xFF) as u8,
    ]
}

fn rgb_from_i64(c: i64) -> [u8; 3] {
    rgb_from_u32((c as u32) & 0x00FF_FFFF)
}

fn station_rgb(world: &WorldData, station_idx: Option<usize>) -> [u8; 3] {
    station_idx
        .map(|si| rgb_from_i64(world.stations[si].color))
        .unwrap_or([48, 128, 204])
}

fn route_destination_for_platform(world: &WorldData, route: &Route, pid: i64) -> BilingualText {
    if let Some(rp) = route
        .route_platform_data
        .iter()
        .find(|rp| rp.platform_id == pid && !rp.custom_destination.trim().is_empty())
    {
        return BilingualText::from_mtr(&rp.custom_destination);
    }
    if let Some(last) = route.route_platform_data.last()
        && let Some(&pi) = world.platform_id_to_idx.get(&last.platform_id)
        && let Some(si) = world.platforms[pi].station_idx
    {
        return BilingualText::from_mtr(&world.stations[si].name);
    }
    BilingualText::from_mtr(&route.name)
}

fn resolve_vehicle_platform_info(
    world: &WorldData,
    depot_route_indices: &[usize],
    pid: i64,
) -> (BilingualText, BilingualText, [u8; 3], String) {
    let pi_opt = world.platform_id_to_idx.get(&pid).copied();
    let plat_opt: Option<&Platform> = pi_opt.map(|pi| &world.platforms[pi]);
    let pname = plat_opt.map(|p| p.name.clone()).unwrap_or_default();

    // Find exact route in this depot that serves `pid`
    let route_idx = depot_route_indices
        .iter()
        .copied()
        .find(|&ri| {
            !world.routes[ri].hidden
                && world.routes[ri]
                    .route_platform_data
                    .iter()
                    .any(|rp| rp.platform_id == pid)
        })
        .or_else(|| {
            depot_route_indices.iter().copied().find(|&ri| {
                world.routes[ri]
                    .route_platform_data
                    .iter()
                    .any(|rp| rp.platform_id == pid)
            })
        })
        .or_else(|| {
            pi_opt.and_then(|pi| {
                world.platform_routes[pi]
                    .iter()
                    .copied()
                    .find(|&ri| !world.routes[ri].hidden)
                    .or_else(|| world.platform_routes[pi].first().copied())
            })
        })
        .or_else(|| depot_route_indices.first().copied());

    if let Some(ri) = route_idx {
        let r = &world.routes[ri];
        let color = if r.color != 0 {
            rgb_from_i64(r.color)
        } else {
            station_rgb(world, plat_opt.and_then(|p| p.station_idx))
        };
        (
            BilingualText::from_mtr(&r.name),
            route_destination_for_platform(world, r, pid),
            color,
            pname,
        )
    } else {
        (
            BilingualText::from_mtr("列车|Train"),
            plat_opt
                .and_then(|p| p.station_idx)
                .map(|si| BilingualText::from_mtr(&world.stations[si].name))
                .unwrap_or_default(),
            station_rgb(world, plat_opt.and_then(|p| p.station_idx)),
            pname,
        )
    }
}

/// Helper to reference Station (used by downstream callers inspecting station details).
pub fn station_bilingual_name(station: &Station) -> BilingualText {
    BilingualText::from_mtr(&station.name)
}
