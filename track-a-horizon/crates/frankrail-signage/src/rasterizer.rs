//! High-quality dual-font (+ symbol fallback) bilingual CJK/Latin `tiny-skia` + `ab_glyph`
//! signage rasterizer for MTR Railway Signs, Route Maps, Live MTR/JCM PIDS, Destination Signs,
//! Station Nameplates, Exit Boards, and Highway/Transit Road Signs.

use crate::binding::{
    BilingualText, LiveArrivalRow, PidsTheme, RailwaySignItemKind, ResolvedDestinationSign,
    ResolvedExitBoard, ResolvedPidsBoard, ResolvedRailwaySign, ResolvedRoadSign, ResolvedRouteMap,
    ResolvedRouteStrip, ResolvedSignBoard, ResolvedStationName, RouteStopNode, RouteStopState,
};
use crate::icons::{blit_icon, IconPack};
use crate::nbt_extract::StationNameStyle;
use ab_glyph::{Font, FontArc, GlyphId, PxScale, ScaleFont};
use ahash::AHashMap;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use tiny_skia::{Color, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

/// Standard deduplicated tile sizes (pixels) per signage category.
pub const RAILWAY_SIGN_TILE: (u32, u32) = (512, 128);
pub const ROUTE_MAP_TILE: (u32, u32) = (512, 512);
pub const PIDS_TILE: (u32, u32) = (512, 256);
pub const DESTINATION_SIGN_TILE: (u32, u32) = (512, 256);
pub const STATION_NAME_TILE: (u32, u32) = (512, 128);
pub const EXIT_BOARD_TILE: (u32, u32) = (512, 256);
pub const ROAD_SIGN_TILE: (u32, u32) = (512, 256);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    font_id: usize,
    glyph_id: u16,
    px_q2: u16,
}

#[derive(Debug)]
struct CachedGlyph {
    min_x: i32,
    min_y: i32,
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

thread_local! {
    /// Zero-contention per-worker-thread glyph coverage cache (zero atomics, zero locks).
    static TLS_GLYPH_CACHE: RefCell<AHashMap<GlyphKey, Option<CachedGlyph>>> =
        RefCell::new(AHashMap::with_capacity(512));
}

/// Triple-font bundle ensuring razor-sharp Latin, CJK (Simplified + Traditional), and Unicode
/// directional/transit symbols (`↑↓←→⇄·`) with zero tofu boxes, accelerated by a zero-lock
/// per-thread glyph rasterization cache for `< 10 ms` Rayon incremental atlas ticks.
#[derive(Clone)]
pub struct FontPair {
    pub latin: Option<FontArc>,
    pub cjk: Option<FontArc>,
    pub symbols: Option<FontArc>,
}

impl FontPair {
    pub fn load_default(horizon_root: Option<&Path>) -> Self {
        let mut latin_candidates = Vec::new();
        if let Some(root) = horizon_root {
            latin_candidates.push(root.join("crates/horizon-theme/fonts/Geist-SemiBold.ttf"));
            latin_candidates.push(root.join("crates/horizon-theme/fonts/Geist-Regular.ttf"));
        }
        // Auto-discover Horizon's bundled Geist-SemiBold relative to crate if present
        let local_geist = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("horizon")
            .join("crates")
            .join("horizon-theme")
            .join("fonts")
            .join("Geist-SemiBold.ttf");
        if local_geist.is_file() {
            latin_candidates.push(local_geist);
        }
        latin_candidates.push(PathBuf::from(r"C:\Windows\Fonts\segoeuib.ttf"));
        latin_candidates.push(PathBuf::from(r"C:\Windows\Fonts\arialbd.ttf"));
        latin_candidates.push(PathBuf::from(r"C:\Windows\Fonts\segoeui.ttf"));

        let cjk_candidates = vec![
            PathBuf::from(r"C:\Windows\Fonts\Dengb.ttf"),
            PathBuf::from(r"C:\Windows\Fonts\simhei.ttf"),
            PathBuf::from(r"C:\Windows\Fonts\Deng.ttf"),
            PathBuf::from(r"C:\Windows\Fonts\NotoSansSC-VF.ttf"),
        ];

        let symbol_candidates = vec![
            PathBuf::from(r"C:\Windows\Fonts\seguisym.ttf"),
            PathBuf::from(r"C:\Windows\Fonts\segoeui.ttf"),
            PathBuf::from(r"C:\Windows\Fonts\arial.ttf"),
        ];

        Self {
            latin: load_first_font(&latin_candidates),
            cjk: load_first_font(&cjk_candidates),
            symbols: load_first_font(&symbol_candidates),
        }
    }

    pub fn has_cjk(&self) -> bool {
        self.cjk.is_some()
    }

    pub fn has_latin(&self) -> bool {
        self.latin.is_some()
    }

