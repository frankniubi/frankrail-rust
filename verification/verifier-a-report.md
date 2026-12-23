# Independent Cross-Verification Audit Report — Track A (Horizon Full-Stack Rust & `wgpu 31.0.1`)

- **Auditor**: Independent Cross-Verifier 2 (`Gemini Neon (XHigh)`)
- **Audit Target**: `frankrail-rust/track-a-horizon/` (`frankrail-horizon-transit` + `horizon` fork + `server-run/`)
- **Cross-Reference Baseline**: `frankrail-rust/core-tsc/` (`frankrail-tsc` + `frankrail-world-codec` + Java MTR 4.0.5 golden)
- **Verification Date**: 2026-12-19 (exclusive CPU + NVIDIA GeForce RTX 5060 Laptop GPU access)
- **Raw Verifier Logs & Reproduced Renders**: [logs-a/](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a/)

---

## 1. Executive Verdict: **`PASS WITH CAVEATS`**

**Bottom Line:**
1. **Build & Runtime Stability ("确保正常能运行") — PASS**: All 3 offline Cargo builds/tests (`frankrail-horizon-transit --lib`, `horizon-client-render --test render_slots`, `horizon-game --features frankrail-transit`) compile and exit `0`. The compiled upstream `horizon-server.exe` supervises `frankrail-horizon-transit.exe --dedicated` cleanly over Horizon's TCP JSON control socket, serves HTTP Control API (`/api/v1/status`, `/api/v1/mods`, `/api/v1/metrics`) and console RPC (`cmd tick query`), and shuts down with `exit 0` and **0 leftover processes**. The full 9-region `jcmbench` Anvil 1.20.1 (`DV 3465`) → 26.3 (`DV 5023`) DataFixer audit passes **9,216 / 9,216 chunks (`0` errors)** in `1,045.9 ms` with 100% block-ID agreement against `core-tsc`.
2. **GPU Benchmark Integrity ("确实有提升") — PASS (Genuine Hardware Timings, Honest Scope)**: The RTX 5060 `wgpu 31.0.1` Vulkan and DX12 benchmarks contain **zero fake timings and zero unsubmitted GPU work**. Both backends draw **6,088,215 real triangles** (361 real DataFixed 树园北 chunks + 12,465 tessellated real MTR rails + 8,495 SSBO instances + live async `tiny-skia` 2048×2048 PIDS atlas) in **7 draw calls** with strict per-frame GPU fence sync and real hardware `TIMESTAMP_QUERY` readback: **`1.419 ms` GPU pass (`546.85 FPS` synced wall-clock) on Vulkan** and **`1.424 ms` GPU pass (`516.57 FPS` synced wall-clock) on DX12**. Freshly rendered 1920×1080 PNGs were visually inspected and genuinely depict 树园北 (North Treetrunk). Builder 3's `REPORT.md` honestly notes this is an untextured voxel+transit prototype, not an apples-to-apples whole-Minecraft-client comparison against the 32.62 FPS Fabric baseline.
3. **Why `PASS WITH CAVEATS` (Not Unconditional `PASS`)**: Deep code audit uncovered **1 `CRITICAL` live-Horizon crash bug** (`world.size != world.depth_size` RenderPass mismatch when Horizon TAA/render-scaling is enabled) and **6 `MODERATE` fidelity/integration defects**:
   - Track A duplicated `RailMath` instead of linking `core-tsc`'s `frankrail-tsc`, causing **3 real valid rails (including a 125-block `TRAIN` rail)** to evaluate to `length == 0.0` and silently drop (`12,465` vs `12,468`).
   - Track A's `sim.rs` is a simplified **single-rail ping-pong + cosine-lift loop** (zero routes/timetables/depots/signals/pathfinding, plus an unbounded `mspt_samples` leak) that is actually **3.6×–5.6× slower** per tick (`0.076–0.088 ms`) than `core-tsc`'s full 175-siding / 387-vehicle Java-parity TSC simulation (`0.021 ms`).
   - PIDS atlas tiles are **8 hardcoded English demo templates** repeated 4× with synthetic countdowns, decoupled from real routes/BlockEntity NBT, and 4 synthetic PIDS boards are injected directly into the D3 flight camera path.
   - When hooked into Horizon (`horizon_hook.rs`), `world_scene` is `None` (0 station transit props rendered), `color_format` changes & SDR non-sRGB gamma encoding are unhandled, `horizon-game/src/lib.rs` spawns the renderer runtime even under `--dedicated`, and `tests/render_slots.rs` was never updated to test `TransitSlots`.

---

## 2. Code, Data Fidelity & Horizon Integration Audit Findings

### `CRITICAL` Defects

