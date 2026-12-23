//! Unified Deduplicated Dynamic Texture Atlas (`SignageAtlas`) with shelf packing,
//! exact UV rects per world BlockEntity position `(x, y, z)`, and off-thread Rayon
//! incremental dirty-tile re-rasterization (`< 15 ms`) for live PIDS arrival ticks.

use crate::binding::{BoardKey, ResolvedSignBoard, SignBoardKind, SignageRegistry};
use crate::icons::IconPack;
use crate::rasterizer::{rasterize_board, tile_dimensions_for_board, FontPair};
use ahash::AHashMap;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::time::Instant;
use tiny_skia::{Color, Pixmap};

/// Configuration for atlas page dimensions.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct AtlasConfig {
    pub page_width: u32,
    pub page_height: u32,
    /// Padding in pixels between adjacent tiles to eliminate linear-filter UV bleeding.
    pub tile_padding: u32,
}

impl Default for AtlasConfig {
    fn default() -> Self {
        Self {
            page_width: 4096,
            page_height: 2048,
            tile_padding: 2,
        }
    }
}

/// Exact normalized UV coordinates & pixel bounds of one deduplicated sign board inside an atlas page.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct AtlasUv {
    pub page: u32,
    pub uv: [f32; 4],
    pub pixel_rect: [u32; 4],
    pub is_dynamic: bool,
}

/// One RGBA8 GPU-ready texture atlas page.
#[derive(Debug, Clone)]
pub struct AtlasPage {
    pub page_index: u32,
    pub width: u32,
    pub height: u32,
    pub is_dynamic: bool,
    pub revision: u64,
    /// Premultiplied/opaque RGBA8 pixel buffer (`width * height * 4`).
    pub rgba: Vec<u8>,
}

impl AtlasPage {
    fn new(page_index: u32, width: u32, height: u32, is_dynamic: bool) -> Self {
        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        for px in rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[12, 16, 24, 255]);
        }
        Self {
            page_index,
            width,
            height,
            is_dynamic,
            revision: 1,
            rgba,
        }
    }

    /// Blit a tile's RGBA8 pixel data into `(dst_x, dst_y, tile_w, tile_h)` of this atlas page.
    fn blit_tile(&mut self, dst_x: u32, dst_y: u32, tile_w: u32, tile_h: u32, src_rgba: &[u8]) {
        let row_bytes = (tile_w as usize) * 4;
        let page_stride = (self.width as usize) * 4;
        for row in 0..tile_h as usize {
            let src_off = row * row_bytes;
            let dst_off = ((dst_y as usize) + row) * page_stride + (dst_x as usize) * 4;
            self.rgba[dst_off..dst_off + row_bytes]
                .copy_from_slice(&src_rgba[src_off..src_off + row_bytes]);
        }
    }

    /// Export this atlas page as a lossless RGBA8 PNG.
    pub fn save_png(&self, path: &Path) -> std::io::Result<()> {
        save_rgba_png(path, self.width, self.height, &self.rgba)
    }
}

/// Timing & throughput statistics from initial build or incremental ETA tick update.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AtlasUpdateStats {
    pub revision: u64,
    pub total_unique_tiles: usize,
    pub static_tiles: usize,
    pub dynamic_tiles: usize,
    pub dirty_tiles_rasterized: usize,
    pub static_pages: usize,
    pub dynamic_pages: usize,
    pub elapsed_ms: f64,
}

/// Row-shelf rectangle allocator inside fixed-size atlas pages.
struct ShelfPacker {
    page_w: u32,
    page_h: u32,
    pad: u32,
    cursor_x: u32,
    cursor_y: u32,
    shelf_h: u32,
    current_page: u32,
}

impl ShelfPacker {
    fn new(page_w: u32, page_h: u32, pad: u32, start_page: u32) -> Self {
        Self {
            page_w,
            page_h,
            pad,
            cursor_x: pad,
            cursor_y: pad,
            shelf_h: 0,
            current_page: start_page,
        }
    }