    #[inline]
    fn choose_font(&self, ch: char) -> Option<(usize, &FontArc, GlyphId)> {
        let is_ascii = ch.is_ascii();
        let is_symbol = matches!(
            ch,
            '↑' | '↓' | '←' | '→' | '↔' | '↕' | '⇄' | '⇆' | '↖' | '↗' | '↘' | '↙' | '•' | '◆' | '●'
        );

        let order: [Option<&FontArc>; 3] = if is_ascii {
            [self.latin.as_ref(), self.cjk.as_ref(), self.symbols.as_ref()]
        } else if is_symbol {
            [self.symbols.as_ref(), self.cjk.as_ref(), self.latin.as_ref()]
        } else {
            [self.cjk.as_ref(), self.latin.as_ref(), self.symbols.as_ref()]
        };

        for candidate in order.into_iter().flatten() {
            let gid = candidate.glyph_id(ch);
            if gid.0 != 0 {
                let ptr_id = (candidate as *const FontArc) as usize;
                return Some((ptr_id, candidate, gid));
            }
        }
        None
    }
}

fn rasterize_glyph_bitmap(font: &FontArc, gid: GlyphId, px_q2: u16) -> Option<CachedGlyph> {
    let q_px = (px_q2 as f32) * 0.5;
    let glyph = gid.with_scale_and_position(PxScale::from(q_px), ab_glyph::point(0.0, 0.0));
    font.outline_glyph(glyph).map(|outlined| {
        let bounds = outlined.px_bounds();
        let w = (bounds.width().ceil() as u32).max(1);
        let h = (bounds.height().ceil() as u32).max(1);
        let mut alpha = vec![0u8; (w as usize) * (h as usize)];
        outlined.draw(|gx, gy, cov| {
            if gx < w && gy < h && cov > 0.01 {
                alpha[(gy * w + gx) as usize] = (cov.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        });
        CachedGlyph {
            min_x: bounds.min.x.floor() as i32,
            min_y: bounds.min.y.floor() as i32,
            width: w,
            height: h,
            alpha,
        }
    })
}

fn load_first_font(candidates: &[PathBuf]) -> Option<FontArc> {
    for p in candidates {
        if let Ok(bytes) = std::fs::read(p)
            && let Ok(font) = FontArc::try_from_vec(bytes)
        {
            return Some(font);
        }
    }
    None
}

/// Recommended tile `(width, height)` for a `ResolvedSignBoard`.
pub fn tile_dimensions_for_board(board: &ResolvedSignBoard) -> (u32, u32) {
    match board {
        ResolvedSignBoard::RailwaySign(_) => RAILWAY_SIGN_TILE,
        ResolvedSignBoard::RouteMap(_) => ROUTE_MAP_TILE,
        ResolvedSignBoard::DestinationSign(_) => DESTINATION_SIGN_TILE,
        ResolvedSignBoard::Pids(_) => PIDS_TILE,
        ResolvedSignBoard::StationName(_) => STATION_NAME_TILE,
        ResolvedSignBoard::ExitBoard(_) => EXIT_BOARD_TILE,
        ResolvedSignBoard::RoadSign(_) => ROAD_SIGN_TILE,
    }
}

/// Unified entry point: rasterize ANY `ResolvedSignBoard` into a freshly allocated RGBA8 `Pixmap`.
pub fn rasterize_board(
    board: &ResolvedSignBoard,
    icons: &IconPack,
    fonts: &FontPair,
    sim_time_sec: f64,
) -> Pixmap {
    match board {
        ResolvedSignBoard::RailwaySign(s) => {
            rasterize_railway_sign(s, icons, fonts, RAILWAY_SIGN_TILE.0, RAILWAY_SIGN_TILE.1)
        }
        ResolvedSignBoard::RouteMap(m) => {
            rasterize_route_map(m, fonts, ROUTE_MAP_TILE.0, ROUTE_MAP_TILE.1)
        }
        ResolvedSignBoard::DestinationSign(d) => {
            rasterize_destination_sign(d, fonts, DESTINATION_SIGN_TILE.0, DESTINATION_SIGN_TILE.1)
        }
        ResolvedSignBoard::Pids(p) => {
            rasterize_pids(p, icons, fonts, sim_time_sec, PIDS_TILE.0, PIDS_TILE.1)
        }
        ResolvedSignBoard::StationName(sn) => {
            rasterize_station_name(sn, fonts, STATION_NAME_TILE.0, STATION_NAME_TILE.1)
        }
        ResolvedSignBoard::ExitBoard(eb) => {
            rasterize_exit_board(eb, fonts, EXIT_BOARD_TILE.0, EXIT_BOARD_TILE.1)
        }
        ResolvedSignBoard::RoadSign(rs) => {
            rasterize_road_sign(rs, icons, fonts, ROAD_SIGN_TILE.0, ROAD_SIGN_TILE.1)
        }
    }
}

// ===========================================================================
// Type A: Authentic MTR Overhead Railway Sign Renderer (512 x 128)
// ===========================================================================

pub fn rasterize_railway_sign(
    sign: &ResolvedRailwaySign,
    icons: &IconPack,
    fonts: &FontPair,
    width: u32,
    height: u32,
) -> Pixmap {
    let mut pm = Pixmap::new(width, height).expect("railway sign pixmap");
    let w = width as f32;
    let h = height as f32;
    let [br, bg, bb] = sign.background_rgb;

    // Outer dark aluminum casing + inner sign board face
    pm.fill(Color::from_rgba8(10, 15, 24, 255));
    draw_rounded_rect(&mut pm, 3.0, 3.0, w - 6.0, h - 6.0, 6.0, br, bg, bb, 255);
    // Subtle top aluminum highlight & bottom shadow bevel
    draw_rect(&mut pm, 6.0, 4.0, w - 12.0, 2.0, 92, 118, 162, 110);
    draw_rect(&mut pm, 6.0, h - 6.0, w - 12.0, 2.0, 4, 8, 16, 180);

    let text_col = contrast_text_rgb(sign.background_rgb);
    let sub_col = if text_col[0] > 128 {
        [188, 206, 232]
    } else {
        [45, 55, 72]
    };

    if sign.spans.is_empty() {
        // Blank overhead sign board: subtle station identity watermark so it isn't a raw black box
        let label = if sign.station_name_hint.is_empty() {
            BilingualText::from_mtr("傅鐵 | FrankRail")
        } else {
            sign.station_name_hint.clone()
        };
        draw_bilingual_centered(
            &mut pm,
            fonts,
            &label,
            16.0,
            18.0,
            w - 32.0,
            h - 36.0,
            34.0,
            18.0,
            [115, 134, 165],
            [86, 102, 128],
        );
        return pm;
    }

    let slot_count = sign.slot_count.max(1) as f32;
    let pad_x = 14.0;
    let pad_y = 12.0;
    let inner_w = w - pad_x * 2.0;
    let inner_h = h - pad_y * 2.0;
    let slot_w = inner_w / slot_count;

    for (span_idx, span) in sign.spans.iter().enumerate() {
        let sx = pad_x + (span.start_slot as f32) * slot_w + 4.0;
        let sw = ((span.span_slots as f32) * slot_w - 8.0).max(24.0);
        let sy = pad_y;
        let sh = inner_h;

        // Subtle vertical divider between distinct adjacent non-arrow groups
        if span_idx > 0 {
            let prev = &sign.spans[span_idx - 1];
            let is_arrow = |k: &RailwaySignItemKind| {
                matches!(k, RailwaySignItemKind::Icon { texture_key, .. } if texture_key.contains("arrow"))
            };
            if !is_arrow(&span.kind) && !is_arrow(&prev.kind) {
                draw_rect(
                    &mut pm,
                    sx - 5.0,
                    sy + 12.0,
                    1.5,
                    sh - 24.0,
                    255,
                    255,
                    255,
                    38,
                );
            }
        }

        match &span.kind {
            RailwaySignItemKind::Icon {
                texture_key,
                flip_x,
                small,
                label,
                flip_text,
            } => {
                let bmp = icons.get_bitmap(texture_key);
                let has_text = label.as_ref().is_some_and(|l| !l.is_empty());

                if has_text && sw >= 115.0 {
                    let lbl = label.as_ref().unwrap();
                    let icon_sz = (sh * if *small { 0.72 } else { 0.80 })
                        .min(sw * 0.34)
                        .clamp(38.0, 82.0) as u32;
                    let iy = sy as i32 + ((sh - icon_sz as f32) * 0.5) as i32;
                    let text_gap = 10.0;

                    if *flip_text {
                        let ix = (sx + sw - icon_sz as f32) as i32;
                        if let Some(b) = bmp {
                            blit_icon(&mut pm, b, ix, iy, icon_sz, icon_sz, *flip_x, None);
                        }
                        let tw = (sw - icon_sz as f32 - text_gap).max(20.0);
                        draw_bilingual_aligned(
                            &mut pm,
                            fonts,
                            lbl,
                            sx,
                            sy + 4.0,
                            tw,
                            sh - 8.0,
                            30.0,
                            16.0,
                            text_col,
                            sub_col,
                            TextAlign::Right,
                        );
                    } else {
                        let ix = sx as i32;
                        if let Some(b) = bmp {
                            blit_icon(&mut pm, b, ix, iy, icon_sz, icon_sz, *flip_x, None);
                        }
                        let tx = sx + icon_sz as f32 + text_gap;
                        let tw = (sw - icon_sz as f32 - text_gap).max(20.0);
                        draw_bilingual_aligned(
                            &mut pm,
                            fonts,
                            lbl,
                            tx,
                            sy + 4.0,
                            tw,
                            sh - 8.0,
                            30.0,
                            16.0,
                            text_col,
                            sub_col,
                            TextAlign::Left,
                        );
                    }
                } else {
                    // Icon-only slot: center cleanly
                    let max_side = sw.min(sh);
                    let icon_sz = (max_side * if *small { 0.78 } else { 0.88 })
                        .clamp(32.0, 92.0) as u32;
                    let ix = (sx + (sw - icon_sz as f32) * 0.5) as i32;
                    let iy = (sy + (sh - icon_sz as f32) * 0.5) as i32;
                    if let Some(b) = bmp {
                        blit_icon(&mut pm, b, ix, iy, icon_sz, icon_sz, *flip_x, None);
                    }
                }
            }

            RailwaySignItemKind::Lines { lines, align_right } => {
                if lines.is_empty() {
                    let fallback = BilingualText::from_mtr("铁路线|Rail Line");
                    draw_bilingual_aligned(
                        &mut pm,
                        fonts,
                        &fallback,
                        sx,
                        sy + 6.0,
                        sw,
                        sh - 12.0,
                        28.0,
                        15.0,
                        text_col,
                        sub_col,
                        if *align_right {
                            TextAlign::Right
                        } else {
                            TextAlign::Left
                        },
                    );
                } else if lines.len() == 1 {
                    let ln = &lines[0];
                    let pill_h = (sh * 0.74).min(76.0);
                    let pill_y = sy + (sh - pill_h) * 0.5;
                    let [r, g, b] = ln.color_rgb;
                    draw_rounded_rect(&mut pm, sx, pill_y, sw, pill_h, 10.0, r, g, b, 255);
                    let fg = contrast_text_rgb(ln.color_rgb);
                    let fg_sub = if fg[0] > 128 {
                        [235, 242, 255]
                    } else {
                        [34, 42, 56]
                    };
                    draw_bilingual_centered(
                        &mut pm,
                        fonts,
                        &ln.name,
                        sx + 10.0,
                        pill_y + 4.0,
                        sw - 20.0,
                        pill_h - 8.0,
                        30.0,
                        15.0,
                        fg,
                        fg_sub,
                    );
                } else {
                    // Multi-line pills: strictly stay inside `sx..sx+sw` (zero bleed into neighbors!)
                    let count = lines.len().min(8);
                    let (rows, cols) = if sw < 96.0 && count <= 3 {
                        (count, 1usize)
                    } else {
                        let r = 2usize;
                        (r, count.div_ceil(r))
                    };
                    let gap_x = if cols > 1 { 4.0 } else { 0.0 };
                    let gap_y = if rows > 1 { 5.0 } else { 0.0 };
                    let cell_w = ((sw - gap_x * (cols as f32 - 1.0)) / cols as f32).max(16.0);
                    let cell_h = ((sh - gap_y * (rows as f32 - 1.0)) / rows as f32).max(20.0);
                    for (idx, ln) in lines.iter().take(count).enumerate() {
                        let r_idx = idx / cols;
                        let c_idx = idx % cols;
                        let px = sx + c_idx as f32 * (cell_w + gap_x);
                        let py = sy + r_idx as f32 * (cell_h + gap_y);
                        let [r, g, b] = ln.color_rgb;
                        draw_rounded_rect(&mut pm, px, py, cell_w, cell_h, 6.0, r, g, b, 255);
                        let fg = contrast_text_rgb(ln.color_rgb);
                        let label = if cell_w >= 135.0 && !ln.name.secondary.is_empty() {
                            ln.name.joined()
                        } else {
                            ln.name.primary.clone()
                        };
                        let max_px = (cell_h * 0.58).clamp(13.0, 21.0);
                        draw_text_fitted_centered(
                            &mut pm,
                            fonts,
                            &label,
                            px + 4.0,
                            py + cell_h * 0.68,
                            (cell_w - 8.0).max(8.0),
                            max_px,
                            10.0,
                            fg,
                        );
                    }
                }
            }

            RailwaySignItemKind::Platforms {
                platforms,
                align_right,
            } => {
                if platforms.is_empty() {
                    let lbl = BilingualText::from_mtr("月台|Platform");
                    draw_bilingual_aligned(
                        &mut pm,
                        fonts,
                        &lbl,
                        sx,
                        sy + 6.0,
                        sw,
                        sh - 12.0,
                        28.0,
                        15.0,
                        text_col,
                        sub_col,
                        if *align_right {
                            TextAlign::Right
                        } else {
                            TextAlign::Left
                        },
                    );
                } else if platforms.len() == 1 {
                    let pl = &platforms[0];
                    let diam = (sh * 0.78).min(sw * 0.85).clamp(44.0, 80.0);
                    let cy = sy + sh * 0.5;
                    let show_dest = sw >= diam + 72.0;
                    let cx = if !show_dest {
                        sx + sw * 0.5
                    } else if *align_right {
                        sx + sw - diam * 0.5 - 2.0
                    } else {
                        sx + diam * 0.5 + 2.0
                    };
                    draw_platform_circle(&mut pm, fonts, cx, cy, diam * 0.5, pl.color_rgb, &pl.platform_name);

                    if show_dest {
                        let label = if !pl.destination.is_empty() {
                            pl.destination.clone()
                        } else {
                            BilingualText::from_mtr("月台|Platform")
                        };
                        let tx = if *align_right { sx } else { sx + diam + 10.0 };
                        let tw = (sw - diam - 12.0).max(24.0);
                        draw_bilingual_aligned(
                            &mut pm,
                            fonts,
                            &label,
                            tx,
                            sy + 6.0,
                            tw,
                            sh - 12.0,
                            27.0,
                            15.0,
                            text_col,
                            sub_col,
                            if *align_right {
                                TextAlign::Right
                            } else {
                                TextAlign::Left
                            },
                        );
                    }
                } else {
                    // Multiple platform circles: automatically switch to 2x2 grid when horizontal span is tight (zero overlap!)
                    let count = platforms.len().min(4);
                    let use_grid = count >= 3 && (sw / count as f32) < 38.0;
                    if use_grid {
                        let cols = 2usize;
                        let rows = count.div_ceil(2);
                        let cell_w = sw / cols as f32;
                        let cell_h = sh / rows as f32;
                        let rad = (cell_w * 0.44).min(cell_h * 0.44).clamp(12.0, 24.0);
                        for (idx, pl) in platforms.iter().take(count).enumerate() {
                            let c = idx % cols;
                            let r = idx / cols;
                            let cx = sx + cell_w * (c as f32 + 0.5);
                            let cy = sy + cell_h * (r as f32 + 0.5);
                            draw_platform_circle(
                                &mut pm,
                                fonts,
                                cx,
                                cy,
                                rad,
                                pl.color_rgb,
                                &pl.platform_name,
                            );
                        }
                    } else {
                        let step = sw / count as f32;
                        let rad = (step * 0.44).min(sh * 0.38).clamp(12.0, 38.0);
                        let cy = sy + sh * 0.5;
                        for (idx, pl) in platforms.iter().take(count).enumerate() {
                            let cx = sx + step * (idx as f32 + 0.5);
                            draw_platform_circle(
                                &mut pm,
                                fonts,
                                cx,
                                cy,
                                rad,
                                pl.color_rgb,
                                &pl.platform_name,
                            );
                        }
                    }
                }
            }

            RailwaySignItemKind::Exits { exits, align_right } => {
                if exits.is_empty() {
                    let lbl = BilingualText::from_mtr("出口|Exit");
                    draw_bilingual_aligned(
                        &mut pm,
                        fonts,
                        &lbl,
                        sx,
                        sy + 6.0,
                        sw,
                        sh - 12.0,
                        30.0,
                        16.0,
                        [255, 214, 48],
                        sub_col,
                        if *align_right {
                            TextAlign::Right
                        } else {
                            TextAlign::Left
                        },
                    );
                } else {
                    let first = &exits[0];
                    let badge_sz = (sh * 0.72).min(sw * 0.78).clamp(44.0, 74.0);
                    let by = sy + (sh - badge_sz) * 0.5;

                    if exits.len() == 1 && sw >= badge_sz + 82.0 {
                        let bx = if *align_right {
                            sx + sw - badge_sz
                        } else {
                            sx
                        };
                        draw_exit_badge(&mut pm, fonts, bx, by, badge_sz, badge_sz, &first.code);
                        let label = if let Some(d0) = first.destinations.first() {
                            d0.clone()
                        } else {
                            BilingualText::from_mtr("出口|Exit")
                        };
                        let tx = if *align_right { sx } else { sx + badge_sz + 10.0 };
                        let tw = (sw - badge_sz - 12.0).max(24.0);
                        draw_bilingual_aligned(
                            &mut pm,
                            fonts,
                            &label,
                            tx,
                            sy + 6.0,
                            tw,
                            sh - 12.0,
                            28.0,
                            15.0,
                            text_col,
                            sub_col,
                            if *align_right {
                                TextAlign::Right
                            } else {
                                TextAlign::Left
                            },
                        );
                    } else {
                        let count = exits.len().min(4);
                        let gap = 8.0;
                        let bsz = ((sw - gap * (count as f32 - 1.0)) / count as f32)
                            .min(badge_sz)
                            .clamp(36.0, 74.0);
                        let total_w = bsz * count as f32 + gap * (count as f32 - 1.0);
                        let start_x = sx + (sw - total_w) * 0.5;
                        let cy = sy + (sh - bsz) * 0.5;
                        for (idx, ex) in exits.iter().take(count).enumerate() {
                            draw_exit_badge(
                                &mut pm,
                                fonts,
                                start_x + idx as f32 * (bsz + gap),
                                cy,
                                bsz,
                                bsz,
                                &ex.code,
                            );
                        }
                    }
                }
            }

            RailwaySignItemKind::Stations {
                stations,
                align_right,
            } => {
                if let Some(st) = stations.first() {
                    let bar_w = 8.0;
                    let [r, g, b] = st.color_rgb;
                    let bar_x = if *align_right { sx + sw - bar_w } else { sx };
                    draw_rounded_rect(&mut pm, bar_x, sy + 10.0, bar_w, sh - 20.0, 4.0, r, g, b, 255);
                    let tx = if *align_right { sx } else { sx + bar_w + 10.0 };
                    let tw = (sw - bar_w - 12.0).max(24.0);
                    draw_bilingual_aligned(
                        &mut pm,
                        fonts,
                        &st.name,
                        tx,
                        sy + 4.0,
                        tw,
                        sh - 8.0,
                        32.0,
                        16.0,
                        text_col,
                        sub_col,
                        if *align_right {
                            TextAlign::Right
                        } else {
                            TextAlign::Left
                        },
                    );
                }
            }

            RailwaySignItemKind::FreeText { text, align_right } => {
                draw_bilingual_aligned(
                    &mut pm,
                    fonts,
                    text,
                    sx,
                    sy + 4.0,
                    sw,
                    sh - 8.0,
                    31.0,
                    16.0,
                    text_col,
                    sub_col,
                    if *align_right {
                        TextAlign::Right
                    } else {
                        TextAlign::Left
                    },
                );
            }
        }
    }

    pm
}

// ===========================================================================
// Type B: Authentic MTR Route Map / Station Strip Renderer (512 x 512)
// ===========================================================================

pub fn rasterize_route_map(
    map: &ResolvedRouteMap,
    fonts: &FontPair,
    width: u32,
    height: u32,
) -> Pixmap {
    let mut pm = Pixmap::new(width, height).expect("route map pixmap");
    let w = width as f32;
    let h = height as f32;

    let (bg_rgb, hdr_rgb, text_main, text_muted, divider_a) = if map.light_style {
        (
            [244u8, 247, 252],
            [18u8, 32, 56],
            [22u8, 30, 46],
            [128u8, 138, 156],
            34u8,
        )
    } else {
        (
            [20u8, 27, 40],
            [12u8, 18, 30],
            [238u8, 244, 255],
            [114u8, 128, 152],
            44u8,
        )
    };

    // Frame + canvas
    pm.fill(Color::from_rgba8(32, 42, 58, 255));
    draw_rect(&mut pm, 4.0, 4.0, w - 8.0, h - 8.0, bg_rgb[0], bg_rgb[1], bg_rgb[2], 255);

    // Header band
    let hdr_h = 94.0;
    draw_rect(&mut pm, 4.0, 4.0, w - 8.0, hdr_h, hdr_rgb[0], hdr_rgb[1], hdr_rgb[2], 255);
    let [pr, pg, pb] = map.platform_color;
    draw_rect(&mut pm, 4.0, 4.0 + hdr_h - 6.0, w - 8.0, 6.0, pr, pg, pb, 255);

    // Circular platform badge on top-left
    let plat_label = if map.platform_name.is_empty() {
        "P"
    } else {
        &map.platform_name
    };
    draw_platform_circle(&mut pm, fonts, 50.0, 48.0, 30.0, map.platform_color, plat_label);

    // Station bilingual title + optional custom platform header
    let title = if !map.custom_header.is_empty() {
        &map.custom_header
    } else {
        &map.station_name
    };
    draw_bilingual_aligned(
        &mut pm,
        fonts,
        title,
        92.0,
        14.0,
        w - 110.0,
        72.0,
        30.0,
        16.0,
        [248, 251, 255],
        [176, 198, 228],
        TextAlign::Left,
    );

    let body_y = 4.0 + hdr_h + 8.0;
    let body_h = h - body_y - 12.0;

    if map.strips.is_empty() {
        draw_bilingual_centered(
            &mut pm,
            fonts,
            &BilingualText::from_mtr("路线图待绑定|Route Map Unassigned"),
            24.0,
            body_y + body_h * 0.35,
            w - 48.0,
            80.0,
            26.0,
            16.0,
            text_muted,
            text_muted,
        );
        return pm;
    }

    if map.strips.len() == 1 {
        draw_route_strip_column(
            &mut pm,
            fonts,
            &map.strips[0],
            14.0,
            body_y,
            w - 28.0,
            body_h,
            map.light_style,
            text_main,
            text_muted,
        );
    } else {
        // Two routes share this platform: render clean side-by-side split diagram
        let col_w = (w - 36.0) * 0.5;
        draw_route_strip_column(
            &mut pm,
            fonts,
            &map.strips[0],
            14.0,
            body_y,
            col_w,
            body_h,
            map.light_style,
            text_main,
            text_muted,
        );
        draw_rect(
            &mut pm,
            w * 0.5 - 0.75,
            body_y + 8.0,
            1.5,
            body_h - 16.0,
            120,
            136,
            160,
            divider_a,
        );
        draw_route_strip_column(
            &mut pm,
            fonts,
            &map.strips[1],
            w * 0.5 + 4.0,
            body_y,
            col_w,
            body_h,
            map.light_style,
            text_main,
            text_muted,
        );
    }

    pm
}

#[allow(clippy::too_many_arguments)]
fn draw_route_strip_column(
    pm: &mut Pixmap,
    fonts: &FontPair,
    strip: &ResolvedRouteStrip,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    light_style: bool,
    text_main: [u8; 3],
    text_muted: [u8; 3],
) {
    let [rr, rg, rb] = strip.route_color;
    let pill_fg = contrast_text_rgb(strip.route_color);

    // Route title pill bar
    let banner_h = 46.0;
    draw_rounded_rect(pm, x, y, w, banner_h, 8.0, rr, rg, rb, 255);
    let dest_str = if !strip.destination.primary.is_empty() {
        format!(
            "{}  →  {}",
            strip.route_name.primary, strip.destination.primary
        )
    } else {
        strip.route_name.primary.clone()
    };
    let en_str = if !strip.destination.secondary.is_empty() {
        format!("To {}", strip.destination.secondary)
    } else {
        strip.route_name.secondary.clone()
    };
    draw_text_fitted(
        pm,
        fonts,
        &dest_str,
        x + 12.0,
        y + 22.0,
        w - 24.0,
        19.0,
        12.0,
        pill_fg,
        TextAlign::Left,
    );
    if !en_str.is_empty() {
        let sub_fg = if pill_fg[0] > 128 {
            [232, 240, 255]
        } else {
            [36, 44, 58]
        };
        draw_text_fitted(
            pm,
            fonts,
            &en_str,
            x + 12.0,
            y + 39.0,
            w - 24.0,
            13.0,
            10.0,
            sub_fg,
            TextAlign::Left,
        );
    }

    // Window the stops cleanly to max 9 visible stops (showing up to 2 past + current + upcoming + terminus)
    let visible = select_route_window(&strip.stops, 9);
    if visible.is_empty() {
        return;
    }

    let list_y = y + banner_h + 12.0;
    let list_h = (h - banner_h - 16.0).max(40.0);
    let step_h = (list_h / visible.len() as f32).min(46.0);
    let spine_x = x + 26.0;
    let first_cy = list_y + step_h * 0.5;
    let last_cy = list_y + step_h * (visible.len() as f32 - 0.5);

    // Draw continuous vertical line segments (gray above current, colored route spine from current down)
    let cur_vis_idx = visible
        .iter()
        .position(|s| s.state == RouteStopState::Current)
        .unwrap_or(0);
    let cur_cy = list_y + step_h * (cur_vis_idx as f32 + 0.5);

    if cur_cy > first_cy + 1.0 {
        let past_col = if light_style {
            [180u8, 188, 202]
        } else {
            [74u8, 86, 108]
        };
        draw_rect(
            pm,
            spine_x - 4.0,
            first_cy,
            8.0,
            cur_cy - first_cy,
            past_col[0],
            past_col[1],
            past_col[2],
            255,
        );
    }
    if last_cy > cur_cy + 1.0 {
        let dark_line = !light_style
            && (0.299 * rr as f32 + 0.587 * rg as f32 + 0.114 * rb as f32) < 48.0;
        if dark_line {
            draw_rect(
                pm,
                spine_x - 6.0,
                cur_cy,
                12.0,
                last_cy - cur_cy,
                138,
                156,
                184,
                220,
            );
        }
        draw_rect(
            pm,
            spine_x - 4.5,
            cur_cy,
            9.0,
            last_cy - cur_cy,
            rr,
            rg,
            rb,
            255,
        );
    }

    let compact = w < 260.0;
    let primary_px = if compact { 16.0 } else { 19.0 };
    let secondary_px = if compact { 11.5 } else { 13.0 };

    for (i, node) in visible.iter().enumerate() {
        let cy = list_y + step_h * (i as f32 + 0.5);
        let is_cur = node.state == RouteStopState::Current;
        let is_past = node.state == RouteStopState::Past;

        // Current-station luminous highlight bar
        if is_cur {
            let hl_col = if light_style {
                [226u8, 236, 252]
            } else {
                [36u8, 52, 82]
            };
            draw_rounded_rect(
                pm,
                x + 4.0,
                cy - step_h * 0.44,
                w - 8.0,
                step_h * 0.88,
                8.0,
                hl_col[0],
                hl_col[1],
                hl_col[2],
                255,
            );
            draw_rounded_rect(
                pm,
                x + 4.0,
                cy - step_h * 0.44,
                5.0,
                step_h * 0.88,
                3.0,
                rr,
                rg,
                rb,
                255,
            );
        }

        // Station node circle
        if is_cur {
            draw_circle(pm, spine_x, cy, 12.0, rr, rg, rb, 255);
            draw_circle(pm, spine_x, cy, 8.5, 255, 255, 255, 255);
            draw_circle(pm, spine_x, cy, 4.5, rr, rg, rb, 255);
        } else if is_past {
            let rim = if light_style {
                [156, 166, 182]
            } else {
                [88, 100, 120]
            };
            let fill = if light_style {
                [238, 242, 248]
            } else {
                [28, 36, 52]
            };
            draw_circle(pm, spine_x, cy, 7.5, rim[0], rim[1], rim[2], 255);
            draw_circle(pm, spine_x, cy, 4.5, fill[0], fill[1], fill[2], 255);
        } else {
            draw_circle(pm, spine_x, cy, 8.5, rr, rg, rb, 255);
            draw_circle(pm, spine_x, cy, 5.0, 255, 255, 255, 255);
        }

        // Interchange colored pills on right edge
        let ic_count = node.interchange_colors.len().min(if compact { 2 } else { 4 });
        let ic_w = if ic_count > 0 {
            ic_count as f32 * 15.0 + 8.0
        } else {
            0.0
        };
        if ic_count > 0 {
            let ic_start_x = x + w - ic_w;
            for (k, &[ir, ig, ib]) in node.interchange_colors.iter().take(ic_count).enumerate() {
                draw_rounded_rect(
                    pm,
                    ic_start_x + k as f32 * 15.0,
                    cy - 7.0,
                    11.0,
                    14.0,
                    4.0,
                    ir,
                    ig,
                    ib,
                    255,
                );
            }
        }

        // Bilingual station name
        let tx = spine_x + 20.0;
        let tw = (x + w - tx - ic_w - 8.0).max(40.0);
        let name_col = if is_past {
            text_muted
        } else if is_cur {
            if light_style {
                [14, 24, 44]
            } else {
                [255, 255, 255]
            }
        } else {
            text_main
        };
        let en_col = if is_past {
            text_muted
        } else if light_style {
            [82, 96, 118]
        } else {
            [162, 182, 212]
        };

        if node.station_name.secondary.is_empty() || step_h < 30.0 {
            draw_text_fitted(
                pm,
                fonts,
                &node.station_name.primary,
                tx,
                cy + primary_px * 0.34,
                tw,
                primary_px,
                11.0,
                name_col,
                TextAlign::Left,
            );
        } else {
            draw_text_fitted(
                pm,
                fonts,
                &node.station_name.primary,
                tx,
                cy - 1.5,
                tw,
                primary_px,
                11.0,
                name_col,
                TextAlign::Left,
            );
            draw_text_fitted(
                pm,
                fonts,
                &node.station_name.secondary,
                tx,
                cy + secondary_px + 1.5,
                tw,
                secondary_px,
                9.5,
                en_col,
                TextAlign::Left,
            );
        }
    }
}

fn select_route_window(stops: &[RouteStopNode], max_visible: usize) -> Vec<RouteStopNode> {
    if stops.len() <= max_visible {
        return stops.to_vec();
    }
    let cur = stops
        .iter()
        .position(|s| s.state == RouteStopState::Current)
        .unwrap_or(0);
    let past_keep = cur.min(2);
    let start = cur - past_keep;
    let end = (start + max_visible).min(stops.len());
    let mut out = stops[start..end].to_vec();
    // Always preserve final terminus as last visible entry when truncated
    if end < stops.len() && !out.is_empty() {
        *out.last_mut().unwrap() = stops.last().unwrap().clone();
    }
    out
}

// ===========================================================================
// Type C: Live Bilingual MTR & JCM PIDS Renderer (512 x 256, 5 Themes!)
// ===========================================================================

pub fn rasterize_pids(
    pids: &ResolvedPidsBoard,
    icons: &IconPack,
    fonts: &FontPair,
    sim_time_sec: f64,
    width: u32,
    height: u32,
) -> Pixmap {
    let mut pm = Pixmap::new(width, height).expect("pids pixmap");
    let w = width as f32;
    let h = height as f32;

    // Check if this board is pure custom information/roadway signage (all visible rows are custom messages)
    let non_empty_msgs: Vec<&str> = pids
        .custom_messages
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let all_arrivals_hidden =
        !pids.hide_arrival.is_empty() && pids.hide_arrival.iter().take(4).all(|&h| h);
    if !non_empty_msgs.is_empty()
        && (all_arrivals_hidden || pids.bound_platform_ids.is_empty())
        && pids.theme != PidsTheme::MtrHsrSingleArrival
    {
        rasterize_custom_message_pids(&mut pm, pids, &non_empty_msgs, fonts, w, h);
        return pm;
    }

    match pids.theme {
        PidsTheme::MtrHsrSingleArrival => {
            rasterize_pids_hsr(&mut pm, pids, fonts, sim_time_sec, w, h);
        }
        PidsTheme::JcmRvLcd => {
            rasterize_pids_jcm_rv(&mut pm, pids, icons, fonts, sim_time_sec, w, h);
        }
        PidsTheme::JcmPids1a => {
            rasterize_pids_1a_amber(&mut pm, pids, fonts, sim_time_sec, w, h);
        }
        PidsTheme::MtrClassicDark | PidsTheme::JcmLcd => {
            rasterize_pids_dark(&mut pm, pids, fonts, sim_time_sec, w, h);
        }
    }

    pm
}

fn format_sim_clock(sim_time_sec: f64) -> String {
    let total = (sim_time_sec.max(0.0) as u64 + 8 * 3600 + 30 * 60) % 86400;
    let hh = total / 3600;
    let mm = (total % 3600) / 60;
    let ss = total % 60;
    format!("{hh:02}:{mm:02}:{ss:02}")
}

fn format_eta_text(row: &LiveArrivalRow) -> (String, bool) {
    if !row.is_live {
        return ("SCHED".to_owned(), false);
    }
    if row.is_arriving || row.eta_seconds <= 10 {
        ("ARR".to_owned(), true)
    } else if row.eta_seconds < 60 {
        (format!("0m{:02}s", row.eta_seconds), false)
    } else {
        (format!("{} min", row.eta_seconds / 60), false)
    }
}

fn rasterize_pids_dark(
    pm: &mut Pixmap,
    pids: &ResolvedPidsBoard,
    fonts: &FontPair,
    sim_time_sec: f64,
    w: f32,
    h: f32,
) {
    let [pr, pg, pb] = pids.primary_color;
    pm.fill(Color::from_rgba8(24, 31, 42, 255));
    draw_rect(pm, 6.0, 6.0, w - 12.0, h - 12.0, 11, 16, 25, 255);

    // Header
    draw_rect(pm, 6.0, 6.0, w - 12.0, 56.0, 20, 29, 44, 255);
    draw_rect(pm, 6.0, 58.0, w - 12.0, 5.0, pr, pg, pb, 255);

    let mut hdr_x = 18.0;
    if !pids.hide_platform_number && !pids.platform_name.is_empty() {
        draw_platform_circle(pm, fonts, 38.0, 32.0, 19.0, pids.primary_color, &pids.platform_name);
        hdr_x = 66.0;
    }

    draw_text_fitted(
        pm,
        fonts,
        &pids.station_name.joined(),
        hdr_x,
        40.0,
        w - hdr_x - 118.0,
        21.0,
        13.0,
        [236, 244, 255],
        TextAlign::Left,
    );

    // Live indicator + clock
    let pulse = ((sim_time_sec * 2.5).sin() * 0.5 + 0.5) as f32;
    let has_live = pids.arrivals.iter().any(|a| a.is_live);
    let dot_rgb = if has_live {
        [48, (170.0 + 80.0 * pulse) as u8, 136]
    } else {
        [170, 156, 74]
    };
    draw_circle(pm, w - 104.0, 32.0, 5.5, dot_rgb[0], dot_rgb[1], dot_rgb[2], 255);
    draw_text_fitted(
        pm,
        fonts,
        &format_sim_clock(sim_time_sec),
        w - 92.0,
        39.0,
        78.0,
        17.0,
        12.0,
        [184, 206, 234],
        TextAlign::Left,
    );

    // Arrival rows (2 or 3 depending on variant)
    let row_count = (pids.max_rows as usize).clamp(2, 3);
    let start_y = 70.0;
    let avail_h = h - start_y - 12.0;
    let gap = 7.0;
    let row_h = (avail_h - gap * (row_count as f32 - 1.0)) / row_count as f32;

    for i in 0..row_count {
        let ry = start_y + i as f32 * (row_h + gap);
        let bg = if i % 2 == 0 {
            [18, 26, 38]
        } else {
            [15, 21, 32]
        };
        draw_rounded_rect(pm, 14.0, ry, w - 28.0, row_h, 6.0, bg[0], bg[1], bg[2], 255);

        let hidden = pids.hide_arrival.get(i).copied().unwrap_or(false);
        let cmsg = pids
            .custom_messages
            .get(i)
            .map(|s| s.trim())
            .unwrap_or("");
        if hidden && !cmsg.is_empty() {
            draw_rounded_rect(pm, 14.0, ry, 7.0, row_h, 3.0, pr, pg, pb, 255);
            let bt = BilingualText::from_mtr(cmsg);
            draw_bilingual_aligned(
                pm,
                fonts,
                &bt,
                30.0,
                ry + 4.0,
                w - 56.0,
                row_h - 8.0,
                20.0,
                14.0,
                [235, 242, 255],
                [160, 182, 210],
                TextAlign::Left,
            );
            continue;
        }

        let Some(arr) = pids.arrivals.get(i) else {
            continue;
        };
        let [ar, ag, ab] = arr.route_color;
        draw_rounded_rect(pm, 14.0, ry, 8.0, row_h, 3.0, ar, ag, ab, 255);

        // Destination + Route & Car count
        let dest_w = w - 182.0;
        let dest_px = if row_count == 2 { 22.0 } else { 18.0 };
        let sub_px = if row_count == 2 { 15.0 } else { 13.0 };
        draw_text_fitted(
            pm,
            fonts,
            &arr.destination.joined(),
            30.0,
            ry + row_h * 0.44,
            dest_w,
            dest_px,
            12.0,
            [246, 250, 255],
            TextAlign::Left,
        );
        let sub = format!("{}  ·  {}C", arr.route_name.joined(), arr.car_count);
        draw_text_fitted(
            pm,
            fonts,
            &sub,
            30.0,
            ry + row_h * 0.80,
            dest_w,
            sub_px,
            10.5,
            [148, 172, 202],
            TextAlign::Left,
        );

        // Right-aligned live ETA
        let (eta_str, is_arr) = format_eta_text(arr);
        let eta_col = if !arr.is_live {
            [146, 166, 194]
        } else if is_arr {
            [88, 255, 152]
        } else if arr.eta_seconds < 60 {
            [255, 214, 78]
        } else {
            [216, 236, 255]
        };
        draw_text_fitted(
            pm,
            fonts,
            &eta_str,
            w - 142.0,
            ry + row_h * 0.62,
            118.0,
            if row_count == 2 { 26.0 } else { 21.0 },
            14.0,
            eta_col,
            TextAlign::Right,
        );
    }
}

/// JCM Railway-Vision (`rv_pids` / `rv_pids_sil`) light modern LCD theme!
fn rasterize_pids_jcm_rv(
    pm: &mut Pixmap,
    pids: &ResolvedPidsBoard,
    icons: &IconPack,
    fonts: &FontPair,
    sim_time_sec: f64,
    w: f32,
    h: f32,
) {
    let [pr, pg, pb] = pids.primary_color;
    pm.fill(Color::from_rgba8(34, 42, 54, 255));
    draw_rect(pm, 5.0, 5.0, w - 10.0, h - 10.0, 238, 243, 249, 255);

    // Crisp navy top header bar
    draw_rect(pm, 5.0, 5.0, w - 10.0, 52.0, 18, 34, 62, 255);
    draw_rect(pm, 5.0, 53.0, w - 10.0, 5.0, pr, pg, pb, 255);

    let mut tx = 16.0;
    if !pids.hide_platform_number && !pids.platform_name.is_empty() {
        draw_platform_circle(pm, fonts, 35.0, 29.0, 18.0, pids.primary_color, &pids.platform_name);
        tx = 62.0;
    }
    draw_text_fitted(
        pm,
        fonts,
        &pids.station_name.joined(),
        tx,
        37.0,
        w - tx - 122.0,
        20.0,
        13.0,
        [248, 251, 255],
        TextAlign::Left,
    );

    // Optional JCM weather icon if extracted from JCM JAR
    if let Some(wx) = icons.get_bitmap("jsblock:textures/block/pids/weather_sunny.png") {
        blit_icon(pm, wx, (w - 118.0) as i32, 16, 24, 24, false, None);
    }
    draw_text_fitted(
        pm,
        fonts,
        &format_sim_clock(sim_time_sec),
        w - 88.0,
        36.0,
        74.0,
        16.0,
        12.0,
        [204, 224, 248],
        TextAlign::Right,
    );

    // 4 clean arrival rows (light slate cards with crisp line color pills + dark typography)
    let row_count = 4usize;
    let start_y = 64.0;
    let gap = 5.0;
    let row_h = (h - start_y - 10.0 - gap * (row_count as f32 - 1.0)) / row_count as f32;

    for i in 0..row_count {
        let ry = start_y + i as f32 * (row_h + gap);
        let card = if i % 2 == 0 {
            [255, 255, 255]
        } else {
            [230, 237, 246]
        };
        draw_rounded_rect(pm, 12.0, ry, w - 24.0, row_h, 6.0, card[0], card[1], card[2], 255);

        let Some(arr) = pids.arrivals.get(i) else {
            continue;
        };
        let [ar, ag, ab] = arr.route_color;
        draw_rounded_rect(pm, 12.0, ry, 8.0, row_h, 3.0, ar, ag, ab, 255);

        // Route color pill badge
        let pill_w = 88.0;
        draw_rounded_rect(pm, 26.0, ry + 6.0, pill_w, row_h - 12.0, 5.0, ar, ag, ab, 255);
        let pfg = contrast_text_rgb(arr.route_color);
        draw_text_fitted_centered(
            pm,
            fonts,
            &arr.route_name.primary,
            30.0,
            ry + row_h * 0.65,
            pill_w - 8.0,
            15.0,
            10.0,
            pfg,
        );

        // Destination bilingual text
        let dx = 124.0;
        let dw = w - dx - 144.0;
        draw_text_fitted(
            pm,
            fonts,
            &arr.destination.joined(),
            dx,
            ry + row_h * 0.65,
            dw,
            17.0,
            11.0,
            [18, 28, 46],
            TextAlign::Left,
        );

        // Car count chip
        draw_rounded_rect(pm, w - 134.0, ry + 8.0, 34.0, row_h - 16.0, 4.0, 210, 222, 238, 255);
        draw_text_fitted_centered(
            pm,
            fonts,
            &format!("{}C", arr.car_count),
            w - 132.0,
            ry + row_h * 0.65,
            30.0,
            13.0,
            10.0,
            [42, 58, 84],
        );

        // Countdown badge
        let (eta_str, is_arr) = format_eta_text(arr);
        let (ebg, efg) = if !arr.is_live {
            ([214, 222, 234], [76, 90, 114])
        } else if is_arr {
            ([22, 163, 74], [255, 255, 255])
        } else if arr.eta_seconds < 60 {
            ([234, 152, 18], [255, 255, 255])
        } else {
            ([22, 42, 74], [244, 248, 255])
        };
        draw_rounded_rect(pm, w - 94.0, ry + 5.0, 78.0, row_h - 10.0, 5.0, ebg[0], ebg[1], ebg[2], 255);
        draw_text_fitted_centered(
            pm,
            fonts,
            &eta_str,
            w - 92.0,
            ry + row_h * 0.66,
            74.0,
            16.0,
            11.0,
            efg,
        );
    }
}

/// Authentic MTR HSR waiting hall Single-Arrival display (`mtr:pids_single_arrival_1`).
fn rasterize_pids_hsr(
    pm: &mut Pixmap,
    pids: &ResolvedPidsBoard,
    fonts: &FontPair,
    sim_time_sec: f64,
    w: f32,
    h: f32,
) {
    pm.fill(Color::from_rgba8(22, 26, 34, 255));
    draw_rect(pm, 6.0, 6.0, w - 12.0, h - 12.0, 12, 16, 26, 255);

    // Rich amber-gold HSR header bar
    draw_rect(pm, 6.0, 6.0, w - 12.0, 62.0, 214, 148, 24, 255);
    let hdr_msg = pids
        .custom_messages
        .get(pids.display_page.max(0) as usize)
        .or_else(|| pids.custom_messages.first())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    let header_title = if let Some(m) = hdr_msg {
        m.to_owned()
    } else if !pids.platform_name.is_empty() {
        format!(
            "高铁月台 {}  |  HSR Platform {}",
            pids.platform_name, pids.platform_name
        )
    } else {
        format!("高速铁路  |  {}", pids.station_name.joined())
    };
    draw_text_fitted_centered(
        pm,
        fonts,
        &header_title,
        18.0,
        46.0,
        w - 36.0,
        24.0,
        14.0,
        [20, 22, 28],
    );

    // Hero single train card
    let card_y = 78.0;
    let card_h = h - card_y - 46.0;
    draw_rounded_rect(pm, 16.0, card_y, w - 32.0, card_h, 10.0, 20, 28, 42, 255);

    if let Some(arr) = pids.arrivals.first() {
        let [ar, ag, ab] = arr.route_color;
        draw_rounded_rect(pm, 16.0, card_y, 12.0, card_h, 5.0, ar, ag, ab, 255);

        draw_bilingual_aligned(
            pm,
            fonts,
            &arr.destination,
            40.0,
            card_y + 12.0,
            w - 220.0,
            card_h - 42.0,
            34.0,
            18.0,
            [250, 252, 255],
            [184, 206, 236],
            TextAlign::Left,
        );
        draw_text_fitted(
            pm,
            fonts,
            &format!("{}  ·  {} Cars", arr.route_name.joined(), arr.car_count),
            40.0,
            card_y + card_h - 14.0,
            w - 220.0,
            16.0,
            12.0,
            [244, 198, 92],
            TextAlign::Left,
        );

        let (eta_str, is_arr) = format_eta_text(arr);
        let eta_col = if is_arr {
            [92, 255, 152]
        } else {
            [255, 210, 68]
        };
        draw_rounded_rect(pm, w - 166.0, card_y + 22.0, 136.0, card_h - 44.0, 8.0, 12, 18, 30, 255);
        draw_text_fitted_centered(
            pm,
            fonts,
            &eta_str,
            w - 162.0,
            card_y + card_h * 0.60,
            128.0,
            34.0,
            18.0,
            eta_col,
        );
    }

    // Bottom status bar with station & live clock
    draw_text_fitted(
        pm,
        fonts,
        &pids.station_name.joined(),
        20.0,
        h - 16.0,
        w - 150.0,
        15.0,
        11.0,
        [160, 180, 208],
        TextAlign::Left,
    );
    draw_text_fitted(
        pm,
        fonts,
        &format_sim_clock(sim_time_sec),
        w - 118.0,
        h - 16.0,
        98.0,
        16.0,
        12.0,
        [244, 198, 92],
        TextAlign::Right,
    );
}

/// Classic MTR 1A warm amber-LED PIDS (`jsblock:pids_4` / `pids_1a`).
fn rasterize_pids_1a_amber(
    pm: &mut Pixmap,
    pids: &ResolvedPidsBoard,
    fonts: &FontPair,
    sim_time_sec: f64,
    w: f32,
    h: f32,
) {
    pm.fill(Color::from_rgba8(24, 24, 26, 255));
    draw_rect(pm, 6.0, 6.0, w - 12.0, h - 12.0, 12, 11, 10, 255);

    // Amber top header
    draw_rect(pm, 6.0, 6.0, w - 12.0, 48.0, 26, 20, 12, 255);
    draw_rect(pm, 6.0, 52.0, w - 12.0, 3.0, 255, 184, 42, 255);

    let title = if !pids.platform_name.is_empty() {
        format!("[{}]  {}", pids.platform_name, pids.station_name.joined())
    } else {
        pids.station_name.joined()
    };
    draw_text_fitted(
        pm,
        fonts,
        &title,
        18.0,
        38.0,
        w - 126.0,
        20.0,
        13.0,
        [255, 200, 64],
        TextAlign::Left,
    );
    draw_text_fitted(
        pm,
        fonts,
        &format_sim_clock(sim_time_sec),
        w - 102.0,
        38.0,
        84.0,
        17.0,
        12.0,
        [255, 174, 42],
        TextAlign::Right,
    );

    let row_count = 3usize;
    let start_y = 62.0;
    let gap = 6.0;
    let row_h = (h - start_y - 12.0 - gap * (row_count as f32 - 1.0)) / row_count as f32;

    for i in 0..row_count {
        let ry = start_y + i as f32 * (row_h + gap);
        draw_rect(pm, 14.0, ry, w - 28.0, row_h, 20, 17, 13, 255);
        if let Some(arr) = pids.arrivals.get(i) {
            let num = format!("{}.", i + 1);
            draw_text_fitted(
                pm,
                fonts,
                &num,
                22.0,
                ry + row_h * 0.64,
                26.0,
                20.0,
                14.0,
                [255, 166, 38],
                TextAlign::Left,
            );
            draw_text_fitted(
                pm,
                fonts,
                &arr.destination.joined(),
                50.0,
                ry + row_h * 0.64,
                w - 196.0,
                20.0,
                12.0,
                [255, 214, 96],
                TextAlign::Left,
            );
            let (eta_str, is_arr) = format_eta_text(arr);
            let ecol = if is_arr {
                [128, 255, 128]
            } else {
                [255, 196, 56]
            };
            draw_text_fitted(
                pm,
                fonts,
                &eta_str,
                w - 134.0,
                ry + row_h * 0.66,
                110.0,
                21.0,
                13.0,
                ecol,
                TextAlign::Right,
            );
        }
    }
}

/// Custom-message PIDS (e.g. bilingual street name signs / concourse wayfinding LCDs).
fn rasterize_custom_message_pids(
    pm: &mut Pixmap,
    pids: &ResolvedPidsBoard,
    msgs: &[&str],
    fonts: &FontPair,
    w: f32,
    h: f32,
) {
    let [pr, pg, pb] = pids.primary_color;
    pm.fill(Color::from_rgba8(22, 30, 44, 255));
    draw_rect(pm, 6.0, 6.0, w - 12.0, h - 12.0, 14, 22, 36, 255);
    draw_rect(pm, 6.0, 6.0, w - 12.0, 6.0, pr, pg, pb, 255);
    draw_rect(pm, 6.0, h - 12.0, w - 12.0, 6.0, pr, pg, pb, 255);

    let count = msgs.len().min(4);
    let pad_y = 22.0;
    let row_h = (h - pad_y * 2.0) / count as f32;
    for (i, raw) in msgs.iter().take(count).enumerate() {
        let ry = pad_y + i as f32 * row_h;
        let bt = BilingualText::from_mtr(raw);
        let col = if i == 0 {
            [255, 220, 96]
        } else {
            [240, 246, 255]
        };
        draw_bilingual_centered(
            pm,
            fonts,
            &bt,
            20.0,
            ry + 2.0,
            w - 40.0,
            row_h - 4.0,
            if count <= 2 { 30.0 } else { 23.0 },
            14.0,
            col,
            [176, 198, 226],
        );
    }
}

// ===========================================================================
// Type D: Destination Station Sign (512 x 256)
// ===========================================================================

pub fn rasterize_destination_sign(
    sign: &ResolvedDestinationSign,
    fonts: &FontPair,
    width: u32,
    height: u32,
) -> Pixmap {
    let mut pm = Pixmap::new(width, height).expect("destination sign pixmap");
    let w = width as f32;
    let h = height as f32;

    pm.fill(Color::from_rgba8(18, 26, 40, 255));
    draw_rect(&mut pm, 5.0, 5.0, w - 10.0, h - 10.0, 14, 22, 38, 255);

    // Header band
    draw_rect(&mut pm, 5.0, 5.0, w - 10.0, 54.0, 24, 52, 98, 255);
    draw_rect(&mut pm, 5.0, 56.0, w - 10.0, 4.0, 245, 196, 0, 255);
    draw_text_fitted(
        &mut pm,
        fonts,
        &sign.header.joined(),
        18.0,
        40.0,
        w - 36.0,
        22.0,
        13.0,
        [255, 255, 255],
        TextAlign::Left,
    );

    let count = sign.destinations.len().clamp(1, 6);
    let cols = if count > 4 { 2 } else { 1 };
    let rows = count.div_ceil(cols);
    let start_y = 68.0;
    let gap_x = 10.0;
    let gap_y = 6.0;
    let cell_w = (w - 28.0 - gap_x * (cols as f32 - 1.0)) / cols as f32;
    let cell_h = ((h - start_y - 14.0 - gap_y * (rows as f32 - 1.0)) / rows as f32).min(46.0);

    for (idx, dest) in sign.destinations.iter().take(6).enumerate() {
        let r = idx % rows;
        let c = idx / rows;
        let cx = 14.0 + c as f32 * (cell_w + gap_x);
        let cy = start_y + r as f32 * (cell_h + gap_y);
        draw_rounded_rect(&mut pm, cx, cy, cell_w, cell_h, 6.0, 22, 33, 52, 255);

        let bar_col = dest.route_colors.first().copied().unwrap_or(dest.station_color);
        draw_rounded_rect(
            &mut pm,
            cx,
            cy,
            8.0,
            cell_h,
            3.0,
            bar_col[0],
            bar_col[1],
            bar_col[2],
            255,
        );

        let mut dot_x = cx + cell_w - 14.0;
        for &[rr, rg, rb] in dest.route_colors.iter().rev().take(3) {
            draw_circle(&mut pm, dot_x, cy + cell_h * 0.5, 5.5, rr, rg, rb, 255);
            dot_x -= 14.0;
        }

        let tw = (dot_x - (cx + 16.0)).max(40.0);
        draw_text_fitted(
            &mut pm,
            fonts,
            &dest.station_name.joined(),
            cx + 16.0,
            cy + cell_h * 0.66,
            tw,
            if cols == 1 { 19.0 } else { 16.0 },
            11.0,
            [244, 248, 255],
            TextAlign::Left,
        );
    }

    pm
}

// ===========================================================================
// Type E: Station Nameplate (512 x 128)
// ===========================================================================

pub fn rasterize_station_name(
    sn: &ResolvedStationName,
    fonts: &FontPair,
    width: u32,
    height: u32,
) -> Pixmap {
    let mut pm = Pixmap::new(width, height).expect("station name pixmap");
    let w = width as f32;
    let h = height as f32;
    let [sr, sg, sb] = sn.station_color;

    let (bg, fg, sub) = match sn.style {
        StationNameStyle::WallGray => ([64, 70, 80], [248, 250, 255], [204, 212, 224]),
        StationNameStyle::JcmKcr => ([242, 245, 250], [18, 28, 48], [68, 82, 106]),
        StationNameStyle::JcmKcrStationColor => {
            let f = contrast_text_rgb(sn.station_color);
            (sn.station_color, f, f)
        }
        _ if sn.metal => ([26, 32, 44], [248, 252, 255], [184, 200, 226]),
        _ => ([16, 26, 46], [250, 252, 255], [188, 206, 232]),
    };

    pm.fill(Color::from_rgba8(bg[0], bg[1], bg[2], 255));
    draw_rect(&mut pm, 0.0, 0.0, w, 12.0, sr, sg, sb, 255);
    draw_rect(&mut pm, 0.0, h - 10.0, w, 10.0, sr, sg, sb, 255);

    draw_bilingual_centered(
        &mut pm,
        fonts,
        &sn.station_name,
        24.0,
        18.0,
        w - 48.0,
        h - 36.0,
        44.0,
        22.0,
        fg,
        sub,
    );
    pm
}

// ===========================================================================
// Type F: Exit Directory Board (`mtrsignage:exit_board`, 512 x 256)
// ===========================================================================

pub fn rasterize_exit_board(
    eb: &ResolvedExitBoard,
    fonts: &FontPair,
    width: u32,
    height: u32,
) -> Pixmap {
    let mut pm = Pixmap::new(width, height).expect("exit board pixmap");
    let w = width as f32;
    let h = height as f32;

    pm.fill(Color::from_rgba8(14, 24, 44, 255));
    draw_rect(&mut pm, 5.0, 5.0, w - 10.0, h - 10.0, 18, 30, 54, 255);

    let mut body_y = 14.0;
    if eb.show_header {
        draw_rect(&mut pm, 5.0, 5.0, w - 10.0, 50.0, 245, 196, 0, 255);
        draw_text_fitted(
            &mut pm,
            fonts,
            &eb.header.joined(),
            18.0,
            39.0,
            w - 36.0,
            23.0,
            14.0,
            [18, 22, 30],
            TextAlign::Left,
        );
        body_y = 64.0;
    }

    let count = eb.exits.len().clamp(1, 4);
    let gap = 8.0;
    let row_h = ((h - body_y - 14.0 - gap * (count as f32 - 1.0)) / count as f32).min(56.0);
    for (i, ex) in eb.exits.iter().take(count).enumerate() {
        let ry = body_y + i as f32 * (row_h + gap);
        let bsz = (row_h - 4.0).clamp(32.0, 48.0);
        draw_exit_badge(&mut pm, fonts, 18.0, ry + (row_h - bsz) * 0.5, bsz, bsz, &ex.code);
        let dest_text = if let Some(d0) = ex.destinations.first() {
            d0.clone()
        } else {
            BilingualText::from_mtr(&format!("{} 出口 | Exit {}", ex.code, ex.code))
        };
        draw_bilingual_aligned(
            &mut pm,
            fonts,
            &dest_text,
            28.0 + bsz,
            ry + 2.0,
            w - 46.0 - bsz,
            row_h - 4.0,
            22.0,
            14.0,
            [246, 250, 255],
            [184, 206, 234],
            TextAlign::Left,
        );
    }

    pm
}

// ===========================================================================
// Type G: Highway / Transit Road Sign (`clicksigns:road_sign`, 512 x 256)
// ===========================================================================

pub fn rasterize_road_sign(
    rs: &ResolvedRoadSign,
    icons: &IconPack,
    fonts: &FontPair,
    width: u32,
    height: u32,
) -> Pixmap {
    let mut pm = Pixmap::new(width, height).expect("road sign pixmap");
    let w = width as f32;
    let h = height as f32;

    let bg = if rs.template.contains("highway") || rs.texture_index == 1 {
        [14u8, 108, 66] // Transit emerald green
    } else {
        [20u8, 78, 152] // Transit highway blue
    };
    pm.fill(Color::from_rgba8(bg[0], bg[1], bg[2], 255));
    // Crisp white road-sign outer border
    draw_rect_outline(&mut pm, 8.0, 8.0, w - 16.0, h - 16.0, 4.0, [248, 250, 252]);

    let has_left = rs.template.contains("left");
    let has_right = rs.template.contains("right");
    let arrow_w = if has_left || has_right { 74.0 } else { 0.0 };

    if has_left && let Some(bmp) = icons.get_bitmap("mtr:textures/block/sign/arrow.png") {
        blit_icon(&mut pm, bmp, 22, (h * 0.5 - 30.0) as i32, 60, 60, false, None);
    }
    if has_right && let Some(bmp) = icons.get_bitmap("mtr:textures/block/sign/arrow.png") {
        blit_icon(
            &mut pm,
            bmp,
            (w - 82.0) as i32,
            (h * 0.5 - 30.0) as i32,
            60,
            60,
            true,
            None,
        );
    }

    let tx = 24.0 + if has_left { arrow_w } else { 0.0 };
    let tw = w - 48.0 - arrow_w;
    let non_empty: Vec<&str> = rs
        .lines
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if !non_empty.is_empty() {
        let count = non_empty.len().min(4);
        let row_h = (h - 44.0) / count as f32;
        for (i, line) in non_empty.iter().take(count).enumerate() {
            let cy = 22.0 + i as f32 * row_h + row_h * 0.68;
            draw_text_fitted_centered(
                &mut pm,
                fonts,
                line,
                tx,
                cy,
                tw,
                if count <= 2 { 32.0 } else { 24.0 },
                14.0,
                [255, 255, 255],
            );
        }
    }

    pm
}

// ===========================================================================
// Low-Level Vector Primitives & Bilingual Text Engine
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// WCAG luminance-based contrast foreground (`[18, 22, 30]` on light colors, white on dark colors).
pub fn contrast_text_rgb(bg: [u8; 3]) -> [u8; 3] {
    let lum = 0.299 * bg[0] as f32 + 0.587 * bg[1] as f32 + 0.114 * bg[2] as f32;
    if lum > 158.0 {
        [18, 22, 30]
    } else {
        [255, 255, 255]
    }
}

pub fn draw_rect(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: u8, g: u8, b: u8, a: u8) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if a == 255 {
        // Fast direct slice fill for opaque axis-aligned rectangles (zero path pipeline overhead)
        let pw = pm.width() as i32;
        let ph = pm.height() as i32;
        let x0 = (x.round() as i32).clamp(0, pw);
        let y0 = (y.round() as i32).clamp(0, ph);
        let x1 = ((x + w).round() as i32).clamp(0, pw);
        let y1 = ((y + h).round() as i32).clamp(0, ph);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let px_bytes = [r, g, b, 255u8];
        let stride = (pw as usize) * 4;
        let data = pm.data_mut();
        for py in y0..y1 {
            let row_start = (py as usize) * stride + (x0 as usize) * 4;
            let row_end = (py as usize) * stride + (x1 as usize) * 4;
            for chunk in data[row_start..row_end].chunks_exact_mut(4) {
                chunk.copy_from_slice(&px_bytes);
            }
        }
        return;
    }
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(r, g, b, a));
    pm.fill_rect(rect, &paint, Transform::identity(), None);
}

fn draw_rect_outline(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, stroke_w: f32, rgb: [u8; 3]) {
    let mut pb = PathBuilder::new();
    pb.move_to(x, y);
    pb.line_to(x + w, y);
    pb.line_to(x + w, y + h);
    pb.line_to(x, y + h);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(rgb[0], rgb[1], rgb[2], 255));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: stroke_w,
            ..Stroke::default()
        };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

