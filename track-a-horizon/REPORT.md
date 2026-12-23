# Track A Report — Full-Stack Playable AAA Rust Horizon Fork + Multiplayer + `wgpu 31.0.1` Transit Engine (v4 / Phase 2a + 2b)

- **Role**: Track A Full-Stack Horizon Engine, AAA Renderer, Interactive Gameplay & Multiplayer Architect
- **Owned Directories**:
  - `C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-a-horizon\frankrail-horizon-transit`
  - `C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-a-horizon\horizon`
- **Host Hardware & Toolchain**:
  - **CPU**: AMD Ryzen 9 8940HX
  - **GPU**: NVIDIA GeForce RTX 5060 Laptop GPU (8 GB, Driver `596.49`, Vulkan + DX12)
  - **Toolchain**: `rustc 1.100.0 (0ef1bc386 2026-11-09)` / `cargo 1.100.0`, Edition 2024, `stable-x86_64-pc-windows-msvc`
  - **Baseline Reference**: `mtr-route-texture-offload/PERFORMANCE_HOTFIX.md` (Fabric 1.20.1 + Sodium + ImmediatelyFast + Entity Culling + JCM on this same RTX 5060: **27.66 -> 32.62 FPS**, p95 frame time **44.46 -> 43.53 ms** along the 树园北 D3 flight `(186.5, 72, -389.5) -> (186.5, 72, -347.5)`, yaw `0°`, pitch `12°`).

---

## 0. Track A v4 Milestones (Phase 2a + Phase 2b Complete)

