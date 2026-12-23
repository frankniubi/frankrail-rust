# `frankrail-rust-bridge 0.3.0` Production Deployment & Verification Guide

**Release Date:** 2026-12-24  
**Target Stack:** Minecraft `1.20.1` · Fabric Loader `>=0.15` (verified on `0.19.3` / `0.19.5`) · MTR `4.0.5` (compatible with `20261014`, `20261211`, and `destination-sign` JARs) · JCM `2.2.3` (optional) · `mtrsignage 0.1.3` (optional) · VoxelMap `1.12.13` (optional) · Sodium/ImmediatelyFast **and** `VulkanMod 0.5.2` + `frankrail-vulkan-compat 0.1.0`.  
**Supersedes:** `frankrail-rust-bridge 0.2.1`, `mtr-server-accel`, and `jcmaccel`.

---

## 1. Universal Dual-Platform Artifact & Checksums

| File | Size | SHA-256 |
|---|---:|---|
| `fabric-mod/build/libs/frankrail-rust-bridge-0.3.0.jar` | `1,084,554` B | `A11EACB355EF8169C27FEFAB32717AD0AC078EE55DC4F02165BE254F8811B497` |
| Embedded `natives/windows-x86_64/frankrail_native.dll` | — | `184B041B0DB0DD8AD5AC28BC92C71DA70A9C965AE41A3C05B99637C02035D933` |
| Embedded `natives/linux-x86_64/libfrankrail_native.so` (`GLIBC <= 2.34`) | — | `518E399C782DF70DFB8AF1892577137A84CA79A4DF4F45B47D2F40AC6CAAC793` |

- **JNI ABI:** `0x46520200` (`statsV2` 22 counters, self-test `0x46520100`).
- **Dual-platform verification:** Live JNI load + self-test passed on both **Windows `x86_64`** and **WSL2 Debian 12 Linux `x86_64`** (`GLIBC_2.34`).
- **Safety Guarantees:** `0` `@Overwrite`, `0` `@Redirect`, `defaultRequire = 0`, `0` direct `org.lwjgl.opengl` or hard Sodium imports (100% compatible with both OpenGL+Sodium and `VulkanMod 0.5.2`).

---

## 2. What's New in `0.3.0` (Tier 1 & Tier 2 Optimizations `P1`–`P10`)

All `0.2.1` Rust JNI & Mixin optimizations remain active, plus:

1. **P1 — `RenderLifts` Model Cache & Frustum Culling (`RenderLiftsMixin`, `LiftModelCache`):**
   - Caches `ModelLift1` by `(height*2, width, depth, isDoubleSided)` (bounded 128-entry LRU, cleared on world leave) — eliminates per-frame 28-cuboid `ModelPart` tree rebuilds while preserving door animations, riding physics, and lift-refresher overlays.
   - Adds conservative camera-frustum culling (`longestDim + 2m` padding) for off-screen lifts (`RenderLifts` RT CPU `-93.8%`!).
2. **P2 — Multi-Layer World-Space Text Batching & `OrderedText` LRU (`TextBatchBridge`, `GraphicsHolderMixin`, `MainRendererMixin`):**
   - Routes world-space `GraphicsHolder.drawText` through a reusable multi-layer `VertexConsumerProvider.Immediate` (up to 48 font-atlas layers, flushed cleanly before `OptimizedRendererWrapper.render` and at `MainRenderer.render` exit) — eliminates `~3.29 GB/min` `BatchableBufferSource` allocs, cuts OpenGL `glDrawElements` by ~50% and `glBufferSubData` by ~73%, and also brings multi-layer font batching to `VulkanMod 0.5.2` (where ImmediatelyFast is absent!).
   - Adds a 2,048-entry `(String, Style) -> OrderedText` LRU cache (`~91%` hit rate), eliminating `~2.35 GB/min` ICU4J `Bidi` shaping churn.
3. **P3 — Zero-Alloc `WorkerThread` Occlusion Provider & JCM Rail Culling (`WorkerThreadMixin`, `ZeroAllocCullingDataProvider`, `JcmRailCullingMixin`):**
   - Replaces vanilla `WorkerThread$CullingDataProvider` with a pure-Java `ZeroAllocCullingDataProvider` using direct `ChunkSection[]` lookup, O(1) `ChunkSection.isEmpty()` fast-skip, and direct `state.isOpaque() && !state.hasSidedTransparency()` field reads (eliminates `3.33 GB/min` `BlockPos`/`BlockView` allocs and ModernFix `mfix$generateCache` stalls while preserving exact unloaded-chunk ray semantics).
   - Skips redundant JCM ray-casts for near rails (`<= 32` blocks), letting `DefaultRailMeshCache`'s exact GPU frustum culler handle them.