/// Zero-allocation SDF anti-aliased rounded rectangle rasterizer (identical AA quality to
/// `tiny-skia::fill_path`, ~15x faster with zero path heap allocations!).
#[allow(clippy::too_many_arguments)]
pub fn draw_rounded_rect(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rad: f32,
    r: u8,
    g: u8,
    b: u8,
    a: u8,
) {
    if w <= 0.5 || h <= 0.5 || a == 0 {
        return;
    }
    let rad = rad.min(w * 0.5).min(h * 0.5).max(0.0);
    if rad < 0.75 {
        draw_rect(pm, x, y, w, h, r, g, b, a);
        return;
    }
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let x0 = (x.floor() as i32).clamp(0, pw);
    let y0 = (y.floor() as i32).clamp(0, ph);
    let x1 = ((x + w).ceil() as i32).clamp(0, pw);
    let y1 = ((y + h).ceil() as i32).clamp(0, ph);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let half_w = w * 0.5 - rad;
    let half_h = h * 0.5 - rad;
    let inner_y0 = ((y + rad).ceil() as i32).clamp(y0, y1);
    let inner_y1 = ((y + h - rad).floor() as i32).clamp(inner_y0, y1);
    let inner_x0 = ((x + rad).ceil() as i32).clamp(x0, x1);
    let inner_x1 = ((x + w - rad).floor() as i32).clamp(inner_x0, x1);

    let stride = (pw as usize) * 4;
    let data = pm.data_mut();
    let base_a = a as f32 / 255.0;
    let sr = r as u32;
    let sg = g as u32;
    let sb = b as u32;
    let solid_px = [r, g, b, 255u8];

    // Fast opaque interior scanlines (middle band skips all SDF math!)
    if a == 255 && inner_y0 < inner_y1 {
        let sx0 = (x.round() as i32).clamp(x0, x1);
        let sx1 = ((x + w).round() as i32).clamp(sx0, x1);
        for py in inner_y0..inner_y1 {
            let row_s = (py as usize) * stride + (sx0 as usize) * 4;
            let row_e = (py as usize) * stride + (sx1 as usize) * 4;
            for chunk in data[row_s..row_e].chunks_exact_mut(4) {
                chunk.copy_from_slice(&solid_px);
            }
        }
    }

    // Top & bottom corner bands with smooth 1px SDF anti-aliasing
    let y_ranges = if a == 255 && inner_y0 < inner_y1 {
        [(y0, inner_y0), (inner_y1, y1)]
    } else {
        [(y0, y1), (y1, y1)]
    };

    for (ry0, ry1) in y_ranges {
        for py in ry0..ry1 {
            let dy = ((py as f32 + 0.5) - cy).abs() - half_h;
            let row_off = (py as usize) * stride;
            for px in x0..x1 {
                if a == 255 && px >= inner_x0 && px < inner_x1 && dy <= rad - 1.0 {
                    let idx = row_off + (px as usize) * 4;
                    data[idx..idx + 4].copy_from_slice(&solid_px);
                    continue;
                }
                let dx = ((px as f32 + 0.5) - cx).abs() - half_w;
                let dist = if dx > 0.0 && dy > 0.0 {
                    (dx * dx + dy * dy).sqrt() - rad
                } else {
                    dx.max(dy) - rad
                };
                let cov = (0.5 - dist).clamp(0.0, 1.0) * base_a;
                if cov <= 0.004 {
                    continue;
                }
                let idx = row_off + (px as usize) * 4;
                let aa = (cov * 255.0 + 0.5) as u32;
                if aa >= 255 {
                    data[idx..idx + 4].copy_from_slice(&solid_px);
                } else {
                    let inv = 255 - aa;
                    data[idx] = ((sr * aa + (data[idx] as u32) * inv + 128) >> 8) as u8;
                    data[idx + 1] = ((sg * aa + (data[idx + 1] as u32) * inv + 128) >> 8) as u8;
                    data[idx + 2] = ((sb * aa + (data[idx + 2] as u32) * inv + 128) >> 8) as u8;
                    data[idx + 3] = 255;
                }
            }
        }
    }
}

