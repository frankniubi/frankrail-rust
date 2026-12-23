# FrankRail Rust Refactoring (A + B) — Final Cross-Certification Summary

- **Date**: 2026-12-20
- **Test Hardware**: AMD Ryzen 9 8940HX (16C/32T), NVIDIA GeForce RTX 5060 Laptop GPU (8 GB, Driver 596.49), Windows 11, `rustc 1.100.0` (`stable-x86_64-pc-windows-msvc`), OpenJDK `17.0.18`.
- **Real Production Dataset**: `jcm-accel/run/saves/jcmbench` (`world2` slice: **9 `.mca` regions / 9,216 chunks / 905,969,664 blocks** + **15,083 MTR 4.0.5 files**: 443 stations, 1,306 platforms, 12,468 rails, 304 routes, 149 depots, 175 sidings, 237 lifts, 387 initial / 381 active vehicles).
- **Methodology**: 3 parallel `Gemini Neon (XHigh)` builders (`core-tsc`, Track B, Track A) -> 2 independent `Gemini Neon (XHigh)` cross-verifiers on 100% exclusive CPU + RTX 5060 GPU -> full remediation of every Round 1 defect (2 CRITICAL + 10 MODERATE) -> Round 2 independent exclusive-CPU/GPU re-verification.

---

## 1. Final Independent Certification Matrix

| Track | Final Verdict | Tests & Builds (`--offline`) | Round 1 Defects Found & Closed | Independent Audit Report |
| --- | :---: | --- | --- | --- |
| **Shared Core (`frankrail-rust/core-tsc`)** | **CERTIFIED PASS** | `6/6` Rust release tests, `run_all.ps1` exit `0`, 0 warnings | 1 Moderate (`Settings.getLastSimulationMillis()` day-alignment -> vehicle parity `366/377` -> **`381/381 = 100.00%`**) | `verifier-b-core-report.md` |
| **Track B (`frankrail-rust/track-b-fabric-native`)** | **CERTIFIED PASS** | `8/8` Rust release tests, DLL + JAR built & SHA-256 verified, **8/8** live Fabric 1.20.1 runs exit `0`, 0 Mixin/JNI errors across 13 Mixins | 1 Critical (`>31` multiplayer truncation -> tested `64/64` exact) + 3 Moderate (`.size()`-only resync, silent overflow truncation, thread races & report transparency) | `verifier-b-core-report.md` |
| **Track A (`frankrail-rust/track-a-horizon`)** | **CERTIFIED PASS** | `6/6` `frankrail-horizon-transit` tests + `render_slots` & `transit_slots` + `horizon-game --features frankrail-transit`, 0 warnings | 1 Critical (`wgpu` RenderPass `color_size != depth_size` scaling/TAA crash) + 6 Moderate (linked `frankrail-tsc` directly for `12,468/12,468` rails & full 381-vehicle sim, real bilingual CJK PIDS + 439 BE bindings, removed 4 synthetic D3 signs, `TransitSlots` tests, `--dedicated` RSS `519 -> 51.7 MB`) | `verifier-a-report.md` |

---

## 2. Certified Exclusive-CPU / Exclusive-GPU Performance Summary

### A. Core Simulation & World Engine (`core-tsc` vs Java MTR 4.0.5)
| Workload (`jcmbench` real data) | Java MTR 4.0.5 | Rust `frankrail-tsc` | Certified Speedup / Ratio | Equivalence |
| --- | ---: | ---: | ---: | --- |
| 200-Tick Vehicle Sim Differential | 381 active vehicles | **381 active vehicles** | — | **`381/381 (100.00%)`** (`1.82e-11` pos, `1.56e-16` speed) |
| 500-Tick Simulation (Warmed JIT) | 1,561.19 ms | **12.62 ms** | **`123.7×`** *(omits PIDS history cache)* | Exact train kinematics |
| 500-Tick Simulation (Cold Standalone) | 2,356.04 ms | **14.91 ms** | **`158.1×`** | Exact train kinematics |
| Standalone OS Peak RSS | 748.34 MiB | **48.79 MiB** | **`15.34×` less RAM** | Full 15,083-file network |
| `RailMath` 3D Eval (1.37M pts, Rayon) | 121.0 ms (equiv) | **~3.3 ms** | **`36.7×`** | `1.57e-11` non-seam max err, `12,468/12,468` bbox |
| `findClosePlatform` (6,000 queries) | ~60 ms | **~1.8 ms** | **`33.1×`** | **`2,000/2,000 (100%)`** exact ID |
| `findRailsInRadius` (5,000 queries) | ~538 ms | **~7.7 ms** | **`69.7×`** | **`1,000/1,000 (100%)`** exact count |
| Route Pathfind (49 Java-solvable pairs) | 13.21 ms | **0.345 ms** | **`38.3×`** *(+ solves all 11 Java 500k-step timeouts)* | **`49/49 (100%)`** exact rail hexes |
| 1.20.1 Anvil `.mca` Full Scan (9 regions) | — | **668.75 ms** | **1.35B blocks/s** | 9,216/9,216 chunks, 605 vanilla + 133 modded IDs |

