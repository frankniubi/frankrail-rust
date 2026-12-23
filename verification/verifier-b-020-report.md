# Independent Cross-Verification & Certification Report — Plan B `frankrail-rust-bridge` `0.2.0`

- **Verifier:** Independent Cross-Verifier B-0.2.0 (`Gemini Neon (XHigh)`), 100% read-only on `frankrail-rust/track-b-fabric-native` source code and artifacts
- **Target Artifact:** [`frankrail-rust-bridge-0.2.0.jar`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/build/libs/frankrail-rust-bridge-0.2.0.jar) (`996,338 B`, SHA-256 `E2CF6BD6D562B314CF3F2E5FF44FBCAF6F1CE7B218226C6AB2C5F9C0E9BA39FD`)
- **Audit Environment:**
  - **Windows Host:** Windows 11 x86_64, OpenJDK `17.0.18`, `rustc 1.100.0` / `cargo 1.100.0`, NVIDIA RTX 5060 Laptop GPU (8 GB, Driver `596.49`, **100% exclusive CPU + GPU**)
  - **Local Linux:** WSL2 Debian x86_64, OpenJDK `21.0.11`, `rustc 1.100.0`
  - **Production-Mirror Remote Linux:** `hk2.leikwanhost.com` (`Debian GNU/Linux 12 (bookworm)`, `GLIBC 2.36`, `OpenJDK 17.0.20.1`, isolated `/tmp/frankrail-verify-020`, read-only `-cp` on production `MTR-fabric-4.0.5+1.20.1-destination-sign.jar`, Multicraft server untouched and `/tmp` cleanly purged)
- **Raw Verification Logs:** [`verification/logs-b-020/`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020)

---

## 1. Executive Verdict

### **VERDICT: `PASS WITH CAVEATS` (Cleared for Dual-Platform Server + Client Deployment; 0 Critical / 0 Correctness / 0 Visual / 0 Stability Defects)**

`frankrail-rust-bridge` **`0.2.0`** passes **100%** of visual-parity, server-correctness, dual-platform artifact, ABI, GLIBC `2.36` / Debian 12 compatibility, JFR hotspot-elimination, and live exclusive-GPU stability checks with **zero** crashes, **zero** visual regressions, **zero** simulation divergence, and **zero** `frankrail-rust-bridge` / JNI / Mixin warnings across all 33 Mixins and 42 JNI exports.

Compared against same-session vanilla MTR + Sodium (`OFF-020`, `58.08 FPS`) and prior `0.1.1` (`82.07 FPS`), **`0.2.0`** delivers:
- **Overall Client FPS:** **`102.79 FPS`** (**`+76.99%`** vs `OFF-020`, **`+54.37%`** vs `OFF-011` `66.59 FPS`, **`+25.25%`** vs `0.1.1`)
- **Overall Frame Time:** **`9.73 ms`** (**`-43.50%`** vs `OFF-020`, **`-20.11%`** vs `0.1.1`)
- **Integrated Server MSPT:** **`2.847 ms`** (**`-59.45%` / `2.47×`** vs `OFF-020`, **`-44.35%`** vs `0.1.1`; **p95 `-77.89%` (`33.70 → 7.45 ms`)**, **p99 `-71.29%` (`54.29 → 15.59 ms`)**)
- **MTR `Simulator.tick`:** **`589.62 µs`** (**`-71.45%` / `3.50×`** vs `OFF-020`, **`-12.76%`** vs `0.1.1`)

