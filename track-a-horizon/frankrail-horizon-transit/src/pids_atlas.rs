//! Pass 3: Asynchronous `tiny-skia` + `ab_glyph` Bilingual CJK/Latin PIDS Texture Atlas Worker.
//!
//! Rasterizes a live 2048x2048 RGBA8 signage atlas (32 DISTINCT real `jcmbench` platforms,
//! 512x256 px per tile) completely off the render thread using real `frankrail-tsc` station
//! names, route names/colors/destinations, and live ETAs. Loads both Horizon's `Geist-SemiBold`
//! (Latin/digits) and a Windows CJK TTF (`Dengb.ttf` / `simhei.ttf` / `NotoSansSC-VF.ttf`)
//! via `ab_glyph` with zero extra crates.

use crate::sim::{PidsArrivalEntry, TransitSimSnapshot};
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};

pub const ATLAS_WIDTH: u32 = 2048;
pub const ATLAS_HEIGHT: u32 = 2048;
pub const TILE_COLS: u32 = 4;
pub const TILE_ROWS: u32 = 8;
pub const TILE_W: u32 = ATLAS_WIDTH / TILE_COLS; // 512
pub const TILE_H: u32 = ATLAS_HEIGHT / TILE_ROWS; // 256

pub struct AtlasBuffer {
    pub revision: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub last_raster_ms: f64,
    pub cjk_font_loaded: bool,
}

pub struct FontPair {
    pub latin: Option<FontArc>,
    pub cjk: Option<FontArc>,
}

pub struct AsyncPidsAtlas {
    pub buffer: Arc<RwLock<AtlasBuffer>>,
    pub updates_completed: Arc<AtomicU64>,
    pub cjk_font_loaded: bool,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

fn load_first_font(candidates: &[std::path::PathBuf]) -> Option<FontArc> {
    for p in candidates {
        if let Ok(bytes) = std::fs::read(p)
            && let Ok(font) = FontArc::try_from_vec(bytes)
        {
            return Some(font);
        }
    }
    None
}

pub fn load_font_pair(horizon_root: Option<&Path>) -> FontPair {
    let mut latin_candidates = Vec::new();
    if let Some(root) = horizon_root {
        latin_candidates.push(root.join("crates/horizon-theme/fonts/Geist-SemiBold.ttf"));
        latin_candidates.push(root.join("crates/horizon-theme/fonts/Geist-Regular.ttf"));
        latin_candidates.push(root.join("crates/horizon-theme/fonts/GeistMono-Medium.ttf"));
    }
    latin_candidates.push(Path::new(r"C:\Windows\Fonts\segoeuib.ttf").to_path_buf());
    latin_candidates.push(Path::new(r"C:\Windows\Fonts\arialbd.ttf").to_path_buf());

    // Standalone Windows CJK TrueType fonts (supported natively by ab_glyph without .ttc unpacking)
    let cjk_candidates = vec![
        Path::new(r"C:\Windows\Fonts\Dengb.ttf").to_path_buf(),
        Path::new(r"C:\Windows\Fonts\simhei.ttf").to_path_buf(),
        Path::new(r"C:\Windows\Fonts\Deng.ttf").to_path_buf(),
        Path::new(r"C:\Windows\Fonts\NotoSansSC-VF.ttf").to_path_buf(),
    ];

    FontPair {
        latin: load_first_font(&latin_candidates),
        cjk: load_first_font(&cjk_candidates),
    }
}

pub(crate) fn draw_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: u8,
    g: u8,
    b: u8,
    a: u8,
) {
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(r, g, b, a));
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

pub(crate) fn draw_pill_alpha(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: u8,
    g: u8,
    b: u8,
    a: u8,
    rad_max: f32,
) {
    let mut pb = PathBuilder::new();
    let rad = (h * 0.35).min(rad_max);
    pb.move_to(x + rad, y);
    pb.line_to(x + w - rad, y);
    pb.quad_to(x + w, y, x + w, y + rad);
    pb.line_to(x + w, y + h - rad);
    pb.quad_to(x + w, y + h, x + w - rad, y + h);
    pb.line_to(x + rad, y + h);
    pb.quad_to(x, y + h, x, y + h - rad);
    pb.line_to(x, y + rad);
    pb.quad_to(x, y, x + rad, y);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(r, g, b, a));
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_pill(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: u8, g: u8, b: u8) {
    draw_pill_alpha(pixmap, x, y, w, h, r, g, b, 255, 12.0);
}

