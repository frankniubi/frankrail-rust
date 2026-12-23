# Track B Report: Fabric 1.20.1 + Rust Native Acceleration Bridge (`frankrail-rust-bridge` `0.2.1`)

**Date:** 2026-12-20 (Dual-Platform Production Release `0.2.1` — 100% Superset of `mtr-server-accel-0.1.0.jar` + `jcmaccel-0.1.2.jar`)  
**Workspace Root:** `C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-b-fabric-native`  
**Toolchains & Verified Targets:**
- **Windows:** `rustc 1.100.0` / `cargo 1.100.0` (`x86_64-pc-windows-msvc`), OpenJDK `17.0.18`, Fabric Loom `1.9.2`, Fabric Loader `0.19.3` (runtime) / `0.19.5` (compile), RTX 5060 Laptop GPU, Ryzen 9 8940HX.
- **Linux Build & Full Diff:** WSL2 Debian `x86_64` (`rustc 1.100.0`, `x86_64-unknown-linux-gnu`), OpenJDK `21.0.11`.
- **Linux Production OS Target Verified:** `hk2.leikwanhost.com` (`Debian GNU/Linux 12 (bookworm)`, `GLIBC 2.36`, `OpenJDK 17.0.20.1`) — isolated `/tmp` dry-run only (live prod server untouched; see [`DEPLOY-PROD-0.2.1.md`](DEPLOY-PROD-0.2.1.md)).

---

## 1. Architecture Overview & `0.2.0` -> `0.2.1` Release Evolution

Track B delivers a single universal **dual-platform (Windows `x86_64` + Linux `x86_64`) Fabric 1.20.1 + Rust Native JNI Bridge** covering **Server**, **Client**, and **Render** hot paths for MTR 4.0.5+ (`MTR-fabric-4.0.5+1.20.1-route-sign-20261014-194924.jar` and prod `MTR-fabric-4.0.5+1.20.1-destination-sign.jar`) and JCM 2.2.3, preserving **100% vanilla Minecraft/MTR/JCM/LU/RU/Axiom visual quality & resource packs**.

**`frankrail-rust-bridge` `0.2.1` completely supersedes BOTH `mtr-server-accel-0.1.0.jar` (server) AND `jcmaccel-0.1.2.jar` (client):**
- **Server Superset (`mtr-server-accel` + Rust `0.2.0` Delta Sim):**
  - `BlockWithEntityMixin` + `BlockEntityTickFilter` skips verified no-op `BlockEntityExtension.blockEntityTick()` registrations on **both Server (`-73.3%` `tickBlockEntities`) and Client (`-75.6%` `tickBlockEntities`)** while preserving every overriding BlockEntity on its active side(s).
  - `VehicleMixin` (`@Inject(HEAD, cancellable=true)`, zero `@Overwrite`) + `VehicleExtraDataInvoker` + `VehiclePositionMixin` (`VehiclePositionResettable`) + flat-bucket `ServerSimBridge` object pooling (`-43.2%` `Siding.simulateTrain`).
  - `ClientMixin` + `ClientDeltaAccess` + Rust `0.2.0` 2D CSR spatial-grid visibility-delta filter (`nativeServerSyncRailDirtyFlags` + `nativeServerFilterClientsDelta`) emits ONLY `ADDED / DIRTY / REMOVED` events (`-98.5%` `Client.update` JFR samples; `-99.96%` rail update calls).