### B. Track B — Drop-in Fabric 1.20.1 + Rust Native Bridge (Live 24-Mod `jcmbench` A/B)
Reproduced across **8 alternating exclusive-CPU/GPU live runs** (`OFF`-first order: `verify-{off,on}-{1,2}` + `cert-{off,on}-{1,2}`, 1600×900, 0 errors/warnings across all 13 Mixins):
- **Client Mean FPS (Combined 4-Pair Exclusive Mean)**: `63.26 FPS` -> **`79.46 FPS`** (**`+25.6%`**, **`+16.20 FPS`**; Round 1 batch `+33.9%` `63.65 -> 85.25`, Round 2 post-fix batch `+17.2%` `62.88 -> 73.67`).
- **Live Server MTR `Simulator.tick(long)` (~18k ticks/run)**: `1,945–2,053 µs` -> **`642–699 µs`** (**`-65.9%` to `-67.0%`**, **`2.94×–3.03×` faster**).
- **Integrated Server MSPT (Round 2 Certified)**: Mean `-2.3%`, P50 `-4.9%`, P95 `-4.1%` (all improved, zero regression).
- **64-Client Multiplayer Filter Parity**: **`64/64` clients exact** (`4,262 == 4,262` rail-client pairs, **`17.76×` faster** than Java).

### C. Track A — Full-Stack Rust (`horizon-rust/horizon` Fork + `wgpu 31.0.1` + Unified `frankrail-tsc`)
Reproduced on exclusive CPU + RTX 5060 (`1920×1080`, 240 frames, 9 draw calls, **6,099,357 tris/frame**, all **12,468/12,468** rails, 6,999 static + 1,216 dynamic SSBO instances, 1,160 real world signs with 439 BE bindings & bilingual CJK PIDS):
- **Vulkan (RTX 5060)**: Synced wall-clock **`1.730 ms` mean (`578.06 FPS`, P95 `1.916 ms` / `521.98 FPS`)**; hardware GPU RenderPass **`1.415 ms` (`706.65 FPS` eq.)**; `412.92 MiB` static VRAM; `533.80 MiB` RSS; `0.321 ms` live `frankrail-tsc` MSPT; `13.13 ms` off-thread 2048² CJK PIDS raster.
- **DX12 (RTX 5060)**: Synced wall-clock **`1.800 ms` mean (`555.65 FPS`, P95 `2.011 ms` / `497.34 FPS`)**; hardware GPU RenderPass **`1.414 ms` (`707.02 FPS` eq.)**; `552.52 MiB` RSS.
- **Live Upstream `horizon-server.exe` Supervision (`--dedicated` + `frankrail-tsc`)**: Combined RSS **`59.54 MB`** (`horizon-server.exe` `7.81 MB` + engine `51.73 MB` / `51.73 MB` peak — **10× lower peak than Round 1**), warm boot **`3.75 s`**, **`20.0 TPS` / `0.266–0.269 ms` avg MSPT** (`P95 0.371 ms`) running the full `jcmbench` 12,468-rail / 381-vehicle / 237-lift network.
- **9-Region Anvil Upgrade (`DV 3465 -> 5023`)**: `9,216/9,216` chunks upgraded & validated (`0` errors) in `1,045.9 ms`; 100% block-ID match with `core-tsc` (`605` vanilla + `133` modded IDs across 8 namespaces).
- **Honest Scope Caveat**: Track A's standalone `wgpu` benchmark renders untextured per-face lit voxel chunks (no vanilla 16×16 texture atlas, lightmap, shadows, or HUD), proving the entire 6.10M-triangle MTR rail + instanced prop/vehicle + CJK PIDS workload costs only **`1.41 ms` GPU time**; launching Horizon's full vanilla `horizon-client --dedicated` additionally requires Mojang `26.3` jars + JDK 25 (`research-lock.json`) and registering the `133` modded block IDs in Horizon's `BlockRegistry`.

---

## 3. Built Artifacts & Quick Reproduction Commands

- **Core TSC DLL & CLI**: `frankrail-rust/core-tsc/target/release/frankrail_tsc.dll` & `frankrail-tsc-cli.exe`
  - Reproduce: `powershell -ExecutionPolicy Bypass -File frankrail-rust\core-tsc\bench-java-vs-rust\run_all.ps1`