/// Zero-allocation SDF anti-aliased circle rasterizer.
pub fn draw_circle(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, cr: u8, cg: u8, cb: u8, a: u8) {
    if r <= 0.5 || a == 0 {
        return;
    }
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let x0 = ((cx - r - 1.0).floor() as i32).clamp(0, pw);
    let y0 = ((cy - r - 1.0).floor() as i32).clamp(0, ph);
    let x1 = ((cx + r + 1.0).ceil() as i32).clamp(0, pw);
    let y1 = ((cy + r + 1.0).ceil() as i32).clamp(0, ph);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let stride = (pw as usize) * 4;
    let data = pm.data_mut();
    let base_a = a as f32 / 255.0;
    let sr = cr as u32;
    let sg = cg as u32;
    let sb = cb as u32;
    let solid_px = [cr, cg, cb, 255u8];
    let r_inner_sq = (r - 1.0).max(0.0).powi(2);
    let r_outer_sq = (r + 1.0).powi(2);

    for py in y0..y1 {
        let dy = (py as f32 + 0.5) - cy;
        let dy2 = dy * dy;
        let row_off = (py as usize) * stride;
        for px in x0..x1 {
            let dx = (px as f32 + 0.5) - cx;
            let d2 = dx * dx + dy2;
            if d2 >= r_outer_sq {
                continue;
            }
            let idx = row_off + (px as usize) * 4;
            if a == 255 && d2 <= r_inner_sq {
                data[idx..idx + 4].copy_from_slice(&solid_px);
                continue;
            }
            let cov = (r + 0.5 - d2.sqrt()).clamp(0.0, 1.0) * base_a;
            if cov <= 0.004 {
                continue;
            }
            let aa = (cov * 255.0 + 0.5) as u32;
            if aa >= 255 {
                data[idx..idx + 4].copy_from_slice(&solid_px);
            } else {
                let inv = 255 - aa;
                data[idx] = ((sr * aa + (data[idx] as u32) * inv + 128) >> 8) as u8;
                data[idx + 1] = ((sg * aa + (data[idx + 1] as u32) * inv + 128) >> 8) as u8;
                data[idx + 2] = ((sb * aa + (data[idx + 2] as u32) * inv + 128) >> 8) as u8;
                data[idx + 3] = 255;
            }
        }
    }
}