pub(crate) fn draw_text_bilingual(
    pixmap: &mut Pixmap,
    fonts: &FontPair,
    text: &str,
    x: f32,
    baseline_y: f32,
    px: f32,
    max_x: f32,
    rgb: [u8; 3],
) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let mut pen_x = x;

    for ch in text.chars() {
        if pen_x > max_x {
            break;
        }
        // Choose Latin font if it has a real glyph (id != 0), otherwise fall back to CJK font
        let chosen = match (&fonts.latin, &fonts.cjk) {
            (Some(lat), Some(cjk)) => {
                if lat.glyph_id(ch).0 != 0 {
                    lat
                } else {
                    cjk
                }
            }
            (Some(lat), None) => lat,
            (None, Some(cjk)) => cjk,
            (None, None) => return,
        };

        let scaled = chosen.as_scaled(PxScale::from(px));
        let gid = chosen.glyph_id(ch);
        let glyph = gid.with_scale_and_position(
            PxScale::from(px),
            ab_glyph::point(pen_x, baseline_y),
        );
        if let Some(outlined) = chosen.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                if cov <= 0.02 {
                    return;
                }
                let px_x = bounds.min.x as i32 + gx as i32;
                let px_y = bounds.min.y as i32 + gy as i32;
                if px_x < 0 || px_y < 0 || px_x >= pw || px_y >= ph {
                    return;
                }
                let idx = ((px_y * pw + px_x) * 4) as usize;
                let a = cov.clamp(0.0, 1.0);
                // Premultiplied-alpha friendly over-composite onto translucent or opaque pixmap
                let dst_a = data[idx + 3] as f32 / 255.0;
                let out_a = a + dst_a * (1.0 - a);
                if out_a > 1e-4 {
                    let dr = data[idx] as f32;
                    let dg = data[idx + 1] as f32;
                    let db = data[idx + 2] as f32;
                    data[idx] = ((rgb[0] as f32 * a + dr * (1.0 - a)).min(255.0)) as u8;
                    data[idx + 1] = ((rgb[1] as f32 * a + dg * (1.0 - a)).min(255.0)) as u8;
                    data[idx + 2] = ((rgb[2] as f32 * a + db * (1.0 - a)).min(255.0)) as u8;
                    data[idx + 3] = (out_a * 255.0).clamp(0.0, 255.0) as u8;
                }
            });
        }
        pen_x += scaled.h_advance(gid);
    }
}

pub fn rasterize_atlas(
    boards: &[PidsArrivalEntry],
    fonts: &FontPair,
    sim_time_sec: f64,
) -> (Vec<u8>, f64) {
    let t0 = Instant::now();
    let mut pixmap = Pixmap::new(ATLAS_WIDTH, ATLAS_HEIGHT).expect("allocate 2048x2048 atlas");
    pixmap.fill(Color::from_rgba8(14, 19, 28, 255));

    let total_tiles = (TILE_COLS * TILE_ROWS) as usize;
    for tile_idx in 0..total_tiles {
        let col = (tile_idx as u32) % TILE_COLS;
        let row = (tile_idx as u32) / TILE_COLS;
        let ox = (col * TILE_W) as f32;
        let oy = (row * TILE_H) as f32;

        let Some(entry) = boards.get(tile_idx).or_else(|| boards.first()) else {
            continue;
        };
        let [cr, cg, cb] = entry.route_color;

        // Outer bezel & LCD panel background
        draw_rect(&mut pixmap, ox + 4.0, oy + 4.0, TILE_W as f32 - 8.0, TILE_H as f32 - 8.0, 32, 40, 52, 255);
        draw_rect(&mut pixmap, ox + 10.0, oy + 10.0, TILE_W as f32 - 20.0, TILE_H as f32 - 20.0, 12, 16, 24, 255);

        // Station header bar & route accent stripe
        draw_rect(&mut pixmap, ox + 10.0, oy + 10.0, TILE_W as f32 - 20.0, 56.0, 22, 30, 44, 255);
        draw_rect(&mut pixmap, ox + 10.0, oy + 62.0, TILE_W as f32 - 20.0, 6.0, cr, cg, cb, 255);

        // Platform badge pill
        draw_pill(&mut pixmap, ox + 20.0, oy + 18.0, 76.0, 38.0, cr, cg, cb);

        // Arrival rows 1 & 2
        draw_rect(&mut pixmap, ox + 20.0, oy + 80.0, TILE_W as f32 - 40.0, 70.0, 20, 28, 40, 255);
        draw_rect(&mut pixmap, ox + 20.0, oy + 80.0, 10.0, 70.0, cr, cg, cb, 255);

        draw_rect(&mut pixmap, ox + 20.0, oy + 160.0, TILE_W as f32 - 40.0, 70.0, 17, 23, 34, 255);
        draw_rect(&mut pixmap, ox + 20.0, oy + 160.0, 10.0, 70.0, cr, cg, cb, 255);

        // Live status indicator
        let pulse = ((sim_time_sec * 2.0).sin() * 0.5 + 0.5) as f32;
        let dot_g = (175.0 + 80.0 * pulse) as u8;
        let dot_rgb = if entry.is_live_eta {
            (48, dot_g, 138)
        } else {
            (180, 165, 68)
        };
        draw_pill(&mut pixmap, ox + 464.0, oy + 28.0, 18.0, 18.0, dot_rgb.0, dot_rgb.1, dot_rgb.2);

        // Bilingual header: real platform name + real jcmbench station name
        draw_text_bilingual(
            &mut pixmap,
            fonts,
            &entry.platform_name,
            ox + 30.0,
            oy + 45.0,
            24.0,
            ox + 92.0,
            [255, 255, 255],
        );
        draw_text_bilingual(
            &mut pixmap,
            fonts,
            &entry.station_name,
            ox + 106.0,
            oy + 45.0,
            22.0,
            ox + 454.0,
            [232, 242, 255],
        );

        // Row 1: Real destination + real route name + live frankrail-tsc ETA
        let eta1 = if !entry.is_live_eta {
            "SCHED".to_string()
        } else if entry.eta_seconds <= 10 {
            "ARR".to_string()
        } else {
            format!("{}m{:02}s", entry.eta_seconds / 60, entry.eta_seconds % 60)
        };
        let eta1_col = if !entry.is_live_eta {
            [155, 175, 200]
        } else if entry.eta_seconds <= 10 {
            [95, 255, 158]
        } else {
            [255, 218, 96]
        };
        draw_text_bilingual(
            &mut pixmap,
            fonts,
            &entry.destination,
            ox + 40.0,
            oy + 110.0,
            22.0,
            ox + 344.0,
            [246, 250, 255],
        );
        draw_text_bilingual(
            &mut pixmap,
            fonts,
            &format!("{}  ({}C)", entry.route_name, entry.car_count),
            ox + 40.0,
            oy + 138.0,
            16.0,
            ox + 344.0,
            [154, 174, 200],
        );
        draw_text_bilingual(
            &mut pixmap,
            fonts,
            &eta1,
            ox + 372.0,
            oy + 122.0,
            25.0,
            ox + 492.0,
            eta1_col,
        );

        // Row 2: Next real arrival
        let eta2 = if !entry.is_live_eta {
            "--:--".to_string()
        } else {
            format!(
                "{}m{:02}s",
                entry.next_eta_seconds / 60,
                entry.next_eta_seconds % 60
            )
        };
        draw_text_bilingual(
            &mut pixmap,
            fonts,
            &entry.next_destination,
            ox + 40.0,
            oy + 190.0,
            20.0,
            ox + 344.0,
            [196, 212, 232],
        );
        draw_text_bilingual(
            &mut pixmap,
            fonts,
            &format!("Next | Plat {}", entry.platform_name),
            ox + 40.0,
            oy + 216.0,
            15.0,
            ox + 344.0,
            [128, 148, 175],
        );
        draw_text_bilingual(
            &mut pixmap,
            fonts,
            &eta2,
            ox + 378.0,
            oy + 202.0,
            22.0,
            ox + 492.0,
            [180, 216, 255],
        );
    }

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    (pixmap.take(), ms)
}