| Layer | Scope & Implementation | Verified Result |
|---|---|---|
| **AAA Vulkan/DX12 Renderer (`Phase 2a`)** | `wgpu 31.0.1` HDR (`Rgba16Float`) + 4× MSAA + 2048² 9-tap PCF soft shadows + procedural sky dome/clouds/stars + animated Fresnel water + quarter-res separable Gaussian bloom + ACES filmic tonemapping + reversed-Z frustum culling. Integrates all 3 Phase-1 asset crates: **`frankrail-block-models`** (real JSON blockstate/model meshes + 4096² 5-mip bleeding-free atlas, `1,324` tiles: `930` vanilla + `390` modded), **`frankrail-vehicle-models`** (**103/103 authentic 3D `.bbmodel`/`.obj` train models** with animated sliding doors & HDR headlights), and **`frankrail-signage`** (real bilingual MTR railway signs, route maps, PIDS packed into a `D2Array` texture atlas: `8,181` bindings, `220` icons, CJK font). Dynamic 9-region `ChunkStreamManager` streams up to `9,216` chunks seamlessly. | Exclusive RTX 5060 1080p 240-frame full v4 (RD 14 / `613` chunks / `9.84M` blocks, 4× MSAA, 2048² PCF Shadows, Bloom, HUD, `1,268` draws, `15.62M` tris/frame, `1,480 MiB` est. VRAM): **Vulkan `159.63 FPS`** (`6.264 ms` wall, **`141.30 FPS` P95-low**, **`4.978 ms` GPU / `200.89 FPS` GPU equiv.**, `0.249 mspt` sim) & **DX12 `146.26 FPS`** (`6.837 ms` wall, **`128.32 FPS` P95-low**, **`4.868 ms` GPU / `205.43 FPS` GPU equiv.**, `0.269 mspt` sim) — **4.9× Vulkan / 4.5× DX12** vs Fabric+Sodium baseline! |
| **Full-Stack Multiplayer (`--dedicated` + `--connect`)** | Wired **`frankrail-net`** (`../crates/frankrail-net`) into both server (`dedicated_engine.rs`) and client (`play.rs`, `sim.rs`, `world_loader.rs`, `renderer.rs`). `--dedicated` runs a slim headless `FrankRailNetServer` (`0` render meshes) on dual-protocol TCP (`FRNK` Rust clients + standard MC 1.20.1 `protocol 763` SLP Ping on the same port `--port 25575`), native `frankrailai` HTTP Control API (`--http-port 25580` default / `FRANKRAIL_HTTP_PORT`, conflict-free with Horizon `[panel] 8130`: `GET /api/v1/status`, `GET /api/v1/mtr`, `POST /api/v1/apply`, `POST /api/v1/rollback`, `GET/POST /api/v1/scan`), persistent `--overlay-dir` `WorldDeltaStore` (never mutates base `.mca`), and full upstream `horizon-server.exe` `.horizon/engine.json` TCP supervision (`auth`, `server-status`, `server-mods`, `memory`, `server-events`, `console`). `--play --connect host:port --username <name>` streams `ChunkBlob`s, applies live `BlockDelta` via `ChunkStreamManager::set_block_and_remesh`, converts live `TransitSnapshot` vehicles/lifts to authentic `.bbmodel`/`.obj` poses, syncs `TimeSync` + `ChatBroadcast`, renders **3D articulated Transit-Engineer voxel avatars** with projected floating nameplates, and displays live RTT + online count + server TPS in the HUD. | Live `--dedicated` RSS: **`54.7–55.6 MiB`** (0 render meshes, `9,216` chunks indexed, `12,468` rails, `237` lifts, `20.0 TPS`, `0.25–0.61 mspt` mean); works out-of-the-box under default `horizon-server.exe` (`server.toml` `[panel] bind = "127.0.0.1:8130"`). E2E integration test (`phase2b_e2e`) verifies `.horizon/engine.json` control socket, MC 1.20.1 SLP ping, 2 concurrent `FRNK` clients syncing moves/edits/chat/transit/`ChunkBlob`, and HTTP `/apply` + `/scan` + `/rollback`. Live desktop MP Vulkan swapchain smoke test (`--play-smoke-frames 12`): **`0.246–0.451 ms` RTT**, `181–240` live transit snapshots, live block edits synced & remeshed, clean exit `0`, `0` leftover processes. |
| **Interactive Gameplay, Physics & Block Editing** | Upgraded `player.rs`, `play.rs`, `renderer.rs`, `shaders.rs`: (1) Persistent **`TrainRideKey (siding_id, vehicle_id, car_index)`** prevents jump-on-despawn + **`C` key** toggles **Cab Driver Interior View** vs **Third-Person Follow View**; (2) **Automatic 45° MTR Escalator Riding** (`mtr:escalator_step` footprint detection + smooth up/down ramp glide & 1.05m step clearance) + **Automatic Lift Cabin Vertical Riding** across all `237` live `frankrail-tsc` lifts; (3) **3D Dual-Contrast Block Selection Wireframe Outline** (`WIREFRAME_WGSL` `LineList`, dark outer + cyan inner around exact sub-block AABB); (4) **Left-Click Break / Right-Click Place** with player-AABB self-intersection rejection, directional `facing` placement, instant `set_block_and_remesh`, local `WorldDeltaStore` + `/undo` + `/save` in both SP & MP; (5) Smooth sprint FOV boost (`70° -> 78°`), `WindowEvent::Focused(false)` auto-cursor release, and zero-size minimized swapchain guard. | All gameplay physics verified by unit tests (`automatic_lift_cabin_and_escalator_riding_and_sprint_fov`, `sub_block_collision_dda_raycast_and_train_ride_work_on_real_jcmbench`), `naga` validation of all 14 WGSL shaders (including `WIREFRAME_WGSL`), and live Vulkan swapchain smoke test (`walk_collision_grounded: true`, `train_ride_attached: true`, `train_camera_toggled: true`, `block_edit_remeshed: true`). |
| **Bilingual Interactive Overlays (`hud.rs` + `ui_overlay.rs`)** | `tiny-skia` + `ab_glyph` crisp CJK+EN UI modals: (1) **9-Slot Hotbar** (`1..9` / scroll) with colored block previews & bilingual names (`方解石 \| Calcite` .. `橡木木板 \| Oak Planks`); (2) **Interactive System Map & Station Fast-Travel (`Tab`)** plotting all `12,468` colored rails, `443` searchable/scrollable stations, live moving train dots, player marker + heading arrow, remote player dots, anti-overlap station labels, and click or `Up`/`Down`+`Enter` teleport; (3) **In-Game Chat & Slash Command Bar (`Enter`/`/`)** with 10s auto-fade feed + `/tp`, `/station`, `/time`, `/train`, `/undo`, `/save`, `/metrics`, `/help`; (4) **Graphics Settings Panel (`G`)** toggling PCF Shadows, MSAA 4×/1×, Bloom, Render Distance (`6..24`), and VSync live. | Visually verified via `--bench-overlays` at high resolution (`bench-out-v4/render_v4_system_map.png` & `bench-out-v4/render_v4_hud_hotbar.png`): crisp CJK+EN typography, zero overlap, unobstructed 3D wireframe outline, full 3D remote avatar + nameplate, 9-slot Hotbar, and full 12,468-rail map. |
| **Horizon Fork Integration (`horizon/`)** | Registered all **133 modded blocks across 8 namespaces** (`5,492` states, `0` dropped blocks across `905.97M` scanned cells / `9,216` chunks) in `horizon-world/src/frankrail_blocks.rs`; added `BlockRegistry::with_frankrail_blocks_and_flags()` + opt-in `enable_registry_extension()` wired into `level/data.rs` and `horizon-game` (`--features frankrail-transit`) via `with_frankrail_block_registry()`, leaving upstream default non-feature builds & all upstream tests 100% untouched. Preserved C-1 `AttachmentStrategy::ScaledComposite` and `TransitSlots` composition. | **`10/10`** Horizon fork tests pass (`0` warnings, `--offline`): `frankrail_blocks` (`4/4`), `registry::tests` (`4/4`), `render_slots` (`1/1`), `transit_slots` (`1/1`). Both `horizon-game --features frankrail-transit` and default `horizon-game` check cleanly with **`0` warnings**; `horizon-server.exe` builds cleanly with **`0` warnings**. |