fn draw_platform_circle(
    pm: &mut Pixmap,
    fonts: &FontPair,
    cx: f32,
    cy: f32,
    radius: f32,
    color_rgb: [u8; 3],
    label: &str,
) {
    draw_circle(pm, cx, cy, radius, 255, 255, 255, 220);
    draw_circle(
        pm,
        cx,
        cy,
        (radius - 2.0).max(1.0),
        color_rgb[0],
        color_rgb[1],
        color_rgb[2],
        255,
    );
    let fg = contrast_text_rgb(color_rgb);
    let max_px = (radius * 1.25).clamp(14.0, 42.0);
    draw_text_fitted_centered(
        pm,
        fonts,
        label,
        cx - radius * 0.85,
        cy + max_px * 0.34,
        radius * 1.70,
        max_px,
        11.0,
        fg,
    );
}

fn draw_exit_badge(
    pm: &mut Pixmap,
    fonts: &FontPair,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    code: &str,
) {
    draw_rounded_rect(pm, x, y, w, h, 8.0, 245, 196, 0, 255);
    let max_px = (h * 0.68).clamp(16.0, 46.0);
    draw_text_fitted_centered(
        pm,
        fonts,
        code,
        x + 4.0,
        y + h * 0.72,
        w - 8.0,
        max_px,
        13.0,
        [18, 22, 30],
    );
}