    /// Allocate `(page_idx, x, y)` for a tile of `(w, h)`, opening a new page when full.
    fn alloc(&mut self, w: u32, h: u32) -> (u32, u32, u32) {
        if self.cursor_x + w + self.pad > self.page_w {
            self.cursor_x = self.pad;
            self.cursor_y += self.shelf_h + self.pad;
            self.shelf_h = 0;
        }
        if self.cursor_y + h + self.pad > self.page_h {
            self.current_page += 1;
            self.cursor_x = self.pad;
            self.cursor_y = self.pad;
            self.shelf_h = 0;
        }
        let x = self.cursor_x;
        let y = self.cursor_y;
        self.cursor_x += w + self.pad;
        self.shelf_h = self.shelf_h.max(h);
        (self.current_page, x, y)
    }
}

/// Unified multi-page dynamic signage atlas supporting static signs + incremental Rayon PIDS ticks.
pub struct SignageAtlas {
    pub config: AtlasConfig,
    pub pages: Vec<AtlasPage>,
    pub board_uvs: AHashMap<BoardKey, AtlasUv>,
    /// Last rasterized dynamic fingerprint per dynamic board key (skip unchanged tiles on tick!).
    dynamic_fingerprints: AHashMap<BoardKey, u64>,
    pub revision: u64,
    pub last_build_stats: AtlasUpdateStats,
}

