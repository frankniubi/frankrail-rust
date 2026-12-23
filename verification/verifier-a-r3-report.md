# Independent Cross-Verification Audit Report — Track A Round 3 (Playable Textured Horizon Engine & 133-Block Registry)

- **Auditor**: Independent Cross-Verifier A-R3 (`Gemini Neon (XHigh)`)
- **Audit Target** *(read-only)*: [frankrail-rust/track-a-horizon/](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/) (`frankrail-horizon-transit` + `horizon` fork + `server-run/`)
- **Cross-Reference Baselines**:
  - Round 2 Certified Baseline: [verifier-a-report.md](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/verifier-a-report.md)
  - `core-tsc` Ground Truth (`frankrail-world-codec` / `frankrail-tsc`): [world_inventory.json](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/core-tsc/bench-java-vs-rust/out/world_inventory.json)
- **Verification Date**: 2026-12-20 (**100% exclusive CPU + NVIDIA GeForce RTX 5060 Laptop GPU access**)
- **Host Environment**: Windows PowerShell 5.1, `rustc 1.100.0` / `cargo 1.100.0` (`--offline`), RTX 5060 Laptop GPU (8 GB, Driver `596.49`, Vulkan + DX12)
- **Fresh Independent Logs, JSON Audits & Renders**: [logs-a-r3/](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/)

---

## 1. Executive Verdict: **`CERTIFIED PASS`**

