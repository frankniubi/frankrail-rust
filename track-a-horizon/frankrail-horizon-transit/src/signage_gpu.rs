//! GPU-Accelerated Real Dynamic MTR/JCM Signage Manager (`frankrail-signage` integration).
//!
//! - Extracts ALL real 1.20.1 signage BlockEntities across all 9 `jcmbench` regions via
//!   `frankrail_signage::extract_from_region_dir` (Railway Signs, Route Maps, Destination Signs,
//!   MTR/JCM Live PIDS, Station Nameplates, Exit Boards, Road Signs).
//! - Binds every sign to live `frankrail-tsc` stations, platforms, routes, interchanges, and ETAs
//!   using authentic runtime `MTR` + `JCM` + `mcmtr-rcpk1` icons and triple-font CJK/Latin/Symbols.
//! - Packs ONLY unique boards referenced by currently loaded chunks into a VRAM-bounded
//!   `wgpu::Texture` `D2Array` (`2048 × 2048 × N` layers, capped at 16 layers = 256 MiB max VRAM!)
//!   and incrementally re-uploads ONLY dirty `512 × 256` live PIDS sub-rects when trains tick!
//! - Places every physical sign quad at exact MTR JSON housing coordinates & orientation
//!   (zero Z-fighting, zero mirrored text, zero synthetic demo boards!).

use crate::sim::SignageLiveBridge;
use ahash::{AHashMap, AHashSet};
use bytemuck::{Pod, Zeroable};
use frankrail_signage::{
    BlockHalf, BoardKey, CardinalFacing, FontPair, IconPack, IconPackConfig, ResolvedSignBoard,
    SignBoardKind, SignageRegistry, WorldSignBinding, extract_from_region_dir, rasterize_board,
};
use frankrail_tsc::{SpatialIndex, WorldData};
use glam::{Mat4, Vec3};
use rayon::prelude::*;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