---

## 1. Launching Commands (`--play`, `--dedicated`, `--connect`, `--bench`)

All commands run in Windows PowerShell 5.1 (auto-discovers local Minecraft 1.20.1 + MTR/JCM/LU/RU/mtrsignage JARs):

```powershell
$exe   = "C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-a-horizon\frankrail-horizon-transit\target\release\frankrail-horizon-transit.exe"
$save  = "C:\Users\frankniubi\Downloads\mtr-optimize\jcm-accel\run\saves\jcmbench"
$hroot = "C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-a-horizon\horizon"

# 1. Singleplayer Interactive Desktop Client (optional --overlay-dir for persistent SP edits)
& $exe --play $save --backend vulkan --horizon-root $hroot

# 2. Full-Stack Dedicated Multiplayer Server (FRNK + MC 1.20.1 SLP on 25575, frankrailai HTTP API on 25580)
& $exe --dedicated --world $save --overlay-dir ".\overlay_mp" --port 25575 --http-port 25580

# 3. Multiplayer Desktop Client connecting to live --dedicated server
& $exe --play $save --backend vulkan --horizon-root $hroot --connect 127.0.0.1:25575 --username TransitEngineer
```

### Interactive Controls (Zero Keybind Collisions)
| Key / Input | Action |
|---|---|
| `W` `A` `S` `D` | Move forward / left / back / right |
| `Space` / `Shift` / `Ctrl` | Up or Jump / Down or Crouch / Sprint (smooth `70° -> 78°` FOV boost) |
| `Left-Click` | Capture mouse (when unlocked) or **Break targeted block** (instant remesh + MP sync) |
| `Right-Click` | **Place selected hotbar block** on targeted face normal (with self-intersection guard + MP sync) |
| `1`..`9` / `Scroll` | Select active Hotbar slot (9 bilingual building & transit blocks) |
| `F` | Toggle **Walk-with-Voxel-Collision** (auto-step, automatic escalator & lift cabin riding) vs **Free-Fly** |
| `R` | Toggle **Ride Nearest Live Train** (persistent `(siding_id, vehicle_id, car_index)` tracking) |
| `[` / `]` / `C` | Switch active train (`[`/`]`) · Toggle **Cab Driver View** vs **Third-Person Follow View** (`C`) |
| `Tab` | Toggle **FrankRail System Map & Station Fast-Travel** (type to filter `443` stations, click or `Up`/`Down`+`Enter` to teleport, scroll to zoom) |
| `Enter` / `/` | Open **In-Game Chat & Slash Command Bar** (`/tp`, `/station`, `/time`, `/train`, `/undo`, `/save`, `/metrics`, `/help`) |
| `G` | Toggle **Graphics Settings Panel** (live Shadows, MSAA 4×/1×, Bloom, Render Distance `6..24`, VSync via click or `1`..`5`) |
| `V` / `T` / `P` / `H` | Cycle Time (`Day`/`Sunset`/`Night`) · Landmark Teleport · Demo Flight · Toggle HUD |
| `Esc` | Close open overlay -> Release mouse cursor -> Exit cleanly |