- **Track B Fabric 1.20.1 Mod & DLL**:
  - `frankrail-rust/track-b-fabric-native/fabric-mod/build/libs/frankrail-rust-bridge-0.1.0.jar` (`SHA-256: E0648FE898668CB58B239C864714160EE255E8DF6CB74B8F54AA9D19E9C0A1DF`)
  - `frankrail-rust/track-b-fabric-native/rust-native/target/release/frankrail_native.dll` (`SHA-256: F17DAB4ADBECCB2637DBAE2F17BCD3F4EF793C03B6F6BD60DC23F15EF6E20E66`)
  - Reproduce: `Push-Location frankrail-rust\track-b-fabric-native\rust-native; cargo test --release --offline; Pop-Location` and `python frankrail-rust/track-b-fabric-native/bench-run/launch_trackb.py <label> --rust=on|off`
- **Track A Horizon Fork & Transit Engine**:
  - `frankrail-rust/track-a-horizon/horizon/target/release/horizon-server.exe`
  - `frankrail-rust/track-a-horizon/frankrail-horizon-transit/target/release/frankrail-horizon-transit.exe`
  - Reproduce: `Push-Location frankrail-rust\track-a-horizon\frankrail-horizon-transit; cargo test --release --offline --lib; Pop-Location` and `Push-Location frankrail-rust\track-a-horizon\horizon; cargo test --release --offline -p horizon-client-render --test render_slots --test transit_slots; cargo check --release --offline -p horizon-game --features frankrail-transit; Pop-Location`

---

## 4. Round 3 Upgrade Certification (Dual-Platform Track B `0.1.1` + Playable Textured Track A)

Both Round 3 upgrades earned independent **`CERTIFIED PASS`** (`0` CRITICAL, `0` MODERATE) on 100% exclusive CPU + RTX 5060 GPU:

| Upgrade | Final Verdict | Independently Verified Highlights | Audit Report |
| --- | :---: | --- | --- |
| **Track B `0.1.1` Dual-Platform (`Windows + Linux x86_64`)** | **CERTIFIED PASS** | `frankrail-rust-bridge-0.1.1.jar` (`SHA-256: C20815E7...`, `839,887 B`) bundles `frankrail_native.dll` (`ECB723FA...`) + `libfrankrail_native.so` (`2FE4B77B...`, **`MAX GLIBC = GLIBC_2.34 <= 2.36`**, `26/26` JNI symbols). `9/9` Rust tests pass on Windows & Linux. Verified live on **WSL2 Debian (`OpenJDK 21`)** AND isolated `/tmp` on **`hk2.leikwanhost.com` (`Debian 12 / GLIBC 2.36 / OpenJDK 17.0.20.1`, Multicraft untouched, `/tmp` clean)**. Exclusive-GPU 4-run live Fabric 1.20.1 A/B: **`+23.25%` FPS** (`66.59 -> 82.08 FPS`), **`-63.80%` `Simulator.tick`** (`2.76×`), **`-14.29%` MSPT** (`p95 -18.99%`, `p99 -21.99%`). Staging & `mtr-server-accel` coexistence playbook in `DEPLOY-PROD-0.1.1.md`. | `verifier-b-011-report.md` |
| **Track A Round 3 (133-Block Horizon Registry + Textured/AO/Lightmap + Interactive `--play`)** | **CERTIFIED PASS** | Horizon `horizon-world` (`#![forbid(unsafe_code)]`) registers **133/133** modded blocks (`5,492` states): across all **9,216 `jcmbench` chunks (905.97M blocks)**, **`92,749/92,749` modded blocks preserved (`0` dropped to air, `0` diff vs `core-tsc`)**. Runtime local JAR extraction (**0 copyrighted PNGs in repo**) builds a 909-tile 2048² 5-mip atlas + cross-chunk culling + 4-corner Smooth Voxel AO + real 1.20.1 `SkyLight`/`BlockLight` nibbles. Exclusive-GPU 240f 1080p textured+AO+lightmap+HUD: **Vulkan `618.54 FPS` (`1.617 ms` wall / `1.323 ms` HW GPU)**, **DX12 `575.67 FPS` (`1.737 ms` wall / `1.291 ms` HW GPU)** (`11` draws, `4.78M` tris). Live `2160×1215` desktop `--play-smoke-frames 12`: **`833.4 FPS` Vulkan / `819.5 FPS` DX12** (`walk_collision_grounded`, `train_ride_attached`, `raycast_hits: 6`, bilingual HUD). Live `horizon-server.exe`: `60.77 MB` combined RSS, `20.0 TPS`, `0.216 ms` MSPT. | `verifier-a-r3-report.md` |

---

## 5. Track A v4 Final Full-Refactoring Certification (AAA Visuals + 3D Trains + Real NBT Signage + 9-Region Streaming + Full-Stack Multiplayer + Horizon Fork)