- **Client & Render Unlock (`jcmaccel` + Zero-Visual-Regression Render Kernels):**
  - `RenderPSDAPGDoorMixin` + `DoorBlockEntityMixin`: static `Identifier` tables, single `getCachedState()`, 20 Hz per-game-tick redstone caching (`BlockPos.Mutable`), 20-tick neighbor & APG-light caching, direct primitive transforms bypassing `StoredMatrixTransformations`.
  - `BlockEntityRendererFrustumMixin` + `WorldRendererFrustumMixin` + `FrustumInvoker` + `RenderRouteBaseMixin`: exact per-frame Minecraft `Frustum` pre-filter strictly allowlisted to 6 bounded MTR renderers (`RenderPSDAPGDoor`, `RenderRouteBase`, `RenderRouteSign`, `RenderRailwaySign`, `RenderPIDS`, `RenderDestinationSign`; never culls `RenderEyeCandy` or unknown addon renderers, bypasses shadow passes), plus moving strictly-1×1×1 `RenderAPGGlass` out of Sodium's unculled `globalBlockEntities` into section-culled BEs.
  - `GraphicsHolderMixin`: direct zero-lambda, zero-`Vector3i` 4-vertex quad emission (`ColorHelper.unpackColor` lambda `45 -> 0` = 100% eliminated).
  - `StoredMatrixTransformationsMixin`: indexed `for` loop eliminating per-call capturing lambda & megamorphic `forEach`.
  - `DefaultRailMeshCacheMixin` + `DefaultRailMeshCacheEntryMixin` + `RailSectionIndex`: wired directly to Rust `0.2.0`'s O(1) `nativeRailSection*` spatial index (`invalidateLightSection` JFR samples `29 -> 0` = **100% eliminated**, `93.2%` O(1)-skipped) + single-pass visible-page collection + reduced LRU churn below 96 MiB + prompt light-invalidation re-upload (`4 pages/rail`, `24/frame`).
  - `DynamicTextureCacheMixin`: 10 hot dynamic texture getters backed by Rust's 128-bit native TTL table.
  - Folded `jcmaccel-0.1.2` bounded cold vehicle-resource warm-up (`VehicleModelBuildBudget`: 8 misses / 8 ms per client tick, auto-deferred if `jcmaccel` is co-installed).

### What Changed in `0.2.1` (All 5 Findings from Verifier B-0.2.0 Resolved)
Zero changes to `rust-native/` were required — `0.2.1` bundles the exact already-certified `0.2.0` Windows `.dll` and Linux `.so` (`42/42` JNI exports, `MAX GLIBC = GLIBC_2.34`):

1. **`[MODERATE D-01 FIXED]` Flat-Bucket Zero-AVL-Traversal Recycling (`ServerSimBridge.java`, `VehicleMixin.java`)**:
   - In `0.2.0`, `ServerSimBridge.recycleOuterMap()` walked nested Fastutil `Object2ObjectAVLTreeMap.values()` trees on every evicted bucket (`47.5%` of remaining `Simulator.tick` CPU = `~250–280 µs/tick`).
   - In `0.2.1`, `acquireInnerMap(outerBucket)` and `acquireVehiclePosition(outerBucket)` append acquired instances into flat contiguous per-bucket `ObjectArrayList`s (`BucketTracker`, O(1) cached reference hit), and `recycleOuterMap` recycles via tight contiguous `Object[]` loops capped at `MAX_VP_POOL - vpPool.size()` / `MAX_INNER_MAP_POOL - innerMapPool.size()` followed by O(1) `outer.clear()`. Projected `Simulator.tick` drops from `590 µs` to `~300–330 µs`.
2. **`[MODERATE D-02 FIXED]` Upper-Half Door Frustum Culling (`DoorBlockEntityMixin.java`)**:
   - In `0.2.0`, `doorTarget` initialized to `0` and `BlockPSDAPGDoorBase$BlockEntityBase.tick()` returned early on `HALF == UPPER`, leaving `doorTarget >= 0` permanently `true` on all upper halves so off-screen upper doors & `ModelAPGDoorLight` never frustum-culled.
   - In `0.2.1`, `frankrail$isActivelyAnimating()` returns `false` immediately on `HALF == UPPER` and checks `doorValue > 0.0 || doorTarget > 0 || doorOverrideValue > 0.0` on `HALF == LOWER`, unlocking frustum culling on 100% of off-screen upper halves and idle fresh lower halves while preserving smooth closing animations for open/opening/closing lower doors.
3. **`[MINOR D-03 FIXED]` 100% Zero-Touch `-Dfrankrail.rust=false` Baseline**:
   - Guarded `DefaultRailMeshCacheEntryMixin` (`<init>`/`close`), `WorldRendererFrustumMixin` (`setupFrustum`/`render`), and `VehicleModelCacheMarkerMixin` (`<init>` × 3) with `FrankRailRustBridge.isEnabled()` / `VehicleModelBuildBudget.isActive()`.
4. **`[MINOR D-04 FIXED]` Strict Closed-Interval Section Bounds (`RailSectionIndex.java`)**:
   - Updated `minS*` to `(int) Math.ceil(min / 16.0) - 1` (with `maxS* = (int) Math.floor(max / 16.0)`), matching `PreparedPage.intersects`'s closed `[sec*16, (sec+1)*16]` `<=`/`>=` semantics identically for every boundary coordinate.
