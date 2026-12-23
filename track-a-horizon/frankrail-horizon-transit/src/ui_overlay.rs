//! Sleek Interactive Bilingual Overlays (`tiny-skia` + `ab_glyph`):
//! - 9-Slot Hotbar with 2.5D material/transit swatches & bilingual active block badge
//! - Interactive FrankRail System Map & Station Fast-Travel (`Tab`) plotting ALL 12,468 rails in
//!   their actual route colors, 443 searchable stations, live moving train dots & player marker
//! - In-Game Chat & Slash Command Bar (`Enter` / `/`) with 10s smooth fade-out
//! - Live Graphics Settings Panel (`G`) for Soft Shadows, MSAA 4×, Bloom, Render Distance & VSync
//! - Floating 3D-projected Remote Player Nameplates

use crate::hud::{HUD_HEIGHT, HUD_WIDTH};
use crate::mtr_data::WorldData;
use crate::pids_atlas::{FontPair, draw_pill_alpha, draw_rect, draw_text_bilingual};
use crate::sim::TransitSimSnapshot;
use ahash::AHashMap;
use glam::DVec3;
use std::collections::VecDeque;
use std::time::Instant;
use tiny_skia::{Color, FillRule, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveOverlay {
    None,
    SystemMap,
    Chat,
    GraphicsSettings,
    CreativeInventory,
    PauseMenu,
}

#[derive(Clone, Copy, Debug)]
pub struct HotbarSlot {
    pub block_id: &'static str,
    pub label: &'static str,
    pub swatch_rgb: [u8; 3],
    pub accent_rgb: Option<[u8; 3]>,
    pub is_glass: bool,
    pub is_emissive: bool,
}

impl HotbarSlot {
    /// Exact Minecraft / MTR blockstate properties when placing this hotbar block facing `facing`.
    pub fn placement_properties(self, facing: &str) -> Vec<(String, String)> {
        match self.block_id {
            "mtr:platform_uk_1" => vec![
                ("facing".into(), facing.into()),
                ("side".into(), "2".into()),
            ],
            "mtr:apg_glass" => vec![
                ("facing".into(), facing.into()),
                ("half".into(), "lower".into()),
                ("side".into(), "single".into()),
            ],
            "mtr:escalator_step" => vec![
                ("direction".into(), "true".into()),
                ("facing".into(), facing.into()),
                ("orientation".into(), "flat".into()),
            ],
            _ => Vec::new(),
        }
    }
}

pub const HOTBAR_SLOTS: [HotbarSlot; 9] = [
    HotbarSlot {
        block_id: "minecraft:calcite",
        label: "方解石 | Calcite",
        swatch_rgb: [228, 228, 220],
        accent_rgb: Some([205, 206, 198]),
        is_glass: false,
        is_emissive: false,
    },
    HotbarSlot {
        block_id: "minecraft:smooth_stone",
        label: "平滑石 | Smooth Stone",
        swatch_rgb: [162, 166, 172],
        accent_rgb: Some([130, 134, 142]),
        is_glass: false,
        is_emissive: false,
    },
    HotbarSlot {
        block_id: "minecraft:polished_diorite",
        label: "磨制闪长岩 | Polished Diorite",
        swatch_rgb: [208, 211, 216],
        accent_rgb: Some([170, 175, 184]),
        is_glass: false,
        is_emissive: false,
    },
    HotbarSlot {
        block_id: "minecraft:pearlescent_froglight",
        label: "珠光蛙明灯 | Pearlescent Froglight",
        swatch_rgb: [246, 226, 240],
        accent_rgb: Some([255, 244, 214]),
        is_glass: false,
        is_emissive: true,
    },
    HotbarSlot {
        block_id: "minecraft:glass",
        label: "玻璃 | Glass",
        swatch_rgb: [148, 216, 242],
        accent_rgb: Some([232, 248, 255]),
        is_glass: true,
        is_emissive: false,
    },
    HotbarSlot {
        block_id: "mtr:platform_uk_1",
        label: "MTR月台 | Platform",
        swatch_rgb: [118, 124, 134],
        accent_rgb: Some([246, 204, 46]),
        is_glass: false,
        is_emissive: false,
    },
    HotbarSlot {
        block_id: "mtr:apg_glass",
        label: "屏蔽门玻璃 | APG Glass",
        swatch_rgb: [96, 188, 226],
        accent_rgb: Some([48, 182, 134]),
        is_glass: true,
        is_emissive: false,
    },
    HotbarSlot {
        block_id: "mtr:escalator_step",
        label: "扶梯 | Escalator",
        swatch_rgb: [94, 100, 112],
        accent_rgb: Some([240, 192, 48]),
        is_glass: false,
        is_emissive: false,
    },
    HotbarSlot {
        block_id: "minecraft:oak_planks",
        label: "橡木木板 | Oak Planks",
        swatch_rgb: [178, 140, 86],
        accent_rgb: Some([144, 108, 62]),
        is_glass: false,
        is_emissive: false,
    },
];

#[derive(Clone, Debug)]
pub struct MapRailSegment {
    pub pts: Vec<[f32; 2]>,
    pub color: [u8; 3],
    pub is_hsr: bool,
}

#[derive(Clone, Debug)]
pub struct MapStationEntry {
    pub id: i64,
    pub raw_name: String,
    pub display_name: String,
    pub short_label: String,
    pub center: [f64; 3],
    pub platform_count: usize,
    pub color: [u8; 3],
}

/// Pre-indexed 2D network atlas of all `12,468` `frankrail-tsc` rails and `443` stations.
#[derive(Debug)]
pub struct SystemMapData {
    pub rails: Vec<MapRailSegment>,
    pub stations: Vec<MapStationEntry>,
    pub bounds_min: [f32; 2],
    pub bounds_max: [f32; 2],
}

#[derive(Clone, Debug)]
pub struct SystemMapState {
    pub search_query: String,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub zoom: f32,
    pub pan_world: [f32; 2],
}

impl Default for SystemMapState {
    fn default() -> Self {
        Self {
            search_query: String::new(),
            selected_idx: 0,
            scroll_offset: 0,
            zoom: 1.0,
            pan_world: [0.0, 0.0],
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub sender: String,
    pub text: String,
    pub is_system: bool,
    pub created_at: Instant,
}

#[derive(Clone, Debug)]
pub struct ChatState {
    pub messages: VecDeque<ChatMessage>,
    pub input_text: String,
    pub opened_at: Instant,
}

impl Default for ChatState {
    fn default() -> Self {
        Self {
            messages: VecDeque::with_capacity(64),
            input_text: String::new(),
            opened_at: Instant::now(),
        }
    }
}

impl ChatState {
    pub fn push(&mut self, sender: impl Into<String>, text: impl Into<String>, is_system: bool) {
        if self.messages.len() >= 48 {
            self.messages.pop_front();
        }
        self.messages.push_back(ChatMessage {
            sender: sender.into(),
            text: text.into(),
            is_system,
            created_at: Instant::now(),
        });
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GraphicsSettingsView {
    pub vanilla_mode: bool,
    pub shadows_enabled: bool,
    pub msaa_samples: u32,
    pub bloom_enabled: bool,
    pub render_distance: i32,
    pub vsync_enabled: bool,
    pub master_volume: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    ToggleShadows,
    ToggleMsaa,
    ToggleBloom,
    DecreaseRenderDistance,
    IncreaseRenderDistance,
    ToggleVsync,
}

#[derive(Clone, Debug)]
pub struct RemoteNameTag {
    pub username: String,
    pub screen_xy: [f32; 2],
    pub accent_rgb: [u8; 3],
    pub distance_m: f32,
}

#[derive(Clone, Debug)]
pub struct MultiplayerHudInfo {
    pub connected: bool,
    pub server_addr: String,
    pub username: String,
    pub rtt_ms: Option<f64>,
    pub online_count: usize,
    pub server_tps: Option<f32>,
    pub local_edits: usize,
}

fn hex_to_rgb_u8(c: i64) -> [u8; 3] {
    let u = (c as u32) & 0x00FF_FFFF;
    if u == 0 {
        return [64, 178, 140];
    }
    [
        ((u >> 16) & 0xFF) as u8,
        ((u >> 8) & 0xFF) as u8,
        (u & 0xFF) as u8,
    ]
}

fn format_bilingual_name(raw: &str) -> String {
    let main = raw.split("||").next().unwrap_or(raw);
    let parts: Vec<&str> = main
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(2)
        .collect();
    if parts.is_empty() {
        raw.trim().to_string()
    } else {
        parts.join(" | ")
    }
}

fn short_station_label(raw: &str) -> String {
    let main = raw.split("||").next().unwrap_or(raw);
    let first = main
        .split('|')
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or(raw.trim());
    first.chars().take(12).collect()
}

impl SystemMapData {
    /// Index ALL `12,468` `frankrail-tsc` rails and `443` stations for fast 2D vector rendering!
    pub fn build(world: &WorldData) -> Self {
        // 1. Build a coarse spatial hash of platform -> primary route color so every rail inherits
        //    its true line color (matching MTR route colors across the network!).
        let mut cell_colors: AHashMap<(i32, i32), [u8; 3]> = AHashMap::with_capacity(4096);
        let mut station_color_acc: AHashMap<usize, [u8; 3]> = AHashMap::new();

        for (pi, p) in world.platforms.iter().enumerate() {
            let route_col = world.platform_routes[pi]
                .iter()
                .copied()
                .find(|&ri| !world.routes[ri].hidden && world.routes[ri].color != 0)
                .or_else(|| world.platform_routes[pi].first().copied())
                .map(|ri| hex_to_rgb_u8(world.routes[ri].color));
            let col = route_col.unwrap_or_else(|| {
                p.station_idx
                    .map(|si| hex_to_rgb_u8(world.stations[si].color))
                    .unwrap_or([74, 172, 224])
            });
            if let Some(si) = p.station_idx {
                station_color_acc.entry(si).or_insert(col);
            }
            let mid = p.mid_position();
            let gx = (mid.x as i32).div_euclid(64);
            let gz = (mid.z as i32).div_euclid(64);
            for dz in -1..=1 {
                for dx in -1..=1 {
                    cell_colors.entry((gx + dx, gz + dz)).or_insert(col);
                }
            }
        }

        // Also seed rail segment midpoints along route platform-to-platform corridors
        for route in &world.routes {
            if route.hidden || route.color == 0 || route.route_platform_data.len() < 2 {
                continue;
            }
            let rcol = hex_to_rgb_u8(route.color);
            for pair in route.route_platform_data.windows(2) {
                let (Some(&pi0), Some(&pi1)) = (
                    world.platform_id_to_idx.get(&pair[0].platform_id),
                    world.platform_id_to_idx.get(&pair[1].platform_id),
                ) else {
                    continue;
                };
                let a = world.platforms[pi0].mid_position();
                let b = world.platforms[pi1].mid_position();
                let steps = 8;
                for s in 0..=steps {
                    let t = s as f64 / steps as f64;
                    let x = a.x as f64 + (b.x - a.x) as f64 * t;
                    let z = a.z as f64 + (b.z - a.z) as f64 * t;
                    let gx = (x.floor() as i32).div_euclid(64);
                    let gz = (z.floor() as i32).div_euclid(64);
                    cell_colors.entry((gx, gz)).or_insert(rcol);
                }
            }
        }

        // 2. Sample ALL 12,468 rails (lightweight 3-to-5 point curves per rail so plotting is < 2 ms!)
        let mut rails = Vec::with_capacity(world.rails.len());
        let mut xs = Vec::with_capacity(world.rails.len());
        let mut zs = Vec::with_capacity(world.rails.len());

        for r in &world.rails {
            let len = r.rail_math.get_length();
            if !r.rail_math.is_valid() || !len.is_finite() || len <= 0.25 {
                continue;
            }
            let segs = if len > 80.0 { 5usize } else if len > 25.0 { 3 } else { 2 };
            let mut pts = Vec::with_capacity(segs + 1);
            for s in 0..=segs {
                let d = len * (s as f64 / segs as f64);
                let v = r.rail_math.get_position(d, false);
                pts.push([v.x as f32, v.z as f32]);
            }
            let mid = pts[pts.len() / 2];
            xs.push(mid[0]);
            zs.push(mid[1]);

            let is_hsr = r.speed_limit1 >= 200 || r.speed_limit2 >= 200;
            let gx = (mid[0].floor() as i32).div_euclid(64);
            let gz = (mid[1].floor() as i32).div_euclid(64);
            let color = if let Some(&c) = cell_colors.get(&(gx, gz)) {
                c
            } else if is_hsr {
                [245, 178, 56]
            } else {
                [88, 168, 224]
            };

            rails.push(MapRailSegment { pts, color, is_hsr });
        }

        // Compute clean robust bounds (1st..99th percentile + padding) so outliers never squash the map
        let (bounds_min, bounds_max) = if xs.len() >= 10 {
            xs.sort_by(|a, b| a.total_cmp(b));
            zs.sort_by(|a, b| a.total_cmp(b));
            let lo = (xs.len() / 100).min(xs.len() - 1);
            let hi = (xs.len() * 99 / 100).min(xs.len() - 1);
            let min_x = xs[lo] - 120.0;
            let max_x = xs[hi] + 120.0;
            let min_z = zs[lo] - 120.0;
            let max_z = zs[hi] + 120.0;
            ([min_x, min_z], [max_x, max_z])
        } else {
            ([-1000.0, -1000.0], [1000.0, 1000.0])
        };

        // 3. Build all 443 stations sorted by prominence (major hubs + Shuyuan North first!)
        let mut plat_acc: AHashMap<usize, (usize, f64, f64, f64)> = AHashMap::new();
        for p in &world.platforms {
            if let Some(si) = p.station_idx {
                let m = p.mid_position();
                let e = plat_acc.entry(si).or_insert((0, 0.0, 0.0, 0.0));
                e.0 += 1;
                e.1 += m.x as f64;
                e.2 += m.y as f64;
                e.3 += m.z as f64;
            }
        }

        let mut stations: Vec<MapStationEntry> = world
            .stations
            .iter()
            .enumerate()
            .map(|(si, st)| {
                let (pcount, center) = if let Some(&(cnt, sx, sy, sz)) = plat_acc.get(&si)
                    && cnt > 0
                {
                    (
                        cnt,
                        [
                            sx / cnt as f64 + 0.5,
                            sy / cnt as f64 + 3.0,
                            sz / cnt as f64 + 0.5,
                        ],
                    )
                } else {
                    let cx = (st.min_x() as f64 + st.max_x() as f64) * 0.5;
                    let cz = (st.min_z() as f64 + st.max_z() as f64) * 0.5;
                    (0, [cx, 72.0, cz])
                };
                let color = station_color_acc
                    .get(&si)
                    .copied()
                    .unwrap_or_else(|| hex_to_rgb_u8(st.color));
                MapStationEntry {
                    id: st.id,
                    raw_name: st.name.clone(),
                    display_name: format_bilingual_name(&st.name),
                    short_label: short_station_label(&st.name),
                    center,
                    platform_count: pcount,
                    color,
                }
            })
            .collect();

        // Sort so major interchange hubs & famous FrankRail landmarks appear right at the top
        stations.sort_by(|a, b| {
            let boost = |s: &MapStationEntry| -> usize {
                let n = &s.raw_name;
                if n.contains("树园北") {
                    10_000
                } else if n.contains("都会中心") {
                    9_000
                } else if n.contains("树园南") || n.contains("钻石湾") || n.contains("十六机场") || n.contains("桃源山") {
                    8_000
                } else {
                    0
                }
            };
            (b.platform_count + boost(b))
                .cmp(&(a.platform_count + boost(a)))
                .then_with(|| a.display_name.cmp(&b.display_name))
        });

        Self {
            rails,
            stations,
            bounds_min,
            bounds_max,
        }
    }

    pub fn filtered_station_indices(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return (0..self.stations.len()).collect();
        }
        self.stations
            .iter()
            .enumerate()
            .filter(|(_, st)| {
                st.display_name.to_lowercase().contains(&q)
                    || st.raw_name.to_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }
}

// ============================================================================
// Modal Geometry Constants (in 1280×720 HUD logical space)
// ============================================================================

const MAP_MODAL_X: f32 = 52.0;
const MAP_MODAL_Y: f32 = 46.0;
const MAP_MODAL_W: f32 = 1176.0;
const MAP_MODAL_H: f32 = 628.0;

const MAP_CANVAS_X: f32 = MAP_MODAL_X + 18.0;
const MAP_CANVAS_Y: f32 = MAP_MODAL_Y + 62.0;
const MAP_CANVAS_W: f32 = 758.0;
const MAP_CANVAS_H: f32 = 548.0;

const MAP_SIDE_X: f32 = MAP_CANVAS_X + MAP_CANVAS_W + 16.0;
const MAP_SIDE_Y: f32 = MAP_CANVAS_Y;
const MAP_SIDE_W: f32 = MAP_MODAL_W - (MAP_SIDE_X - MAP_MODAL_X) - 18.0;
const MAP_LIST_Y: f32 = MAP_SIDE_Y + 54.0;
const MAP_ROW_H: f32 = 38.0;
pub const MAP_VISIBLE_ROWS: usize = 12;

const SET_MODAL_W: f32 = 520.0;
const SET_MODAL_H: f32 = 376.0;
const SET_MODAL_X: f32 = (HUD_WIDTH as f32 - SET_MODAL_W) * 0.5;
const SET_MODAL_Y: f32 = (HUD_HEIGHT as f32 - SET_MODAL_H) * 0.5;

fn world_to_map_px(
    wx: f32,
    wz: f32,
    data: &SystemMapData,
    state: &SystemMapState,
) -> (f32, f32) {
    let bw = (data.bounds_max[0] - data.bounds_min[0]).max(100.0);
    let bh = (data.bounds_max[1] - data.bounds_min[1]).max(100.0);
    let cx = (data.bounds_min[0] + data.bounds_max[0]) * 0.5 + state.pan_world[0];
    let cz = (data.bounds_min[1] + data.bounds_max[1]) * 0.5 + state.pan_world[1];
    let scale = (MAP_CANVAS_W / bw).min(MAP_CANVAS_H / bh) * 0.92 * state.zoom.clamp(0.4, 8.0);
    let px = MAP_CANVAS_X + MAP_CANVAS_W * 0.5 + (wx - cx) * scale;
    let py = MAP_CANVAS_Y + MAP_CANVAS_H * 0.5 + (wz - cz) * scale;
    (px, py)
}

/// Hit-test a mouse click (in 1280×720 HUD coordinates) inside the System Map modal.
/// Returns the clicked `MapStationEntry` index if a station row or map station dot was clicked!
pub fn system_map_click_station(
    hud_x: f32,
    hud_y: f32,
    data: &SystemMapData,
    state: &SystemMapState,
) -> Option<usize> {
    let filtered = data.filtered_station_indices(&state.search_query);

    // 1. Check right sidebar station list rows
    if hud_x >= MAP_SIDE_X
        && hud_x <= MAP_SIDE_X + MAP_SIDE_W
        && hud_y >= MAP_LIST_Y
        && hud_y < MAP_LIST_Y + MAP_VISIBLE_ROWS as f32 * MAP_ROW_H
    {
        let row = ((hud_y - MAP_LIST_Y) / MAP_ROW_H) as usize;
        let idx = state.scroll_offset + row;
        if let Some(&st_idx) = filtered.get(idx) {
            return Some(st_idx);
        }
    }

    // 2. Check station dots inside the map canvas
    if hud_x >= MAP_CANVAS_X
        && hud_x <= MAP_CANVAS_X + MAP_CANVAS_W
        && hud_y >= MAP_CANVAS_Y
        && hud_y <= MAP_CANVAS_Y + MAP_CANVAS_H
    {
        let mut best: Option<(f32, usize)> = None;
        for &st_idx in &filtered {
            let st = &data.stations[st_idx];
            let (sx, sy) = world_to_map_px(st.center[0] as f32, st.center[2] as f32, data, state);
            let d2 = (sx - hud_x).powi(2) + (sy - hud_y).powi(2);
            if d2 <= 14.0 * 14.0 && best.is_none_or(|(bd, _)| d2 < bd) {
                best = Some((d2, st_idx));
            }
        }
        return best.map(|(_, idx)| idx);
    }
    None
}

/// Hit-test a mouse click (in 1280×720 HUD coordinates) inside the Graphics Settings panel.
pub fn graphics_settings_click(hud_x: f32, hud_y: f32) -> Option<SettingsAction> {
    if hud_x < SET_MODAL_X
        || hud_x > SET_MODAL_X + SET_MODAL_W
        || hud_y < SET_MODAL_Y + 66.0
        || hud_y > SET_MODAL_Y + SET_MODAL_H - 38.0
    {
        return None;
    }
    let row = ((hud_y - (SET_MODAL_Y + 66.0)) / 52.0) as usize;
    match row {
        0 => Some(SettingsAction::ToggleShadows),
        1 => Some(SettingsAction::ToggleMsaa),
        2 => Some(SettingsAction::ToggleBloom),
        3 => {
            if hud_x < SET_MODAL_X + SET_MODAL_W - 88.0 {
                Some(SettingsAction::DecreaseRenderDistance)
            } else {
                Some(SettingsAction::IncreaseRenderDistance)
            }
        }
        4 => Some(SettingsAction::ToggleVsync),
        _ => None,
    }
}

// ============================================================================
// Vector Drawing Primitives
// ============================================================================

fn draw_circle(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, rgb: [u8; 3], a: u8) {
    let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb[0], rgb[1], rgb[2], a));
    paint.anti_alias = true;
    pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn draw_stroke_polyline(
    pm: &mut Pixmap,
    pts: &[(f32, f32)],
    width: f32,
    rgb: [u8; 3],
    a: u8,
) {
    if pts.len() < 2 {
        return;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    for &(x, y) in &pts[1..] {
        pb.line_to(x, y);
    }
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb[0], rgb[1], rgb[2], a));
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

// ============================================================================
// 1. 9-Slot Hotbar (Bottom-Center)
// ============================================================================

pub fn draw_hotbar(pm: &mut Pixmap, fonts: &FontPair, selected_slot: usize) {
    let slot_w = 50.0f32;
    let slot_h = 50.0f32;
    let gap = 6.0f32;
    let pad = 8.0f32;
    let total_w = 9.0 * slot_w + 8.0 * gap + pad * 2.0;
    let bar_x = (HUD_WIDTH as f32 - total_w) * 0.5;
    let bar_y = HUD_HEIGHT as f32 - 108.0;

    let active_idx = selected_slot.min(8);
    let active = HOTBAR_SLOTS[active_idx];

    // Active bilingual block title pill directly above hotbar
    let title = format!("[{}]  {}", active_idx + 1, active.label);
    let pill_w = 320.0;
    let pill_x = (HUD_WIDTH as f32 - pill_w) * 0.5;
    draw_pill_alpha(pm, pill_x, bar_y - 30.0, pill_w, 24.0, 10, 15, 24, 218, 7.0);
    draw_text_bilingual(
        pm,
        fonts,
        &title,
        pill_x + 14.0,
        bar_y - 13.5,
        13.8,
        pill_x + pill_w - 10.0,
        [236, 246, 255],
    );

    // Outer translucent hotbar dock
    draw_pill_alpha(pm, bar_x, bar_y, total_w, slot_h + pad * 2.0, 10, 15, 24, 224, 11.0);

    for (idx, slot) in HOTBAR_SLOTS.iter().enumerate() {
        let sx = bar_x + pad + idx as f32 * (slot_w + gap);
        let sy = bar_y + pad;
        let is_sel = idx == active_idx;

        if is_sel {
            draw_pill_alpha(pm, sx - 2.0, sy - 2.0, slot_w + 4.0, slot_h + 4.0, 56, 214, 162, 245, 8.0);
            draw_pill_alpha(pm, sx + 1.0, sy + 1.0, slot_w - 2.0, slot_h - 2.0, 22, 34, 48, 242, 6.0);
        } else {
            draw_pill_alpha(pm, sx, sy, slot_w, slot_h, 20, 27, 38, 214, 6.0);
        }

        // 2.5D isometric-style block swatch inside the slot
        let ix = sx + 10.0;
        let iy = sy + 12.0;
        let iw = slot_w - 20.0;
        let ih = slot_h - 20.0;
        let [r, g, b] = slot.swatch_rgb;
        if slot.is_emissive {
            draw_pill_alpha(pm, ix - 3.0, iy - 3.0, iw + 6.0, ih + 6.0, 255, 232, 186, 85, 6.0);
        }
        let body_a = if slot.is_glass { 165 } else { 245 };
        draw_rect(pm, ix, iy, iw, ih, r, g, b, body_a);
        // Top highlight bevel
        draw_rect(
            pm,
            ix,
            iy,
            iw,
            5.0,
            r.saturating_add(28),
            g.saturating_add(28),
            b.saturating_add(28),
            245,
        );
        // Bottom shadow bevel
        draw_rect(
            pm,
            ix,
            iy + ih - 5.0,
            iw,
            5.0,
            r.saturating_sub(36),
            g.saturating_sub(36),
            b.saturating_sub(36),
            245,
        );
        if let Some([ar, ag, ab]) = slot.accent_rgb {
            if slot.is_glass {
                // Glass sheen + transit APG top header bar
                draw_rect(pm, ix, iy, iw, 6.0, ar, ag, ab, 240);
                draw_rect(pm, ix + 4.0, iy + 9.0, iw - 10.0, 3.0, 238, 250, 255, 195);
            } else {
                // Platform safety stripe / escalator comb / stone joint accent
                draw_rect(pm, ix, iy + ih - 9.0, iw, 4.0, ar, ag, ab, 245);
            }
        }

        // Crisp slot index `1..9` in top-left corner
        let num_str = format!("{}", idx + 1);
        draw_text_bilingual(
            pm,
            fonts,
            &num_str,
            sx + 5.0,
            sy + 13.0,
            11.5,
            sx + 20.0,
            if is_sel { [126, 255, 206] } else { [176, 196, 218] },
        );
    }
}

// ============================================================================
// 2. Floating Remote Player Nameplates (Projected 3D -> 2D)
// ============================================================================

pub fn draw_remote_player_nametags(pm: &mut Pixmap, fonts: &FontPair, tags: &[RemoteNameTag]) {
    for tag in tags {
        let label = format!("{} ({:.0}m)", tag.username, tag.distance_m);
        let pill_w = (label.chars().count() as f32 * 8.2 + 26.0).clamp(84.0, 220.0);
        let pill_h = 24.0;
        let x = (tag.screen_xy[0] - pill_w * 0.5).clamp(8.0, HUD_WIDTH as f32 - pill_w - 8.0);
        let mut y = (tag.screen_xy[1] - pill_h - 6.0).clamp(8.0, HUD_HEIGHT as f32 - pill_h - 8.0);
        // Avoid colliding with the top-center WAILA block card (`x in [415..865], y < 86`)
        if x + pill_w > 415.0 && x < 865.0 && y < 88.0 {
            y = 90.0;
        }

        draw_pill_alpha(pm, x, y, pill_w, pill_h, 10, 16, 26, 225, 7.0);
        draw_circle(pm, x + 11.0, y + 12.0, 4.0, tag.accent_rgb, 245);
        draw_text_bilingual(
            pm,
            fonts,
            &label,
            x + 20.0,
            y + 16.5,
            13.0,
            x + pill_w - 8.0,
            [242, 248, 255],
        );
    }
}

// ============================================================================
// 3. In-Game Chat Feed & Slash Command Bar (`Enter` / `/`)
// ============================================================================

pub fn draw_chat_overlay(
    pm: &mut Pixmap,
    fonts: &FontPair,
    chat: &ChatState,
    input_open: bool,
    now: Instant,
) {
    let x = 18.0f32;
    let w = 472.0f32;
    let input_h = 34.0f32;
    let bottom_y = HUD_HEIGHT as f32 - 122.0;

    // Collect visible chat lines (up to 8 when open, up to 6 fading over 10s when closed)
    let max_lines = if input_open { 8 } else { 6 };
    let mut visible: Vec<(&ChatMessage, f32)> = Vec::new();
    for msg in chat.messages.iter().rev() {
        let age = now.saturating_duration_since(msg.created_at).as_secs_f32();
        let alpha = if input_open {
            1.0
        } else if age < 7.5 {
            1.0
        } else if age < 10.0 {
            1.0 - (age - 7.5) / 2.5
        } else {
            0.0
        };
        if alpha > 0.02 {
            visible.push((msg, alpha));
            if visible.len() >= max_lines {
                break;
            }
        }
    }
    visible.reverse();

    let line_h = 22.0f32;
    if !visible.is_empty() {
        let box_h = visible.len() as f32 * line_h + 14.0;
        let box_y = bottom_y - (if input_open { input_h + 8.0 } else { 0.0 }) - box_h;
        let max_a = visible.iter().map(|(_, a)| *a).fold(0.0f32, f32::max);
        draw_pill_alpha(
            pm,
            x,
            box_y,
            w,
            box_h,
            10,
            15,
            24,
            (208.0 * max_a) as u8,
            9.0,
        );
        for (i, (msg, alpha)) in visible.iter().enumerate() {
            let ly = box_y + 20.0 + i as f32 * line_h;
            let base_rgb = if msg.is_system {
                [146, 232, 188]
            } else {
                [238, 246, 255]
            };
            let rgb = [
                (base_rgb[0] as f32 * (0.45 + 0.55 * alpha)) as u8,
                (base_rgb[1] as f32 * (0.45 + 0.55 * alpha)) as u8,
                (base_rgb[2] as f32 * (0.45 + 0.55 * alpha)) as u8,
            ];
            let line = if msg.is_system {
                format!("• {}", msg.text)
            } else {
                format!("{}: {}", msg.sender, msg.text)
            };
            draw_text_bilingual(pm, fonts, &line, x + 12.0, ly, 13.5, x + w - 12.0, rgb);
        }
    }

    if input_open {
        let iy = bottom_y - input_h;
        draw_pill_alpha(pm, x, iy, w, input_h, 12, 20, 32, 242, 8.0);
        draw_rect(pm, x, iy, 5.0, input_h, 54, 212, 162, 245);
        let blink = ((now.saturating_duration_since(chat.opened_at).as_millis() / 480) % 2) == 0;
        let cursor = if blink { "▌" } else { "" };
        let display = if chat.input_text.is_empty() {
            format!("输入消息或命令 /tp /station /time /train /undo /save /help ...{cursor}")
        } else {
            format!("{}{cursor}", chat.input_text)
        };
        let col = if chat.input_text.is_empty() {
            [138, 162, 188]
        } else {
            [248, 252, 255]
        };
        draw_text_bilingual(
            pm,
            fonts,
            &display,
            x + 14.0,
            iy + 22.0,
            14.2,
            x + w - 12.0,
            col,
        );
    }
}

// ============================================================================
// 4. Interactive FrankRail System Map & Station Fast-Travel Modal (`Tab`)
// ============================================================================

#[allow(clippy::too_many_arguments)]
pub fn draw_system_map_modal(
    pm: &mut Pixmap,
    fonts: &FontPair,
    data: &SystemMapData,
    state: &SystemMapState,
    sim: &TransitSimSnapshot,
    player_pos: DVec3,
    player_yaw_deg: f32,
    remote_positions: &[([f32; 2], [u8; 3])],
) {
    // Full-screen subtle backdrop dim
    draw_rect(pm, 0.0, 0.0, HUD_WIDTH as f32, HUD_HEIGHT as f32, 6, 10, 18, 138);

    // Main translucent glass modal frame
    draw_pill_alpha(
        pm,
        MAP_MODAL_X,
        MAP_MODAL_Y,
        MAP_MODAL_W,
        MAP_MODAL_H,
        11,
        17,
        28,
        244,
        14.0,
    );
    draw_rect(pm, MAP_MODAL_X, MAP_MODAL_Y, MAP_MODAL_W, 5.0, 48, 186, 142, 248);

    // Header
    draw_text_bilingual(
        pm,
        fonts,
        "傅铁线路总览与快捷传送 | FrankRail System Map & Fast Travel",
        MAP_MODAL_X + 20.0,
        MAP_MODAL_Y + 36.0,
        20.0,
        MAP_MODAL_X + 740.0,
        [242, 248, 255],
    );
    let stats_str = format!(
        "{} 条轨道 · {} 座车站 · {} 节运行列车 · 点击站点或 ↑/↓+Enter 传送 · 滚轮缩放 · Tab/Esc 关闭",
        data.rails.len(),
        data.stations.len(),
        sim.cars.len()
    );
    draw_text_bilingual(
        pm,
        fonts,
        &stats_str,
        MAP_MODAL_X + 20.0,
        MAP_MODAL_Y + 54.0,
        12.5,
        MAP_MODAL_X + MAP_MODAL_W - 20.0,
        [152, 182, 212],
    );

    // Left Map Canvas Background + Subtle Coordinate Grid
    draw_pill_alpha(
        pm,
        MAP_CANVAS_X,
        MAP_CANVAS_Y,
        MAP_CANVAS_W,
        MAP_CANVAS_H,
        8,
        13,
        22,
        246,
        10.0,
    );
    for gx in 1..6 {
        let lx = MAP_CANVAS_X + MAP_CANVAS_W * (gx as f32 / 6.0);
        draw_rect(pm, lx, MAP_CANVAS_Y + 6.0, 1.0, MAP_CANVAS_H - 12.0, 26, 38, 56, 150);
    }
    for gy in 1..5 {
        let ly = MAP_CANVAS_Y + MAP_CANVAS_H * (gy as f32 / 5.0);
        draw_rect(pm, MAP_CANVAS_X + 6.0, ly, MAP_CANVAS_W - 12.0, 1.0, 26, 38, 56, 150);
    }

    let in_canvas = |x: f32, y: f32| -> bool {
        x >= MAP_CANVAS_X + 4.0
            && x <= MAP_CANVAS_X + MAP_CANVAS_W - 4.0
            && y >= MAP_CANVAS_Y + 4.0
            && y <= MAP_CANVAS_Y + MAP_CANVAS_H - 4.0
    };

    // Plot ALL 12,468 real rail segments in their actual route colors!
    let mut seg_buf: Vec<(f32, f32)> = Vec::with_capacity(6);
    for seg in &data.rails {
        seg_buf.clear();
        let mut any_in = false;
        for &[wx, wz] in &seg.pts {
            let (px, py) = world_to_map_px(wx, wz, data, state);
            if in_canvas(px, py) {
                any_in = true;
            }
            seg_buf.push((
                px.clamp(MAP_CANVAS_X + 4.0, MAP_CANVAS_X + MAP_CANVAS_W - 4.0),
                py.clamp(MAP_CANVAS_Y + 4.0, MAP_CANVAS_Y + MAP_CANVAS_H - 4.0),
            ));
        }
        if any_in {
            let w = if seg.is_hsr { 2.0 } else { 1.4 };
            draw_stroke_polyline(pm, &seg_buf, w, seg.color, 205);
        }
    }

    // Plot stations (pass 1: station dots, then live trains, then pass 2: anti-overlap label pills on top!)
    let filtered = data.filtered_station_indices(&state.search_query);
    let selected_st_idx = filtered.get(state.selected_idx).copied();

    for (order, &st_idx) in filtered.iter().enumerate() {
        let st = &data.stations[st_idx];
        let (sx, sy) = world_to_map_px(st.center[0] as f32, st.center[2] as f32, data, state);
        if !in_canvas(sx, sy) {
            continue;
        }
        let is_selected = selected_st_idx == Some(st_idx);
        let is_major = st.platform_count >= 6 || order < 14;
        let rad = if is_selected {
            6.5
        } else if is_major {
            4.2
        } else {
            2.4
        };
        if is_selected {
            draw_circle(pm, sx, sy, 10.5, [56, 224, 172], 125);
        }
        draw_circle(pm, sx, sy, rad + 1.0, [10, 15, 24], 235);
        draw_circle(pm, sx, sy, rad, if is_selected { [96, 255, 198] } else { st.color }, 255);
    }

    // Plot live moving trains (draw cab cars as crisp glowing amber/gold dots beneath station labels!)
    for car in &sim.cars {
        if !car.is_cab {
            continue;
        }
        let (tx, ty) = world_to_map_px(car.pos.x, car.pos.z, data, state);
        if in_canvas(tx, ty) {
            draw_circle(pm, tx, ty, 3.2, [255, 214, 72], 230);
            draw_circle(pm, tx, ty, 1.6, [255, 252, 236], 255);
        }
    }

    // Pass 2: Anti-overlap station label pills cleanly on top of rails & live train dots!
    let mut placed_labels: Vec<[f32; 4]> = Vec::with_capacity(32);
    // Reserve legend area so no label overlaps the bottom-left legend pill
    placed_labels.push([
        MAP_CANVAS_X + 8.0,
        MAP_CANVAS_Y + MAP_CANVAS_H - 36.0,
        MAP_CANVAS_X + 350.0,
        MAP_CANVAS_Y + MAP_CANVAS_H - 2.0,
    ]);
    // Place selected station label first so it always wins priority
    let label_order: Vec<(usize, usize)> = selected_st_idx
        .into_iter()
        .map(|s| (0usize, s))
        .chain(
            filtered
                .iter()
                .enumerate()
                .filter(|&(_, &s)| Some(s) != selected_st_idx)
                .map(|(o, &s)| (o + 1, s)),
        )
        .collect();
    for (order, st_idx) in label_order {
        let st = &data.stations[st_idx];
        let is_selected = selected_st_idx == Some(st_idx);
        let is_major = st.platform_count >= 6 || order < 16;
        if !is_selected && (!is_major || placed_labels.len() >= 20) {
            continue;
        }
        let (sx, sy) = world_to_map_px(st.center[0] as f32, st.center[2] as f32, data, state);
        if !in_canvas(sx, sy) {
            continue;
        }
        let text_w: f32 = st
            .short_label
            .chars()
            .map(|c| if c.is_ascii() { 7.4 } else { 12.2 })
            .sum();
        let lw = (text_w + 14.0).clamp(48.0, 146.0);
        let lh = 18.0;
        let lx = sx + 8.0;
        let ly = sy - 9.0;
        if lx + lw <= MAP_CANVAS_X + MAP_CANVAS_W - 6.0 && ly >= MAP_CANVAS_Y + 6.0 {
            let rect = [lx, ly, lx + lw, ly + lh];
            let overlaps = !is_selected
                && placed_labels.iter().any(|r| {
                    rect[0] < r[2] + 6.0
                        && rect[2] + 6.0 > r[0]
                        && rect[1] < r[3] + 4.0
                        && rect[3] + 4.0 > r[1]
                });
            if !overlaps {
                placed_labels.push(rect);
                draw_pill_alpha(
                    pm,
                    lx,
                    ly,
                    lw,
                    lh,
                    if is_selected { 22 } else { 10 },
                    if is_selected { 64 } else { 18 },
                    if is_selected { 52 } else { 30 },
                    236,
                    4.0,
                );
                draw_text_bilingual(
                    pm,
                    fonts,
                    &st.short_label,
                    lx + 6.0,
                    ly + 13.4,
                    11.8,
                    lx + lw - 4.0,
                    if is_selected { [255, 255, 255] } else { [228, 240, 252] },
                );
            }
        }
    }

    // Plot remote multiplayer players
    for &(rpos, rcol) in remote_positions {
        let (rx, ry) = world_to_map_px(rpos[0], rpos[1], data, state);
        if in_canvas(rx, ry) {
            draw_circle(pm, rx, ry, 5.5, [10, 16, 24], 235);
            draw_circle(pm, rx, ry, 4.0, rcol, 255);
        }
    }

    // Plot Player Position + Facing Arrow Marker
    let (px, py) = world_to_map_px(player_pos.x as f32, player_pos.z as f32, data, state);
    if in_canvas(px, py) {
        draw_circle(pm, px, py, 10.0, [36, 218, 255], 95);
        draw_circle(pm, px, py, 5.5, [10, 16, 24], 245);
        draw_circle(pm, px, py, 4.2, [64, 242, 255], 255);
        let yaw = player_yaw_deg.to_radians();
        let dx = -yaw.sin() * 14.0;
        let dz = yaw.cos() * 14.0;
        draw_stroke_polyline(pm, &[(px, py), (px + dx, py + dz)], 2.6, [120, 248, 255], 255);
    }

    // Map Legend Strip (bottom-left of canvas)
    let leg_x = MAP_CANVAS_X + 12.0;
    let leg_y = MAP_CANVAS_Y + MAP_CANVAS_H - 30.0;
    draw_pill_alpha(pm, leg_x, leg_y, 332.0, 22.0, 10, 16, 26, 215, 6.0);
    draw_circle(pm, leg_x + 12.0, leg_y + 11.0, 4.0, [64, 242, 255], 255);
    draw_text_bilingual(pm, fonts, "你 You", leg_x + 21.0, leg_y + 15.0, 11.5, leg_x + 74.0, [222, 238, 252]);
    draw_circle(pm, leg_x + 86.0, leg_y + 11.0, 3.5, [255, 214, 72], 255);
    draw_text_bilingual(pm, fonts, "实时列车 Live Trains", leg_x + 95.0, leg_y + 15.0, 11.5, leg_x + 216.0, [222, 238, 252]);
    draw_circle(pm, leg_x + 228.0, leg_y + 11.0, 3.8, [48, 186, 142], 255);
    draw_text_bilingual(pm, fonts, "车站 Station", leg_x + 237.0, leg_y + 15.0, 11.5, leg_x + 328.0, [222, 238, 252]);

    // Right Sidebar: Search Input + Scrollable Station Fast-Travel List
    draw_pill_alpha(pm, MAP_SIDE_X, MAP_SIDE_Y, MAP_SIDE_W, 38.0, 18, 26, 40, 242, 8.0);
    draw_rect(pm, MAP_SIDE_X, MAP_SIDE_Y, 4.0, 38.0, 56, 214, 162, 245);
    let search_txt = if state.search_query.is_empty() {
        format!("搜索车站 Search ({} 站)...", data.stations.len())
    } else {
        format!("{}▌", state.search_query)
    };
    draw_text_bilingual(
        pm,
        fonts,
        &search_txt,
        MAP_SIDE_X + 14.0,
        MAP_SIDE_Y + 24.0,
        14.0,
        MAP_SIDE_X + MAP_SIDE_W - 10.0,
        if state.search_query.is_empty() {
            [142, 168, 194]
        } else {
            [248, 252, 255]
        },
    );

    let match_info = format!("匹配 {} / {} 座车站", filtered.len(), data.stations.len());
    draw_text_bilingual(
        pm,
        fonts,
        &match_info,
        MAP_SIDE_X + 4.0,
        MAP_SIDE_Y + 50.0,
        11.8,
        MAP_SIDE_X + MAP_SIDE_W,
        [140, 168, 198],
    );

    for row in 0..MAP_VISIBLE_ROWS {
        let idx = state.scroll_offset + row;
        let Some(&st_idx) = filtered.get(idx) else {
            break;
        };
        let st = &data.stations[st_idx];
        let ry = MAP_LIST_Y + row as f32 * MAP_ROW_H;
        let is_sel = idx == state.selected_idx;

        if is_sel {
            draw_pill_alpha(pm, MAP_SIDE_X, ry, MAP_SIDE_W, MAP_ROW_H - 4.0, 28, 72, 66, 238, 7.0);
        } else {
            draw_pill_alpha(pm, MAP_SIDE_X, ry, MAP_SIDE_W, MAP_ROW_H - 4.0, 16, 23, 35, 224, 7.0);
        }
        draw_rect(pm, MAP_SIDE_X + 4.0, ry + 5.0, 4.0, MAP_ROW_H - 14.0, st.color[0], st.color[1], st.color[2], 245);

        draw_text_bilingual(
            pm,
            fonts,
            &st.display_name,
            MAP_SIDE_X + 16.0,
            ry + 16.0,
            13.5,
            MAP_SIDE_X + MAP_SIDE_W - 64.0,
            if is_sel { [255, 255, 255] } else { [228, 238, 250] },
        );

        let dist_m = ((st.center[0] - player_pos.x).powi(2) + (st.center[2] - player_pos.z).powi(2)).sqrt();
        let sub = format!(
            "{} 月台 · ({:.0}, {:.0}, {:.0}) · {:.0}m",
            st.platform_count, st.center[0], st.center[1], st.center[2], dist_m
        );
        draw_text_bilingual(
            pm,
            fonts,
            &sub,
            MAP_SIDE_X + 16.0,
            ry + 30.0,
            11.0,
            MAP_SIDE_X + MAP_SIDE_W - 10.0,
            [148, 174, 202],
        );

        if is_sel {
            draw_pill_alpha(pm, MAP_SIDE_X + MAP_SIDE_W - 56.0, ry + 7.0, 48.0, 20.0, 48, 196, 146, 245, 5.0);
            draw_text_bilingual(
                pm,
                fonts,
                "传送",
                MAP_SIDE_X + MAP_SIDE_W - 46.0,
                ry + 21.0,
                11.8,
                MAP_SIDE_X + MAP_SIDE_W - 10.0,
                [10, 18, 24],
            );
        }
    }
}

// ============================================================================
// 5. Graphics Settings Panel (`G`)
// ============================================================================

pub fn draw_graphics_settings_modal(
    pm: &mut Pixmap,
    fonts: &FontPair,
    settings: GraphicsSettingsView,
) {
    draw_rect(pm, 0.0, 0.0, HUD_WIDTH as f32, HUD_HEIGHT as f32, 6, 10, 18, 118);
    draw_pill_alpha(
        pm,
        SET_MODAL_X,
        SET_MODAL_Y,
        SET_MODAL_W,
        SET_MODAL_H,
        11,
        17,
        28,
        244,
        14.0,
    );
    draw_rect(pm, SET_MODAL_X, SET_MODAL_Y, SET_MODAL_W, 5.0, 68, 178, 242, 248);

    draw_text_bilingual(
        pm,
        fonts,
        "画质设置 | Graphics Settings",
        SET_MODAL_X + 22.0,
        SET_MODAL_Y + 38.0,
        20.0,
        SET_MODAL_X + SET_MODAL_W - 22.0,
        [242, 248, 255],
    );
    draw_text_bilingual(
        pm,
        fonts,
        "点击开关或按 1-5 快捷键实时生效 · G / Esc 关闭",
        SET_MODAL_X + 22.0,
        SET_MODAL_Y + 56.0,
        12.5,
        SET_MODAL_X + SET_MODAL_W - 22.0,
        [152, 180, 210],
    );

    let rows: [(&str, String, bool); 5] = [
        (
            "[1] 软阴影 | PCF Soft Shadows (2048²)",
            if settings.shadows_enabled { "开启 ON".into() } else { "关闭 OFF".into() },
            settings.shadows_enabled,
        ),
        (
            "[2] 多重采样抗锯齿 | MSAA Anti-Aliasing",
            if settings.msaa_samples >= 4 { "4× MSAA".into() } else { "1× OFF".into() },
            settings.msaa_samples >= 4,
        ),
        (
            "[3] 泛光辉光 | HDR Emissive Bloom",
            if settings.bloom_enabled { "开启 ON".into() } else { "关闭 OFF".into() },
            settings.bloom_enabled,
        ),
        (
            "[4] 视距 | Render Distance (6-24)",
            format!("[-]  {} 区块  [+]", settings.render_distance),
            true,
        ),
        (
            "[5] 垂直同步 | VSync",
            if settings.vsync_enabled { "开启 ON".into() } else { "关闭 OFF".into() },
            settings.vsync_enabled,
        ),
    ];

    for (idx, (label, val, active)) in rows.iter().enumerate() {
        let ry = SET_MODAL_Y + 68.0 + idx as f32 * 52.0;
        draw_pill_alpha(
            pm,
            SET_MODAL_X + 18.0,
            ry,
            SET_MODAL_W - 36.0,
            44.0,
            18,
            26,
            40,
            234,
            8.0,
        );
        draw_text_bilingual(
            pm,
            fonts,
            label,
            SET_MODAL_X + 32.0,
            ry + 27.0,
            14.5,
            SET_MODAL_X + SET_MODAL_W - 165.0,
            [232, 242, 252],
        );

        let pill_w = 128.0;
        let px = SET_MODAL_X + SET_MODAL_W - pill_w - 28.0;
        let (br, bg, bb) = if *active { (46, 176, 130) } else { (72, 82, 98) };
        draw_pill_alpha(pm, px, ry + 8.0, pill_w, 28.0, br, bg, bb, 242, 6.0);
        draw_text_bilingual(
            pm,
            fonts,
            val,
            px + 12.0,
            ry + 26.5,
            13.2,
            px + pill_w - 8.0,
            [255, 255, 255],
        );
    }

    draw_text_bilingual(
        pm,
        fonts,
        "提示: 视距亦可在任意时刻按 - / = 调整",
        SET_MODAL_X + 22.0,
        SET_MODAL_Y + SET_MODAL_H - 16.0,
        12.2,
        SET_MODAL_X + SET_MODAL_W - 22.0,
        [146, 174, 204],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mtr_data::load_mtr_overworld;
    use crate::pids_atlas::load_font_pair;
    use std::path::PathBuf;

    #[test]
    fn system_map_indexes_all_12468_rails_and_443_stations_and_rasterizes_cleanly() {
        let save = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("run")
            .join("saves")
            .join("jcmbench");
        if !save.join("mtr").join("minecraft").join("overworld").exists() {
            return;
        }
        let world = load_mtr_overworld(&save).expect("load mtr overworld");
        let map_data = SystemMapData::build(&world);
        assert_eq!(map_data.rails.len(), 12_468);
        assert_eq!(map_data.stations.len(), 443);

        // Bilingual search works for both Chinese and English queries
        let zh = map_data.filtered_station_indices("树园北");
        assert!(!zh.is_empty(), "must match 树园北");
        let en = map_data.filtered_station_indices("north treetrunk");
        assert!(!en.is_empty(), "must match North Treetrunk");

        // Rasterize full System Map modal to 1280x720 Pixmap without panics and verify non-empty pixels!
        let fonts = load_font_pair(None);
        let mut pm = Pixmap::new(HUD_WIDTH, HUD_HEIGHT).unwrap();
        let state = SystemMapState::default();
        let snap = TransitSimSnapshot::default();
        draw_system_map_modal(
            &mut pm,
            &fonts,
            &map_data,
            &state,
            &snap,
            DVec3::new(186.5, 72.0, -389.5),
            0.0,
            &[],
        );
        let non_zero = pm.data().chunks_exact(4).filter(|p| p[3] > 200).count();
        assert!(non_zero > 200_000, "system map modal must render rich pixels");
    }
}