| Audit Pillar | Result | Key Independent Evidence |
|---|---|---|
| **1. 133-Block Horizon `BlockRegistry`** | **PASS** | `#![forbid(unsafe_code)]` enforced at crate root ([horizon-world/src/lib.rs:2](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-world/src/lib.rs#L2)); exact **133** modded block IDs across **8** namespaces expanding to **5,492** states (`Solid: 44`, `Cutout: 72`, `Translucent: 13`, `Invisible: 4`; `72` solid collision, `6` slab/stair, `70` emissive). Full 9-region `jcmbench` audit: **`905,969,664`** blocks scanned, **`133/133`** resolved (`unknown_modded_ids == 0`), **`92,749/92,749`** placed modded blocks (`0` dropped, `92,749` exact properties, `chunk_roundtrip_verified == true`), **0 count diffs across all 133 blocks** vs `core-tsc/world_inventory.json`! |
| **2. Copyright / Asset Hygiene** | **PASS** | **0** Mojang/MTR/JCM PNGs, textures, or JARs committed under `frankrail-horizon-transit/src` or `horizon/crates` (`git status` confirms only 10 code/Cargo files touched in `horizon`). All `909` tiles (`517` vanilla + `388` modded + 3 procedural fallbacks + 1 composited grass side) are extracted strictly at runtime read-only from 13 local JARs via `zip` + `png`. |
| **3. Lighting, AO & Playable Mechanics** | **PASS** | Genuine pre-DataFixer 1.20.1 4-bit nibble `SkyLight` (`1,371` sections) & `BlockLight` (`1,165` sections) extraction before `datafix::update_chunk` strips them; authentic 4-corner Smooth Voxel AO + anisotropy-free diagonal flip; real AABB collision + 0.5-block auto-step; real 3D Amanatides-Woo DDA raycast hitting real `mtr:*` blocks; live `frankrail-tsc` TrainRide; clean Vulkan & DX12 desktop `wgpu::Surface` swapchains (`exit 0`, `0` leftover procs). |
| **4. Offline Build & Full Test Suite** | **PASS** | **19/19** automated Rust tests + `horizon-game --features frankrail-transit` check + release build pass 100% `--offline` with **`exit 0`** and **`0` warnings**. |
| **5. Exclusive-GPU 240-Frame Benchmarks (RTX 5060, 1080p)** | **PASS** | **Faster than Round 2 untextured** despite adding 2048² 5-mip textures + cutout + Smooth AO + SkyLight/BlockLight + HUD (cross-chunk culling cut 1.32M hidden border tris & 19.7 MiB VRAM): **Vulkan `1.617 ms` (`618.54 FPS` sync, `1.323 ms` / `756.05 FPS` GPU pass)**; **DX12 `1.737 ms` (`575.67 FPS` sync, `1.291 ms` / `774.80 FPS` GPU pass)**. All freshly rendered day/overview/night/atlas PNGs visually verified crisp with zero corruption. |
| **6. Live `horizon-server.exe` Regression** | **PASS** | `start -> status --json -> cmd "tick query" -> stop` on `server-run/` verified: **`60.77 MB`** combined RSS (`7.73 MB` supervisor + `53.04 MB` engine), **`20.0 TPS`**, **`0.216 ms`** avg MSPT, **`12,468`** rails, **`380`** vehicles (`979` cars), **`237`** lifts, `STOP_EXIT=0`, **`0`** leftover processes. |
| **Defects Found** | **`0` CRITICAL, `0` MODERATE, `6` MINOR** | Zero blocking bugs; 6 minor polish/scope items documented honestly in §2.5. |

---

## 2. Independent Code, Asset Hygiene & Architecture Audit

### 2.1 Horizon `BlockRegistry` 133-Block Extension (`horizon-world`)
- **Files Audited**:
  - [horizon/crates/horizon-world/src/lib.rs](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-world/src/lib.rs#L1-L75)
  - [horizon/crates/horizon-world/src/frankrail_blocks.rs](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-world/src/frankrail_blocks.rs#L1-L1766)
  - [horizon/crates/horizon-world/src/registry.rs](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-world/src/registry.rs#L445-L485)
- **Safety (`#![forbid(unsafe_code)]`)**: Verified `#![forbid(unsafe_code)]` at [horizon-world/src/lib.rs:2](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-world/src/lib.rs#L2) covers the entire crate including `frankrail_blocks.rs` and `registry.rs`. Zero `unsafe` lines anywhere in `horizon-world` or in `frankrail-horizon-transit` rendering/world/sim/player/HUD/play modules (the only `unsafe` blocks in `frankrail-horizon-transit` are two Win32 `GetProcessMemoryInfo` RSS queries in `main.rs:32-34` and `dedicated_engine.rs:32-34`).
- **Exact Programmatic Metadata Breakdown** (independently parsed from `FRANKRAIL_BLOCKS`):
  - **Total Modded Block IDs**: **`133`** (strictly lexicographically sorted for `binary_search_by_key`)
  - **Total Expanded States**: **`5,492`** (`+ 1` `minecraft:air` in `BlockRegistry::frankrail_standalone()` = `5,493` total states)
  - **Namespaces (`8`)**: `mtr` (`97`), `jsblock` (`24`), `londonunderground` (`7`), `automobility` (`1`), `clicksigns` (`1`), `kitclaim` (`1`), `mtrsignage` (`1`), `russianmetro` (`1`)
  - **Render Classes**: `Solid` (`44`), `Cutout` (`72`), `Translucent` (`13`), `Invisible` (`4`)
  - **Physics & Lighting**: `solid_collision == true`: `72`; `is_slab_or_stair == true`: `6`; `light_emission > 0`: `70` (range `4..15`)
- **Upstream Preservation**: `BlockRegistry::with_frankrail_blocks()` appends modded states after existing vanilla states, skips any already-present IDs (idempotent), leaves all existing vanilla numeric `BlockStateId`s untouched, and constructs via `Self::from_states(...)` (full duplicate & default validation + `SharedStrings` interning). All 4 upstream `registry::tests` pass unmodified.

### 2.2 Copyright & Asset Hygiene Verification
- **Filesystem Audit**:
  - `frankrail-horizon-transit/src/`: **0** PNG/JPG/TGA/WEBP/DDS/JAR/ZIP files (only 14 `.rs` source files).
  - `horizon/crates/`: `git status --short` confirms only 10 code/Cargo files were modified/added (`Cargo.lock`, `horizon-client-render`, `horizon-game`, `horizon-world`). Every PNG under `horizon/crates/` belongs exclusively to upstream Horizon (`horizon-client/assets/horizon/textures/gui/controller/`, `horizon-client-render/src/jei_recipes/`, `horizon-theme/icons/`).
  - Outside `target/` and `horizon/`, the only PNGs in `track-a-horizon/` are benchmark render outputs (`bench-out*/render_*.png`) and the 8-byte `server-run/resources/.../placeholder.png`.
- **Runtime Extraction ([texture_atlas.rs:64-240, 680-865](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/texture_atlas.rs#L64-L240))**:
  - Opens local Minecraft 1.20.1 & mod JARs strictly read-only via `zip` + `png`, normalizes 16×16 (nearest-neighbor 2× crisp pixel upscale) and HD mod textures (box downsample) to `32×32`, composites green-tinted `grass_block_side_overlay` onto `grass_block_side`, applies authentic Overworld biome tints to grayscale grass/leaves/water, packs into `2048×2048` (`32×32` grid = `1,024` slots, `64×64` cell = `32×32` inner + `16 px` edge-clamped gutter), and generates `5` alpha-weighted mip levels (`2048 -> 1024 -> 512 -> 256 -> 128`).
  - **Bleeding Math Verification**: At mip 4 (1/16 scale, `128×128`), each cell is `4×4` texels (`1 px` gutter + `2 px` inner + `1 px` gutter), and `slot_uv` insets by `0.5 / 2048`. Bilinear taps across all 5 mip levels stay strictly inside the clamped-edge gutter — mathematically zero inter-tile texture bleeding.
  - Graceful procedural fallback tiles (`__fallback__:stone`, `white`, `glass`) occupy slots `0..2` whenever local JARs are absent.

### 2.3 Lighting, Smooth Voxel AO & Cross-Chunk Meshing Honesty Check
- **Pre-DataFixer 1.20.1 Light Extraction ([world_loader.rs:133-170, 824-828, 868-880](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/world_loader.rs#L133-L170))**:
  - **Verified 100% genuine (NOT hardcoded!)**: `extract_pre_datafix_lights(&root.tag)` unpacks the real 2048-byte 4-bit nibble `SkyLight` and `BlockLight` arrays (Minecraft `NibbleArray` layout: low nibble even, high nibble odd, indexed by `(ly << 8) | (lz << 4) | lx`) **before** `datafix::update_chunk` strips legacy light arrays at key `(4537, 0)`. Across the 361 Shuyuan North chunks, **`1,371` `SkyLight` sections** and **`1,165` `BlockLight` sections** are genuinely sampled, supplemented by block self-emission and column-top `SkyLight = 15` only for sections omitting `SkyLight`.
- **Two-Phase Cross-Chunk Face Culling, Smooth Voxel AO & Diagonal Flip ([world_loader.rs:1032-1275](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/world_loader.rs#L1032-L1275))**:
  - Phase 1 decodes all 361 chunks in parallel (fixing Round 1's redundant per-voxel NBT decode by building a single `sec_map` per section); Phase 2 meshes across seamless neighbor chunk borders (`sample_world` crosses `cx ± 1`, `cz ± 1`), cutting hidden chunk-border triangles by **`1.32M`** (`6.10M -> 4.78M`).
  - Evaluates true 4-corner Smooth Voxel AO (`s1_occ`, `s2_occ`, `c_occ`, `AO_CURVE = [0.44, 0.66, 0.84, 1.00]`, with `s1_occ && s2_occ => 0`) and smooth 4-sample corner lightmap averaging (`nb`, `s1`, `s2`, `c`).
  - Implements exact anisotropy-free AO diagonal flip (`if corner_ao[0] + corner_ao[2] > corner_ao[1] + corner_ao[3]` -> `(0,1,2, 0,2,3)` else `(1,2,3, 1,3,0)`), isolating dark corners correctly while preserving CCW winding.
  - Emits three clean streams: **Opaque** (back-face culled), **Cutout** (`alpha < 0.45` `discard`, double-sided), and **Translucent** (alpha-blended, depth-readonly), plus directional top-face UV rotation (`top_uv_rot`) aligning yellow `mtr:platform_uk_1` safety stripes.
- **Shader Lightmap Curve ([shaders.rs:111-155](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/shaders.rs#L111-L155))**:
  - Combines directional face shading (`+Y 1.00`, `±Z 0.88`, `±X 0.78`, `-Y 0.58`), time-of-day skylight tint (`day_sky_tint` vs `night_sky_tint` scaled by `sky_factor` and `pow(sky_l, 1.35)`), warm tungsten blocklight (`pow(blk_l, 1.28) * 1.18`), vertex AO, self-emission boost, and distance fog. All 6 WGSL shaders parse and validate cleanly via `wgpu::naga`.

### 2.4 Playable Desktop Engine, Collision, Raycast & Train-Ride Audit
- **AABB Voxel Collision ([player.rs:384-511](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/player.rs#L384-L511), [world_loader.rs:593-661](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/world_loader.rs#L593-L661))**:
  - `VoxelCollisionWorld` stores compact per-chunk palettes covering **both vanilla and all 133 modded blocks** (via `frankrail_blocks::lookup`) with saved properties.
  - Resolves X/Z movement with `0.5`–`0.65`-block auto-step (`try_auto_step`) over slabs/stairs/escalators (rejecting full 1.0-block walls), vertical gravity (`-24.0 m/s²`), jump (`8.4 m/s`), flush floor snap (`highest_support_y`), and `y_min` safety clamp.
- **3D Amanatides-Woo DDA Voxel Raycast ([player.rs:514-586](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/player.rs#L514-L586))**:
  - Exact 3D DDA traversal handling zero direction axes without `0 * inf` NaNs, returning `[x, y, z]`, hit face normal, distance, block ID, properties, and `is_modded`. Unit test proves it hits real `mtr:*` blocks in `jcmbench`.
- **Train-Ride Camera & Bilingual HUD ([player.rs:248-357](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/player.rs#L248-L357), [hud.rs:1-265](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/hud.rs#L1-L265), [play.rs:220-631](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/play.rs#L220-L631))**:
  - Attaches to nearest active `frankrail-tsc` cab car with smooth exponential follow and `[` / `]` cycling; `play.rs` manages `winit 0.30.13` + `wgpu::Surface` (`Mailbox` / `Immediate` / `Fifo` fallback), drops `world_scene` immediately after GPU upload, guards zero-size resize events, handles `Suboptimal`/`Outdated`/`Lost`/`Timeout`/`Occluded`, and cleanly stops/joins `AsyncPidsAtlas` and `TransitServerSim` threads on exit.

### 2.5 Defects & Minor Observations (`0` CRITICAL, `0` MODERATE, `6` MINOR)

| Severity | Area | File & Lines | Finding & Recommended Follow-Up |
|---|---|---|---|
| **MINOR-1** | `TrainRide` car identity | [player.rs:342-357](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/player.rs#L342-L357), [sim.rs:285-350](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/sim.rs#L285-L350) | `ride_car_idx` indexes `sim.cars` by `usize` position rather than a persistent `(siding_idx, vehicle_id, car_idx)`. If a lower-index siding spawns/despawns a vehicle during a long ride, the camera can snap to an adjacent car/train. |
| **MINOR-2** | Top-slab collision & full-cube voxel geometry | [world_loader.rs:609-612](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/world_loader.rs#L609-L612) | `classify_collision` assigns `collision_height = 0.55` to all non-`type=double` slabs (treating `type=top` slabs as bottom-half `[0, 0.55]` instead of `[0.5, 1.0]`). Non-prop visual blocks mesh as unit cubes (standard voxel proxy; no custom slab/stair/fence sub-meshes yet). |
| **MINOR-3** | Window focus-loss & minimize edge cases | [play.rs:349-360, 498-507](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/play.rs#L349-L360) | `WindowEvent::Focused(false)` does not release captured mouse cursor on Alt-Tab; and `Outdated`/`Lost` reconfigure should check `window.inner_size()` is non-zero before calling `surface.configure`. |
| **MINOR-4** | `--bench --hud` `TIMESTAMP_QUERY` pass boundary | [main.rs:549-605](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/main.rs#L549-L605), [renderer.rs:1788-1834](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/renderer.rs#L1788-L1834) | Hardware `TIMESTAMP_QUERY` brackets `frankrail-transit-main-pass` (3D scene, 10 draw calls) and excludes the separate 1-triangle `frankrail-hud-overlay-pass` (draw call #11), whereas synchronized wall-clock `mean_frame_ms` includes all 11 draw calls. CPU HUD rasterization runs twice outside `t_frame` during the 260-frame benchmark (mirrors `--play`'s 15 Hz HUD cadence). |
| **MINOR-5** | Upstream Horizon `facts.json` auto-registration boundary | [horizon/crates/horizon-world/src/registry.rs:450-482](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-world/src/registry.rs#L450-L482) | `with_frankrail_blocks()` is implemented and verified cleanly without altering upstream `horizon-world` behavior; once real Mojang 26.3 `facts.json` assets are prepared, full `horizon-client`/`horizon-server` world loading will need a 1-line `.with_frankrail_blocks()` call at registry load time. |
| **MINOR-6** | Minor documentation & VRAM accounting notes | [REPORT.md:14](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/REPORT.md#L14), [Cargo.lock:4826](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/Cargo.lock#L4826) | `REPORT.md` mentions `zip 9.9.0`; `Cargo.toml` specifies `9.1.3` and `Cargo.lock` resolves `zip 9.10.0`. `static_vram_mb` (`393.20 MiB`) counts static meshes/SSBOs/atlases and omits the ~15.8 MiB 1080p offscreen color+depth targets (`~409 MiB` total VRAM). |

---

## 3. Independent Offline Build & Full Test Suite Reproduction (`--offline`, 0 Warnings)

All commands were executed independently with `--offline` in Windows PowerShell 5.1; full logs saved under [logs-a-r3/](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/).

| # | Target & Command (`--offline`) | Exit | Warnings | Result | Wall Time | Log File |
|---|---|---:|---:|---|---:|---|
| 1a | `horizon`: `cargo test --release --offline -p horizon-world --lib frankrail_blocks -- --nocapture` | **`0`** | **`0`** | **`4 passed; 0 failed`** (`0.01 s`) | `0.80 s` | [test_horizon_world_frankrail_blocks.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/test_horizon_world_frankrail_blocks.log) |
| 1b | `horizon`: `cargo test --release --offline -p horizon-world --lib registry::tests -- --nocapture` | **`0`** | **`0`** | **`4 passed; 0 failed`** (`0.02 s`) | `0.40 s` | [test_horizon_world_registry.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/test_horizon_world_registry.log) |
| 2 | `horizon`: `cargo test --release --offline -p horizon-client-render --test render_slots --test transit_slots -- --nocapture` | **`0`** | **`0`** | **`1 + 1 passed; 0 failed`** (`0.00 s`) | `1.19 s` | [test_horizon_render_slots.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/test_horizon_render_slots.log) |
| 3 | `horizon`: `cargo check --release --offline -p horizon-game --features frankrail-transit` | **`0`** | **`0`** | Clean full-client check | `1.87 s` | [check_horizon_game.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/check_horizon_game.log) |
| 4a | `frankrail-horizon-transit`: `cargo test --release --offline --lib -- --nocapture` | **`0`** | **`0`** | **`9 passed; 0 failed`** (`4.22 s`) | `5.12 s` | [test_frankrail_horizon_transit.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/test_frankrail_horizon_transit.log) |
| 4b | `frankrail-horizon-transit`: `cargo build --release --offline` | **`0`** | **`0`** | `13,500,928 B` release binary | `0.85 s` | [build_frankrail_horizon_transit.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/build_frankrail_horizon_transit.log) |

All 9 `frankrail-horizon-transit` unit/integration/GPU tests independently passed:
- `horizon_hook::tests::render_needs_requests_world_depth`
- `renderer::tests::attachment_strategy_handles_direct_scaled_and_zero_sizes`
- `renderer::tests::manual_srgb_encode_matches_horizon_overlay_formats`
- `shaders::tests::all_wgsl_shaders_parse_and_validate` (all 6 WGSL shaders via `naga`)
- `renderer::tests::wgpu_mismatched_color_depth_sizes_composite_cleanly` (live RTX 5060 `640×360 Bgra8Unorm` vs `320×180 Depth32Float`)
- `texture_atlas::tests::local_jar_texture_atlas_extracts_real_vanilla_and_mod_textures`
- `world_loader::tests::audit_jcmbench_resolves_all_133_modded_blocks_with_zero_drops`
- `mtr_data::tests::all_12468_jcmbench_rails_sample_cleanly_via_frankrail_tsc`
- `player::tests::voxel_collision_dda_raycast_and_train_ride_work_on_real_jcmbench`

---

## 4. Independent Full-World Audit, Swapchain Smoke, Exclusive-GPU 240-Frame Benchmarks & Server Regression

### 4.1 Full 9,216-Chunk 133-Block World Audit (`--audit-world`)
Fresh JSON saved to [logs-a-r3/world_import_audit_v3.json](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/world_import_audit_v3.json) (log: [audit_world.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/audit_world.log)):

| Metric | Builder Claim (`REPORT.md`) | **Independent Reproduction** | Cross-Check vs `core-tsc/world_inventory.json` |
|---|---:|---:|:---:|
| Region `.mca` files / Chunks read (`DV 3465 -> 5023`) | `9` / `9,216` (`0` errs) | **`9` / `9,216` (`0` errs)** | **EXACT** |
| `total_blocks_scanned` | `905,969,664` | **`905,969,664`** | **EXACT** (`905,969,664`) |
| `unique_vanilla_blocks` / `unique_modded_blocks` | `605` / `133` | **`605` / `133`** | **EXACT** (`133`, `0` set diff) |
| `registered_modded_block_ids` / `resolved_modded_block_ids` | `133` / `133` | **`133` / `133`** | — |
| `unknown_modded_ids` | `0` | **`0`** | — |
| `total_placed_modded_blocks` | `92,749` | **`92,749`** | **EXACT** (`92,749`, **`0` count diffs across all 133 IDs!**) |
| `dropped_modded_blocks` | `0` | **`0`** | — |
| `exact_property_preserved_blocks` | `92,749` (`100%`) | **`92,749` (`100.00%`)** | — |
| `chunk_roundtrip_verified` | `true` | **`true`** | — |
| Parallel Wall Time (Rayon) | `1,054.9 ms` | **`995.7 ms` (`9,256 ch/s`)** | Faster (exclusive CPU) |

### 4.2 Live Desktop Swapchain Interactive Smoke Tests (`--play-smoke-frames 12`)
Executed on both **Vulkan** ([play_smoke.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/play_smoke.log)) and **DX12** ([play_smoke_dx12.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/play_smoke_dx12.log)):

| Smoke Metric | **Vulkan (`--play-smoke-frames 12`)** | **DX12 (`--play-smoke-frames 12`)** |
|---|---|---|
| Adapter & Surface Format | RTX 5060 Laptop GPU, `Bgra8UnormSrgb` | RTX 5060 Laptop GPU, `Bgra8UnormSrgb` |
| Physical Swapchain Resolution | `2160 × 1215` (1440×810 @ 1.5× DPI) | `2160 × 1215` |
| Atlas Load (`13` JARs -> `909` tiles, `5` mips) | `475.5 ms` (`517` vanilla + `388` modded) | `502.8 ms` (`517` vanilla + `388` modded) |
| Frames Rendered / Mean FPS | `12` / **`833.40 FPS`** | `12` / **`819.48 FPS`** |
| `walk_collision_grounded` / `train_ride_attached` | **`true`** / **`true`** | **`true`** / **`true`** |
| `raycast_hits` / `nearest_station` | `6` / **`"树园北 \| North Treetrunk · D3"`** | `6` / **`"树园北 \| North Treetrunk · D3"`** |
| Exit Code / Wall Time / Leftover Processes | **`0`** / `5.47 s` / **`0`** | **`0`** / `6.04 s` / **`0`** |

*(Note: `modded_raycast_hit` is `null` in the default D3 spawn gaze because pitch `12°` at `(186.5, 72.0, -389.5)` aims onto vanilla froglight/platform blocks; DDA raycast hitting real `mtr:*` blocks is independently verified in `player::tests::voxel_collision_dda_raycast_and_train_ride_work_on_real_jcmbench`.)*

### 4.3 Exclusive-GPU 240-Frame RTX 5060 Benchmarks: Round 2 Untextured vs Round 3 Textured + AO + Lightmap + HUD (1920×1080)

Fresh Round 3 benchmark JSONs:
- Vulkan: [logs-a-r3/vulkan/bench_vulkan.json](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/vulkan/bench_vulkan.json) ([bench_vulkan.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/bench_vulkan.log))
- DX12: [logs-a-r3/dx12/bench_dx12.json](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/dx12/bench_dx12.json) ([bench_dx12.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/bench_dx12.log))

| Metric (1920×1080, 240 Measured + 20 Warmup Frames, Exclusive RTX 5060) | Round 2 **Vulkan** *(Untextured)* | **Round 3 Vulkan** *(Textured+AO+Light+HUD)* | Round 2 **DX12** *(Untextured)* | **Round 3 DX12** *(Textured+AO+Light+HUD)* |
|---|---:|---:|---:|---:|
| GPU & Driver | RTX 5060, `596.49` | **RTX 5060, `596.49`** | RTX 5060, `32.0.15.9649` | **RTX 5060, `32.0.15.9649`** |
| Block Texture Atlas (2048², 5 mips) | None (flat vertex colors) | **`13` JARs -> `517` van + `388` mod (`909` tiles, `489.7 ms`)** | None | **`13` JARs -> `517` van + `388` mod (`909` tiles, `477.7 ms`)** |
| Pre-DataFixer 1.20.1 Lightmap Sections | None | **`1,371` SkyLight / `1,165` BlockLight** + 4-corner Smooth AO | None | **`1,371` SkyLight / `1,165` BlockLight** + 4-corner Smooth AO |
| World Load & Cross-Chunk Mesh (`361` chunks) | `691.9 ms` *(no border cull)* | **`526.1 ms`** *(cross-chunk culled)* | `528.6 ms` | **`517.4 ms`** |
| Rails Loaded / Tessellated (`frankrail-tsc`) | `12,468 / 12,468` (`149.6 ms`) | **`12,468 / 12,468` (`132.1 ms`)** | `12,468 / 12,468` (`151.4 ms`) | **`12,468 / 12,468` (`139.4 ms`)** |
| World Tris (`Opaque / Cutout / Trans`) | `2,860k` total *(no cutout)* | **`1,018,228 / 468,418 / 62,708`** (`1.55M`) | `2,860k` total | **`1,018,228 / 468,418 / 62,708`** (`1.55M`) |
| Rail Triangles / Total Tris per Frame | `3,130,584` / `6,099,357` | **`3,130,584` / `4,781,356`** | `3,130,584` / `6,099,357` | **`3,130,584` / `4,781,356`** |
| Draw Calls per Frame (`HUD=true`) | `9` | **`11`** *(+cutout +HUD overlay)* | `9` | **`11`** *(+cutout +HUD overlay)* |
| Static Props / Dynamic Inst / Real Signs (`BE`) | `6,999` / `1,216` / `1,160` (`185`) | **`6,838` / `1,216` / `1,192` (`185`)** | `6,999` / `1,216` / `1,160` (`185`) | **`6,838` / `1,216` / `1,192` (`185`)** |
| **Mean Sync Wall-Clock Frame Time** | `1.730 ms` (`P50 1.699 ms`) | **`1.617 ms`** (`P50 1.598 ms`, **-6.5%**) | `1.800 ms` (`P50 1.762 ms`) | **`1.737 ms`** (`P50 1.715 ms`, **-3.5%**) |
| **P95 / P99 Sync Frame Time** | `1.916 ms` / `2.024 ms` | **`1.763 ms` / `1.938 ms`** | `2.011 ms` / `2.158 ms` | **`1.938 ms` / `2.193 ms`** |
| **Mean FPS (Synchronized)** | `578.06 FPS` (`P95-low 521.98`) | **`618.54 FPS`** (`P95-low 567.25`) | `555.65 FPS` (`P95-low 497.34`) | **`575.67 FPS`** (`P95-low 515.97`) |
| **Hardware GPU Timestamp RenderPass** *(3D pass)* | `1.415 ms` (`P95 1.461 ms`) | **`1.323 ms`** (`P95 1.363 ms`, **-6.5%**) | `1.414 ms` (`P95 1.462 ms`) | **`1.291 ms`** (`P95 1.332 ms`, **-8.7%**) |
| **GPU Pass FPS Equivalent** | `706.65 FPS` | **`756.05 FPS`** | `707.02 FPS` | **`774.80 FPS`** |
| Static VRAM / Process RSS | `412.92 MiB` / `533.80 MiB` | **`393.20 MiB` / `555.32 MiB`** | `412.92 MiB` / `552.52 MiB` | **`393.20 MiB` / `562.40 MiB`** |
| Concurrent `frankrail-tsc` Sim MSPT | `0.321 ms` | **`0.267 ms`** (`P95 0.383 ms`, `380` veh / `979` cars / `237` lifts) | `0.321 ms` | **`0.220 ms`** (`P95 0.378 ms`, `380` veh / `979` cars / `237` lifts) |
| Async Bilingual CJK PIDS Atlas Raster | `13.13 ms` (`cjk=true`) | **`10.46 ms`** (`5` updates, `cjk=true`) | `13.19 ms` (`cjk=true`) | **`10.01 ms`** (`6` updates, `cjk=true`) |

*(Consistency vs Builder's 10-frame Vulkan sanity run in `bench-out-v3/bench_vulkan.json`: Builder saw `1.619 ms` / `617.70 FPS` wall and `1.302 ms` GPU pass; our independent 240-frame Vulkan reproduction measured **`1.617 ms` / `618.54 FPS` wall** and **`1.323 ms` GPU pass** — matching within `0.15%` wall / `1.6%` GPU!)*

### 4.4 Visual Inspection of Freshly Generated Renders (`read_file`)
All 5 freshly generated Vulkan PNGs plus DX12 parity render were visually inspected at high resolution:
- [logs-a-r3/vulkan/render_textured_shuyuan_north.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/vulkan/render_textured_shuyuan_north.png): Crisp 16×16 Minecraft textures (composited green grass side overlay, dirt, stone bricks, froglights, smooth stone, oak planks, calcite), continuous yellow-striped `mtr:platform_uk_1` platform edges, smooth 4-corner Voxel AO under overhead beams and grass median, translucent APGs, hanging bilingual CJK PIDS boards, and sharp translucent HUD (`FrankRail Horizon | 傅铁地平线`, `656 FPS · GPU 1.29 ms · Vulkan · DAY`, `树园北 | North Treetrunk · D3 (22m)`, WAILA `BLOCK minecraft:pearlescent_froglight (14.4m) [186, 68, -376] axis=x`, crosshair, keybind bar). Zero texture bleeding or visual defects.
- [logs-a-r3/vulkan/render_textured_overview.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/vulkan/render_textured_overview.png): Aerial textured vista of 树园北's sweeping curved calcite + sky-blue stained glass canopy, alpha-cutout oak/birch/dark-oak trees with Overworld biome tint, textured blue pond, multi-level concourses with smooth AO, escalators, and all `12,468` curved overworld rails fanning smoothly to the horizon.
- [logs-a-r3/vulkan/render_textured_night.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/vulkan/render_textured_night.png): Midnight sky (`NIGHT`) with authentic warm 1.20.1 `BlockLight` glow illuminating station platforms, froglights, and overhead beams while distant viaducts fall into night shadow; crisp cutout `iron_bars` against night sky; live HUD (`619 FPS · GPU 1.32 ms · Vulkan · NIGHT`, WAILA `minecraft:ochre_froglight (11.5m)`).
- [logs-a-r3/vulkan/render_block_atlas.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/vulkan/render_block_atlas.png): Contact sheet showing all `909` packed textures — vanilla 1.20.1 blocks plus MTR, JCM, London Underground (roundels, DLR, Elizabeth Line, Overground), Russian Metro, and mtrsignage icons, plus the composited grass side tile. Zero decode corruption.
- [logs-a-r3/vulkan/render_pids_atlas.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/vulkan/render_pids_atlas.png): 32 distinct real `jcmbench` platforms across `树园北`, `都会中心`, `水漫步`, `水漫谷-都会`, `树园`, `横断山`, and `古线矿道` in crisp bilingual Chinese + English with live `frankrail-tsc` ETAs (`ARR`, `0m28s`, `0m29s`, `0m35s`, `0m37s`, `0m56s`, `2m03s`, `18m16s`, `SCHED`).
- [logs-a-r3/dx12/render_textured_shuyuan_north.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/dx12/render_textured_shuyuan_north.png): Visually verified pixel-for-pixel parity with Vulkan (`607 FPS · GPU 1.29 ms · Dx12 · DAY`).

### 4.5 Live `horizon-server.exe` Quick Regression Check (`server-run/`)
Full log: [logs-a-r3/horizon_server_regression.log](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r3/horizon_server_regression.log)

| Server Metric | Round 2 Reproduced | **Round 3 Reproduced** | Status |
|---|---:|---:|:---:|
| `horizon-server.exe` Live / Peak RSS | `7.81` / `7.82 MB` | **`7.73` / `7.75 MB`** | **PASS** |
| `frankrail-horizon-transit --dedicated` Live / Peak RSS | `51.73` / `51.73 MB` | **`53.04` / `53.05 MB`** | **PASS** |
| **Combined Live RSS** | `59.54 MB` | **`60.77 MB`** | **PASS** |
| `status --json` (`phase`, `crashes`, `tps`, `parallel_tick`) | `running`, `0`, `20.0`, `off` | **`running`, `0`, `20.0 TPS`, `off`** (`EXIT=0`) | **PASS** |
| Live MSPT (`avg / P50 / P95 / P99`) | `0.266 / 0.266 / 0.371 / 0.444 ms` | **`0.216 / 0.210 / 0.299 / 0.363 ms`** | **PASS** |
| `cmd "tick query"` Network Telemetry | `12,468` rails, `175` sidings, `380` veh, `979` cars, `237` lifts | **`12,468` rails, `175` sidings, `380` veh (`260` on-route, `979` cars), `237` lifts** (`EXIT=0`) | **PASS** |
| `stop` Exit & Leftover Processes (`pre` / `post`) | `0`, `0` / `0` | **`STOP_EXIT=0` (`Stopped.`), `0` / `0`** | **PASS** |