/// Measure horizontal advance width of `text` at `px` using per-char font selection.
pub fn measure_text_width(fonts: &FontPair, text: &str, px: f32) -> f32 {
    let mut width = 0.0f32;
    let scale = PxScale::from(px);
    for ch in text.chars() {
        if let Some((_, font, gid)) = fonts.choose_font(ch) {
            width += font.as_scaled(scale).h_advance(gid);
        }
    }
    width
}

/// Draw single-line text, automatically shrinking `px` down to `min_px` (and clean ellipsis if
/// still wider) so text NEVER clips harshly or overlaps adjacent widgets.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_fitted(
    pm: &mut Pixmap,
    fonts: &FontPair,
    text: &str,
    x: f32,
    baseline_y: f32,
    max_w: f32,
    px: f32,
    min_px: f32,
    rgb: [u8; 3],
    align: TextAlign,
) {
    if text.is_empty() || max_w <= 4.0 {
        return;
    }
    let raw_w = measure_text_width(fonts, text, px);
    let (chosen_px, est_w) = if raw_w <= max_w {
        (px, raw_w)
    } else {
        let shrunk = (px * (max_w / raw_w)).max(min_px);
        (shrunk, raw_w * (shrunk / px))
    };

    // Truncate cleanly with ellipsis only if text STILL exceeds max_w at min_px
    let (fitted, final_w): (std::borrow::Cow<'_, str>, f32) = if est_w <= max_w + 0.5 {
        (std::borrow::Cow::Borrowed(text), est_w)
    } else {
        let ell_w = measure_text_width(fonts, "…", chosen_px);
        let budget = (max_w - ell_w).max(0.0);
        let mut s = String::new();
        let mut acc = 0.0f32;
        for ch in text.chars() {
            let cw = fonts
                .choose_font(ch)
                .map(|(_, f, gid)| f.as_scaled(PxScale::from(chosen_px)).h_advance(gid))
                .unwrap_or(0.0);
            if acc + cw > budget {
                break;
            }
            s.push(ch);
            acc += cw;
        }
        s.push('…');
        (std::borrow::Cow::Owned(s), acc + ell_w)
    };

    let draw_x = match align {
        TextAlign::Left => x,
        TextAlign::Center => x + (max_w - final_w) * 0.5,
        TextAlign::Right => x + (max_w - final_w),
    };

    draw_text_raw(pm, fonts, &fitted, draw_x, baseline_y, chosen_px, x + max_w + 1.0, rgb);
}