impl AsyncPidsAtlas {
    pub fn start(sim_snapshot: Arc<RwLock<TransitSimSnapshot>>, horizon_root: Option<&Path>) -> Self {
        let fonts = load_font_pair(horizon_root);
        let cjk_font_loaded = fonts.cjk.is_some();
        let initial_boards = sim_snapshot.read().unwrap().pids_boards.clone();
        let (rgba, ms) = rasterize_atlas(&initial_boards, &fonts, 0.0);

        let buffer = Arc::new(RwLock::new(AtlasBuffer {
            revision: 1,
            width: ATLAS_WIDTH,
            height: ATLAS_HEIGHT,
            rgba,
            last_raster_ms: ms,
            cjk_font_loaded,
        }));
        let updates_completed = Arc::new(AtomicU64::new(1));
        let stop = Arc::new(AtomicBool::new(false));

        let buf_ref = buffer.clone();
        let upd_ref = updates_completed.clone();
        let stop_ref = stop.clone();

        let handle = thread::Builder::new()
            .name("frankrail-pids-atlas".into())
            .spawn(move || {
                let mut rev = 2u64;
                while !stop_ref.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(250));
                    if stop_ref.load(Ordering::Relaxed) {
                        break;
                    }
                    let (boards, sim_t) = {
                        let s = sim_snapshot.read().unwrap();
                        (s.pids_boards.clone(), s.sim_time_sec)
                    };
                    let (rgba, ms) = rasterize_atlas(&boards, &fonts, sim_t);
                    if let Ok(mut b) = buf_ref.write() {
                        b.revision = rev;
                        b.rgba = rgba;
                        b.last_raster_ms = ms;
                    }
                    upd_ref.store(rev, Ordering::Relaxed);
                    rev += 1;
                }
            })
            .expect("spawn async pids atlas thread");

        Self {
            buffer,
            updates_completed,
            cjk_font_loaded,
            stop,
            handle: Some(handle),
        }
    }

    pub fn save_png(&self, path: &Path) -> std::io::Result<()> {
        let guard = self.buffer.read().unwrap();
        let file = std::fs::File::create(path)?;
        let w = std::io::BufWriter::new(file);
        let mut encoder = png::Encoder::new(w, guard.width, guard.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&guard.rgba)?;
        Ok(())
    }

    pub fn stop(mut self) -> (u64, f64) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        let ms = self.buffer.read().unwrap().last_raster_ms;
        (self.updates_completed.load(Ordering::Relaxed), ms)
    }
}

impl Drop for AsyncPidsAtlas {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