impl SignageAtlas {
    /// Allocate and rasterize ALL deduplicated boards in `registry` in parallel using Rayon.
    ///
    /// Static boards (Railway Signs, Route Maps, Station Names, Exit Boards, Road Signs) are
    /// packed into dedicated static pages; dynamic boards (Live PIDS) are packed into separate
    /// dynamic pages so live train ticks NEVER touch static pages.
    pub fn build(
        registry: &SignageRegistry,
        icons: &IconPack,
        fonts: &FontPair,
        sim_time_sec: f64,
        config: AtlasConfig,
    ) -> Self {
        let t0 = Instant::now();

        // Separate static and dynamic boards, sorting by tile height descending for tight shelf packing!
        let mut static_keys: Vec<(u32, u32, BoardKey)> = Vec::new();
        let mut dynamic_keys: Vec<(u32, u32, BoardKey)> = Vec::new();
        for &key in &registry.board_order {
            if let Some(board) = registry.boards.get(&key) {
                let (tw, th) = tile_dimensions_for_board(board);
                if board.is_dynamic() {
                    dynamic_keys.push((th, tw, key));
                } else {
                    static_keys.push((th, tw, key));
                }
            }
        }
        static_keys.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));
        dynamic_keys.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));

        let mut pages: Vec<AtlasPage> = Vec::new();
        let mut board_uvs: AHashMap<BoardKey, AtlasUv> =
            AHashMap::with_capacity(static_keys.len() + dynamic_keys.len());

        // 1. Pack static boards into static pages
        let mut static_page_count = 0usize;
        if !static_keys.is_empty() {
            let mut packer =
                ShelfPacker::new(config.page_width, config.page_height, config.tile_padding, 0);
            for &(th, tw, key) in &static_keys {
                let (page_idx, px, py) = packer.alloc(tw, th);
                while pages.len() <= page_idx as usize {
                    pages.push(AtlasPage::new(
                        pages.len() as u32,
                        config.page_width,
                        config.page_height,
                        false,
                    ));
                }
                board_uvs.insert(
                    key,
                    make_atlas_uv(
                        page_idx,
                        px,
                        py,
                        tw,
                        th,
                        config.page_width,
                        config.page_height,
                        false,
                    ),
                );
            }
            static_page_count = pages.len();
        }

        // 2. Pack dynamic boards into dedicated dynamic pages
        let dyn_start_page = pages.len() as u32;
        if !dynamic_keys.is_empty() {
            let mut packer = ShelfPacker::new(
                config.page_width,
                config.page_height,
                config.tile_padding,
                dyn_start_page,
            );
            for &(th, tw, key) in &dynamic_keys {
                let (page_idx, px, py) = packer.alloc(tw, th);
                while pages.len() <= page_idx as usize {
                    pages.push(AtlasPage::new(
                        pages.len() as u32,
                        config.page_width,
                        config.page_height,
                        true,
                    ));
                }
                board_uvs.insert(
                    key,
                    make_atlas_uv(
                        page_idx,
                        px,
                        py,
                        tw,
                        th,
                        config.page_width,
                        config.page_height,
                        true,
                    ),
                );
            }
        }
        let dynamic_page_count = pages.len() - static_page_count;

        // 3. Rasterize ALL unique boards in parallel using Rayon!
        let all_keys: Vec<BoardKey> = static_keys
            .iter()
            .map(|&(_, _, k)| k)
            .chain(dynamic_keys.iter().map(|&(_, _, k)| k))
            .collect();

        let clock_bucket = sim_time_sec.max(0.0) as u64;
        let rendered: Vec<(BoardKey, AtlasUv, Pixmap, Option<u64>)> = all_keys
            .par_iter()
            .filter_map(|&key| {
                let board = registry.boards.get(&key)?;
                let uv = *board_uvs.get(&key)?;
                let pm = rasterize_board(board, icons, fonts, sim_time_sec);
                let fp = match board {
                    ResolvedSignBoard::Pids(p) => Some(p.dynamic_fingerprint(clock_bucket)),
                    _ => None,
                };
                Some((key, uv, pm, fp))
            })
            .collect();

        let mut dynamic_fingerprints = AHashMap::with_capacity(dynamic_keys.len());
        for (key, uv, pm, fp) in rendered {
            let [px, py, pw, ph] = uv.pixel_rect;
            pages[uv.page as usize].blit_tile(px, py, pw, ph, pm.data());
            if let Some(f) = fp {
                dynamic_fingerprints.insert(key, f);
            }
        }

        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let stats = AtlasUpdateStats {
            revision: 1,
            total_unique_tiles: all_keys.len(),
            static_tiles: static_keys.len(),
            dynamic_tiles: dynamic_keys.len(),
            dirty_tiles_rasterized: all_keys.len(),
            static_pages: static_page_count,
            dynamic_pages: dynamic_page_count,
            elapsed_ms,
        };

        Self {
            config,
            pages,
            board_uvs,
            dynamic_fingerprints,
            revision: 1,
            last_build_stats: stats,
        }
    }

    /// Incrementally re-rasterize ONLY dynamic tiles whose arrivals or displayed state changed
    /// (or explicitly passed `dirty_keys`), using Rayon parallel worker threads!
    ///
    /// Pass `include_clock_tick = false` when only arrival ETA changes should invalidate tiles
    /// (e.g. ultra-fast `< 5 ms` incremental ticks), or `true` when the displayed clock second
    /// also ticks on all visible boards.
    pub fn update_dirty_tiles(
        &mut self,
        registry: &SignageRegistry,
        icons: &IconPack,
        fonts: &FontPair,
        sim_time_sec: f64,
        dirty_hint: Option<&[BoardKey]>,
        include_clock_tick: bool,
    ) -> AtlasUpdateStats {
        let t0 = Instant::now();
        let clock_bucket = if include_clock_tick {
            sim_time_sec.max(0.0) as u64
        } else {
            0
        };

        let candidates: &[BoardKey] = dirty_hint.unwrap_or(&registry.dynamic_board_keys);
        let mut to_render: Vec<(BoardKey, AtlasUv, u64)> = Vec::new();
        for &key in candidates {
            let Some(board) = registry.boards.get(&key) else {
                continue;
            };
            let Some(&uv) = self.board_uvs.get(&key) else {
                continue;
            };
            let fp = match board {
                ResolvedSignBoard::Pids(p) => p.dynamic_fingerprint(clock_bucket),
                _ => clock_bucket,
            };
            if self.dynamic_fingerprints.get(&key).copied() != Some(fp) {
                to_render.push((key, uv, fp));
            }
        }

        let dirty_count = to_render.len();
        if dirty_count > 0 {
            let rendered: Vec<(BoardKey, AtlasUv, u64, Pixmap)> = to_render
                .par_iter()
                .filter_map(|&(key, uv, fp)| {
                    let board = registry.boards.get(&key)?;
                    let pm = rasterize_board(board, icons, fonts, sim_time_sec);
                    Some((key, uv, fp, pm))
                })
                .collect();

            self.revision += 1;
            let rev = self.revision;
            for (key, uv, fp, pm) in rendered {
                let [px, py, pw, ph] = uv.pixel_rect;
                let page = &mut self.pages[uv.page as usize];
                page.blit_tile(px, py, pw, ph, pm.data());
                page.revision = rev;
                self.dynamic_fingerprints.insert(key, fp);
            }
        }

        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let static_pages = self.pages.iter().filter(|p| !p.is_dynamic).count();
        let dynamic_pages = self.pages.len() - static_pages;
        AtlasUpdateStats {
            revision: self.revision,
            total_unique_tiles: self.board_uvs.len(),
            static_tiles: self.board_uvs.len().saturating_sub(registry.dynamic_board_keys.len()),
            dynamic_tiles: registry.dynamic_board_keys.len(),
            dirty_tiles_rasterized: dirty_count,
            static_pages,
            dynamic_pages,
            elapsed_ms,
        }
    }

    /// Look up UV coordinates for a deduplicated board key.
    #[inline]
    pub fn uv_for_board(&self, key: BoardKey) -> Option<AtlasUv> {
        self.board_uvs.get(&key).copied()
    }

    /// Look up UV coordinates directly for a Minecraft world BlockEntity position `(x, y, z)`.
    #[inline]
    pub fn uv_for_pos(&self, registry: &SignageRegistry, pos: [i32; 3]) -> Option<AtlasUv> {
        let binding = registry.binding_at(pos)?;
        self.board_uvs.get(&binding.board_key).copied()
    }

    /// Save a visual preview contact sheet of up to `max_tiles` diverse boards of a given category.
    pub fn save_preview_sheet(
        registry: &SignageRegistry,
        kind: SignBoardKind,
        icons: &IconPack,
        fonts: &FontPair,
        sim_time_sec: f64,
        cols: u32,
        max_tiles: usize,
        output_path: &Path,
    ) -> std::io::Result<usize> {
        // Select diverse, content-rich boards of this category for visual inspection
        let mut pool: Vec<&ResolvedSignBoard> = registry
            .board_order
            .iter()
            .filter_map(|k| registry.boards.get(k))
            .filter(|b| b.kind() == kind)
            .collect();

        pool.sort_by_key(|b| std::cmp::Reverse(board_visual_richness_score(b)));
        let selected = pick_diverse_preview_boards(&pool, kind, max_tiles);
        if selected.is_empty() {
            return Ok(0);
        }

        let (tw, th) = tile_dimensions_for_board(selected[0]);
        let pad = 12u32;
        let rows = (selected.len() as u32).div_ceil(cols);
        let sheet_w = cols * tw + (cols + 1) * pad;
        let sheet_h = rows * th + (rows + 1) * pad;

        let mut sheet = Pixmap::new(sheet_w, sheet_h).expect("preview sheet pixmap");
        sheet.fill(Color::from_rgba8(8, 12, 18, 255));

        let tiles: Vec<Pixmap> = selected
            .par_iter()
            .map(|b| rasterize_board(b, icons, fonts, sim_time_sec))
            .collect();

        let stride = (sheet_w as usize) * 4;
        let tile_row_bytes = (tw as usize) * 4;
        let dst_data = sheet.data_mut();
        for (idx, tile) in tiles.iter().enumerate() {
            let c = (idx as u32) % cols;
            let r = (idx as u32) / cols;
            let ox = pad + c * (tw + pad);
            let oy = pad + r * (th + pad);
            let src = tile.data();
            for row in 0..th as usize {
                let src_off = row * tile_row_bytes;
                let dst_off = ((oy as usize) + row) * stride + (ox as usize) * 4;
                dst_data[dst_off..dst_off + tile_row_bytes]
                    .copy_from_slice(&src[src_off..src_off + tile_row_bytes]);
            }
        }

        if let Some(parent) = output_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        save_rgba_png(output_path, sheet_w, sheet_h, sheet.data())?;
        Ok(tiles.len())
    }
}