### Built-In Slash Commands (`Enter` or `/`)
- `/tp <x> <y> <z>` — Teleport directly to world coordinates (auto-streams surrounding chunks)
- `/station <name>` — Search and teleport directly to any of the `443` bilingual MTR stations
- `/time <day|sunset|night|0.0..1.0>` — Set time of day (broadcasts `TimeSync` in multiplayer)
- `/train` — Attach to nearest active train or report currently ridden train
- `/undo` — Undo last block edit (`WorldDeltaStore` rollback in SP; server rollback/delta in MP)
- `/save` — Flush persistent block edit journal (`--overlay-dir`)
- `/metrics` — Print live FPS, chunk count, rails/trains/lifts, and multiplayer RTT/TPS into chat
- `/help` — Show bilingual command summary

---

## 2. Offline Verification Matrix (`RUSTFLAGS="-D warnings"`, `--offline`)

Every build, check, and test below was executed 100% `--offline` with `RUSTFLAGS="-D warnings"`:

| Component | Command (`--offline`, `-D warnings`) | Exit | Result | Artifact / Notes |
|---|---|---:|---|---|
| `frankrail-horizon-transit` Release Build | `cargo build --release --offline` | `0` | **0 warnings** (`3.74 s` incremental) | `target/release/frankrail-horizon-transit.exe` (`17,920,000 B` / `17.09 MB`) |
| `frankrail-horizon-transit` Unit & GPU Suite | `cargo test --release --offline --lib -- --nocapture` | `0` | **`14 passed; 0 failed`** (`6.26 s`, 0 warnings) | All 14 WGSL shaders via `naga` (incl. `WIREFRAME_WGSL`), 133/133 modded blocks (`0` dropped), 9-region `ChunkStreamManager`, `12,468/12,468` rails, `SignageGpuManager` D2Array, persistent train ride + cab/3rd-person camera, automatic 45° escalator + lift cabin riding + sprint FOV, System Map 12,468 rails / 443 stations, C-1 `ScaledComposite` |
| `frankrail-horizon-transit` Phase 2b E2E Integration Suite | `cargo test --release --offline --test phase2b_e2e -- --nocapture` | `0` | **`2 passed; 0 failed`** (`9.65 s`, 0 warnings) | Spawns real `--dedicated` binary (**`55.6 MiB` RSS**), verifies `.horizon/engine.json` TCP control (`auth`, `server-status`, `memory`, `console stop`), MC 1.20.1 `protocol 763` SLP Ping, 2 concurrent `FRNK` clients syncing moves/`BlockDelta`/`ChunkBlob`/`TransitSnapshot`/chat, HTTP `/api/v1/status|mtr|apply|scan|rollback`, Hotbar & System Map E2E, clean exit `0` |
| Horizon Fork `horizon-world` Unit Tests | `cargo test --release --offline -p horizon-world --lib frankrail_blocks` & `registry::tests` | `0` | **`4 + 4 passed; 0 failed`** (`0.01 s`, 0 warnings) | All 133 modded blocks across 8 namespaces (`5,492` states), `ChunkData` round-trip, `with_frankrail_blocks_and_flags`, plus all upstream `registry::tests` intact |
| Horizon Fork `horizon-client-render` Slot Tests | `cargo test --release --offline -p horizon-client-render --test render_slots --test transit_slots` | `0` | **`1 + 1 passed; 0 failed`** (`0.00 s`, 0 warnings) | Composable `TransitSlots` verified standalone & alongside `horizon-mod-render` |
| Horizon Client Feature Integration Check | `cargo check --release --offline -p horizon-game --features frankrail-transit` | `0` | **0 warnings** (`3m 33s`) | Full Horizon client/engine crate graph + `horizon_hook` + `with_frankrail_block_registry()` |
| Horizon Client Default Build Preservation | `cargo check --release --offline -p horizon-game` | `0` | **0 warnings** (`2m 07s`) | Upstream non-feature Horizon client build 100% untouched |
| Horizon Server Release Build | `cargo build --release --offline -p horizon-server` | `0` | **0 warnings** (`3m 08s`) | `horizon/target/release/horizon-server.exe` (`14,998,016 B` / `14.30 MB`) |
| **Total Automated Rust Tests** | **All crates (`frankrail-horizon-transit` + `horizon` fork)** | **`0`** | **`26 passed; 0 failed; 0 warnings`** | **100% offline reproducible** |

---

## 3. Live Desktop Multiplayer Vulkan Swapchain Smoke Test