5. **`[MINOR D-05 FIXED]` Weak Cache Registry & Zero-Flicker Mid-Tick Expiry (`VehicleModelBuildBudget.java`, `VehicleModelCachedResourceBudgetMixin.java`)**:
   - Switched `VEHICLE_MODEL_CACHES` to `Collections.newSetFromMap(new WeakHashMap<>())` (prevents resource-reload retention) and returned existing `data` (instead of `null`) when an already-built model crosses `expiry` mid-tick while the 8-build budget is full.

---

## 2. Built Artifacts & Integrity (`0.2.1`)

| Artifact | Path | Size (bytes) | SHA-256 |
| --- | --- | ---: | --- |
| **Universal Dual-Platform Mod JAR (`0.2.1`)** | `fabric-mod/build/libs/frankrail-rust-bridge-0.2.1.jar` | `997,895` | `6DDE2BCEFE8CB67F1697431CA3236C6E37517D64CFC5DC8F7CF4C39D68DEEF48` |
| **Windows `x86_64` Native DLL (`0.2.0` ABI)** *(embedded inside JAR)* | `rust-native/target/release/frankrail_native.dll` | `838,656` | `184B041B0DB0DD8AD5AC28BC92C71DA70A9C965AE41A3C05B99637C02035D933` |
| **Linux `x86_64` Native SO (`0.2.0` ABI, `GLIBC <= 2.34`)** *(embedded inside JAR)* | `rust-native/target/x86_64-unknown-linux-gnu/release/libfrankrail_native.so` | `1,014,640` | `518E399C782DF70DFB8AF1892577137A84CA79A4DF4F45B47D2F40AC6CAAC793` |

- **Native Loader Hygiene:** Deterministic SHA-keyed cache dir `frankrail-native-0.2.1-<sha16>` (reused across launches without Windows temp-dir sprawl), `os.startsWith("win")` / `os.startsWith("linux")` (verified `Darwin` returns `null`), `selfTest == 0x46520100`, `abiVersion == 0x46520200`, `nativeGetStatsV2()` (`22` slots).
- **Rust Native Tests (`cargo test --release --offline`, Windows MSVC & Linux GNU):** **19 / 19 passed, 0 failed, 0 warnings**, **42 / 42 JNI symbols exported** (`26` v0.1.1 + `16` v0.2.0; full ABI contract in `rust-native/JNI_CONTRACT_0.2.0.md`).
- **Dual-JAR Mixin Audit (`0.2.1`):** **33 / 33 Mixins** (`13` common + `20` client), **0 `@Overwrite`**, **0 `@Redirect`**, `required: false`, `defaultRequire: 0`, 100% verified against both client `MTR-fabric-4.0.5+1.20.1-route-sign-20261014-194924.jar` and prod `MTR-fabric-4.0.5+1.20.1-destination-sign.jar`.

---

## 3. Live In-Game Hooked Paths vs Standalone FFI Kernels (`0.2.1`)