fn pick_diverse_preview_boards<'a>(
    sorted_pool: &[&'a ResolvedSignBoard],
    kind: SignBoardKind,
    max_tiles: usize,
) -> Vec<&'a ResolvedSignBoard> {
    if sorted_pool.len() <= max_tiles {
        return sorted_pool.to_vec();
    }
    let mut out: Vec<&'a ResolvedSignBoard> = Vec::with_capacity(max_tiles);
    let mut used = vec![false; sorted_pool.len()];

    match kind {
        SignBoardKind::Pids => {
            // Round-robin across ALL 5 PIDS themes + custom wayfinding boards!
            use crate::binding::PidsTheme;
            let buckets: [fn(&ResolvedSignBoard) -> bool; 6] = [
                |b| matches!(b, ResolvedSignBoard::Pids(p) if p.theme == PidsTheme::MtrClassicDark && p.custom_messages.is_empty()),
                |b| matches!(b, ResolvedSignBoard::Pids(p) if p.theme == PidsTheme::JcmRvLcd && p.custom_messages.is_empty()),
                |b| matches!(b, ResolvedSignBoard::Pids(p) if p.theme == PidsTheme::MtrHsrSingleArrival),
                |b| matches!(b, ResolvedSignBoard::Pids(p) if p.theme == PidsTheme::JcmPids1a),
                |b| matches!(b, ResolvedSignBoard::Pids(p) if p.theme == PidsTheme::JcmLcd && p.custom_messages.is_empty()),
                |b| matches!(b, ResolvedSignBoard::Pids(p) if !p.custom_messages.is_empty()),
            ];
            let mut cursors = [0usize; 6];
            while out.len() < max_tiles {
                let mut added = false;
                for (bi, pred) in buckets.iter().enumerate() {
                    if out.len() >= max_tiles {
                        break;
                    }
                    while cursors[bi] < sorted_pool.len() {
                        let idx = cursors[bi];
                        cursors[bi] += 1;
                        if !used[idx] && pred(sorted_pool[idx]) {
                            used[idx] = true;
                            out.push(sorted_pool[idx]);
                            added = true;
                            break;
                        }
                    }
                }
                if !added {
                    break;
                }
            }
        }
        SignBoardKind::RailwaySign => {
            // Round-robin across custom mcmtr-rcpk1 logos, HSR, exit letters, multi-line hubs, platform badges, and bilingual text!
            use crate::binding::RailwaySignItemKind;
            let buckets: [fn(&ResolvedSignBoard) -> bool; 6] = [
                |b| matches!(b, ResolvedSignBoard::RailwaySign(s) if s.spans.iter().any(|sp| matches!(&sp.kind, RailwaySignItemKind::Icon { texture_key, .. } if texture_key.contains("custom_directory")))),
                |b| matches!(b, ResolvedSignBoard::RailwaySign(s) if s.spans.iter().any(|sp| matches!(&sp.kind, RailwaySignItemKind::Icon { texture_key, .. } if texture_key.contains("xrl_")))),
                |b| matches!(b, ResolvedSignBoard::RailwaySign(s) if s.spans.iter().any(|sp| matches!(&sp.kind, RailwaySignItemKind::Exits { exits, .. } if !exits.is_empty()))),
                |b| matches!(b, ResolvedSignBoard::RailwaySign(s) if s.spans.iter().any(|sp| matches!(&sp.kind, RailwaySignItemKind::Platforms { platforms, .. } if !platforms.is_empty()))),
                |b| matches!(b, ResolvedSignBoard::RailwaySign(s) if s.spans.iter().any(|sp| matches!(&sp.kind, RailwaySignItemKind::Lines { lines, .. } if lines.len() >= 2))),
                |b| matches!(b, ResolvedSignBoard::RailwaySign(s) if s.spans.iter().any(|sp| matches!(&sp.kind, RailwaySignItemKind::FreeText { text, .. } if !text.secondary.is_empty()))),
            ];
            let mut cursors = [0usize; 6];
            while out.len() < max_tiles {
                let mut added = false;
                for (bi, pred) in buckets.iter().enumerate() {
                    if out.len() >= max_tiles {
                        break;
                    }
                    while cursors[bi] < sorted_pool.len() {
                        let idx = cursors[bi];
                        cursors[bi] += 1;
                        if !used[idx] && pred(sorted_pool[idx]) {
                            used[idx] = true;
                            out.push(sorted_pool[idx]);
                            added = true;
                            break;
                        }
                    }
                }
                if !added {
                    break;
                }
            }
        }
        SignBoardKind::RouteMap => {
            // Alternate Light & Dark Metal route maps across distinct stations
            let mut seen_stations = ahash::AHashSet::new();
            for want_light in [true, false, true, false, true, false, true, false, true] {
                if out.len() >= max_tiles {
                    break;
                }
                if let Some((idx, &board)) = sorted_pool.iter().enumerate().find(|(i, b)| {
                    !used[*i]
                        && matches!(b, ResolvedSignBoard::RouteMap(m) if m.light_style == want_light && !seen_stations.contains(&m.station_name.primary))
                }) {
                    used[idx] = true;
                    if let ResolvedSignBoard::RouteMap(m) = board {
                        seen_stations.insert(m.station_name.primary.clone());
                    }
                    out.push(board);
                }
            }
        }
        _ => {}
    }

    // Fill any remaining slots from highest-scoring unused boards
    for (idx, &b) in sorted_pool.iter().enumerate() {
        if out.len() >= max_tiles {
            break;
        }
        if !used[idx] {
            used[idx] = true;
            out.push(b);
        }
    }
    out
}