Verified live end-to-end by launching `frankrail-horizon-transit.exe --dedicated` against `jcmbench` (using a temporary `--overlay-dir`), applying a live edit via HTTP `POST /api/v1/apply`, connecting a real native desktop Vulkan swapchain client (`--play --connect 127.0.0.1:25975 --username SmokeTester --play-smoke-frames 12`), and cleanly shutting down via console `stop`:

- **Dedicated Server (`--dedicated`)**:
  - Startup readiness: `Done (6.265s)! For help, type "help"`
  - Live headless RSS: **`54.7 MiB`** (`9,216` region chunks indexed, `0` render meshes, `12,468` rails, `443` stations, `175` sidings, `380` active vehicles / `979` cars, `237` lifts)
  - Server tick health (`/api/v1/status`): **`20.0 TPS`**, mean **`0.609 mspt`** (`p50 = 0.482 ms`, `p95 = 1.131 ms`), `98` live `ChunkBlob`s streamed (`1,135,391 bytes`), `2` persistent snapshots (`version: 3`, `active_edits: 2`: HTTP `/apply` + live interactive client edit)
- **Interactive Desktop Vulkan Client (`--play --connect`)**:
  - Swapchain: `NVIDIA GeForce RTX 5060 Laptop GPU` (Vulkan `596.49`), `2160 × 1215` `Bgra8UnormSrgb`, `12` frames rendered
  - Multiplayer telemetry: `multiplayer_connected: true`, **`mp_rtt_ms: 0.451 ms`**, **`mp_transit_snapshots_received: 240`**, **`mp_block_deltas_received: 1`**
  - Gameplay checks: `walk_collision_grounded: true`, `train_ride_attached: true`, `train_camera_toggled: true`, `block_edit_remeshed: true`, `system_map_rendered: true`, `nearest_station: "树园北 | North Treetrunk · D3"`, `signage_quads_active: 1140`, `vehicle_models_authentic: 103`
- **Cleanup**: `[PLAY EXIT] 0`, `[DEDICATED EXIT] 0`, **`[LEFTOVER PROCESSES] 0`**, temporary overlay directory removed cleanly.

---

## 4. Visual Showcase & High-Resolution Inspection (`bench-out-v4/`)

All v4 screenshots were generated on RTX 5060 Vulkan (`1920 × 1080`, 4× MSAA, 2048² PCF Shadows, Bloom, ACES) and visually inspected via `read_file`:

- **`bench-out-v4/render_v4_hud_hotbar.png`** *(Phase 2b Interactive Gameplay + MP Showcase — note: headless `--bench-overlays` injects a deterministic demonstration peer `StationMaster_Lin` and sample chat feed for reproducible PNG verification, while live `--play --connect` renders real TCP `FRNK` peers and live chat/deltas)*: Shuyuan North platform concourse (`158 FPS`, `GPU 4.54 ms`, `Vulkan`, `DAY`) featuring:
  - Top-left glassmorphism HUD with live multiplayer badge (`ONLINE TransitEngineer · 2 在线 · RTT 1.4 ms · 20 TPS`), station proximity (`树园北 | North Treetrunk · D3`), and live transit counts (`12468 Rails · 381 Trains (980 Cars) · 237 Lifts · 0.32 mspt`);
  - Top-center WAILA raycast target card (`BLOCK minecraft:smooth_stone (2.6m)`) paired with a **razor-sharp 3D dual-contrast cyan/dark selection wireframe outline** on the targeted platform block;
  - **3D articulated Transit-Engineer remote player voxel avatar** (`StationMaster_Lin (6m)`) standing cleanly on the platform deck between APG glass doors and MTR ticket machines with an unobstructed floating nameplate;
  - Bottom-left translucent bilingual chat feed, bottom-center **9-slot Hotbar** with active `[6] MTR月台 | Platform` highlight pill, and clean bottom keybind bar.
- **`bench-out-v4/render_v4_system_map.png`** *(Phase 2b System Map & Station Fast-Travel Modal)*: Translucent dark-glass modal displaying all **`12,468` rails in authentic route colors**, **`443` stations** with anti-overlap bilingual station labels cleanly layered above glowing golden live train dots (`980` cars), cyan player location + heading arrow, and searchable scrollable station sidebar with selected `树园北 | North Treetrunk` (`传送` button).
- **Phase 2a AAA Showcase Renders** (also preserved in `bench-out-v4/`):
  - `render_v4_shuyuan_d3_day.png`: Real JSON block models, 4096² mipmapped atlas, hanging bilingual CJK/EN MTR signage, animated APG doors, soft PCF shadows.
  - `render_v4_overview_day.png`: Panoramic Shuyuan North curved glass canopy, sky dome + volumetric-style clouds, cutout foliage, Fresnel water, and full rail network.
  - `render_v4_train_closeup.png`: Authentic 3D `.bbmodel`/`.obj` train (`103/103` models compiled) on curved ballast/sleeper track.
  - `render_v4_night_emissive.png`: Nighttime `BlockLight` station glow + HDR bloom + starry sky dome.
  - `render_v4_sunset.png`: Golden-hour low sun angle, long PCF shadows, and sparkling Fresnel river reflections.