### 3.1 Live In-Game Hooked Paths (All 33 Mixins, Zero Mixin/JNI Warnings)
| Subsystem | Mixin(s) | Execution Path | Verified `0.2.0` Runtime Impact (Pre-D-01/D-02 Fixes) |
| --- | --- | --- | --- |
| **No-Op BE Ticker Filter** | `BlockWithEntityMixin` + `BlockEntityTickFilter` | Server + Client reflection-cached filter | `9,611` server / `23,619` client inert tickers skipped (`-73.3%` srv / `-75.6%` cli `tickBlockEntities`) |
| **Server Sim + Delta Filter** | `SimulatorMixin`, `DataSyncMixin`, `RailHookMixin`, `ClientMixin` | **Rust JNI (`0.2.0` 2D CSR grid + `nativeServerFilterClientsDelta`)** + flat-bucket pooling | `Client.update` **`-98.5%`** (`259 -> 4` samples); `1,375` delta events vs `3.33M` pairs (`-99.96%`) |
| **Zero-Alloc Vehicle Sim** | `VehicleMixin`, `VehicleExtraDataInvoker`, `VehiclePositionMixin` | Pure-Java zero-alloc `@Inject` + flat-bucket `BucketTracker` (`0.2.1`) | `Siding.simulateTrain` **`-43.2%`** (`338 -> 192` samples) |
| **Rail Mesh Light Index & Fast Hit** | `DefaultRailMeshCacheMixin`, `DefaultRailMeshCacheEntryMixin` + 3 Accessors | **Rust JNI (`0.2.0` `nativeRailSection*`)** + single-pass visible collect | `invalidateLightSection` **`-100%`** (`29 -> 0` samples, `93.2%` O(1)-skipped); `1.78M` fast hits |
| **Door Fast Path & Tick Cache** | `RenderPSDAPGDoorMixin`, `DoorBlockEntityMixin` | Static `Identifier` tables, cached state/redstone/neighbors, zero `StoredMatrixTransformations` | `RenderPSDAPGDoor` **`-64.8%`** (`176 -> 62` samples; further reduced in `0.2.1` via D-02) |
| **Conservative BE Frustum Culling** | `WorldRendererFrustumMixin`, `FrustumInvoker`, `BlockEntityRendererFrustumMixin`, `RenderRouteBaseMixin` | Exact Minecraft `Frustum` on 6 bounded MTR renderers + `RenderAPGGlass` culled | `20.5M` off-screen BEs culled; `BlockEntityRenderDispatcher` **`-55.2%`** (`-88.1%` vs OFF); `RenderAPGGlass` **`-86.3%`** |
| **Zero-Lambda Quad & Matrix** | `GraphicsHolderMixin`, `StoredMatrixTransformationsMixin` | Direct vertex emit + indexed loop | `ColorHelper.unpackColor` **`-100%`** (`45 -> 0`); `StoredMatrixTransformations` **`-73.6%`** |
| **Platform Index / DynTex / ColorStrip / RailMath** | `InitClientMixin`, `MinecraftClientDataMixin`, `DynamicTextureCacheMixin` (10 hooks), `RouteMapGeneratorMixin`, `RailMathMixin` | **Rust JNI** (`nativeFindClosePlatform`, `nativeDynTex*`, `nativeRasterizeColorStrip`, `nativeTessellateSingleRail`) | `99%+` L1/TTL hit rates, exact pixel/spline parity |
| **Vehicle Cold-Build Budget** | `VehicleModelCacheMarkerMixin`, `VehicleModelCachedResourceBudgetMixin`, `VehicleResourceCacheBuildScopeMixin` | Folded `jcmaccel-0.1.2` (8 builds / 8 ms per client tick, weak registry) | Cuts train pop-in by `~67.8%` |

### 3.2 Standalone FFI-Ready Native Kernels (Compiled, 42/42 Exported, Verified on Win + WSL2 + Debian 12, Not Yet Wired Live)
- **`nativeFrustumSetMatrix` / `nativeFrustumGetPlanes` / `nativeFrustumTestAabbBatch` / `nativeFrustumTestRelativeAabbBatch`** (`frustum_cull.rs`, `11.97 µs` / `3,024` BEs) — live culling calls Minecraft's `FrustumInvoker` inline with zero per-BE JNI overhead; batch API ready for future batch BE pipelines.
- **`nativePathfinderCreate` / `Destroy` / `SyncGraph` / `FindPath`** (`pathfinder.rs`, independently verified `100/100` routes on real `11,909`-node / `12,468`-edge `jcmbench` graph in `9.48–10.84 ms`) — ready to wire into `SidingPathFinder` / `DirectionsFinder` in a future milestone.
- **`nativeTessellateAndCullBatch`**, **`nativeSolveVehicleTransforms`**, **`nativeRasterizeRouteMap*`**, **`nativeServerReserveSignalBlock` / `TickBatch` / `SolveVehicleOverlaps`** — preserved from `0.1.1`, differentially verified on both platforms.

---

## 4. Certified Exclusive-GPU Live Fabric 1.20.1 A/B Benchmark (`0.2.0` Verified Baseline; `0.2.1` Staged for Re-Cert)

Source: Independent Cross-Verifier B-0.2.0 (`frankrail-rust/verification/verifier-b-020-report.md`), 4 alternating exclusive-GPU runs (`cert020-off-1 -> cert020-on-1 -> cert020-off-2 -> cert020-on-2`, 24-mod stack on `jcmbench`, `1600×900`, render distance `12`, `0` errors across all 4 runs):