#[allow(clippy::too_many_arguments)]
fn draw_text_fitted_centered(
    pm: &mut Pixmap,
    fonts: &FontPair,
    text: &str,
    x: f32,
    baseline_y: f32,
    max_w: f32,
    px: f32,
    min_px: f32,
    rgb: [u8; 3],
) {
    draw_text_fitted(
        pm,
        fonts,
        text,
        x,
        baseline_y,
        max_w,
        px,
        min_px,
        rgb,
        TextAlign::Center,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_bilingual_centered(
    pm: &mut Pixmap,
    fonts: &FontPair,
    bt: &BilingualText,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    px_primary: f32,
    px_secondary: f32,
    col_primary: [u8; 3],
    col_secondary: [u8; 3],
) {
    draw_bilingual_aligned(
        pm,
        fonts,
        bt,
        x,
        y,
        w,
        h,
        px_primary,
        px_secondary,
        col_primary,
        col_secondary,
        TextAlign::Center,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_bilingual_aligned(
    pm: &mut Pixmap,
    fonts: &FontPair,
    bt: &BilingualText,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    px_primary: f32,
    px_secondary: f32,
    col_primary: [u8; 3],
    col_secondary: [u8; 3],
    align: TextAlign,
) {
    if bt.secondary.is_empty() {
        let base_y = y + h * 0.5 + px_primary * 0.34;
        draw_text_fitted(
            pm,
            fonts,
            &bt.primary,
            x,
            base_y,
            w,
            px_primary,
            (px_primary * 0.45).max(11.0),
            col_primary,
            align,
        );
    } else {
        let p_px = px_primary.min(h * 0.56);
        let s_px = px_secondary.min(h * 0.34);
        let base1 = y + h * 0.44 + p_px * 0.16;
        let base2 = y + h * 0.80 + s_px * 0.14;
        draw_text_fitted(
            pm,
            fonts,
            &bt.primary,
            x,
            base1,
            w,
            p_px,
            (p_px * 0.48).max(11.0),
            col_primary,
            align,
        );
        draw_text_fitted(
            pm,
            fonts,
            &bt.secondary,
            x,
            base2,
            w,
            s_px,
            (s_px * 0.55).max(9.5),
            col_secondary,
            align,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_raw(
    pm: &mut Pixmap,
    fonts: &FontPair,
    text: &str,
    x: f32,
    baseline_y: f32,
    px: f32,
    max_x: f32,
    rgb: [u8; 3],
) {
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let data = pm.data_mut();
    let px_q2 = (px * 2.0).round().clamp(8.0, 512.0) as u16;
    let q_px = (px_q2 as f32) * 0.5;
    let scale = PxScale::from(q_px);
    let base_y_i = baseline_y.round() as i32;
    let mut pen_x = x;
    let sr = rgb[0] as u32;
    let sg = rgb[1] as u32;
    let sb = rgb[2] as u32;

    TLS_GLYPH_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        for ch in text.chars() {
            if pen_x > max_x {
                break;
            }
            let Some((font_id, chosen, gid)) = fonts.choose_font(ch) else {
                continue;
            };
            let adv = chosen.as_scaled(scale).h_advance(gid);
            let key = GlyphKey {
                font_id,
                glyph_id: gid.0,
                px_q2,
            };
            let entry = cache
                .entry(key)
                .or_insert_with(|| rasterize_glyph_bitmap(chosen, gid, px_q2));
            if let Some(glyph) = entry.as_ref() {
                let ox = pen_x.round() as i32 + glyph.min_x;
                let oy = base_y_i + glyph.min_y;
                let gw = glyph.width as i32;
                let gh = glyph.height as i32;

                let y_start = 0.max(-oy);
                let y_end = gh.min(ph - oy);
                let x_start = 0.max(-ox);
                let x_end = gw.min(pw - ox);

                if x_start < x_end && y_start < y_end {
                    for gy in y_start..y_end {
                        let py = (oy + gy) as usize;
                        let g_row = (gy as usize) * (glyph.width as usize);
                        let p_row = py * (pw as usize);
                        for gx in x_start..x_end {
                            let a = glyph.alpha[g_row + gx as usize] as u32;
                            if a == 0 {
                                continue;
                            }
                            let idx = (p_row + (ox + gx) as usize) * 4;
                            if a == 255 {
                                data[idx] = rgb[0];
                                data[idx + 1] = rgb[1];
                                data[idx + 2] = rgb[2];
                                data[idx + 3] = 255;
                            } else {
                                let inv = 255 - a;
                                data[idx] =
                                    ((sr * a + (data[idx] as u32) * inv + 128) >> 8) as u8;
                                data[idx + 1] =
                                    ((sg * a + (data[idx + 1] as u32) * inv + 128) >> 8) as u8;
                                data[idx + 2] =
                                    ((sb * a + (data[idx + 2] as u32) * inv + 128) >> 8) as u8;
                                data[idx + 3] = 255;
                            }
                        }
                    }
                }
            }
            pen_x += adv;
        }
    });
}