Independently audited from scratch on 100% exclusive CPU + RTX 5060 GPU (`verifier-a-v4-final-report.md`):
- **Final Verdict**: **`CERTIFIED PASS`** (**`0` CRITICAL · `0` MODERATE · `0` OPEN MINOR**; Round 1 caught `F-1` default HTTP port `8130` colliding with Horizon `[panel] bind = "127.0.0.1:8130"` plus 4 minor polish items `F-2..F-5` — all 5 fixed and independently re-verified!)
- **All 7 Workspace Crates (`--offline`, `RUSTFLAGS="-D warnings"`)**: **`56 passed; 0 failed; 0 warnings`** (`frankrail-block-models` 9/9, `frankrail-vehicle-models` 9/9, `frankrail-signage` 6/6, `frankrail-net` 6/6 + clippy clean, `frankrail-horizon-transit` 14 lib + 2 E2E, `horizon-world` 4+4, `horizon-client-render` 1+1, `horizon-game` with & without `--features frankrail-transit`, `horizon-server`). **Zero** copyrighted assets committed in source trees; **`jcmbench\region\*.mca` 100% untouched**.
- **Real JSON Block Models, 3D Trains & Dynamic Signage**:
  - `frankrail-block-models`: `1,457` blockstates, `5,392` models, `4096×4096` 5-mip bleeding-free atlas (`1,324` tiles: `930` vanilla + `390` modded, `0` dropped), `2,166/2,166` vanilla & `1,222/1,222` modded JSON blockstates compiled with exact sub-block AABBs & face occlusion masks; `133/133` modded block IDs (`92,749/92,749` placed blocks across `9,216` chunks / `905.97M` blocks) preserved with `0` drops.
  - `frankrail-vehicle-models`: **`103/103` (100%)** active `jcmbench` trains resolved to authentic `.bbmodel`/`.obj` 3D meshes (`0` fallback boxes!), vertex-animated sliding/plug doors, emissive headlights/taillights, synchronized `1,098` platform APG/PSD doors, and `237` transparent 3×3 lifts.
  - `frankrail-signage`: **`8,181`** real NBT BlockEntities extracted from all 9 `.mca` regions (`2,686` unique boards, `220` bitmap icons, CJK+EN font, `1,631` active quads in `256.4 MiB` `D2Array` VRAM, live `frankrail-tsc` ETAs).
- **Exclusive RTX 5060 240-Frame 1080p Full v4 Benchmarks (RD 14 / `613` chunks / `9.84M` blocks, 4× MSAA, 2048² PCF Soft Shadows, Sky Dome + Clouds + Fresnel Water, Bloom, ACES, HUD, `15.62M` tris/frame, `1,268` draws, `1,480 MiB` est. VRAM)**:
  - **Vulkan**: **`159.63 FPS`** mean (`6.264 ms` wall), **`141.30 FPS`** P95-low (`7.077 ms`), **`4.978 ms`** HW GPU (`200.89 FPS` eq.), `0.249 mspt` sim (**`4.9×`** Fabric 1.20.1 + Sodium baseline `32.62 FPS`).
  - **DX12**: **`146.26 FPS`** mean (`6.837 ms` wall), **`128.32 FPS`** P95-low (`7.793 ms`), **`4.868 ms`** HW GPU (`205.43 FPS` eq.), `0.269 mspt` sim (**`4.5×`** baseline).
  - High-res inspection across all 7 Vulkan + 4 DX12 PNGs confirmed crisp textures, authentic 3D trains, legible CJK/EN signage/UI, and 100% Vulkan ↔ DX12 visual parity.
- **Full-Stack Multiplayer, Horizon Supervision & Gameplay**:
  - Upstream `horizon-server.exe` with unmodified default `[panel] bind = "127.0.0.1:8130"` (`200 OK`) supervising `frankrail-horizon-transit.exe --dedicated`: **`55.00–55.97 MiB`** engine RSS + **`7.74 MiB`** supervisor RSS (`~63 MiB` total), **`20.0 TPS`**, **`0.257 mspt`** mean (`0` crashes across 1,679 ticks), MC 1.20.1 (`protocol 763`) SLP Ping on `25575` (`0.112 ms`), native `frankrailai` HTTP API on `25580` (`/status`, `/mtr`, `/apply`, `GET`+`POST /scan`, `/rollback` all `200 OK`).
  - Live desktop Vulkan multiplayer swapchain smoke test (`--play --connect`): **`0.246 ms` RTT**, `181` live `TransitSnapshot`s, live `BlockDelta` remeshing, 3D remote player avatars + floating nameplates, persistent train ride + `C` Cab/3rd-Person camera, automatic 45° escalator & lift cabin riding, 3D block selection wireframe + LMB/RMB editing + 9-slot Hotbar, `Tab` 443-station System Map, `Enter`/`/` Chat & Slash Commands, `G` Graphics Settings Panel, clean exit `0`, `0` leftover processes.