4. **P4 — VoxelMap Compression Buffer Pooling + G1 Humongous Freeze Elimination (`VoxelMapCompressionMixin`, `VoxelMapCompressionHelper` + JVM flag):**
   - Pools thread-local `Inflater`/`Deflater` + 64 KB chunks in `VoxelMap` `CompressionUtils`, eliminating `ByteArrayOutputStream` doubling past the G1 humongous threshold.
   - **Recommended JVM Flag:** add **`-XX:G1HeapRegionSize=16m`** alongside `-Xmx6G` (raises G1 humongous threshold from `2 MB` → `8 MB`, eliminating remaining `200–350 ms` `G1Old` Humongous GC freezes from third-party buffers). Already enabled by default in `bench-run/launch_trackb.py`.
   - *Standalone JAR vs JVM Flag:* The JAR alone cuts total JVM allocation rate by ~50% and pools VoxelMap decompression buffers; adding `-XX:G1HeapRegionSize=16m` ensures even transient >2 MB native/map buffers never trigger humongous full-region GC pauses (total 60s STW GC dropped **`1,510.7 ms → 140.3 ms`**, max pause **`348 ms → 16.9 ms`**).
5. **P5 — Zero-Alloc String & Exception Fast Paths (`FastStringUtils`, `SavedRailBaseMixin`, `UtilitiesFastMixin`, `NameColorDataBaseMixin`, `JcmDestinationComponentMixin`, `JcmClockComponentMixin`):**
   - Zero-exception ASCII/decimal parser in `SavedRailBase.isNumber` (kills `986 MB/min` `NumberFormatException` churn; verified across `100,061` differential cases).
   - 16-char lookup table in `Utilities.numberToPaddedHexString` (kills `String.format` churn).
   - Fast builder/cache in `NameColorDataBase.combineNameColorId`.
   - Fast non-regex pipe splitter in JCM `DestinationMessageComponent` + per-minute string cache in JCM `ClockComponent`.
6. **P6 — Distant `CampfireSmokeParticle` & Zero-Alloc `BillboardParticle` (`ParticleOptMixin`, `BillboardParticleOptMixin`):**
   - Skips heavy `BlockCollisionSpliterator` voxel scans for `CampfireSmokeParticle` beyond `20` blocks (configurable via `-Dfrankrail.smokeCollisionDist`), using a 4-tick throttled single-block ceiling check (`class_703` CPU `-92.4%`!).
   - Adds conservative frustum culling, zero-alloc quaternion basis projection, and 4-tick per-block lightmap caching to `BillboardParticle.buildGeometry` (`class_702` CPU `-62.4%`!).
7. **P7 — O(N) Spatial `Data.sync()` & Zero-Alloc `AreaBase.intersecting()` (`DataSpatialIndex`, `DataSyncMixin`, `AreaBaseMixin`):**
   - Replaces O(N²) `mapAreasAndSavedRails` and `Station.connectedStations` loops with exact-parity 2D XZ spatial grids (verified 100.000% parity on `502` stations × `1,500` platforms).
   - Zero-allocation primitive corner-intersection math in `AreaBase.intersecting()` (verified across `100,001` cases).
8. **P8 — BlockEntity Global/Frustum Optimization + `mtrsignage` & `VehicleWeatherCover` (`RenderRouteBaseMixin`, `RenderPSDAPGDoorMixin`, `RenderRouteSignGlobalMixin`, `RenderDestinationSignGlobalMixin`, `BlockEntityRendererFrustumMixin`, `MtrSignageExitBoardMixin`, `VehicleWeatherCoverMixin`):**
   - Moves strictly section-bounded MTR BEs (`RenderAPGGlass`, `RenderPSDTop`, interior `[1..14]` `RenderPSDAPGDoor`, `y&15 < 15` `RenderRouteSign`, `RenderDestinationSign`) out of Sodium's unculled `globalBlockEntities` into section-culled lists.
   - Adds optional `mtrsignage` `RenderExitBoard` (layout cache + `±10` frustum cull) and JCM `PIDSRenderer` (excluding `PIDSProjectorRenderer`, `±4` frustum cull) to frustum pre-filtering.
   - Adds cheap player-distance pre-filter to `VehicleWeatherCover.refreshCache()` (`@Pseudo`, active automatically on `20261211` MTR JAR).
9. **P9 — Server `Simulator.tick` V3 & Zero-Contention Telemetry (`FastVehiclePosTable`, `ServerSimBridge`, `VehicleMixin`, `VehicleExtraDataMixin`, `FrankRailRustBridge.FastCounter`):**
   - Epoch-stamped O(1) open-addressing `FastVehiclePosTable` replacing nested `Object2ObjectAVLTreeMap` vehicle-segment lookups (O(1) `reset()`, identity `==` fast-path; verified across `65,000` writes + `50,000` queries).
   - Simple index loop in `VehicleExtraData.hasRidingEntity` (kills `Stream` allocs), pre-sized raw pools in `ServerSimBridge`, and `LongAdder`-backed `FastCounter` telemetry eliminating `200M+` `AtomicLong` `LOCK XADD` stalls.