fn board_visual_richness_score(board: &ResolvedSignBoard) -> usize {
    match board {
        ResolvedSignBoard::RailwaySign(s) => {
            if s.spans.is_empty() {
                return 0;
            }
            let mut score = s.spans.len() * 10 + s.slot_count as usize;
            for sp in &s.spans {
                match &sp.kind {
                    crate::binding::RailwaySignItemKind::Lines { lines, .. } => {
                        score += 20 + lines.len() * 8;
                    }
                    crate::binding::RailwaySignItemKind::Platforms { platforms, .. } => {
                        score += 18 + platforms.len() * 6;
                    }
                    crate::binding::RailwaySignItemKind::Exits { exits, .. } => {
                        score += 16 + exits.len() * 5;
                    }
                    crate::binding::RailwaySignItemKind::Icon {
                        texture_key, label, ..
                    } => {
                        if texture_key.contains("custom_directory") {
                            score += 35;
                        } else if label.is_some() {
                            score += 22;
                        } else {
                            score += 8;
                        }
                    }
                    crate::binding::RailwaySignItemKind::Stations { stations, .. } => {
                        score += 15 + stations.len() * 5;
                    }
                    crate::binding::RailwaySignItemKind::FreeText { text, .. } => {
                        score += if text.secondary.is_empty() { 10 } else { 20 };
                    }
                }
            }
            score
        }
        ResolvedSignBoard::RouteMap(m) => {
            let stops: usize = m.strips.iter().map(|s| s.stops.len()).sum();
            let ic: usize = m
                .strips
                .iter()
                .flat_map(|s| s.stops.iter())
                .map(|n| n.interchange_colors.len())
                .sum();
            m.strips.len() * 40 + stops * 4 + ic * 3 + if m.light_style { 5 } else { 0 }
        }
        ResolvedSignBoard::Pids(p) => {
            let live_count = p.arrivals.iter().filter(|a| a.is_live).count();
            let theme_bonus = match p.theme {
                crate::binding::PidsTheme::MtrHsrSingleArrival => 25,
                crate::binding::PidsTheme::JcmRvLcd => 20,
                crate::binding::PidsTheme::JcmPids1a => 18,
                crate::binding::PidsTheme::JcmLcd => 15,
                crate::binding::PidsTheme::MtrClassicDark => 14,
            };
            live_count * 30 + p.arrivals.len() * 8 + theme_bonus
        }
        ResolvedSignBoard::DestinationSign(d) => d.destinations.len() * 20,
        ResolvedSignBoard::StationName(s) => s.station_name.primary.len(),
        ResolvedSignBoard::ExitBoard(e) => e.exits.len() * 20,
        ResolvedSignBoard::RoadSign(r) => r.lines.len() * 15,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_atlas_uv(
    page: u32,
    px: u32,
    py: u32,
    tw: u32,
    th: u32,
    page_w: u32,
    page_h: u32,
    is_dynamic: bool,
) -> AtlasUv {
    let u0 = px as f32 / page_w as f32;
    let v0 = py as f32 / page_h as f32;
    let u1 = (px + tw) as f32 / page_w as f32;
    let v1 = (py + th) as f32 / page_h as f32;
    AtlasUv {
        page,
        uv: [u0, v0, u1, v1],
        pixel_rect: [px, py, tw, th],
        is_dynamic,
    }
}

pub fn save_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> std::io::Result<()> {
    let file = File::create(path)?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    Ok(())
}