pub const SIGNAGE_PAGE_W: u32 = 2048;
pub const SIGNAGE_PAGE_H: u32 = 2048;
pub const SIGNAGE_MAX_LAYERS: u32 = 16; // 16 * 16 MiB = 256 MiB hard VRAM ceiling (strictly under 300 MiB!)
/// Zero inter-tile padding with 0.6-texel UV inset (mip_level_count=1) guarantees 0 bleed while
/// packing exact power-of-two tiles at 100% density (16x 512x512, 32x 512x256, 64x 512x128/layer).
const TILE_PAD: u32 = 0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SignageQuadVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SignageInstanceGpu {
    pub model: [[f32; 4]; 4],
    /// Normalized [u0, v0, u1, v1] inside the D2Array layer.
    pub uv_rect: [f32; 4],
    /// x = layer index (f32), y = emissive boost [0.6..1.5], z = is_pids (0 or 1), w = pad
    pub meta: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
struct GpuTileSlot {
    layer: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    uv: [f32; 4],
}

struct DynamicShelfAllocator {
    layer: u32,
    cursor_x: u32,
    cursor_y: u32,
    shelf_h: u32,
    max_layers: u32,
}

impl DynamicShelfAllocator {
    fn new(max_layers: u32) -> Self {
        Self {
            layer: 0,
            cursor_x: TILE_PAD,
            cursor_y: TILE_PAD,
            shelf_h: 0,
            max_layers: max_layers.max(1),
        }
    }

    fn reset(&mut self) {
        self.layer = 0;
        self.cursor_x = TILE_PAD;
        self.cursor_y = TILE_PAD;
        self.shelf_h = 0;
    }

    fn alloc(&mut self, w: u32, h: u32) -> Option<GpuTileSlot> {
        if self.layer >= self.max_layers {
            return None;
        }
        if self.cursor_x + w + TILE_PAD > SIGNAGE_PAGE_W {
            self.cursor_x = TILE_PAD;
            self.cursor_y += self.shelf_h + TILE_PAD;
            self.shelf_h = 0;
        }
        if self.cursor_y + h + TILE_PAD > SIGNAGE_PAGE_H {
            self.layer += 1;
            if self.layer >= self.max_layers {
                return None;
            }
            self.cursor_x = TILE_PAD;
            self.cursor_y = TILE_PAD;
            self.shelf_h = 0;
        }
        let x = self.cursor_x;
        let y = self.cursor_y;
        self.cursor_x += w + TILE_PAD;
        self.shelf_h = self.shelf_h.max(h);

        let inv_w = 1.0 / SIGNAGE_PAGE_W as f32;
        let inv_h = 1.0 / SIGNAGE_PAGE_H as f32;
        let uv = [
            (x as f32 + 0.6) * inv_w,
            (y as f32 + 0.6) * inv_h,
            ((x + w) as f32 - 0.6) * inv_w,
            ((y + h) as f32 - 0.6) * inv_h,
        ];
        Some(GpuTileSlot {
            layer: self.layer,
            x,
            y,
            w,
            h,
            uv,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct SignageRuntimeStats {
    pub total_world_bindings: usize,
    pub total_unique_boards: usize,
    pub active_chunk_sign_quads: usize,
    pub resident_gpu_tiles: usize,
    pub allocated_layers: u32,
    pub gpu_vram_bytes: usize,
    pub incremental_updates: u64,
    pub last_incremental_ms: f64,
    pub cjk_font_loaded: bool,
    pub icons_loaded: usize,
}

/// CPU + GPU coordinator for authentic `frankrail-signage` boards inside loaded chunks.
pub struct SignageGpuManager {
    pub bridge: Arc<SignageLiveBridge>,
    pub icons: IconPack,
    pub fonts: FontPair,
    /// Chunk `(cx, cz)` -> indices into `bridge.registry.bindings`.
    chunk_bindings: AHashMap<(i32, i32), Vec<usize>>,
    /// Set of all PIDS block positions (for deduplicating paired 2-block `pids_1/2/3`).
    pids_positions: AHashSet<[i32; 3]>,
    /// Currently resident GPU tile slots by `BoardKey`.
    resident_tiles: AHashMap<BoardKey, GpuTileSlot>,
    allocator: DynamicShelfAllocator,
    /// GPU `D2Array` texture (`SIGNAGE_PAGE_W × SIGNAGE_PAGE_H × allocated_layers`).
    pub array_tex: wgpu::Texture,
    pub array_view: wgpu::TextureView,
    pub sampler: wgpu::Sampler,
    /// Active chunk set last synchronized into `instance_buf`.
    active_chunks: AHashSet<(i32, i32)>,
    pub instance_buf: wgpu::Buffer,
    pub instance_cap: usize,
    pub instance_count: u32,
    pub bind_group: wgpu::BindGroup,
    bgl: wgpu::BindGroupLayout,
    pub stats: SignageRuntimeStats,
}

impl SignageGpuManager {
    /// Extract all real signage from `<save_dir>/region`, bind against live `world`, and allocate
    /// the compact `D2Array` GPU texture & bindings.
    pub fn build(
        save_dir: &Path,
        world: &WorldData,
        horizon_root: Option<&Path>,
        device: &wgpu::Device,
        bgl: wgpu::BindGroupLayout,
    ) -> Option<Self> {
        let region_dir = save_dir.join("region");
        if !region_dir.is_dir() {
            return None;
        }
        let icon_cfg = IconPackConfig::discover_local_defaults();
        let icons = IconPack::load(&icon_cfg);
        let fonts = FontPair::load_default(horizon_root);
        let report = extract_from_region_dir(&region_dir).ok()?;
        let spatial = SpatialIndex::build(world);
        let registry = SignageRegistry::build(report.entities, world, &spatial, &icons);

        let total_world_bindings = registry.stats.total_world_bindings;
        let total_unique_boards = registry.stats.unique_boards_total;

        let mut chunk_bindings: AHashMap<(i32, i32), Vec<usize>> = AHashMap::new();
        let mut pids_positions: AHashSet<[i32; 3]> = AHashSet::new();
        for (idx, b) in registry.bindings.iter().enumerate() {
            let cx = b.pos[0].div_euclid(16);
            let cz = b.pos[2].div_euclid(16);
            chunk_bindings.entry((cx, cz)).or_default().push(idx);
            if b.kind == SignBoardKind::Pids {
                pids_positions.insert(b.pos);
            }
        }

        let bridge = SignageLiveBridge::new(registry);

        let initial_layers = SIGNAGE_MAX_LAYERS;
        let array_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frankrail-signage-d2array"),
            size: wgpu::Extent3d {
                width: SIGNAGE_PAGE_W,
                height: SIGNAGE_PAGE_H,
                depth_or_array_layers: initial_layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2Array),
        });
        let array_view = array_tex.create_view(&wgpu::TextureViewDescriptor {
            label: Some("frankrail-signage-d2array-view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("frankrail-signage-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let instance_cap = 4096usize;
        let instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frankrail-signage-inst-ssbo"),
            size: (instance_cap * std::mem::size_of::<SignageInstanceGpu>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = create_signage_bind_group(
            device,
            &bgl,
            &instance_buf,
            &array_view,
            &sampler,
        );

        let gpu_vram_bytes = (SIGNAGE_PAGE_W as usize)
            * (SIGNAGE_PAGE_H as usize)
            * (initial_layers as usize)
            * 4
            + instance_cap * std::mem::size_of::<SignageInstanceGpu>();

        let stats = SignageRuntimeStats {
            total_world_bindings,
            total_unique_boards,
            active_chunk_sign_quads: 0,
            resident_gpu_tiles: 0,
            allocated_layers: initial_layers,
            gpu_vram_bytes,
            incremental_updates: 0,
            last_incremental_ms: 0.0,
            cjk_font_loaded: fonts.has_cjk(),
            icons_loaded: icons.total_icons(),
        };

        Some(Self {
            bridge,
            icons,
            fonts,
            chunk_bindings,
            pids_positions,
            resident_tiles: AHashMap::with_capacity(512),
            allocator: DynamicShelfAllocator::new(initial_layers),
            array_tex,
            array_view,
            sampler,
            active_chunks: AHashSet::new(),
            instance_buf,
            instance_cap,
            instance_count: 0,
            bind_group,
            bgl,
            stats,
        })
    }

    /// Synchronize active signage instances for the set of currently loaded chunks,
    /// rasterizing & uploading any newly visible unique boards in parallel via Rayon!
    pub fn sync_loaded_chunks(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        loaded_chunks: &[(i32, i32)],
        sim_time_sec: f64,
    ) {
        let new_set: AHashSet<(i32, i32)> = loaded_chunks.iter().copied().collect();
        if new_set == self.active_chunks && self.instance_count > 0 {
            return;
        }
        self.active_chunks = new_set;

        // Collect all unique BoardKeys needed by loaded chunks
        let reg = self.bridge.registry.read().unwrap();
        let mut needed_keys: Vec<BoardKey> = Vec::new();
        let mut needed_seen: AHashSet<BoardKey> = AHashSet::new();
        let mut active_binding_indices: Vec<usize> = Vec::new();

        for &cc in loaded_chunks {
            if let Some(indices) = self.chunk_bindings.get(&cc) {
                for &bi in indices {
                    let b = &reg.bindings[bi];
                    if is_blank_sign(&reg, b.board_key) {
                        continue;
                    }
                    active_binding_indices.push(bi);
                    if !self.resident_tiles.contains_key(&b.board_key)
                        && needed_seen.insert(b.board_key)
                    {
                        needed_keys.push(b.board_key);
                    }
                }
            }
        }

        // Allocate & rasterize missing boards in parallel via Rayon:
        // Prioritize live PIDS & compact Railway/Station signs BEFORE large 512x512 RouteMaps,
        // and pack tallest-first within each tier for 100% airtight shelf density!
        if !needed_keys.is_empty() {
            needed_keys.sort_by_key(|&k| board_alloc_sort_key(&reg, k));
            let mut allocated: Vec<(BoardKey, GpuTileSlot)> = Vec::with_capacity(needed_keys.len());
            let mut overflowed = false;
            for &key in &needed_keys {
                let (tw, th) = tile_size_for_board(&reg, key);
                if let Some(slot) = self.allocator.alloc(tw, th) {
                    allocated.push((key, slot));
                } else {
                    overflowed = true;
                    break;
                }
            }

            if overflowed {
                self.resident_tiles.clear();
                self.allocator.reset();
                allocated.clear();
                let mut all_active_keys: Vec<BoardKey> = Vec::new();
                let mut seen = AHashSet::new();
                for &bi in &active_binding_indices {
                    let k = reg.bindings[bi].board_key;
                    if seen.insert(k) {
                        all_active_keys.push(k);
                    }
                }
                all_active_keys.sort_by_key(|&k| board_alloc_sort_key(&reg, k));
                for key in all_active_keys {
                    let (tw, th) = tile_size_for_board(&reg, key);
                    if let Some(slot) = self.allocator.alloc(tw, th) {
                        allocated.push((key, slot));
                    }
                }
            }

            let icons = &self.icons;
            let fonts = &self.fonts;
            let rendered: Vec<(BoardKey, GpuTileSlot, Vec<u8>)> = allocated
                .par_iter()
                .filter_map(|&(key, slot)| {
                    let board = reg.boards.get(&key)?;
                    let pm = rasterize_board(board, icons, fonts, sim_time_sec);
                    Some((key, slot, pm.data().to_vec()))
                })
                .collect();

            for (key, slot, rgba) in rendered {
                upload_tile_subrect(queue, &self.array_tex, slot, &rgba);
                self.resident_tiles.insert(key, slot);
            }
        }

        // Build exact 3D world-space SignageInstanceGpu quads for all loaded chunk signs!
        let mut instances = Vec::with_capacity(active_binding_indices.len() * 2);
        for &bi in &active_binding_indices {
            let binding = &reg.bindings[bi];
            let Some(&slot) = self.resident_tiles.get(&binding.board_key) else {
                continue;
            };
            let Some(board) = reg.boards.get(&binding.board_key) else {
                continue;
            };
            emit_world_sign_quads(binding, board, slot, &self.pids_positions, &mut instances);
        }
        drop(reg);

        if instances.len() > self.instance_cap {
            self.instance_cap = (instances.len() * 2).max(4096);
            self.instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("frankrail-signage-inst-ssbo"),
                size: (self.instance_cap * std::mem::size_of::<SignageInstanceGpu>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.bind_group = create_signage_bind_group(
                device,
                &self.bgl,
                &self.instance_buf,
                &self.array_view,
                &self.sampler,
            );
        }
        if !instances.is_empty() {
            queue.write_buffer(&self.instance_buf, 0, bytemuck::cast_slice(&instances));
        }
        self.instance_count = instances.len() as u32;
        self.stats.active_chunk_sign_quads = instances.len();
        self.stats.resident_gpu_tiles = self.resident_tiles.len();
        self.stats.allocated_layers = (self.allocator.layer + 1).min(SIGNAGE_MAX_LAYERS);
    }

    /// Incrementally re-rasterize & upload ONLY dirty live PIDS tiles currently resident on GPU!
    pub fn upload_dirty_pids(&mut self, queue: &wgpu::Queue, sim_time_sec: f64) -> usize {
        let dirty = self.bridge.take_dirty_keys();
        if dirty.is_empty() {
            return 0;
        }
        let t0 = Instant::now();
        let mut unique_resident: Vec<(BoardKey, GpuTileSlot)> = Vec::new();
        let mut seen = AHashSet::new();
        for key in dirty {
            if seen.insert(key)
                && let Some(&slot) = self.resident_tiles.get(&key)
            {
                unique_resident.push((key, slot));
            }
        }
        if unique_resident.is_empty() {
            return 0;
        }

        let reg = self.bridge.registry.read().unwrap();
        let icons = &self.icons;
        let fonts = &self.fonts;
        let rendered: Vec<(GpuTileSlot, Vec<u8>)> = unique_resident
            .par_iter()
            .filter_map(|&(key, slot)| {
                let board = reg.boards.get(&key)?;
                let pm = rasterize_board(board, icons, fonts, sim_time_sec);
                Some((slot, pm.data().to_vec()))
            })
            .collect();
        drop(reg);

        let count = rendered.len();
        for (slot, rgba) in rendered {
            upload_tile_subrect(queue, &self.array_tex, slot, &rgba);
        }
        self.stats.incremental_updates += 1;
        self.stats.last_incremental_ms = t0.elapsed().as_secs_f64() * 1000.0;
        count
    }
}

pub fn create_signage_bgl(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("frankrail-signage-d2array-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

fn create_signage_bind_group(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    inst_buf: &wgpu::Buffer,
    array_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("frankrail-signage-d2array-bg"),
        layout: bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: inst_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(array_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

fn upload_tile_subrect(
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    slot: GpuTileSlot,
    rgba: &[u8],
) {
    let expected = (slot.w as usize) * (slot.h as usize) * 4;
    if rgba.len() != expected {
        return;
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: slot.x,
                y: slot.y,
                z: slot.layer,
            },
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(slot.w * 4),
            rows_per_image: Some(slot.h),
        },
        wgpu::Extent3d {
            width: slot.w,
            height: slot.h,
            depth_or_array_layers: 1,
        },
    );
}

fn is_blank_sign(reg: &SignageRegistry, key: BoardKey) -> bool {
    match reg.boards.get(&key) {
        Some(ResolvedSignBoard::RailwaySign(rs)) => rs.spans.is_empty(),
        Some(ResolvedSignBoard::RoadSign(rs)) => rs.lines.iter().all(|s| s.trim().is_empty()),
        None => true,
        _ => false,
    }
}

fn tile_size_for_board(reg: &SignageRegistry, key: BoardKey) -> (u32, u32) {
    match reg.boards.get(&key) {
        Some(ResolvedSignBoard::RailwaySign(_)) | Some(ResolvedSignBoard::StationName(_)) => {
            (512, 128)
        }
        Some(ResolvedSignBoard::RouteMap(_)) => (512, 512),
        _ => (512, 256),
    }
}

fn board_alloc_sort_key(reg: &SignageRegistry, key: BoardKey) -> (u8, std::cmp::Reverse<u32>, std::cmp::Reverse<u32>) {
    let prio = match reg.boards.get(&key) {
        Some(ResolvedSignBoard::Pids(_)) => 0,
        Some(ResolvedSignBoard::RouteMap(_)) => 2,
        _ => 1,
    };
    let (w, h) = tile_size_for_board(reg, key);
    (prio, std::cmp::Reverse(h), std::cmp::Reverse(w))
}

/// Build an exact proper right-handed basis matrix mapping the unit front-facing quad
/// `([-0.5..0.5], [-0.5..0.5], 0)` onto world space centered at `center` with viewer-right `right`
/// and outward normal `normal = right.cross(Vec3::Y)`.
#[inline]
fn sign_quad_matrix(center: Vec3, right: Vec3, width: f32, height: f32) -> [[f32; 4]; 4] {
    let normal = right.cross(Vec3::Y).normalize_or_zero();
    Mat4::from_cols(
        (right * width).extend(0.0),
        (Vec3::Y * height).extend(0.0),
        normal.extend(0.0),
        center.extend(1.0),
    )
    .to_cols_array_2d()
}

/// Build unit single-sided front-facing quad (`pos.z = 0`, normal `+Z`, CCW winding).
pub fn build_signage_unit_quad() -> (Vec<SignageQuadVertex>, Vec<u32>) {
    let v = vec![
        SignageQuadVertex { pos: [-0.5, 0.5, 0.0], uv: [0.0, 0.0] },  // Top-Left
        SignageQuadVertex { pos: [-0.5, -0.5, 0.0], uv: [0.0, 1.0] }, // Bottom-Left
        SignageQuadVertex { pos: [0.5, -0.5, 0.0], uv: [1.0, 1.0] },  // Bottom-Right
        SignageQuadVertex { pos: [0.5, 0.5, 0.0], uv: [1.0, 0.0] },   // Top-Right
    ];
    let i = vec![0, 1, 2, 0, 2, 3];
    (v, i)
}

fn facing_vecs(facing: CardinalFacing) -> (Vec3, Vec3, Vec3) {
    let (fx, fz) = facing.step_xz();
    let (rx, rz) = facing.right_xz();
    let fdir = Vec3::new(fx as f32, 0.0, fz as f32);
    let rdir = Vec3::new(rx as f32, 0.0, rz as f32);
    let normal = -fdir; // Viewer stands on `opposite()` side looking along `facing`
    (fdir, rdir, normal)
}

/// Emit millimeter-accurate world-space quads matching exact MTR 4.0.5/4.0.6 JSON model housings!
fn emit_world_sign_quads(
    b: &WorldSignBinding,
    board: &ResolvedSignBoard,
    slot: GpuTileSlot,
    pids_positions: &AHashSet<[i32; 3]>,
    out: &mut Vec<SignageInstanceGpu>,
) {
    let base_pos = Vec3::new(b.pos[0] as f32 + 0.5, b.pos[1] as f32, b.pos[2] as f32 + 0.5);
    let (fdir, rdir, normal) = facing_vecs(b.facing);
    let layer_f = slot.layer as f32;

    match board {
        ResolvedSignBoard::RailwaySign(rs) => {
            // Anchor block is the LEFT end of the sign; graphic spans `face_width_blocks` rightwards,
            // centered horizontally across `block_width` blocks, y = 0.02..0.5625, front face at +0.085*normal.
            let bw = rs.block_width.max(1) as f32;
            let fw = b.world_width_blocks.clamp(0.85, 3.6);
            let fh = 0.52f32;
            let center = base_pos + rdir * ((bw - 1.0) * 0.5) + Vec3::Y * 0.29 + normal * 0.082;
            out.push(SignageInstanceGpu {
                model: sign_quad_matrix(center, rdir, fw, fh),
                uv_rect: slot.uv,
                meta: [layer_f, 1.05, 0.0, 0.0],
            });
        }
        ResolvedSignBoard::RouteMap(rm) => {
            // 2-block-tall sign: emit ONCE on `Lower`! Board sits at `z=0..1/16`, face at `z=1.05/16`.
            if b.half == BlockHalf::Upper {
                return;
            }
            let center = base_pos + fdir * 0.415 + Vec3::Y * 1.29;
            let emissive = if rm.light_style { 1.15 } else { 0.88 };
            out.push(SignageInstanceGpu {
                model: sign_quad_matrix(center, rdir, 0.69, 1.27),
                uv_rect: slot.uv,
                meta: [layer_f, emissive, 0.0, 0.0],
            });
        }
        ResolvedSignBoard::Pids(_) => {
            let bid = b.block_id.as_str();
            if bid.contains("pids_4") || bid.contains("single_arrival") {
                // 2-block-tall standing PIDS: emit ONCE on `Upper`!
                if b.half == BlockHalf::Lower {
                    return;
                }
                let center = base_pos + fdir * 0.415 + Vec3::Y * 0.02;
                out.push(SignageInstanceGpu {
                    model: sign_quad_matrix(center, rdir, 0.86, 1.68),
                    uv_rect: slot.uv,
                    meta: [layer_f, 1.32, 1.0, 0.0],
                });
            } else if bid.starts_with("mtr:pids_1")
                || bid.starts_with("mtr:pids_2")
                || bid.starts_with("mtr:pids_3")
            {
                // Paired 2-block hanging PIDS (`pos` + `pos + facing.step_xz()`):
                // Deduplicate pair and emit BOTH side faces (+rdir and -rdir) spanning both blocks!
                let (dx, dz) = b.facing.step_xz();
                let partner = [b.pos[0] + dx, b.pos[1], b.pos[2] + dz];
                let has_partner = pids_positions.contains(&partner);
                if has_partner && b.pos > partner {
                    return;
                }
                let span_w = if has_partner { 1.88 } else { 0.92 };
                let center = if has_partner {
                    base_pos + fdir * 0.5 + Vec3::Y * 0.315
                } else {
                    base_pos + Vec3::Y * 0.315
                };
                // Screen A facing +rdir -> viewer's right is +fdir
                out.push(SignageInstanceGpu {
                    model: sign_quad_matrix(center + rdir * 0.145, fdir, span_w, 0.53),
                    uv_rect: slot.uv,
                    meta: [layer_f, 1.35, 1.0, 0.0],
                });
                // Screen B facing -rdir -> viewer's right is -fdir
                out.push(SignageInstanceGpu {
                    model: sign_quad_matrix(center - rdir * 0.145, -fdir, span_w, 0.53),
                    uv_rect: slot.uv,
                    meta: [layer_f, 1.35, 1.0, 0.0],
                });
            } else {
                // JCM PIDS (`jsblock:pids_rv`, `pids_1a`, `pids_lcd`, `pids_projector`, etc.)
                if b.half == BlockHalf::Upper {
                    return;
                }
                let center = base_pos + Vec3::Y * 0.44;
                let w = b.world_width_blocks.clamp(1.2, 2.2);
                let h = b.world_height_blocks.clamp(0.65, 1.15);
                out.push(SignageInstanceGpu {
                    model: sign_quad_matrix(center + normal * 0.16, rdir, w, h),
                    uv_rect: slot.uv,
                    meta: [layer_f, 1.35, 1.0, 0.0],
                });
                out.push(SignageInstanceGpu {
                    model: sign_quad_matrix(center - normal * 0.16, -rdir, w, h),
                    uv_rect: slot.uv,
                    meta: [layer_f, 1.35, 1.0, 0.0],
                });
            }
        }
        ResolvedSignBoard::StationName(sn) => {
            if b.half == BlockHalf::Upper || b.half == BlockHalf::Middle {
                return;
            }
            use frankrail_signage::StationNameStyle;
            match sn.style {
                StationNameStyle::Wall | StationNameStyle::WallGray | StationNameStyle::Entrance => {
                    let center = base_pos + fdir * 0.415 + Vec3::Y * 0.50;
                    out.push(SignageInstanceGpu {
                        model: sign_quad_matrix(center, rdir, 1.35, 0.56),
                        uv_rect: slot.uv,
                        meta: [layer_f, 0.85, 0.0, 0.0],
                    });
                }
                _ => {
                    let center = base_pos + Vec3::Y * 1.0;
                    out.push(SignageInstanceGpu {
                        model: sign_quad_matrix(center + normal * 0.18, rdir, 0.86, 1.62),
                        uv_rect: slot.uv,
                        meta: [layer_f, 0.90, 0.0, 0.0],
                    });
                    out.push(SignageInstanceGpu {
                        model: sign_quad_matrix(center - normal * 0.18, -rdir, 0.86, 1.62),
                        uv_rect: slot.uv,
                        meta: [layer_f, 0.90, 0.0, 0.0],
                    });
                }
            }
        }
        ResolvedSignBoard::DestinationSign(_)
        | ResolvedSignBoard::ExitBoard(_)
        | ResolvedSignBoard::RoadSign(_) => {
            let w = b.world_width_blocks.clamp(1.0, 4.5);
            let h = b.world_height_blocks.clamp(0.65, 3.0);
            let center = base_pos + normal * 0.14 + Vec3::Y * (h * 0.5);
            out.push(SignageInstanceGpu {
                model: sign_quad_matrix(center, rdir, w, h),
                uv_rect: slot.uv,
                meta: [layer_f, 1.0, 0.0, 0.0],
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mtr_data::load_mtr_overworld;
    use std::path::PathBuf;

    #[test]
    fn signage_gpu_manager_packs_shuyuan_north_into_d2array_under_budget() {
        let save = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("jcm-accel")
            .join("run")
            .join("saves")
            .join("jcmbench");
        if !save.join("region").is_dir() {
            return;
        }
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        })) else {
            return;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("signage-test-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            ..Default::default()
        }))
        .expect("create test device");

        let world = load_mtr_overworld(&save).expect("load mtr overworld");
        let bgl = create_signage_bgl(&device);
        let mut mgr =
            SignageGpuManager::build(&save, &world, None, &device, bgl).expect("build signage mgr");
        assert!(mgr.stats.total_world_bindings > 5000);
        assert!(
            mgr.stats.gpu_vram_bytes <= 260 * 1024 * 1024,
            "signage VRAM must stay well under 300 MiB (got {} bytes)",
            mgr.stats.gpu_vram_bytes
        );

        let mut chunks = Vec::new();
        for cx in 8..=14 {
            for cz in -27..=-21 {
                chunks.push((cx, cz));
            }
        }
        mgr.sync_loaded_chunks(&device, &queue, &chunks, 2.0);
        assert!(mgr.instance_count > 50, "expected real signs in Shuyuan North");
        assert!(mgr.stats.resident_gpu_tiles > 20);
        assert!(mgr.stats.cjk_font_loaded);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
}