---

## 5. Horizon Fork Diff Summary (`frankrail-rust/track-a-horizon/horizon`)

```text
 Cargo.lock                                         | 192 +++++++++++++++++++--
 crates/horizon-client-render/Cargo.toml            |   4 +
 crates/horizon-client-render/src/render_slots.rs   |  21 ++-
 crates/horizon-client-render/tests/render_slots.rs |  30 +++-
 crates/horizon-game/Cargo.toml                     |   5 +
 crates/horizon-game/src/lib.rs                     |  33 ++++
 crates/horizon-world/src/level/data.rs             |  18 +-
 crates/horizon-world/src/lib.rs                    |   1 +
 crates/horizon-world/src/registry.rs               |  52 ++++++
 + crates/horizon-client-render/tests/transit_slots.rs (new)
 + crates/horizon-world/src/frankrail_blocks.rs        (new — 133 modded blocks, 8 namespaces)
```

---

## 6. Exact `--offline` Reproduction Commands (for Independent Cross-Verifier)

All commands run in Windows PowerShell 5.1 (`100% --offline`, `RUSTFLAGS="-D warnings"`):

```powershell
# 1. Verify frankrail-horizon-transit release build + 14 lib tests + 2 Phase 2b E2E integration tests
Set-Location "C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-a-horizon\frankrail-horizon-transit"
$env:RUSTFLAGS = "-D warnings"
cargo build --release --offline
cargo test --release --offline --lib -- --nocapture
cargo test --release --offline --test phase2b_e2e -- --nocapture

# 2. Verify Horizon fork 133-block BlockRegistry + upstream registry + render_slots + transit_slots + horizon-game + horizon-server
Set-Location "C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-a-horizon\horizon"
$env:RUSTFLAGS = "-D warnings"
cargo test --release --offline -p horizon-world --lib frankrail_blocks -- --nocapture
cargo test --release --offline -p horizon-world --lib registry::tests -- --nocapture
cargo test --release --offline -p horizon-client-render --test render_slots --test transit_slots -- --nocapture
cargo check --release --offline -p horizon-game --features frankrail-transit
cargo check --release --offline -p horizon-game
cargo build --release --offline -p horizon-server

# 3. Capture v4 AAA benchmark + interactive HUD/Hotbar & System Map showcase PNGs
$exe   = "C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-a-horizon\frankrail-horizon-transit\target\release\frankrail-horizon-transit.exe"
$save  = "C:\Users\frankniubi\Downloads\mtr-optimize\jcm-accel\run\saves\jcmbench"
$hroot = "C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-a-horizon\horizon"
$out4  = "C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-a-horizon\bench-out-v4"
& $exe --bench-overlays $save --backend vulkan --out $out4 --horizon-root $hroot

# 4. Full 240-frame Vulkan & DX12 v4 benchmarks (exclusive GPU recommended)
& $exe --bench $save --backend vulkan --frames 240 --render-distance 14 --out $out4 --horizon-root $hroot --hud
& $exe --bench $save --backend dx12   --frames 240 --render-distance 14 --out "$out4\dx12" --horizon-root $hroot --hud

# 5. Live Desktop Multiplayer Swapchain Smoke Test (--dedicated + --play --connect)
$tmp = Join-Path $env:TEMP ("frankrail_verify_" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tmp -Force | Out-Null
$srv = Start-Process -FilePath $exe -ArgumentList "--dedicated --world `"$save`" --overlay-dir `"$tmp`" --port 25975 --http-port 25580" -PassThru -NoNewWindow
Start-Sleep -Seconds 7
& $exe --play $save --backend vulkan --horizon-root $hroot --connect 127.0.0.1:25975 --username Verifier --play-smoke-frames 12
Stop-Process -Id $srv.Id -Force
Remove-Item -Path $tmp -Recurse -Force -ErrorAction SilentlyContinue
```