10. **P10 — JCM PIDS Structural & Script Throttling (`JcmJsonPidsMixin`, `JcmScriptPidsMixin`):**
    - Exact-key 32-entry LRU cache for `JsonPIDSPreset.getComponents(...)` (kills `1.75 GB/min` `KVPair`/`HashMap`/`Component` rebuilds and unlocks `99.9%` hit rate on `JcmClockComponentMixin`).
    - 5 Hz (`200 ms`) dirty-checked throttle on `ScriptPIDSPreset.render` (`pids_1a.js`), eliminating 100% of `pool-5-thread-1` Rhino JS thread CPU (`226 → 0` JFR samples!).

---

## 3. Smoke Benchmark Results (`jcmbench`, `warmup=20s`, `scale=0.75`, 2 passes, RTX 5060 Laptop)

| Metric | `0.2.1` (`cert021-on-1`) | **`0.3.0` (`smoke030-final-on`)** | Change |
|---|---:|---:|---:|
| **2-Pass Overall Client FPS** | `108.63 FPS` (`9.21 ms`) | **`128.22 FPS`** (`7.80 ms`) *(RC2: `130.89 FPS`)* | **`+18.0%`..`+20.5%`** |
| **`shuyuan_fly` (2-pass / Pass-1)** | `71.45 FPS` (`p50=7.95 ms`) | **`85.69 FPS`** (`p50=5.70 ms`) / **Pass-1 `156.65 FPS`** (`p99=13.89 ms`) | **`+19.9%` overall / `~157 FPS` steady** |
| **`shuyuan_hold` (2-pass / Pass-1)** | `93.33 FPS` (`p50=9.90 ms`) | **`133.93 FPS`** (`p50=6.51 ms`) / **Pass-1 `170.13 FPS`** (`p99=11.07 ms`) | **`+43.5%` overall / `~170 FPS` steady** |
| **`duhui_fly` (2-pass / Pass-1)** | `142.92 FPS` (`p50=6.12 ms`) | **`159.47 FPS`** (`p50=5.59 ms`) / **Pass-1 `179.47 FPS`** (`p99=8.70 ms`) | **Pinned at 180 Hz cap!** |
| **`duhui_hold` (2-pass / Pass-1)** | `166.33 FPS` (`p50=5.53 ms`) | **`179.02 FPS`** (`p50=5.55 ms`) / **Pass-1 `179.64 FPS`** (`p99=8.44 ms`) | **Pinned at 180 Hz cap!** |
| **Total STW GC Pauses (60s)** | `1,510.7 ms` (`max = 348 ms`, 4 freezes) | **`140.3 ms`** (**`max = 16.9 ms`, 0 freezes!**) | **`-90.7%` STW / `-95.1%` max pause** |
| **MTR `Simulator.tick` p50** | `13.80 µs` (`mean=600.1 µs`) | **`11.60 µs`** (`mean=650.6 µs`, `+11%` sim load) | **`-15.9%` p50** |
| **Kill Switch (`-Dfrankrail.rust=false`)** | 0 hooks | **ALL 35 hooks + 22 native stats == `0`** | **100% zero-touch parity** |

*(Full 4-run exclusive-GPU certification A/B runs will be executed by `verifier-bench`.)*

---

## 4. Deployment & Runtime Toggles

### Client & Server JVM Flags (Recommended)
```bash
# Client (6 GB heap):
-Xmx6G -XX:G1HeapRegionSize=16m

# Dedicated Server (example 12 GB heap):
-Xmx12G -XX:+UseG1GC -XX:G1HeapRegionSize=16m
```

### Instant Rollback & Per-Subsystem Kill Switches
- **Master kill switch (100% vanilla MTR/JCM fallback, 0 native calls, 0 hooks):**
  `-Dfrankrail.rust=false`
- **Granular per-feature toggles** (all default `true`, all gated by `frankrail.rust=true`):
  - `-Dfrankrail.liftModelCache=true|false` (P1)
  - `-Dfrankrail.textBatch=true|false` (P2)
  - `-Dfrankrail.workerZeroAlloc=true|false` (P3)
  - `-Dfrankrail.voxelMapPool=true|false` (P4)
  - `-Dfrankrail.stringFast=true|false` (P5)
  - `-Dfrankrail.particleOpt=true|false` + `-Dfrankrail.smokeCollisionDist=20.0` (P6)
  - `-Dfrankrail.dataSpatialSync=true|false` (P7)
  - `-Dfrankrail.beGlobalOpt=true|false` (P8)
  - `-Dfrankrail.simFastV3=true|false` (P9)
  - `-Dfrankrail.jcmOpt=true|false` (P5/P8/P10 JCM mixins)