**Why `PASS WITH CAVEATS` instead of unconditional `CERTIFIED PASS`:** Deep JFR + bytecode auditing uncovered **two non-blocking `MODERATE` performance-headroom defects** (zero visual/correctness/stability risk, but leaving large measurable gains on the table for `0.2.1`) and **three `MINOR` hygiene/edge notes**, plus a scope clarification on standalone FFI kernels:
1. **`[MODERATE-1]`** [`ServerSimBridge.recycleOuterMap`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ServerSimBridge.java#L167-L187) consumes **`47.33%–47.64%`** of all remaining `Simulator.tick` CPU samples (`~250–280 µs/tick`) walking Fastutil `Object2ObjectAVLTreeMap.values()` on every evicted tick bucket even after the pools are full, giving back ~60% of the ~400 µs/tick won by `Client.update` delta + `VehicleMixin`.
2. **`[MODERATE-2]`** [`DoorBlockEntityMixin.frankrail$isActivelyAnimating`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/DoorBlockEntityMixin.java#L63-L65) permanently returns `true` for **100% of `HALF == UPPER` PSD/APG/Lift doors** because `doorTarget` initializes to `0` and `tick()` returns early on upper halves — causing [`BlockEntityRendererFrustumMixin`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/BlockEntityRendererFrustumMixin.java#L69-L74) to never frustum-cull off-screen upper-half doors (confirmed in JFR by `ModelAPGDoorLight.render` dominating remaining `RenderPSDAPGDoor` samples).

---

## 2. Defects & Engineering Findings

| ID | Severity | Location | Summary & Impact | Recommended `0.2.1` Fix |
| :--- | :--- | :--- | :--- | :--- |
| **D-01** | **MODERATE** *(Perf Regression / Headroom)* | [`ServerSimBridge.java#L167-L187`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ServerSimBridge.java#L167-L187), [`SimulatorMixin.java#L72-L79`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/SimulatorMixin.java#L72-L79) | `recycleOuterMap()` accounts for **`47.33%` (`230/486`, `cert020-on-1`)** and **`47.64%` (`282/592`, `cert020-on-2`)** of ALL `Simulator.tick` CPU samples (`Object2ObjectAVLTreeMap.values` `26.34%` self + `recycleOuterMap` `12.14%` self + `AVLTreeMap$Entry.next` `4.94%` self). It iterates every nested AVL inner map and `VehiclePosition` even when `vpPool.size() >= 4096` and `innerMapPool.size() >= 2048` are already saturated, while GC pause totals remained unchanged (`1,510 ms` vs `0.1.1`'s `1,530 ms`). Eliminating this overhead should drop `Simulator.tick` from `~590 µs` to `~300–330 µs`. | Either stop iterating as soon as `vpPool` & `innerMapPool` reach capacity (just `outer.clear()`), track allocated `VehiclePosition`s in a flat per-bucket `ObjectArrayList`, or drop AVL recycling entirely and allocate a fresh `Object2ObjectAVLTreeMap<>()`. |
| **D-02** | **MODERATE** *(Missed Culling Headroom)* | [`DoorBlockEntityMixin.java#L63-L65`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/DoorBlockEntityMixin.java#L63-L65), [`BlockEntityRendererFrustumMixin.java#L69-L74`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/BlockEntityRendererFrustumMixin.java#L69-L74) | Verified via `javap` of `BlockPSDAPGDoorBase$BlockEntityBase`: `int doorTarget;` defaults to `0`, and `tick(float)` returns immediately when `HALF == UPPER` before `doorTarget--`. Therefore `doorTarget >= 0` is **permanently `true`** on every upper-half door. `BlockEntityRendererFrustumMixin` treats every off-screen upper-half door as "actively animating" and never frustum-culls it. JFR confirms `ModelAPGDoorLight.render` (`UPPER`-only) is the #1 remaining stack inside `RenderPSDAPGDoor` (`5.72%–8.12%` Render Thread). Visually 100% safe (over-renders off-screen upper halves). | In `frankrail$isActivelyAnimating()`, return `false` immediately when `HALF == UPPER` (upper halves do no ticking in `tick()`). |
| **D-03** | **MINOR** *(Baseline Hygiene)* | [`DefaultRailMeshCacheEntryMixin.java#L42-L52`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/DefaultRailMeshCacheEntryMixin.java#L42-L52), [`WorldRendererFrustumMixin.java#L25-L39`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/WorldRendererFrustumMixin.java#L25-L39), [`VehicleModelCacheMarkerMixin.java#L24-L37`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/VehicleModelCacheMarkerMixin.java#L24-L37) | `<init>`/`close()` in `DefaultRailMeshCacheEntryMixin` call `RailSectionIndex.register/unregister` unconditionally without checking `FrankRailRustBridge.isEnabled()`, populating unused Java section/chunk maps during `-Dfrankrail.rust=false` OFF runs. JFR verified **`0 / 1,754` (`0.00%`)** and **`0 / 1,937` (`0.00%`)** samples in `cert020-off-1/2`, proving zero measurable distortion of the `OFF` baseline. | Guard all three lifecycle hooks with `if (!FrankRailRustBridge.isEnabled()) return;`. |
| **D-04** | **MINOR** *(Boundary Nuance)* | [`RailSectionIndex.java#L95-L100`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/RailSectionIndex.java#L95-L100) | Vanilla `DefaultRailMeshCache$PreparedPage.intersects` uses closed bounds `<=`/`>=` on `[sec*16, (sec+1)*16]`, whereas `RailSectionIndex` indexes `[floor(min/16)..floor(max/16)]`. A page whose `minX == 16.0` exactly is indexed in section `1` only (not `0`). Functionally benign because Minecraft block light at `x = 16` lives in section `1`. | Optional: expand by `-1e-6` if strict closed-interval equivalence is desired. |
| **D-05** | **MINOR** *(Edge-Case / Lifecycle)* | [`VehicleModelCachedResourceBudgetMixin.java#L34-L36`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/VehicleModelCachedResourceBudgetMixin.java#L34-L36), [`VehicleModelBuildBudget.java#L19`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/VehicleModelBuildBudget.java#L19) | If an already-built `CachedResource` expires mid-tick (`data != null && currentMillis > expiry`) while the 8-build/8 ms tick budget is exhausted, `getData()` returns `null` for at most 1 frame (before `CachedResource.tick()` nulls `data` anyway). `VEHICLE_MODEL_CACHES` holds strong references (matching vanilla MTR's own `CachedResource.CACHED_RESOURCES`, which holds strong refs for process lifetime). | Optional: use a weak-key set (`Collections.newSetFromMap(new WeakHashMap<>())`) and keep `data` visible when `data != null` on budget exhaustion. |
| **N-01** | **INFO** *(Scope Transparency)* | [`lib.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/lib.rs), [`frustum_cull.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/frustum_cull.rs), [`pathfinder.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/pathfinder.rs) | **Live-wired `0.2.0` Rust kernels** in Fabric 1.20.1: `nativeRailSection*` (`579` reg / `274,624` queries / `18,164` hits in `cert020-on-1`), `nativeServerSyncRailDirtyFlags` + `nativeServerFilterClientsDelta` (`11,031` ticks / `1,375` events), and the 2D CSR spatial grid inside `nativeServerFilterClientsAll`. **FFI-ready standalone `0.2.0` Rust kernels** (compiled, 42/42 exported, verified via Rust + Windows/WSL2/Debian 12 JNI, NOT yet wired into live Fabric loops): `nativeFrustum*` (`native_stats[15..17] == 0`; live culling calls Minecraft's `FrustumInvoker.frankrail$isVisible` directly with zero per-BE JNI overhead) and `nativePathfinder*` (`native_stats[18..19] == 0`; independently verified `100/100` on real `jcmbench` graph). | Document clearly in release notes; wire `nativePathfinder*` into `DirectionsFinder` / `Depot` in a follow-up milestone if desired. |

---

## 3. Source Code, Bytecode, Visual Parity & Server Correctness Audit

All `0.2.0` Rust sources ([`rail_section_index.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/rail_section_index.rs), [`frustum_cull.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/frustum_cull.rs), [`pathfinder.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/pathfinder.rs), [`server_sim.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/server_sim.rs), [`lib.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/lib.rs)) and all 33 Fabric Mixins + Java bridge classes were audited line-by-line against `javap -c -p` bytecode dumps of 30 vanilla MTR 4.0.5 classes ([`logs-b-020/javap/`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/javap)) and an exhaustive class scan across all 5 installed MTR/JCM/addon JARs ([`inspect_mods.py`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/inspect_mods.py)).

| Audit Area | Result | Verified Details |
| :--- | :---: | :--- |
| **#1 `RenderPSDAPGDoorMixin` + `DoorBlockEntityMixin`** | **PASS** *(+ D-02 perf note)* | All 5 door types (`0`: PSD-1, `1`: PSD-2, `2`: APG, `3`: Lift Odd, `4`: Lift Even), `UPPER`/`LOWER` halves, `LEFT`/`RIGHT` sides, `END` doors, `UNLOCKED == false` locked signs (both faces), APG door lights (`BlockAPGGlass`/`BlockAPGGlassEnd` neighbor check), exact open-slide curve (`0.5 * (1 - cos(pi * open))`), textures, and matrix transforms match vanilla `RenderPSDAPGDoor.java` bytecode verbatim. Redstone power cached 1× per game tick (`world.getTime()`, exact 20 Hz latency); neighbor BE and APG light cached 20 ticks (`~1 s`) with `state != cached` & `isRemoved()` invalidation. |
| **#2 Frustum Culling (`BlockEntityRendererFrustumMixin` + `RenderRouteBaseMixin` + `WorldRendererFrustumMixin`)** | **PASS** | Exact allowlist of 6 bounded renderers (`RenderPSDAPGDoor`, `RenderRouteBase`, `RenderRouteSign`, `RenderRailwaySign`, `RenderPIDS`, `RenderDestinationSign`); never culls `RenderEyeCandy` or unknown addon renderers. Worst-case extents verified (`arrival_projector_1_large` `46/16` px inside `[-3..+4]`, `7-odd` railway signs `5` blocks inside `[-6..+7]`, `RenderDestinationSign` dynamic `w+2`/`h+2` & `256` dist, `RenderAPGGlass` exact class check inside `[0..1]×[0.25..0.78125]×[0..0.125]`). Shader shadow passes safely bypass culling via `OptimizedRenderer.renderingShadows()`. `WorldRendererFrustumMixin` clears active frustum on `WorldRenderer.render` `RETURN`. |
| **#3 `GraphicsHolderMixin` + `StoredMatrixTransformationsMixin`** | **PASS** | Direct bit-shift ARGB unpacking (`a = (color >>> 24) & 0xFF`, early return when `a == 0` matching `ColorHelper.unpackColor`), exact 4-vertex ordering, UV, light, overlay, and normal transform match vanilla `GraphicsHolder.drawTextureInWorld` bit-for-bit. `StoredMatrixTransformationsMixin` uses index loops without iterator/lambda allocation. |
| **#4 `DefaultRailMeshCacheMixin` + `RailSectionIndex`** | **PASS** *(+ D-03, D-04 minor)* | Every `CacheEntry` registers on `<init>` `TAIL` and unregisters on `close()` `HEAD`; `clear()` clears both native and Java indices on world unload/disconnect. Single-pass `frankrail$tryFastCollectVisible` avoids duplicate `isVisible()` passes; `invalidateLightSection` skips `93.2%` of irrelevant sections in O(1) via Rust section map. |
| **#5a `BlockWithEntityMixin` + `BlockEntityTickFilter`** | **PASS** | Exhaustive scan across ALL classes in `MTR-4.0.5`, `JCM`, `MTR-London-Underground`, `MTR-Russian-Metro`, and `mtrsignage` confirmed only **6** classes override `blockEntityTick()`: `BlockLiftTrackFloor`, `BlockPIDSBase` (client-only), `BlockClock` (server-only, no-op on client), `BlockStationColor` (none), `BlockEyeCandy` (client-only), `BlockTrainAnnouncer` / `BlockTrainSensorBase`. Every active side is strictly preserved; `9,611` inert server tickers and `23,619` inert client tickers safely skipped. |
| **#5b `ClientMixin` + `ServerSimBridge` Delta (`nativeServerFilterClientsDelta`)** | **PASS** *(+ D-01 perf note)* | Verified `VehicleLiftResponse` carries no `keepRails` list, `Client.lambda$sendUpdates$0` is a no-op, and `swapBlockedMaps` → `simulateTrain` → `sendUpdates` ordering matches vanilla `Simulator.tick`. `DataSyncMixin` sets `railsDirty = true` on `Data#sync` (catching same-count in-place edits). Real 64-client stress test verified 100% bit-exact delta events across connect (`4,262` add + overflow retry), steady (`0`), signal dirty (`9`), teleport + radius + disconnect (`594` add / `612` rem), and resync (`3,852`). |
| **#5c `VehicleMixin`** | **PASS** | `writeVehiclePositions`, `railBlockedDistance`, and `checkAndBlockSignal` match vanilla instruction semantics exactly with zero pool aliasing (`VehiclePositionMixin.frankrail$reset` clears all fields before reuse). |
| **#6 `NativeBridge` & `DynamicTextureCacheMixin` Hygiene** | **PASS** | `NativeBridge.resolvePlatformResource("Darwin", "x86_64") == null` and live `Darwin/x86_64` `ensureLoaded() == false` graceful fallback confirmed. Deterministic cache directory `frankrail-native-0.2.0-<sha16>` creates exactly 1 dir / 1 binary across repeated launches on Windows, WSL2 Debian, and `hk2` Debian 12. All 10 `DynamicTextureCacheMixin` methods preserve exact `extraVerify` keys and bijective `getExitSignLetter` with TTLs (`1 s` / `0.25 s`) safely below MTR's `10 s` eviction. |

---

## 4. Dual-Platform Artifact, Rust Tests, JNI Parity & Debian 12 `hk2` Evidence

### 4.1 Byte-for-Byte SHA-256 Artifact Matrix ([`artifact_integrity.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/artifact_integrity.log))

| Artifact | Size (Bytes) | SHA-256 | Exact Match Verified Across |
| :--- | ---: | :--- | :--- |
| `frankrail-rust-bridge-0.2.0.jar` | `996,338` | `E2CF6BD6D562B314CF3F2E5FF44FBCAF6F1CE7B218226C6AB2C5F9C0E9BA39FD` | `fabric-mod/build/libs/`, `bench-run/mods/`, `hk2` upload |
| `frankrail_native.dll` | `838,656` | `184B041B0DB0DD8AD5AC28BC92C71DA70A9C965AE41A3C05B99637C02035D933` | `rust-native/target/release/`, `src/main/resources/`, JAR-extracted |
| `libfrankrail_native.so` | `1,014,640` | `518E399C782DF70DFB8AF1892577137A84CA79A4DF4F45B47D2F40AC6CAAC793` | `rust-native/target/linux/`, `src/main/resources/`, JAR-extracted, `hk2` extracted |

- Embedded `fabric.mod.json`: `id = "frankrail-rust-bridge"`, `version = "0.2.0"`, `environment = "*"`.
- Embedded `frankrailrustbridge.mixins.json`: **13 common + 20 client = 33 Mixins**.
- `bench-run/mods/` contains **only** `frankrail-rust-bridge-0.2.0.jar` (zero stale `0.1.x` JARs).

### 4.2 Cross-Platform Rust, ELF/GLIBC, Real-Dataset JNI & Remote Debian 12 Matrix

| Verification Suite | Windows 11 (`OpenJDK 17.0.18`) | WSL2 Debian (`OpenJDK 21.0.11`) | `hk2.leikwanhost.com` (`Debian 12`, `GLIBC 2.36`, `OpenJDK 17.0.20.1`) |
| :--- | :--- | :--- | :--- |
| **`cargo test --release --offline`** | **19/19 PASS**, `0` warnings (`0.28 s`) | **19/19 PASS**, `0` warnings (`0.31 s`) | N/A (binary-only prod host check) |
| **ELF / `ldd` / `objdump` / `nm -D`** | PE32+ x86_64 DLL loaded cleanly | **`MAX GLIBC = GLIBC_2.34 <= 2.36`**, **`42/42` JNI symbols**, `MISSING_DEPS=0` | **`MAX GLIBC = GLIBC_2.34 <= 2.36`**, **`42/42` JNI symbols**, `MISSING_DEPS=0` |
| **JAR Native Load & ABI** | `selfTest=0x46520100`, `abi=0x46520200`, `statsV2=22` | `selfTest=0x46520100`, `abi=0x46520200`, `statsV2=22` | `selfTest=0x46520100`, `abi=0x46520200`, `statsV2=22` |
| **Deterministic Cache Reuse** | `frankrail-native-0.2.0-184b041b0db0dd8a`: **1 dir / 1 file** after 3 runs | `frankrail-native-0.2.0-518e399c782df70d`: **1 dir / 1 file** after 3 runs | `frankrail-native-0.2.0-518e399c782df70d`: **1 dir / 1 file** after 2 runs |
| **`-Dfrankrail.rust=false` & `Darwin/x86_64`** | Clean skip; `Darwin/x86_64 == null` | Clean skip; live `Darwin/x86_64` `ensureLoaded() == false` | Clean skip; `Darwin/x86_64 == null` |
| **`nativeRailSection*` & `nativeFrustum*`** | **PASS** (`12` entries, overflow `-1036`, world==rel mask) | **PASS** (`12` entries, overflow `-1036`, world==rel mask) | **PASS** (all 10 subsystems) |
| **`nativePathfinder*` (Real `jcmbench`)** | **100/100 routes** (`11,909` nodes, `12,468` edges, `1,384` hops, **`10.84 ms`**) | **100/100 routes** (`1,384` hops, **`9.48 ms`**) | Synthetic graph **PASS** |
| **`nativeServerFilterClientsDelta` (64c)** | **100% bit-exact** (`T1=4262, T2=0, T3=9, T4=+594/-612, T5=3852`) | **100% bit-exact** (`T1=4262, T2=0, T3=9, T4=+594/-612, T5=3852`) | **PASS** (`T1=64, T2=0, T3=2`) |
| **`TrackBDiffBenchmark` (`jcmbench`)** | `2000/2000` plat (`1044.6×`/`1695.4×`); `166/166` rails (`<=1.14e-13`); **`4c = 0.0050 ms` (`311.4×`)**, **`64c = 0.0424 ms` (`417.3×`)** (`64/64` exact); `10k` VP (`0.0`); `6,144` mat (`0.0`); PNG `94e12390733ae3b0` (`201.0×`/`259.4×`) | `2000/2000` plat (`1275.8×`/`1493.2×`); `166/166` rails (`<=5.68e-14`); **`4c = 0.0047 ms` (`292.3×`)**, **`64c = 0.0331 ms` (`507.7×`)** (`64/64` exact); `10k` VP (`0.0`); `6,144` mat (`0.0`); PNG `94e12390733ae3b0` (`77.1×`/`82.2×`) | `64c × 2,048r` spatial grid: **`0.82–0.93 µs/tick`** (~`150×` faster than `0.1.1`'s `131.09 µs/tick`); PNG `8,345 B` |
| **Cleanup / Safety** | Isolated temp dir | Isolated `/tmp` dir | **`VERIFIED_REMOVED: /tmp/frankrail-verify-020`**, `0` leftovers in `/tmp`; Multicraft untouched |

Raw logs: [`win_cargo_test.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/win_cargo_test.log), [`linux_cargo_test.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/linux_cargo_test.log), [`linux_elf_audit.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/linux_elf_audit.log), [`win_v2_jni.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/win_v2_jni.log), [`wsl2_v2_jni.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/wsl2_v2_jni.log), [`win_trackb_micro_results.json`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/win_trackb_micro_results.json), [`wsl2_trackb_micro_results.json`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/wsl2_trackb_micro_results.json), [`hk2_debian12_smoke.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/hk2_debian12_smoke.log).

---

## 5. Live Exclusive-GPU Minecraft Fabric 1.20.1 A/B Benchmark (`OFF` vs `0.1.1` vs `0.2.0`)

Four alternating live Fabric 1.20.1 runs (`cert020-off-1 → cert020-on-1 → cert020-off-2 → cert020-on-2`; `OFF` first to give vanilla the cold-laptop advantage) were executed via `bench-run/launch_trackb.py` (`warmup=20.0`, `scale=0.75`, `passes=2`, `1600×900`, render distance `12`, 24 mods, `jcmbench` save with `12,468` rails / `1,306` platforms / `304` routes) on **100% exclusive CPU + RTX 5060 GPU**.

- **Stability & Log Hygiene:** **4/4 exit `0`**; **`0`** `frankrail-rust-bridge` / JNI / FrankRail-Mixin warnings or errors in all 4 logs ([`ab_analysis.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/ab_analysis.log)).
- **Hook Activation Proof:** `OFF-1` and `OFF-2` recorded **`0`** on all 18 hook counters and `[0, ..., 0]` across all 22 `native_stats`. `ON-1` / `ON-2` actively fired every `0.2.0` live subsystem:
  - `be_tickers_skipped_server`: `9,611 / 9,611` | `be_tickers_skipped_client`: `23,619 / 23,619`
  - `vehicle_sim_fast`: `4,414,300 / 4,455,077` | `vehicle_pos_ops`: `6,900,570 / 6,900,064`
  - `client_rail_updates`: **`1,375 / 1,375`** (**`-99.96%`** vs `3.33M` visible pairs in `0.1.1`!)
  - `door_fast_renders`: `2,573,543 / 2,406,858` | `be_frustum_culled`: **`20,514,130 / 19,135,386`**
  - `quad_fast_draws`: `5,791,626 / 5,434,850` | `rail_fast_hits`: `1,781,250 / 1,688,810`
  - `rail_light_invalidations` vs `rail_light_skipped`: `18,803` vs `258,764` (**`93.2%` O(1)-skipped**)
  - `vehicle_budget_builds`: `242 / 165`
  - `native_stats[12..21]` (`on-1`): `[579 reg, 274624 q, 18164 hit, 0, 0, 0, 0, 0, 11031 delta_ticks, 1375 delta_events]`

### 5.1 Side-by-Side Performance Table (2-Run Means; Both `OFF-020` and Prior `OFF-011` Shown for Full Transparency)

| Metric | `OFF-020` *(Vanilla+Sodium, `56.60 / 59.56`)* | `OFF-011` *(Prior Ref)* | `0.1.1 ON` *(Prior Ref)* | **`0.2.0 ON`** *(`99.46 / 106.13`)* | `0.2.0` vs `OFF-020` | `0.2.0` vs `OFF-011` | `0.2.0` vs `0.1.1` |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Overall Client FPS** | `58.08` | `66.59` | `82.07` | **`102.79`** | **`+76.99%`** | **`+54.37%`** | **`+25.25%`** |
| **Overall Frame Time (ms)** | `17.23` | `15.02` | `12.19` | **`9.73`** | **`-43.50%`** | **`-35.22%`** | **`-20.11%`** |
| `shuyuan_fly` FPS | `34.09` | `39.74` | `49.38` | **`65.12`** | **`+91.04%`** | `+63.87%` | **`+31.87%`** |
| `shuyuan_fly` p95 (ms) | `75.56` | `57.34` | `50.56` | **`35.81`** | **`-52.60%`** | `-37.55%` | **`-29.16%`** |
| `shuyuan_fly` p99 (ms)* | `150.10` | `110.64` | `123.72` | **`125.72`** | `-16.24%` | `+13.63%` | `+1.61%` |
| `duhui_fly` FPS | `77.06` | `91.84` | `112.25` | **`135.62`** | **`+76.00%`** | `+47.67%` | **`+20.81%`** |
| `duhui_fly` p95 / p99 (ms) | `25.52 / 33.88` | `20.00 / 26.86` | `15.75 / 22.57` | **`12.67 / 17.38`** | `-50.3% / -48.7%` | `-36.7% / -35.3%` | `-19.6% / -23.0%` |
| `shuyuan_hold` FPS | `54.42` | `64.26` | `74.40` | **`97.25`** | **`+78.70%`** | `+51.34%` | **`+30.71%`** |
| `shuyuan_hold` p95 / p99 (ms) | `27.09 / 37.41` | `21.44 / 30.19` | `18.62 / 25.10` | **`14.66 / 23.48`** | `-45.9% / -37.3%` | `-31.6% / -22.2%` | `-21.3% / -6.5%` |
| `duhui_hold` FPS | `92.15` | `99.12` | `126.93` | **`153.25`** | **`+66.31%`** | `+54.61%` | **`+20.74%`** |
| `duhui_hold` p95 / p99 (ms) | `15.61 / 21.94` | `15.05 / 20.78` | `11.78 / 17.05` | **`9.62 / 13.31`** | `-38.3% / -39.3%` | `-36.1% / -35.9%` | `-18.3% / -21.9%` |
| **MTR `Simulator.tick` mean (µs)** | `2,065.25` | `1,867.01` | `675.84` | **`589.62`** | **`-71.45%` (`3.50×`)** | `-68.42%` | **`-12.76%`** |
| `Simulator.tick` p95 / p99 (µs) | `7,567 / 13,824` | `6,551 / 10,653` | `2,880 / 5,305` | **`2,636 / 4,684`** | `-65.2% / -66.1%` | `-59.8% / -56.0%` | `-8.5% / -11.7%` |
| **Server MSPT mean (ms)** | `7.020` | `5.968` | `5.115` | **`2.847`** | **`-59.45%` (`2.47×`)** | **`-52.30%`** | **`-44.35%`** |
| **Server MSPT p50 (ms)** | `3.226` | `2.990` | `2.714` | **`1.638`** | **`-49.23%`** | `-45.22%` | **`-39.55%`** |
| **Server MSPT p95 (ms)** | `33.696` | `26.780` | `21.701` | **`7.450`** | **`-77.89%` (`4.52×`)** | **`-72.18%`** | **`-65.66%`** |
| **Server MSPT p99 (ms)** | `54.295` | `44.900` | `35.020` | **`15.587`** | **`-71.29%` (`3.48×`)** | **`-65.29%`** | **`-55.50%`** |

*\*Root-cause of `shuyuan_fly` p99 (`110–150 ms`) across ALL three builds:* JFR `jdk.GarbageCollection` events ([`jfr_deep_dive.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/jfr_deep_dive.log)) prove all runs experience periodic `217–385 ms` `G1Old` (`G1 Humongous Allocation`) pauses unrelated to `frankrail-rust-bridge` (`OFF-020-1`: 8 pauses / `2,665.8 ms`; `0.1.1-on-1`: 5 pauses / `1,530.0 ms`; `0.2.0-on-1`: 5 pauses / `1,510.3 ms`). Those same extra G1 humongous pauses + cold `DynamicVehicleModel` rebuilds explain why `OFF-020` (`58.08 FPS`) ran slightly slower than `OFF-011` (`66.59 FPS`); even against the faster `OFF-011`, `0.2.0` still delivers `+54.37%` FPS.

---

## 6. JFR Flamegraph Before/After Hotspot Verification

Direct `jdk.jfr.consumer.RecordingFile` parsing ([`AnalyzeJfr020.java`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/AnalyzeJfr020.java), [`jfr_comparison.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/jfr_comparison.log), [`jfr_deep_dive.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-020/jfr_deep_dive.log)) of `cert020-off-1.jfr`, `cert011-on-1.jfr`, `cert020-on-1.jfr`, and `cert020-on-2.jfr` confirms **every single targeted `0.2.0` hotspot genuinely shrank**:

| Thread & Targeted Hotspot | `cert020-off-1` *(samples / %)* | `cert011-on-1` *(samples / %)* | **`cert020-on-1`** *(samples / %)* | **`cert020-on-2`** *(samples / %)* | Absolute Sample Drop (`on-1` vs `0.1.1` / `OFF`) |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **Server:** Total Active Samples | `454` | `412` | **`214`** | **`216`** | **`-48.1%` vs `0.1.1` / `-52.9%` vs `OFF`** |
| **Server:** `World.tickBlockEntities` *(target `47.4%`)* | `220` (`48.46%`) | `195` (`47.33%`) | **`52` (`24.30%`)** | **`64` (`29.63%`)** | **`-73.3%` vs `0.1.1` / `-76.4%` vs `OFF`** |
| **Render:** Total Active Samples | `1,754` | `1,252` | **`1,084`** | **`985`** | `-13.4%` vs `0.1.1` / `-38.2%` vs `OFF` *(while rendering `+25%`/`+77%` more FPS!)* |
| **Render:** `BlockEntityRenderDispatcher` (`class_824`) | `680` (`38.77%`) | `181` (`14.46%`) | **`81` (`7.47%`)** | **`67` (`6.80%`)** | **`-55.2%` vs `0.1.1` / `-88.1%` vs `OFF`** |
| **Render:** `RenderPSDAPGDoor` *(target `14.8%`)* | `204` (`11.63%`) | `176` (`14.06%`) | **`62` (`5.72%`)** | **`80` (`8.12%`)** | **`-64.8%` vs `0.1.1` / `-69.6%` vs `OFF`** *(remaining mostly `UPPER` APG lights — see **D-02**)* |
| **Render:** `GraphicsHolder.drawTextureInWorld` *(target `7.5%`)* | `75` (`4.28%`) | `90` (`7.19%`) | **`47` (`4.34%`)** | **`39` (`3.96%`)** | **`-47.8%` vs `0.1.1`** (`-56.7%` in `on-2`; `ColorHelper.unpackColor` lambda `45 → 0` = **100% gone**) |
| **Render:** `StoredMatrixTransformations` *(target `7.5%`)* | `54` (`3.08%`) | `91` (`7.27%`) | **`24` (`2.21%`)** | **`17` (`1.73%`)** | **`-73.6%` vs `0.1.1`** (`-81.3%` in `on-2`; self `57 → 10` = `-82.5%`) |
| **Render:** `DefaultRailMeshCache.invalidateLightSection` *(target `2.4%`)* | `31` (`1.77%`) | `29` (`2.32%`) | **`0` (`0.00%`)** | **`0` (`0.00%`)** | **`-100.0%` (ZERO samples in both ON runs)** |
| **Render:** `RenderRouteBase` / `RenderAPGGlass` | `132` (`7.53%`) | `51` (`4.07%`) | **`7` (`0.65%`)** | **`11` (`1.12%`)** | **`-86.3%` vs `0.1.1` / `-94.7%` vs `OFF`** |
| **Render:** `World.tickBlockEntities` (Client) | `131` (`7.47%`) | `131` (`10.46%`) | **`32` (`2.95%`)** | **`47` (`4.77%`)** | **`-75.6%` vs `0.1.1` / `OFF`** |
| **Render:** `RailSectionIndex.register/unregister` | `0` (`0.00%`) | `0` (`0.00%`) | `0` (`0.00%`) | `0` (`0.00%`) | Confirms **D-03** had `0.00%` impact on `OFF` baseline |
| **MTR Sim:** Total `Simulator.tick` Samples | `3,082` | `676` | **`486`** | **`592`** | **`-28.1%` vs `0.1.1` / `-84.2%` vs `OFF`** |
| **MTR Sim:** `Client.update` *(target `38.5%`)* | `74` (`2.40%`) | `259` (`38.31%`) | **`4` (`0.82%`)** | **`3` (`0.51%`)** | **`-98.5%` vs `0.1.1` (`259 → 4` samples)** |
| **MTR Sim:** `Siding.simulateTrain` / `Vehicle.simulate` | `491` / `451` | `338` / `309` | **`192` / `183`** | **`233` / `216`** | **`-43.2%` / `-40.8%` vs `0.1.1`** (`VehicleMixin` win) |
| **MTR Sim:** `ServerSimBridge.recycleOuterMap` *(NEW — **D-01**)* | `0` (`0.00%`) | `0` (`0.00%`) | **`230` (`47.33%`)** | **`282` (`47.64%`)** | **New `0.2.0` hotspot eating ~250–280 µs/tick — #1 priority for `0.2.1`** |

---

## 7. Certification Sign-Off & Actionable `0.2.1` Roadmap

1. **Deployment Clearance:** `frankrail-rust-bridge-0.2.0.jar` is **safe and production-ready** for both Windows clients and Debian 12 Linux (`GLIBC 2.36`, `OpenJDK 17`) dedicated servers — zero critical, visual, simulation-correctness, or stability defects were found.
2. **High-ROI `0.2.1` Patch List (Estimated ~15 lines total):**
   - **Fix D-01** ([`ServerSimBridge.java#L167-L187`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ServerSimBridge.java#L167-L187)): Eliminate the `Object2ObjectAVLTreeMap.values()` traversal in `recycleOuterMap` → projected `Simulator.tick` drops further from **`590 µs` → `~300–330 µs`**.
   - **Fix D-02** ([`DoorBlockEntityMixin.java#L63-L65`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/DoorBlockEntityMixin.java#L63-L65)): Return `false` on `HALF == UPPER` in `frankrail$isActivelyAnimating()` → enables frustum culling on all off-screen upper-half PSD/APG/Lift doors and removes the remaining `ModelAPGDoorLight` Render-thread tail.
   - **Fix D-03** ([`DefaultRailMeshCacheEntryMixin.java#L42-L52`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/mixin/DefaultRailMeshCacheEntryMixin.java#L42-L52)): Guard `RailSectionIndex.register/unregister` (and `WorldRendererFrustumMixin` / `VehicleModelCacheMarkerMixin`) with `FrankRailRustBridge.isEnabled()`.