#### C-1. `wgpu` RenderPass Attachment Dimension Crash under Horizon Render Scaling / TAA
- **Files**:
  - [horizon_hook.rs:71-83](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/horizon_hook.rs#L71-L83)
  - [renderer.rs:1222-1244](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/renderer.rs#L1222-L1244)
  - [gfx.rs:15645-15669](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-client-render/src/gfx.rs#L15645-L15669)
  - [horizon-mod-render/src/render.rs:72-78](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-mod-render/src/render.rs#L72-L78)
- **Finding**: Horizon's `WorldDrawn` explicitly documents that `world.depth` has dimensions `world.depth_size`, which is **smaller than `world.size`** (`color_view`) whenever Horizon draws the world at a scaled resolution (`scaled.is_some()` in `gfx.rs:15646-15649` — active under TAA upscaling, render scale `< 100%`, or MSAA world-post scaling). `horizon_hook.rs:75-76` unconditionally binds both `world.color_view` and `world.depth` as attachments of the same `wgpu::RenderPass` (`renderer.rs:1224-1240`). In `wgpu 31.0.1`, mismatched color/depth attachment sizes fail validation and panic/drop the pass at runtime inside live Horizon.

---

### `MODERATE` Defects & Architectural Honesty Caveats

#### M-1. Duplicated `RailMath` Drops 3 Valid Real Rails (`12,465` vs `12,468`)
- **Files**: [mtr_data.rs:441-575](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/mtr_data.rs#L441-L575) vs [core-tsc/rail_math.rs:48-66, 178](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/core-tsc/crates/frankrail-tsc/src/rail_math.rs#L48-L66)
- **Finding**: `MtrNetwork::load_overworld` loads all `12,468` MessagePack rail files, but `tessellate_all_rails_parallel` only produces geometry for `12,465`. Independent verification against `core-tsc/bench-java-vs-rust/out/java_golden.json` (which has **`0` zero-length rails** across all `12,468` rails) pinpointed the exact **3 dropped valid rails**:
  1. `0000000000000090-000000000000005A-000000000000002D-0000000000000090-0000000000000061-FFFFFFFFFFFFFFB0` — **`TRAIN`** rail `(144, 97, -80) S -> (144, 90, 45) NNW`: Java/core-tsc length = **`125.000` blocks**, Track A = `0.0`!
  2. `FFFFFFFFFFFFFD52-000000000000003E-FFFFFFFFFFFFFEA1-FFFFFFFFFFFFFD5C-000000000000003C-FFFFFFFFFFFFFEAB` — **`BOAT`** rail `(-676, 60, -341) NW -> (-686, 62, -351) SSE`: Java/core-tsc length = **`14.142` blocks**, Track A = `0.0`!
  3. `FFFFFFFFFFFFFB22-000000000000003F-FFFFFFFFFFFFFE63-FFFFFFFFFFFFFB22-000000000000003F-FFFFFFFFFFFFFE6A` — **`BOAT`** rail `(-1246, 63, -413) S -> (-1246, 63, -406) NNW`: Java/core-tsc length = **`7.000` blocks**, Track A = `0.0`!
- **Root Cause**: `mtr_data.rs:450` rotates `vec_diff` by `f64` `angle1.radians()` instead of Java's `(float)` cast (`(angle1.angle_radians() as f32) as f64`), omits `reverse_positions` endpoint normalization (`position1 > position2`), and uses Rust `f64::signum()` (where `0.0.signum() == 1.0`, unlike Java `Math.signum(0.0) == 0.0`) at `mtr_data.rs:512`. For exact cardinal/diagonal alignments like `S -> NNW`, `cos(PI/2)` in `f64` is `+6.12e-17` (positive) instead of `f32`'s `-4.37e-8` (negative), flipping `delta_forward`'s sign and rejecting the rail. (All other 12,465 rails match Java golden lengths within `1e-3`.)

#### M-2. `sim.rs` Is a Simplified Single-Rail Ping-Pong Loop (Not TSC) + Unbounded Memory/CPU Leak
- **Files**: [sim.rs:133-256, 288-324, 353-439](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/sim.rs#L133-L256)
- **Finding**: The `0.076–0.140 ms` MSPT reported for `horizon-server` and the benchmark's sim thread is **NOT** a full MTR Transit Simulation Core:
  - **Trains (`sim.rs:175-221, 363-398`)**: Picks up to 96 individual rail segments (`len >= 22.0`), assigns route names/colors round-robin (`route_names[idx % len]`), and bounces each train back and forth at constant speed along that single segment (`t.progress += t.direction * t.speed_mps * dt`). There is **zero** multi-rail route chaining, **zero** depots/sidings/timetables, **zero** acceleration/braking/dwell physics, **zero** signal-block occupancy, and **zero** pathfinding.
  - **Lifts (`sim.rs:224-256, 400-412`)**: Oscillates 67 lifts within the 9-region box (`-512..1024, -1024..512`, out of 237 overworld lifts) via a pure cosine wave `u = 0.5 - 0.5 * phase.cos()`, ignoring actual intermediate floors, call queues, or dwell states.
  - **Unused `apg_open_phase` (`sim.rs:429`)**: Computed as a global sine wave and never read by `renderer.rs` (APG doors are static).
  - **Unbounded `mspt_samples` Leak (`sim.rs:288, 300-324`)**: Every tick pushes into an unbounded `Vec<f64>` and every 5 ticks clones and sorts the entire vector (`O(T log T)` per 5 ticks). On a long-running dedicated server, this steadily leaks memory and degrades tick time over hours (use a fixed-capacity ring buffer, e.g. 1,000 ticks).

#### M-3. Hardcoded English Demo PIDS Atlas + 4 Injected Non-World PIDS Boards in D3 Frustum
- **Files**:
  - [sim.rs:258-268, 414-427](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/sim.rs#L258-L268)
  - [pids_atlas.rs:150-237](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/pids_atlas.rs#L150-L237)
  - [world_loader.rs:509-511](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/world_loader.rs#L509-L511)
  - [renderer.rs:752-767](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/renderer.rs#L752-L767)
- **Finding**:
  - Despite the comment at `sim.rs:258` (`Build initial PIDS board catalog from real Shuyuan North platforms & routes`), `base_boards` consists of **8 hardcoded English template strings** (`D3: Line 1 Express | Northbound`, `D: Line 1 Local | Downtown`, `D5: HSR Shuyuan -> Airport 16`, etc.) and hardcoded `station_name: "North Treetrunk"`.
  - ETAs are synthetic modular timers (`cycle - ((sim_time + i*17) % cycle)`, `next_eta = eta + 145`), unrelated to actual train positions or `jcmbench` routes/stations/platforms/BlockEntity NBT.
  - Visual inspection of [render_pids_atlas.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a/vulkan/render_pids_atlas.png) confirms all 32 tiles simply repeat those 8 templates 4 times (`boards[tile_idx % 8]`). Extracted real sign blocks (`mtr:pids_3`, `mtr:railway_sign_*`, `mtr:route_sign_*`) receive a coordinate hash tile (`(cx*31 ^ cz*17 ^ wy) % 32`) instead of reading BlockEntity `platform_ids`/`selected_ids` NBT.
  - `renderer.rs:754-767` explicitly injects **4 synthetic PIDS quads** at `(186.5, 73.2, -378/-366/-354/-342)` directly along the D3 benchmark flight trajectory — these are not blocks from `jcmbench` and visibly dominate the foreground of `render_shuyuan_north.png`. (The async `tiny-skia` + `ab_glyph` background rasterization and live GPU upload mechanics themselves are 100% genuine, as confirmed by the live countdown advancing from `4m 31s` to `4m 30s` between frames.)

#### M-4. Horizon Hook Missing Station Props, Format/Gamma Mismatch, Ignored `WorldLook`/`jittered`, & Dedicated-Mode Side Effect
- **Files**:
  - [horizon_hook.rs:53-85](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/horizon_hook.rs#L53-L85)
  - [horizon/crates/horizon-game/src/lib.rs:63-70](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-game/src/lib.rs#L63-L70)
  - [horizon/crates/horizon-client-render/src/gfx/frame_policy.rs:10-53](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-client-render/src/gfx/frame_policy.rs#L10-L53)
- **Findings**:
  1. **Zero Station Props in Horizon Mode**: `horizon_hook.rs:64` passes `world_scene: None` into `TransitGpuRenderer::new`, leaving `static_opaque_props` and `static_trans_props` empty and `pids_instances` with only the 4 hardcoded D3 demo boards. Because Horizon's `BlockRegistry::saved_state_id` turns all 133 unregistered `mtr:*`/`jsblock:*` blocks into `minecraft:air`, no APGs, PSDs, escalators, fare gates, platforms, or real PIDS signs would appear when hooked into Horizon.
  2. **Cached `color_format` Stale on Reconfigure**: `horizon_hook.rs:58` uses `guard.get_or_insert_with(...)` once and never checks whether `world.color_format` changed (e.g., toggling HDR or shader packs), which would cause a `wgpu` pipeline format mismatch error.
  3. **Linear vs sRGB Gamma Mismatch in Horizon SDR**: Horizon's SDR `overlay_format` is non-sRGB (`swapchain.remove_srgb_suffix()`, `frame_policy.rs:18,49`), whereas standalone uses `Rgba8UnormSrgb` (`main.rs:252`). Because `pids_tex` is always `Rgba8UnormSrgb` (`renderer.rs:822`), sampling it converts to linear while writing to Horizon's non-sRGB target skips linear→sRGB encoding, darkening PIDS displays and transit colors in Horizon SDR.
  4. **Ignored `world.look` & `world.jittered`**: `horizon_hook.rs:77` feeds unjittered `world.view_proj` (causing subpixel depth mismatches against TAA-jittered `world.depth`) and ignores `world.look` (hardcoding midday sun and fixed sky fog even at night or underground/underwater).
  5. **Spawns Client Renderer Runtime in `--dedicated`**: `horizon-game/src/lib.rs:63-70` unconditionally starts `TransitHookRuntime` (loading `MtrNetwork`, spawning `TransitServerSim` + `AsyncPidsAtlas` 2048² thread) whenever `HORIZON_FRANKRAIL_WORLD` is set, without checking for `--dedicated`, and never stops those threads on exit.

#### M-5. `TransitSlots` Fork Patch Has Zero Automated Test Coverage
- **Files**:
  - [horizon/crates/horizon-client-render/src/render_slots.rs:153-190](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-client-render/src/render_slots.rs#L153-L190)
  - [horizon/crates/horizon-client-render/tests/render_slots.rs:1-46](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-client-render/tests/render_slots.rs#L1-L46)
- **Finding**: `git diff` confirms `tests/render_slots.rs` was **not modified**. While `render_slots.rs` genuinely wires `TRANSIT_SLOTS` into `world_drawn()`, `needs()`, and `world_drawn_hooked()` (which `gfx.rs:13125` and `gfx.rs:15645-15688` genuinely invoke), the `1 passed; 0 failed` test reported in `REPORT.md:150` only tests upstream `SLOTS` and never calls `install_transit()`.

#### M-6. Dedicated Server Engine (`dedicated_engine.rs`) Is a Control-Socket Prototype Stand-In with Unused Mesh RAM Overhead
- **Files**:
  - [dedicated_engine.rs:94-115, 198](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/dedicated_engine.rs#L94-L115)
  - [server-run/server.toml:40-45](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/server-run/server.toml#L40-L45)
  - [server-run/resources/facts.json](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/server-run/resources/facts.json)
- **Finding**: As Builder 3 notes in `REPORT.md:37-39`, local MC 26.3 JAR + JDK 25 assets are absent, so `server-run/resources/facts.json` is a stub (`{"states":[]}`) and `server.toml` points `[engine] path` to `frankrail-horizon-transit.exe --dedicated` rather than full `horizon-client.exe --dedicated`. Additional unstated caveats found in code:
  1. `dedicated_engine.rs:115` binds TCP `127.0.0.1:25575` (`let _game_listener = TcpListener::bind(...)`) without calling `.accept()` or speaking any Minecraft wire protocol — `TCP_25575_OPEN = True` only reflects the OS listen backlog.
  2. `dedicated_engine.rs:198` hardcodes `"parallel_tick": {"setting": "on", "on": true, "auto": false}`, contradicting `server.toml:45` (`parallel_tick = false`) and single-threaded `sim.rs`.
  3. `dedicated_engine.rs:94-109` meshes 361 chunks into render vertex/index buffers (`world_scene`), reads only `world_scene.chunks_loaded`, and **never drops `world_scene`**, keeping ~200+ MiB of unused GPU-mesh arrays resident in headless server RAM (explaining its `279.0 MB` live RSS / `519.2 MB` Peak RSS vs `core-tsc`'s `49.27 MiB` Peak RSS).

---

### `MINOR` / Optimization Caveats

1. **Dead Per-Section Palette Allocation & Redundant Per-Voxel NBT Parsing ([world_loader.rs:460-496](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/world_loader.rs#L460-L496))**: Precomputes `pal_states` (never read) and still calls `BlockState::from_nbt(tag)` + `classify_block()` 4,096 times per non-air section instead of indexing `pal_classes` via palette index.
2. **No Cross-Chunk Boundary Face Culling ([world_loader.rs:531-539](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/world_loader.rs#L531-L539))**: `get_cell` returns `Air` outside `0..16`, emitting redundant hidden faces along every chunk border.
3. **Zero Frustum/Chunk Culling & Full Static-Prop SSBO Re-Upload Every Frame ([renderer.rs:1133-1200](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/renderer.rs#L1133-L1200))**: Submits all 6.09M triangles unconditionally and copies/uploads all ~8,163 static prop instances (~800 KB+) every frame alongside the 332 dynamic vehicles/lifts. Splitting static vs dynamic SSBOs removes >95% of per-frame CPU→GPU buffer writes.
4. **GPU `f32` Camera-Relative Subtraction ([shaders.rs:81, 140, 234, 352](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/shaders.rs#L81))**: Subtracts `camera_pos` in `f32` on GPU rather than `f64` per-chunk/sector origin on CPU; accurate near Shuyuan North (`~400` blocks), will jitter beyond `~16,384` blocks.
5. **Minor Accounting / Packaging / Windows CLI Notes**:
   - `static_vram_mb` (`413.04 MiB`, `renderer.rs:974-1020`) omits the ~15.8 MiB 1080p offscreen color+depth textures (`~429 MiB` actual VRAM).
   - [frankrail-horizon-transit/Cargo.toml](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/Cargo.toml) omits `[lints] workspace = true`, emitting a Cargo manifest warning when built inside Horizon's workspace.
   - Upstream `horizon-server.exe start` on Windows spawns its background daemon inheriting parent stdout/stderr handles, causing PowerShell pipeline capture (`2>&1`) or `Start-Process -Wait` to wait until `stop` even though the server reaches `Done (...)` in `1.4–7.8 s`.
   - **Renderer Benchmark Scope Disclosure**: Standalone offscreen benchmark does not include vanilla 16×16 block textures/mipmaps, Minecraft smooth lightmaps/AO, shadows/TAA, entity AI, custom 3D OBJ/JSON train/block models, HUD, or swapchain present overhead (Builder 3 transparently disclosed this in `REPORT.md:124`).

---

## 3. Cross-Comparison Against `core-tsc` (`frankrail-tsc` + `frankrail-world-codec`)

### 3.1 World Import Audit Agreement (`9` `.mca` Regions, `9,216` Chunks)

| Metric | Track A (`world_import_audit.json`, reproduced) | `core-tsc` (`world_inventory.json`) | Exact Agreement |
|---|---:|---:|:---:|
| Region `.mca` files | `9` | `9` | **EXACT** |
| Chunks read & decoded (`DV 3465`) | `9,216` | `9,216` | **EXACT** |
| Horizon DataFixer `3465 → 5023` + `ChunkData::new` | `9,216 / 9,216` (`0` errors) | *(Anvil inventory only; outputs migration schema)* | Complementary |
| Unique vanilla block IDs (`minecraft:*`) | `605` | `605` | **EXACT** |
| Unique modded block IDs (8 namespaces) | `133` | `133` (`0` set diff: `A - B = ∅`, `B - A = ∅`) | **EXACT (100%)** |
| Modded block count methodology | **`28,767` section-palette entries** (`world_loader.rs:117-123` counts each blockstate entry once per 16³ section palette) | **`92,749` unpacked placed blocks** (`905.97M` total blocks unpacked + `33,101` modded BlockEntities) | Explained |
| Wall-clock scan time (Rayon) | `1,045.9 ms` *(incl. full 3465→5023 DataFixer)* | `682.0–689.4 ms` *(incl. full 906M voxel + BE unpack)* | Both verified |

Example palette-occurrence vs placed-block-instance difference (why Track A's counts are lower and re-ranked):
- `mtr:apg_glass`: `4,657` section-palette entries (Track A) vs `18,042` placed blocks (`core-tsc`, 81 states)
- `mtr:escalator_step`: `4,895` section-palette entries (Track A) vs `12,678` placed blocks (`core-tsc`, 126 states)
- `mtr:ceiling_no_light`: `77` section-palette entries (Track A) vs `5,223` placed blocks (`core-tsc`, only 2 states)
- `mtr:pids_3`: `481` section-palette entries (Track A) vs `776` placed blocks (`core-tsc`)

### 3.2 Simulation & Rail Engine Overlap — Where Track A Must Link `frankrail-tsc` Directly

| Capability | Track A (`mtr_data.rs` + `sim.rs`, 1,204 LOC) | `core-tsc` (`frankrail-tsc`) | Recommendation |
|---|---|---|---|
| MessagePack MTR 4.0.x loader | 7 dirs (`12,468` rails, partial structs) | All 9 dirs (`15,083` files, 100% Java-parity structs) | **Replace with `frankrail-tsc`** |
| `RailMath` 3D geometry | Re-implemented; **drops 3 valid rails (`12,465/12,468`)** | **12,468/12,468** exact (`1.57e-11` non-seam max 3D err vs Java) | **Replace with `frankrail-tsc`** |
| Vehicle & Lift Simulation | 96 single-rail ping-pong trains (265 cars) + 67 cosine lifts (`0.076–0.088 ms/tick`) | Full **175 sidings / 380–387 multi-rail scheduled vehicles / 237 lifts / signals / dwell / accel** (**`0.021 ms/tick`**, **3.6×–5.6× faster!**) | **Replace with `frankrail-tsc`** |
| Spatial Index & Route Pathfinding | None | Exact `findClosePlatform` / `findRailsInRadius` + angle-constrained Dijkstra (`3.6 µs/query`) | **Link `frankrail-tsc`** |
| BlockEntity NBT & Migration Schema | None (props hash-mapped to 8 hardcoded PIDS) | `33,101` modded BEs unpacked + `horizon_migration_schema.json` (200 rules) | **Reuse `frankrail-world-codec` schema** |
| Standalone Memory Footprint | `279.0 MB` live / `519.2 MB` peak RSS (retains unused chunk mesh) | **`49.27 MiB` Peak RSS** | Drop unused mesh + link `frankrail-tsc` |

Track A (`frankrail-horizon-transit`) adds genuine, unique value in **Horizon `datafix` + `render_slots` Gap D bridging + `wgpu 31.0.1` GPU-driven rendering + async `tiny-skia` PIDS atlas**, while **duplicating worse versions** of `mtr_data.rs` and `sim.rs`. Adding `frankrail-tsc = { path = "../../core-tsc/crates/frankrail-tsc" }` as a direct Rust dependency immediately fixes M-1 (`12,468/12,468` rails), fixes M-2 (real 387-vehicle TSC simulation at `0.021 ms/tick`!), and provides live station/platform/route/ETA data to fix M-3!

---

## 4. Independently Reproduced Numbers vs Builder 3 Claimed Numbers

### 4.1 Offline Builds & Tests (`--offline`)

| Check | Builder 3 (`REPORT.md`) | Independent Verifier Reproduction | Status |
|---|---|---|---|
| `cargo test --release --offline --lib` (`frankrail-horizon-transit`) | `2 passed; 0 failed` | **`2 passed; 0 failed`** (`8.19s`, exit `0`) | **VERIFIED** |
| `cargo test --release --offline -p horizon-client-render --test render_slots` | `1 passed; 0 failed` | **`1 passed; 0 failed`** (`5.31s`, exit `0`; *caveat M-5: upstream test only*) | **VERIFIED*** |
| `cargo check --release --offline -p horizon-game --features frankrail-transit` | `exit 0` | **`exit 0`** (`5.68s`; 1 manifest lint warning) | **VERIFIED** |

### 4.2 Full 9-Region `jcmbench` Horizon World Import Audit (`--audit-world`)

| Metric | Builder 3 (`REPORT.md`) | Independent Verifier Reproduction | Delta / Notes |
|---|---:|---:|---|
| Regions / Chunks Upgraded (`3465 → 5023`) | `9` / `9,216` (`0` errs) | **`9` / `9,216` (`0` errs)** | Exact |
| Unique Vanilla / Modded Block IDs | `605` / `133` | **`605` / `133`** | Exact (matches `core-tsc`) |
| Total Parallel Audit & Upgrade Time | `1,725.4 ms` (`5,341 ch/s`) | **`1,045.9 ms` (`8,811 ch/s`)** | Faster (exclusive CPU) |

### 4.3 Live Upstream `horizon-server.exe` Supervision Benchmark (`server-run/`)

| Server Metric | Builder 3 (`REPORT.md`) | Independent Verifier Reproduction | Notes |
|---|---|---|---|
| `horizon-server.exe` RSS | `7.84 MB` | **`7.81 MB`** (`peak 7.82 MB`) | Verified live |
| `frankrail-horizon-transit.exe --dedicated` RSS | `277.62 MB` | **`278.99 MB`** (`peak 519.22 MB`) | Peak during 361-chunk mesh |
| Combined Live RSS | `285.46 MB` | **`286.80 MB`** | Exact match |
| Engine Boot-to-`Done` (`supervisor.log`) | `3.267 s` | **`7.818 s`** (cold cache) / **`1.429 s` & `1.450 s`** (warm) | Real cold vs warm spread |
| Live TPS (`status --json` & `/api/v1/status`) | `20.0 TPS` (`crashes: 0`) | **`20.0 TPS`** (`crashes: 0`, `phase: "running"`) | Verified (`exit 0`) |
| Live MSPT (`avg / P50 / P95 / P99`) | `0.140 / 0.121 / 0.220 / 0.819 ms` | **`0.076 / 0.078 / 0.117 / 0.135 ms`** (1,850 ticks) | Simplified `sim.rs` loop |
| HTTP Control API (`/api/v1/status`, `/mods`, `/metrics`) | `200 OK` (`7` samples) | **`200 OK` on all 3** (`94` metric samples, `frankrail-horizon-transit 0.1.0`) | Verified (`127.0.0.1:64229`) |
| `horizon-server cmd "tick query"` | `exit 0`, 96 trains / 265 cars / 67 lifts / 12,468 rails | **`exit 0`**, identical counts, `0.076 ms` avg | Verified |
| TCP Ports (`25575` & Panel `8130`) | Open / Open | **`True` / `True`** *(caveat M-6: 25575 unbound handler)* | Verified |
| Graceful Shutdown (`horizon-server stop`) | `STOP_EXIT = 0` (`Stopped.`) | **`STOP_EXIT = 0` (`Stopped.`), `POST_STALE_COUNT = 0`** | Zero leftover procs |

### 4.4 RTX 5060 `wgpu 31.0.1` 1920×1080 Benchmark — **Vulkan** & **DX12** (240 Measured Frames + 20 Warmup)

| Metric | Builder 3 **Vulkan** | Verifier **Vulkan** | Builder 3 **DX12** | Verifier **DX12** |
|---|---:|---:|---:|---:|
| GPU & Driver | RTX 5060, `596.49` | RTX 5060, `596.49` | RTX 5060, `32.0.15.9649` | RTX 5060, `32.0.15.9649` |
| Chunks / Solid Blocks | `361` / `3,139,561` | **`361` / `3,139,561`** | `361` / `3,139,561` | **`361` / `3,139,561`** |
| World Load & Mesh Time | `700.6 ms` | **`557.2 ms`** | `720.8 ms` | **`545.0 ms`** |
| Rails Loaded / Tessellated | `12,468` / `12,465` | **`12,468` / `12,465`** | `12,468` / `12,465` | **`12,468` / `12,465`** |
| Rail Tessellation Time | `289.9 ms` | **`144.2 ms`** | `247.3 ms` | **`146.3 ms`** |
| Draw Calls / Total Tris per Frame | `7` / `6,088,215` | **`7` / `6,088,215`** | `7` / `6,088,215` | **`7` / `6,088,215`** |
| Dynamic SSBO Instances | `8,495` | **`8,495`** | `8,495` | **`8,495`** |
| **Mean Sync Wall-Clock Frame Time** | `2.173 ms` (`P50 2.031 ms`) | **`1.829 ms`** (`P50 1.810 ms`) | `2.179 ms` (`P50 2.119 ms`) | **`1.936 ms`** (`P50 1.926 ms`) |
| **P95 / P99 Wall-Clock Frame Time** | `3.124 ms` / `4.007 ms` | **`2.017 ms` / `2.312 ms`** | `2.649 ms` / `3.974 ms` | **`2.148 ms` / `2.278 ms`** |
| **Mean FPS (Synchronized)** | `460.15 FPS` (`P95-low 320.15`) | **`546.85 FPS`** (`P95-low 495.88`) | `458.99 FPS` (`P95-low 377.52`) | **`516.57 FPS`** (`P95-low 465.55`) |
| **Hardware GPU Timestamp RenderPass** | `1.380 ms` (`P95 1.420 ms`, `724.75 FPS` eq.) | **`1.419 ms`** (`P95 1.468 ms`, **`704.63 FPS`** eq.) | `1.380 ms` (`P95 1.436 ms`, `724.58 FPS` eq.) | **`1.424 ms`** (`P95 1.468 ms`, **`702.35 FPS`** eq.) |
| Static VRAM / Process RSS | `413.04 MiB` / `497.12 MiB` | **`413.04 MiB` / `467.03 MiB`** | `413.04 MiB` / `481.70 MiB` | **`413.04 MiB` / `468.38 MiB`** |
| Concurrent Sim Thread MSPT | `0.118 ms` (`P95 0.252 ms`) | **`0.088 ms`** (`P95 0.161 ms`) | `0.122 ms` (`P95 0.233 ms`) | **`0.086 ms`** (`P95 0.169 ms`) |
| Async PIDS Atlas Updates / Raster | `7` / `25.22 ms` | **`6` / `9.20 ms`** | `8` / `16.29 ms` | **`7` / `8.84 ms`** |

Visual verification of freshly rendered outputs:
- [vulkan/render_shuyuan_north.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a/vulkan/render_shuyuan_north.png) & [dx12/render_shuyuan_north.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a/dx12/render_shuyuan_north.png): Genuine D3 Platform corridor with steel rails/sleepers/yellow strips, moving emerald MTR train, translucent APGs, distant viaduct trains, and live-updating PIDS countdown (`4m 31s` → `4m 30s`).
- [vulkan/render_shuyuan_north_overview.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a/vulkan/render_shuyuan_north_overview.png): Genuine 树园北 arched white-and-glass canopy, concourses, escalators, and curved overworld MTR rails fanning out beyond the 361-chunk voxel box.
- [vulkan/render_pids_atlas.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a/vulkan/render_pids_atlas.png): Crisp 2048×2048 `tiny-skia` atlas visually confirming the 8 hardcoded English templates repeated 4×.

---

## 5. Prioritized Actionable Fix List

1. **[CRITICAL — Fix C-1] Handle `world.size != world.depth_size` in `horizon_hook.rs` + `renderer.rs`**:
   - Before beginning the RenderPass in `on_world_drawn`, compare `world.size == world.depth_size`. When Horizon runs scaled rendering (`world.size != world.depth_size`), either render transit geometry into an intermediate `depth_size` target + composite/blit, or sample `world.depth` manually in fragment shaders via `textureLoad` depth-test against `world.depth_size` rather than attaching a mismatched depth buffer directly.
2. **[MODERATE — Fix M-1 & M-2] Replace Duplicated `mtr_data.rs` + `sim.rs` by Linking `frankrail-tsc`**:
   - Add `frankrail-tsc = { path = "../../core-tsc/crates/frankrail-tsc" }` to `frankrail-horizon-transit/Cargo.toml`.
   - Tessellate rails directly from `frankrail_tsc::RailMath` (immediately restoring all **12,468 / 12,468** rails, including the dropped 125-block `TRAIN` rail and 2 `BOAT` rails).
   - Drive train car poses, lift cabin positions, and real platform ETAs from `frankrail_tsc::Simulator::tick()` (`0.021 ms/tick`, 387 real multi-rail vehicles, 237 lifts) and replace `sim.rs`'s unbounded `mspt_samples` `Vec` with a fixed-size ring buffer (e.g., `VecDeque` capped at 1,000 samples).
3. **[MODERATE — Fix M-3] Wire Real `jcmbench` Station/Route/ETA Data & BlockEntity NBT into `pids_atlas.rs`**:
   - Populate PIDS tiles from real `frankrail-tsc` station/platform/route arrivals and BlockEntity `platform_ids` / `selected_ids` NBT (using `frankrail-world-codec` BE extraction), with CJK font fallback (`msyh.ttc` / Noto Sans SC) so real bilingual 树园北/中文 names render cleanly instead of hardcoded English templates.
   - Remove the 4 hardcoded synthetic D3 PIDS quads (`renderer.rs:754-767`) or gate them strictly behind an explicit `--demo-signs` CLI flag.
4. **[MODERATE — Fix M-4] Harden `horizon_hook.rs` & `horizon-game/src/lib.rs`**:
   - Track `cached_color_format` alongside `TransitGpuRenderer` and rebuild pipelines if `world.color_format` changes; encode linear→sRGB in fragment shaders (or create `pids_tex` as `Rgba8Unorm` / apply gamma) when `!world.color_format.is_srgb()`.
   - Feed `world.jittered` (matching `world.depth`) and `world.look` (sun direction, fog color/distances, sky light, underwater tint) into `CameraUniform`.
   - Load station transit props (`mtr:apg_*`, `psd_*`, `escalator_*`, `pids_*`, `railway_sign_*`) into `TransitHookRuntime` (or register the 133 modded blocks into Horizon's `BlockRegistry` using `core-tsc`'s `horizon_migration_schema.json`).
   - Guard `horizon-game/src/lib.rs:63-70` with `!std::env::args().any(|a| a == "--dedicated")` and join worker threads on shutdown.
5. **[MODERATE — Fix M-5] Add Unit Tests for `TransitSlots` in `horizon/crates/horizon-client-render/tests/render_slots.rs`**:
   - Add an explicit test verifying `install_transit()` composes cleanly alongside `install()`, fires both `SLOTS.world_drawn` and `TRANSIT_SLOTS.world_drawn`, unions `needs().world_depth`, and sets `world_drawn_hooked() == true` even when `SLOTS` is uninstalled or returns `false`.
6. **[MODERATE — Fix M-6] Fix Dedicated Engine RAM Waste & Status Honesty (`dedicated_engine.rs`)**:
   - Drop `world_scene` immediately after extracting `chunks_loaded` (or load chunks without building render meshes in `--dedicated` mode) to cut headless RSS by ~200+ MiB and Peak RSS from `519 MB` toward `~60–100 MB`.
   - Report actual `parallel_tick` state from `server.toml` / simulation thread instead of hardcoding `"on": true`, and clearly label port `25575` as a health probe until real MC 26.3 protocol framing is wired.
7. **[MINOR] Renderer & Mesher Cleanups**:
   - Use precomputed `pal_classes` lookup in `world_loader.rs:481-527` (delete unused `pal_states`), split static prop SSBO from dynamic vehicle/lift SSBO in `renderer.rs`, add `[lints] workspace = true` to `frankrail-horizon-transit/Cargo.toml`, and add chunk/rail-sector frustum culling + CPU `f64` camera-relative chunk origins for large-world scalability.


---

## Round 2 Final Certification

- **Final Verdict**: **`CERTIFIED PASS`**
- **Re-Audit Date**: 2026-12-19 (100% exclusive CPU + RTX 5060 GPU access)
- **Round 2 Verifier Logs & Fresh Renders**: [logs-a-r2/](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r2/)

### R2.1 Defect Closure Matrix (All 1 `CRITICAL` + 6 `MODERATE` Verified Closed)

| ID | Round 1 Defect | Round 2 Code & Runtime Evidence | Status |
|---|---|---|---|
| **C-1** (`CRITICAL`) | `wgpu` RenderPass attachment dimension crash when `world.size != world.depth_size` | Verified [renderer.rs:106-132, 1279-1321, 1560-1626](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/renderer.rs#L1560-L1626) + [shaders.rs:393-423](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/shaders.rs#L393-L423) + [horizon_hook.rs:74-126](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/horizon_hook.rs#L74-L126): `AttachmentStrategy::ScaledComposite` renders transit into a `depth_size` RGBA target attached to `world.depth` (clearing to transparent; alpha-over math matches `PREMULTIPLIED_ALPHA_BLENDING` cleanly for both opaque and translucent passes), then fullscreen-blits onto `world.color_view` with `depth_stencil_attachment: None`. Independently verified live on RTX 5060 via `wgpu_mismatched_color_depth_sizes_composite_cleanly` (`640×360 Bgra8Unorm` vs `320×180 Depth32Float`, `0` validation errors). | **CLOSED** |
| **M-1** (`MODERATE`) | Duplicated `RailMath` dropped 3 of 12,468 real rails | Verified [Cargo.toml:17](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/Cargo.toml#L17) directly links `frankrail-tsc = { path = "../../core-tsc/crates/frankrail-tsc" }` (`rmp-serde` removed); [mtr_data.rs](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/mtr_data.rs) shrunk from 757 → 83 LOC delegating to `frankrail_tsc::WorldData` & `RailMath`. Independently verified **`12,468 / 12,468`** rails tessellated (`3,130,584` tris, `0` dropped) in both `all_12468_jcmbench_rails_sample_cleanly_via_frankrail_tsc` and live Vulkan/DX12 benchmarks. | **CLOSED** |
| **M-2** (`MODERATE`) | Simplified ping-pong `sim.rs` + unbounded `mspt_samples` leak | Verified [sim.rs](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/sim.rs) runs real `frankrail_tsc::Simulator::from_world(world)` (`tsc.tick(50)` at 20 TPS) across all **175 sidings, 380–381 live scheduled vehicles (259–261 on-route, 979–980 bogie-aligned railcars), 237 lifts, and 12,468 rails** with bounded `MSPT_WINDOW = 1000` `VecDeque<f64>` ring buffer + `impl Drop` thread join. | **CLOSED** |
| **M-3** (`MODERATE`) | 8 hardcoded English PIDS templates + 4 injected synthetic D3 signs | Verified 0 hardcoded demo strings remain in [sim.rs](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/sim.rs) or [pids_atlas.rs](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/pids_atlas.rs). Dual-font CJK (`Dengb.ttf`) + Latin (`Geist-SemiBold.ttf`) rasterizer (`cjk_font_loaded: true`) renders **32 distinct real `jcmbench` platforms** with real Chinese+English station/destination names and live `frankrail-tsc` ETAs (`ARR`, `0m28s`, `0m29s`, `0m35s`, `0m38s`, `0m56s`, `2m04s`, `18m16s`, `SCHED`). Chunk BlockEntity NBT extractor ([world_loader.rs:402-434](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/world_loader.rs#L402-L434)) extracts `439` `platform_id` bindings (`185` exact BE-bound signs out of `1,160` real world signs). Synthetic D3 signs are strictly opt-in (`--demo-signs`, `demo_signs_enabled: false`). | **CLOSED** |
| **M-4** (`MODERATE`) | Horizon hook gaps (`color_format`, SDR gamma, props, `WorldLook`/`jittered`, `--dedicated` guard) | Verified [horizon_hook.rs:48-148](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/horizon_hook.rs#L48-L148): checks `r.color_format() != world.color_format` and rebuilds pipelines; applies `maybe_encode_srgb` when `needs_manual_srgb_encode(color_format)` (`Bgra8Unorm`/`Rgba8Unorm`); passes `world.jittered` + `Some(&world.look)` (with sRGB→linear fog conversion); loads real station transit props via `load_transit_props_only` (0 voxel meshes); [horizon-game/src/lib.rs:63-83](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-game/src/lib.rs#L63-L83) skips hook under `--dedicated` and calls `shutdown_global_runtime()` on exit. | **CLOSED** |
| **M-5** (`MODERATE`) | Zero tests for `TransitSlots` | Verified [horizon/crates/horizon-client-render/tests/render_slots.rs](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-client-render/tests/render_slots.rs) + new isolated-process [tests/transit_slots.rs](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/horizon/crates/horizon-client-render/tests/transit_slots.rs) exercise `install_transit` standalone before `SLOTS`, composition alongside `SLOTS`, `world_drawn_hooked()`, `needs().world_depth`, and `OnceLock` second-call immutability. Both pass `--offline`. | **CLOSED** |
| **M-6** (`MODERATE`) | Dedicated engine unused voxel mesh RAM (`279 MB` / `519 MB` peak), hardcoded `parallel_tick: on`, unbound TCP `25575` | Verified [dedicated_engine.rs:74-200](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-a-horizon/frankrail-horizon-transit/src/dedicated_engine.rs#L74-L200) uses `count_saved_chunks` (`4,096` chunks indexed, `0` render meshes), cutting live engine RSS to **`51.73 MB` (`51.73 MB` peak — 10.0× peak reduction!)**, combined server+engine RSS = **`59.54 MB`**. Reads `parallel_tick` truthfully from `server.toml` (`"setting":"off","on":false,"auto":false`), actively accepts/closes TCP `25575` readiness probes, and clearly documents Mojang 26.3 / JDK 25 boundary in code and `REPORT.md`. | **CLOSED** |

### R2.2 Independent Offline Build & Test Reproduction (`--offline`, 0 Warnings)

| Check | Exit | Warnings | Measured Time | Exact Result |
|---|---:|---:|---:|---|
| `cargo test --release --offline --lib -- --nocapture` (`frankrail-horizon-transit`) | **`0`** | **`0`** | `8.70 s` build + `5.71 s` run | **`6 passed; 0 failed`** (incl. `12,468/12,468` rail sampling + live RTX 5060 `wgpu_mismatched_color_depth_sizes_composite_cleanly`) |
| `cargo build --release --offline` (`frankrail-horizon-transit`) | **`0`** | **`0`** | `1.06 s` | Clean release binary (`0` warnings) |
| `cargo test --release --offline -p horizon-client-render --test render_slots --test transit_slots` | **`0`** | **`0`** | `6.16 s` | **`1 + 1 passed; 0 failed`** |
| `cargo check --release --offline -p horizon-game --features frankrail-transit` | **`0`** | **`0`** | `10.70 s` | Full Horizon client/engine graph compiles cleanly (`0` warnings) |

### R2.3 Independent Live Upstream `horizon-server.exe` Supervision Reproduction (`server-run/`)

| Server Metric | Round 1 Reproduced | Round 2 Claimed (`REPORT.md`) | **Round 2 Reproduced** |
|---|---:|---:|---:|
| `horizon-server.exe` Live / Peak RSS | `7.81` / `7.82 MB` | `7.77` / `7.79 MB` | **`7.81` / `7.82 MB`** |
| `frankrail-horizon-transit --dedicated` Live / Peak RSS | `278.99` / `519.22 MB` | `53.15` / `53.17 MB` | **`51.73` / `51.73 MB`** *(10.0× lower peak!)* |
| **Combined Live Server + Engine RSS** | `286.80 MB` | `60.92 MB` | **`59.54 MB`** |
| Boot-to-`Done` (cold / warm) & CLI `start` wall | `7.818 s` / `1.429 s` | `4,042.2 ms` wall | **`9.835 s` cold (`10,804 ms` wall) / `3.745 s` warm (`4,035.1 ms` wall)** |
| Active MTR Network (`status --json` + `tick query`) | 96 toy trains / 67 lifts | 12,468 rails, 175 sidings, 380 veh, 979 cars, 237 lifts | **Exact `frankrail_tsc`: `12,468` rails, `443` stations, `1,306` platforms, `304` routes, `175` sidings, `380→381` vehicles (`261` on-route, `979→980` cars), `237` lifts** |
| Live TPS & MSPT (`avg / P50 / P95 / P99`) | `20.0` / `0.076 ms` (toy) | `20.0` / `0.278–0.282 ms` | **`20.0 TPS` / `0.266–0.269 / 0.266 / 0.371–0.373 / 0.444–0.463 ms`** (`140` ticks) |
| `parallel_tick` JSON (`server.toml`: `false`) | `"on": true` (bug) | `{"setting":"off","on":false,"auto":false}` | **`{"setting":"off","on":false,"auto":false}`** *(truthful)* |
| HTTP Control API (`/status`, `/mods`, `/metrics`) + Panel | `200 OK` | `200 OK` | **`200 OK` on all 4** (`frankrail-horizon-transit` + `frankrail-tsc`, `16` metric samples, Panel `23,184 B`) |
| TCP `25575` Health Probe | Passive listen only | Connected | **`TCP_25575_CONNECTED=True`, `ACTIVE_ACCEPT_CLOSE=True`** |
| Graceful `stop` & Stray Processes | `exit 0`, `0` leftovers | `exit 0`, `0` leftovers | **`STOP_EXIT=0` (`Stopped.`), `POST_STALE_COUNT=0`** |

### R2.4 Independent Exclusive-GPU 240-Frame RTX 5060 `wgpu 31.0.1` Benchmarks (Vulkan & DX12, 1920×1080)

| Metric | Round 1 **Vulkan** (240f) | **Round 2 Vulkan (240f)** | Round 1 **DX12** (240f) | **Round 2 DX12 (240f)** |
|---|---:|---:|---:|---:|
| Rails Loaded / Tessellated | `12,468` / `12,465` | **`12,468` / `12,468` (100%)** | `12,468` / `12,465` | **`12,468` / `12,468` (100%)** |
| Rail Tessellation Time / Tris | `144.2 ms` / `3,130,034` | **`149.6 ms` / `3,130,584`** | `146.3 ms` / `3,130,034` | **`151.4 ms` / `3,130,584`** |
| World Load & Mesh Time (361 chunks) | `557.2 ms` | **`691.9 ms`** (cold) | `545.0 ms` | **`528.6 ms`** (warm) |
| Draw Calls / Total Tris per Frame | `7` / `6,088,215` | **`9` / `6,099,357`** | `7` / `6,088,215` | **`9` / `6,099,357`** |
| Static Props / Dynamic Instances / Real Signs | `8,495` combined (re-uploaded/f) | **`6,999` static (1×) + `1,216` dyn/f + `1,160` signs (`185` BE-bound, `0` synthetic)** | `8,495` combined | **`6,999` static (1×) + `1,216` dyn/f + `1,160` signs (`185` BE-bound, `0` synthetic)** |
| **Mean Sync Wall-Clock Frame Time** | `1.829 ms` (`P50 1.810 ms`) | **`1.730 ms`** (`P50 1.699 ms`) | `1.936 ms` (`P50 1.926 ms`) | **`1.800 ms`** (`P50 1.762 ms`) |
| **P95 / P99 Sync Frame Time** | `2.017 ms` / `2.312 ms` | **`1.916 ms` / `2.024 ms`** | `2.148 ms` / `2.278 ms` | **`2.011 ms` / `2.158 ms`** |
| **Mean FPS (Synchronized)** | `546.85 FPS` (`P95-low 495.88`) | **`578.06 FPS`** (`P95-low 521.98`) | `516.57 FPS` (`P95-low 465.55`) | **`555.65 FPS`** (`P95-low 497.34`) |
| **Hardware GPU Timestamp RenderPass** | `1.419 ms` (`704.63 FPS` eq.) | **`1.415 ms`** (`P95 1.461 ms`, **`706.65 FPS`** eq.) | `1.424 ms` (`702.35 FPS` eq.) | **`1.414 ms`** (`P95 1.462 ms`, **`707.02 FPS`** eq.) |
| Static VRAM / Process RSS | `413.04 MiB` / `467.03 MiB` | **`412.92 MiB` / `533.80 MiB`** | `413.04 MiB` / `468.38 MiB` | **`412.92 MiB` / `552.52 MiB`** |
| Concurrent Sim Thread (`frankrail-tsc`) MSPT | `0.088 ms` (toy) | **`0.321 ms`** (`175` sidings, `380` veh, `979` cars, `237` lifts) | `0.086 ms` (toy) | **`0.321 ms`** (`175` sidings, `380` veh, `979` cars, `237` lifts) |
| Async Bilingual CJK PIDS Atlas (`cjk_font_loaded`) | `9.20 ms` (`false`/English demo) | **`13.13 ms`** (`true`, 32 real platforms) | `8.84 ms` | **`13.19 ms`** (`true`, 32 real platforms) |

*(Note on `sim_mean_mspt`: `0.266–0.321 ms` measures real `tsc.tick(50)` under `frankrail-horizon-transit`'s `lto = false, codegen-units = 16` profile with 50 ms sleeps between ticks, vs `0.021 ms` in `core-tsc`'s hot tight-loop `lto = "thin", cgu = 1` harness — <0.7% of the 50 ms tick budget either way.)*

### R2.5 Visual Inspection of Fresh Round 2 Renders (`read_file`)
- [logs-a-r2/vulkan/render_pids_atlas.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r2/vulkan/render_pids_atlas.png): Visually verified **32 distinct real `jcmbench` platforms** (`树园北 | North Treetrunk`, `都会中心 | Doowei Hub`, `水漫步 | Suicen Walk`, `水漫谷-都会 | Suicen Valley-Doowei Hub`, `树园 | Treetrunk`, `横断山 | Wondurt Sai`, `古线矿道 | Mineshave Heritage`) in crisp bilingual Chinese + English (`Dengb.ttf` + `Geist-SemiBold.ttf`) with live `frankrail-tsc` ETAs (`ARR`, `0m28s`, `0m29s`, `0m35s`, `0m38s`, `0m56s`, `2m04s`, `18m16s`, `SCHED`), zero tofu boxes, and zero text overlap.
- [logs-a-r2/vulkan/render_shuyuan_north.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r2/vulkan/render_shuyuan_north.png) & [logs-a-r2/dx12/render_shuyuan_north.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r2/dx12/render_shuyuan_north.png): Visually verified **100% unobstructed Platform D3 flight view** (0 synthetic signs blocking the corridor), pixel-consistent across Vulkan & DX12, with real hanging `D3 树园北 | North Treetrunk` (`黑森林 | Heht Senlin`, `HS61`) canopy boards and translucent APGs.
- [logs-a-r2/vulkan/render_shuyuan_north_overview.png](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-a-r2/vulkan/render_shuyuan_north_overview.png): Visually verified aerial Shuyuan North station canopy, multi-level concourses, escalators, and all `12,468` overworld curved rail splines.

### R2.6 Non-Blocking Observations (Transparency Only)
- `world_loader.rs:762-763` increments `solid_count` for `394` unmodeled `TransitProp` blocks (`lift_track_1`/`lift_buttons_1`, shifting `solid_blocks_meshed` from `3,139,561` → `3,139,955` = `+0.01%`), though the mesher ignores them (`0` triangles/visual impact).
- As honestly disclosed in `REPORT.md`, standalone offscreen renders omit vanilla 16×16 sprite textures/lightmaps/shadows/HUD, and full vanilla Minecraft 26.3 multiplayer packet handling awaits local provisioning of Mojang 26.3 JARs + JDK 25.

**Final Certification**: Track A (`frankrail-rust/track-a-horizon`) has resolved every `CRITICAL` and `MODERATE` finding, passes all offline unit/GPU/integration tests with `0` warnings, runs live upstream `horizon-server.exe` supervision with real `frankrail-tsc` at `59.54 MB` combined RSS (`0` leftover processes), and delivers independently verified **`1.414–1.415 ms` GPU pass (`555.65–578.06 FPS` synced wall-clock)** on RTX 5060 across Vulkan & DX12 with 100% real `jcmbench` rails, simulation, and bilingual CJK PIDS. **Status: `CERTIFIED PASS`.**