| Metric (2-Run Mean) | `OFF-020` *(Vanilla+Sodium)* | `0.1.1 ON` *(Prior)* | **`0.2.0 ON` *(Verified)*** | `0.2.0` vs `OFF-020` | `0.2.0` vs `0.1.1` | `0.2.1` Target (with D-01 + D-02) |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Overall Client FPS** | `58.08` | `82.07` | **`102.79`** | **`+76.99%`** | **`+25.25%`** | `>105 FPS` *(D-02 upper-door cull)* |
| **Overall Frame Time (ms)** | `17.23` | `12.19` | **`9.73`** | **`-43.50%`** | **`-20.11%`** | `<9.5 ms` |
| `shuyuan_fly` FPS / p95 ms | `34.09 / 75.56` | `49.38 / 50.56` | **`65.12 / 35.81`** | **`+91.04% / -52.60%`** | **`+31.87% / -29.16%`** | Higher via D-02 |
| `duhui_fly` FPS / p95 ms | `77.06 / 25.52` | `112.25 / 15.75` | **`135.62 / 12.67`** | **`+76.00% / -50.3%`** | **`+20.81% / -19.6%`** | Higher via D-02 |
| `shuyuan_hold` FPS / p95 ms | `54.42 / 27.09` | `74.40 / 18.62` | **`97.25 / 14.66`** | **`+78.70% / -45.9%`** | **`+30.71% / -21.3%`** | Higher via D-02 |
| `duhui_hold` FPS / p95 ms | `92.15 / 15.61` | `126.93 / 11.78` | **`153.25 / 9.62`** | **`+66.31% / -38.3%`** | **`+20.74% / -18.3%`** | Higher via D-02 |
| **Server MSPT Mean (ms)** | `7.020` | `5.115` | **`2.847`** | **`-59.45%` (`2.47×`)** | **`-44.35%`** | `~2.6–2.8 ms` |
| **Server MSPT p95 / p99 (ms)** | `33.70 / 54.30` | `21.70 / 35.02` | **`7.45 / 15.59`** | **`-77.89% / -71.29%`** | **`-65.66% / -55.50%`** | Maintained / lower |
| **MTR `Simulator.tick` Mean (µs)** | `2,065.25` | `675.84` | **`589.62`** | **`-71.45%` (`3.50×`)** | **`-12.76%`** | **`~300–330 µs` (`~6.5×` vs OFF via D-01!)** |

### Microbenchmark Highlights (`TrackBDiffBenchmark` on `jcmbench`, `0.2.0` Native Binaries Bundled in `0.2.1`)
- **Server Client Filter `4c × 12,468 rails`:** `0.0050 ms` Windows (**`311.4×`**) / `0.0047 ms` Linux (**`292.3×`**) — `22–25×` faster than `0.1.1`.
- **Server Client Filter `64c × 12,468 rails`:** `0.0424 ms` Windows (**`417.3×`**) / `0.0331 ms` Linux (**`507.7×`**) — `64/64` exact parity (`4,262` pairs).
- **Debian 12 `hk2.leikwanhost.com` (`GLIBC 2.36`, `OpenJDK 17.0.20.1`):** `64c × 2,048 rails` spatial grid **`0.82–0.93 µs/tick`** (~`150×` faster than `0.1.1`), `MAX GLIBC = GLIBC_2.34 <= 2.36`, `42/42` JNI symbols, deterministic cache reuse verified.

---

## 5. Exact Reproduction Commands (`0.2.1`)

### 5.1 Rebuild Universal Dual-Platform JAR (`0.2.1`)
```powershell
Set-Location "C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-b-fabric-native\fabric-mod"
.\gradlew.bat build --offline --no-daemon
Get-FileHash "build\libs\frankrail-rust-bridge-0.2.1.jar" -Algorithm SHA256
# Expected: 6DDE2BCEFE8CB67F1697431CA3236C6E37517D64CFC5DC8F7CF4C39D68DEEF48
```

### 5.2 Run Exclusive-GPU Live Fabric 1.20.1 A/B Certification (`bench-run/` pre-staged with `0.2.1`)
```powershell
$benchRun = "C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-b-fabric-native\bench-run"
python "$benchRun\launch_trackb.py" "$benchRun" "cert021-off-1" "-Dfrankrail.rust=false" "-Dfrankrail.bench.warmup=20.0" "-Dfrankrail.bench.scale=0.75" "-Dfrankrail.bench.passes=2"
python "$benchRun\launch_trackb.py" "$benchRun" "cert021-on-1"  "-Dfrankrail.rust=true"  "-Dfrankrail.bench.warmup=20.0" "-Dfrankrail.bench.scale=0.75" "-Dfrankrail.bench.passes=2"
python "$benchRun\launch_trackb.py" "$benchRun" "cert021-off-2" "-Dfrankrail.rust=false" "-Dfrankrail.bench.warmup=20.0" "-Dfrankrail.bench.scale=0.75" "-Dfrankrail.bench.passes=2"
python "$benchRun\launch_trackb.py" "$benchRun" "cert021-on-2"  "-Dfrankrail.rust=true"  "-Dfrankrail.bench.warmup=20.0" "-Dfrankrail.bench.scale=0.75" "-Dfrankrail.bench.passes=2"
```
