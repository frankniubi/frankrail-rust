# FrankRail Track B Native Engine — `0.2.0` JNI Contract & Build Manifest

**Package:** `frankrail_native` `0.2.0` (`C:\Users\frankniubi\Downloads\mtr-optimize\frankrail-rust\track-b-fabric-native\rust-native`)  
**Java Bridge Class:** `ai.frankrail.rustbridge.NativeBridge`  
**Backward Compatibility:** **100% backward-compatible with `0.1.1`** — all **26** existing `0.1.1` JNI entrypoints, struct ABI layouts (`RailMathDesc=120B`, `BatchRailInput=168B`, `PackedRailVertex=36B`, `CarriageInput=72B`, `RouteMapSpec=40B`), `nativeSelfTest() == 0x46520100`, and `nativeGetStats()` (12 slots) are preserved unchanged.

---

## 1. Built Native Artifacts & Integrity (`0.2.0`)

| Platform | Artifact Path | Size (bytes) | SHA-256 | Exported JNI Symbols | GLIBC / ABI |
| --- | --- | ---: | --- | ---: | --- |
| **Windows `x86_64`** (`x86_64-pc-windows-msvc`) | `rust-native/target/release/frankrail_native.dll` | `838,656` | `184B041B0DB0DD8AD5AC28BC92C71DA70A9C965AE41A3C05B99637C02035D933` | **42** (`26` v0.1.1 + `16` v0.2.0) | MSVC x64 |
| **Linux `x86_64`** (`x86_64-unknown-linux-gnu`) | `rust-native/target/x86_64-unknown-linux-gnu/release/libfrankrail_native.so` | `1,014,640` | `518E399C782DF70DFB8AF1892577137A84CA79A4DF4F45B47D2F40AC6CAAC793` | **42** (`26` v0.1.1 + `16` v0.2.0) | **`MAX GLIBC = GLIBC_2.34`** (`<= GLIBC_2.36` Debian 12 bookworm) |

Verified GLIBC versions from `objdump -T libfrankrail_native.so`:
`GLIBC_2.2.5`, `GLIBC_2.3`, `GLIBC_2.3.4`, `GLIBC_2.14`, `GLIBC_2.16`, `GLIBC_2.18`, `GLIBC_2.27`, `GLIBC_2.28`, `GLIBC_2.30`, `GLIBC_2.32`, `GLIBC_2.33`, `GLIBC_2.34`.

---

## 2. Shared Overflow Encoding Convention (`OVERFLOW_OFFSET = 1024`)

All variable-length query kernels in `0.1.1` + `0.2.0` share the exact same unambiguous overflow convention already exposed by `NativeBridge.SERVER_FILTER_OVERFLOW_OFFSET = 1024`:
- **Success:** return value `>= 0` (exact count written).
- **Buffer Overflow:** return value `<= -1025` (strictly `< -1024` and `!= Integer.MIN_VALUE`), encoding `-(1024 + requiredCount)`.
  - Detect with `ret < -1024 && ret != Integer.MIN_VALUE` (i.e. `NativeBridge.isServerFilterOverflow(ret)`).
  - Decode required capacity with `(-ret) - 1024` (i.e. `NativeBridge.decodeServerFilterOverflowPairs(ret)`).
- **Non-Overflow JNI / Domain Error:** return value in `[-99, -1]` (e.g., `-1` not found / bad arg 1, `-2` bad arg 2, `-3` bad arg 3 / copy error, `-10` unknown handle/simId, `-99` Rust panic caught). These NEVER collide with overflow codes and MUST NOT trigger buffer resizing.

Applies identically to:
- `nativeServerFilterClientsAll`
- `nativeServerFilterClientsDelta`
- `nativeRailSectionQuery`
- `nativePathfinderFindPath`

---

## 3. Copy-Pasteable `NativeBridge.java` Declarations (16 New `0.2.0` Methods)

```java
// ---- 0.2.0 Constants ----
public static final int ABI_VERSION_0_2_0 = 0x4652_0200;
public static final byte PF_EDGE_ONE_WAY = 1;
public static final byte PF_EDGE_CAN_TURN_BACK = 2;
public static final int SERVER_DELTA_OP_ADDED = 0;
public static final int SERVER_DELTA_OP_DIRTY = 1;
public static final int SERVER_DELTA_OP_REMOVED = 2;

// ---- 0. Extended ABI Version & Telemetry ----
public static native int nativeGetAbiVersion();
public static native long[] nativeGetStatsV2();

// ---- 7. O(1) Light-Section Invalidation Index (DefaultRailMeshCache) ----
public static native void nativeRailSectionRegister(
        int id, int minSecX, int minSecY, int minSecZ,
        int maxSecX, int maxSecY, int maxSecZ
);
public static native void nativeRailSectionUnregister(int id);
public static native void nativeRailSectionClear();
public static native int nativeRailSectionQuery(int secX, int secY, int secZ, int[] outIds);

// ---- 8. 6-Plane Gribb-Hartmann Camera Frustum + Distance Culler ----
public static native void nativeFrustumSetMatrix(
        float[] m, double camX, double camY, double camZ, double maxDistSq
);
public static native int nativeFrustumTestAabbBatch(float[] aabbs, int count, byte[] outMask);
public static native void nativeFrustumGetPlanes(float[] outPlanes24);
public static native int nativeFrustumTestRelativeAabbBatch(float[] relAabbs, int count, byte[] outMask);

// ---- 9. Dense-ID Directed Rail-Graph Dijkstra Pathfinder ----
public static native long nativePathfinderCreate();
public static native void nativePathfinderDestroy(long handle);
public static native int nativePathfinderSyncGraph(
        long handle,
        long[] nodeX, long[] nodeY, long[] nodeZ,
        int[] edgeFrom, int[] edgeTo, int[] edgeFromAngle, int[] edgeToAngle,
        double[] edgeLen, double[] edgeSpeed, byte[] edgeOneWay
);
public static native int nativePathfinderFindPath(
        long handle,
        int startNode, int startAngle,
        int endNode, int endAngle,
        boolean allowTurnback,
        int[] outEdgeIndices
);

// ---- 10. Server-Side Rail Dirty Flags & Visibility Delta Tracking ----
public static native int nativeServerSyncRailDirtyFlags(long simId, int railCount, byte[] dirtyFlags);
public static native int nativeServerFilterClientsDelta(
        long simId, int clientCount, long[] clientIds,
        ByteBuffer clientsBuf, ByteBuffer outEventsBuf
);
```

---

## 4. Detailed Subsystem Contracts

### 4.0 Health / ABI Version / Telemetry (`lib.rs`)
- `nativeSelfTest() -> int`: Still returns **`0x46520100`** (`MAGIC_OK`) for `0.1.x` compatibility; additionally runs zero-side-effect local smoke checks on `RailSectionIndex` (`-3`), `FrustumState` (`-4`), and `PathfinderGraph` (`-5`/`-6`).
- `nativeGetAbiVersion() -> int`: Returns **`0x46520200`** (`"FR\x02\x00"`).
- `nativeGetStats() -> long[12]`: Unchanged `0.1.1` layout.
- `nativeGetStatsV2() -> long[22]`:
  - `[0..11]`: Identical to `nativeGetStats()`.
  - `[12]`: `STAT_RAIL_SECTION_REGISTERS`
  - `[13]`: `STAT_RAIL_SECTION_QUERIES`
  - `[14]`: `STAT_RAIL_SECTION_HITS`
  - `[15]`: `STAT_FRUSTUM_UPDATES`
  - `[16]`: `STAT_FRUSTUM_TESTED`
  - `[17]`: `STAT_FRUSTUM_CULLED`
  - `[18]`: `STAT_PF_QUERIES`
  - `[19]`: `STAT_PF_FOUND`
  - `[20]`: `STAT_SERVER_DELTA_TICKS`
  - `[21]`: `STAT_SERVER_DELTA_EVENTS`

---

### 4.1 `rail_section_index.rs` — O(1) Light-Section Invalidation Index
Eliminates linear O(all cached rails) scans in `DefaultRailMeshCache.invalidateLightSection` -> `invalidateBounds`.

- **`nativeRailSectionRegister(id, minSecX, minSecY, minSecZ, maxSecX, maxSecY, maxSecZ)`**
  - Registers rail entry `id` across every inclusive chunk section `(sx, sy, sz)` in `[min..=max]`.
  - Unsorted min/max coordinates are normalized automatically.
  - Re-registering an existing `id` with identical bounds is an O(1) no-op; re-registering with changed bounds cleanly removes old section memberships first (zero stale entries, zero duplicates).
  - Defensive span guard ignores pathological `> 262,144`-section boxes without OOM.
  - Inline 6-ID compact bucket storage (`CompactIdList`) avoids heap allocations for 95%+ of chunk sections.
- **`nativeRailSectionUnregister(id)`**: Removes `id` from all its previously covered sections and prunes empty buckets.
- **`nativeRailSectionClear()`**: Clears all entries and buckets while retaining hash table capacity.
- **`nativeRailSectionQuery(secX, secY, secZ, outIds) -> int`**
  - **Zero heap allocations** on hot queries (reads `&[i32]` slice directly into `SetIntArrayRegion`).
  - Returns:
    - `0`: section has no rails (fast O(1) miss, 0 copies).
    - `> 0`: exact count of affected rail IDs written into `outIds[0..ret]`.
    - `-(1024 + needed)` (`<= -1025`): `outIds.length < needed` — caller should grow `outIds` to `>= needed` and retry.
    - `-1`: `outIds == null`; `-2`: JNI array error; `-99`: panic.

---

### 4.2 `frustum_cull.rs` — 6-Plane Gribb-Hartmann Camera Frustum + Distance Culler
Targets `RenderPSDAPGDoor` + `SodiumWorldRenderer.renderGlobalBlockEntities` (`15–20%` Render Thread leaf).

- **Coordinate Space Convention (Matches Minecraft 1.20.1 `LevelRenderer` / `Frustum`):**
  - `m` is a **16-float column-major** `proj * modelView` matrix (`Matrix4f.get(float[16])`) in **camera-relative space** (i.e., `new Matrix4f(projectionMatrix).mul(poseStack.last().pose())`, with camera at origin `(0, 0, 0)`).
  - `camX, camY, camZ` (`double`) are the camera's world coordinates (`Camera.getPosition()`).
  - `maxDistSq` (`double`) is the squared distance culling cutoff (e.g., `renderDistBlocks * renderDistBlocks`). Values `<= 0.0` or non-finite disable distance culling.
  - Extracted 6 normalized planes `(nx, ny, nz, d)` satisfy `nx * rx + ny * ry + nz * rz + d >= 0` for camera-relative `(rx, ry, rz) = (x - camX, y - camY, z - camZ)`.
  - **Plane order in `outPlanes24`:**
    - `[0..3]`: Left (`r3 + r0`)
    - `[4..7]`: Right (`r3 - r0`)
    - `[8..11]`: Bottom (`r3 + r1`)
    - `[12..15]`: Top (`r3 - r1`)
    - `[16..19]`: Near (`r3 + r2`)
    - `[20..23]`: Far (`r3 - r2`)
  - **Conservative safety:** Before `nativeFrustumSetMatrix` is first called (or if `m` contains NaN/Inf), all planes default to `(0, 0, 0, 1)` and all AABBs conservatively pass (`visible = 1`).
- **`nativeFrustumSetMatrix(m, camX, camY, camZ, maxDistSq)`**: Updates global frustum once per frame.
- **`nativeFrustumGetPlanes(outPlanes24)`**: Copies the 24 floats `[nx, ny, nz, d] * 6` so Java can test single BlockEntities inline with zero per-BE JNI overhead:
  ```java
  float rx0 = (float)(minX - camX), ry0 = (float)(minY - camY), rz0 = (float)(minZ - camZ);
  float rx1 = (float)(maxX - camX), ry1 = (float)(maxY - camY), rz1 = (float)(maxZ - camZ);
  float cx = rx0 > 0 ? rx0 : (rx1 < 0 ? rx1 : 0);
  float cy = ry0 > 0 ? ry0 : (ry1 < 0 ? ry1 : 0);
  float cz = rz0 > 0 ? rz0 : (rz1 < 0 ? rz1 : 0);
  if (cx*cx + cy*cy + cz*cz > maxDistSq) return false;
  for (int i = 0; i < 24; i += 4) {
      float nx = p[i], ny = p[i+1], nz = p[i+2], d = p[i+3];
      if (nx*(nx>=0?rx1:rx0) + ny*(ny>=0?ry1:ry0) + nz*(nz>=0?rz1:rz0) + d < 0f) return false;
  }
  return true;
  ```
- **`nativeFrustumTestAabbBatch(aabbs, count, outMask) -> int`**
  - **Zero heap allocations** (stack-chunked 256 AABBs/pass, lock-free snapshot).
  - `aabbs`: `float[>= count * 6]`, packed **world-space** `[minX, minY, minZ, maxX, maxY, maxZ] * count` (Rust subtracts `(camX, camY, camZ)` in `f64`).
  - `outMask`: `byte[>= count]`, receives `1` (visible) or `0` (culled).
  - Returns visible count (`>= 0`), or `-1` bad `aabbs`, `-2` bad `outMask`, `-3` JNI transfer error, `-99` panic.
- **`nativeFrustumTestRelativeAabbBatch(relAabbs, count, outMask) -> int`**
  - Same as above, but accepts pre-subtracted **camera-relative** `[rx0, ry0, rz0, rx1, ry1, rz1] * count` (recommended if world coordinates exceed `±1,000,000`).

---

### 4.3 `pathfinder.rs` — Dense-ID Directed Rail-Graph Dijkstra Pathfinder
Mirrors `frankrail-tsc`'s exact rail-graph Dijkstra (`49/49` exact rail-hex match, eliminates MTR Java 500k-step timeouts).

- **`nativePathfinderCreate() -> long`** / **`nativePathfinderDestroy(handle)`**: Creates/destroys an isolated graph instance handle (`>= 1`).
- **`nativePathfinderSyncGraph(handle, nodeX, nodeY, nodeZ, edgeFrom, edgeTo, edgeFromAngle, edgeToAngle, edgeLen, edgeSpeed, edgeOneWay) -> int`**
  - `nodeX/Y/Z`: `long[V]` dense node coordinates (`0..V-1`).
  - `edgeFrom/To`: `int[E]` dense node indices (`0..V-1`).
  - `edgeFromAngle`: `int[E]` MTR `Angle` ordinal `0..=15` (`E=0, SEE=1, ..., NEE=15`) departing `edgeFrom`.
  - `edgeToAngle`: `int[E]` MTR `Angle` ordinal `0..=15` **arrival heading** at `edgeTo` when traversing `edgeFrom -> edgeTo` (in MTR `Rail`, `rail.getStartAngle(p2).getOpposite().ordinal()`). Continuity checks `arrival_angle == next_edge.from_angle`.
  - `edgeLen`: `double[E]` rail length in blocks/meters (`>= 0`).
  - `edgeSpeed`: `double[E]` positive speed limit in **km/h** (matching MTR `Rail.getSpeedLimitKilometersPerHour`; `<= 0` or non-finite skips edge as blocked). Edge weight = `Math.round(edgeLen * 3600.0 / edgeSpeed)` clamped `>= 1` ms (exact `core-tsc` parity).
  - `edgeOneWay`: `byte[E]` bitflags:
    - Bit 0 (`0x01`, `PF_EDGE_ONE_WAY`): `1` = strictly one-way (`from -> to` only); `0` = bidirectional (automatically adds reverse transition `(to, opposite(toAngle)) -> (from, opposite(fromAngle))` with the same `edge_idx`).
    - Bit 1 (`0x02`, `PF_EDGE_CAN_TURN_BACK`): `1` = MTR turnback rail (`rail.canTurnBack()`), allowing direction reversal onto this edge even when `allowTurnback == false`.
  - Returns `E` (`>= 0`) on success, or `-1` bad node arrays, `-2` bad edge arrays, `-3` node limit/copy error, `-10` unknown handle, `-99` panic.
- **`nativePathfinderFindPath(handle, startNode, startAngle, endNode, endAngle, allowTurnback, outEdgeIndices) -> int`**
  - Uses thread-local epoch-stamped scratch buffers (**O(1) reset, zero heap allocation** on repeated calls).
  - `startAngle`: `0..=15` constrains initial heading; `< 0` (`-1`) allows any departure heading.
  - `endAngle`: `0..=15` constrains required arrival heading at `endNode`; `< 0` (`-1`) accepts any arrival heading.
  - `allowTurnback`:
    - `false`: enforces strict angle continuity (`arrival == next.from_angle`) plus explicit `PF_EDGE_CAN_TURN_BACK` rails (exact MTR `SidingPathFinder` semantics).
    - `true`: additionally allows 180° reversal (`next.from_angle == opposite(arrival)`) on any bidirectional rail with a `1000 ms` turnback penalty (preferring continuous forward routes when available).
  - `outEdgeIndices`: receives the ordered edge indices `0..E-1` along the shortest-time (tie-broken by fewest-hops) path.
  - Returns:
    - `>= 0`: exact edge count written (`0` if `startNode == endNode` and angle constraints already satisfied).
    - `-1`: no path found (or out-of-range node).
    - `-(1024 + needed)` (`<= -1025`): `outEdgeIndices.length < needed` — caller should grow array and retry.
    - `-2`: `outEdgeIndices == null` or JNI copy error; `-10` unknown handle; `-99` panic.

---

### 4.4 `server_sim.rs` — Spatial-Grid Client Filter Upgrade + Visibility Delta Tracking
- **Drop-In Upgrade to `nativeServerFilterClientsAll` (Zero Signature Change):**
  - Builds a flat CSR 2D XZ spatial grid (`128×128` block cells) + compact `i32` SoA AABB bounds during `nativeServerSyncRails` (with exact `i64` fallback for coords `>|500M|` or negative radius, and `overflow_rails` for giant rails spanning `> 64` XZ cells).
  - Preserves exact `(rail_idx, client_idx)` set parity, exact `rail_idx` contiguous grouping (so `ServerSimBridge` calls `computeNeedsUpdate` at most once per visible rail), unlimited multiplayer client counts (`64`, `128`, `500+`), and exact `-(1024 + needed)` overflow protocol.
- **`nativeServerSyncRailDirtyFlags(simId, railCount, dirtyFlags) -> int`**
  - Copies `dirtyFlags[0..railCount]` (`0` = clean, non-zero = signal/state dirty) into native simulator (zero heap allocation for `railCount <= 16,384`).
  - Returns count of rails marked dirty (`>= 0`), or `-1` null/short array, `-2` JNI copy error, `-10` unknown `simId`, `-99` panic.
- **`nativeServerFilterClientsDelta(simId, clientCount, clientIds, clientsBuf, outEventsBuf) -> int`**
  - `clientIds`: `long[>= clientCount]` stable per-client identifier (e.g., player UUID hash/long).
  - `clientsBuf`: Direct `ByteBuffer` of `clientCount * 32` bytes (`[cx, cy, cz, radius]` `i64 * 4`, identical to `nativeServerFilterClientsAll`).
  - `outEventsBuf`: Direct `ByteBuffer` of `capacityPairs * 8` bytes, receiving `(rail_idx: int, packed: int)` pairs:
    - `int clientIdx = packed & 0x3FFF_FFFF;`
    - `int op = (packed >>> 30) & 3;`
      - `0` (`SERVER_DELTA_OP_ADDED`): rail entered client's update radius.
      - `1` (`SERVER_DELTA_OP_DIRTY`): rail stayed visible AND `dirtyFlags[rail_idx] != 0`.
      - `2` (`SERVER_DELTA_OP_REMOVED`): rail left client's update radius.
    - Rails that remained visible with `dirtyFlags[rail_idx] == 0` emit **ZERO** events!
  - Overflow (`-(1024 + needed) <= -1025`) does **NOT** mutate cached per-client visibility state, making grow-and-retry 100% idempotent.
  - Automatically resets cached visibility on `nativeServerSyncRails` and prunes disconnected `clientIds`.

---

## 5. Verification Summary (`cargo test --release --offline`, 0 Warnings)

| Check / Benchmark | Windows `x86_64` (`msvc`) | Linux `x86_64` (`gnu`, WSL2 Debian) |
| --- | ---: | ---: |
| **Rust Unit Tests** | **19 passed, 0 failed, 0 warnings** (`0.28s`) | **19 passed, 0 failed, 0 warnings** (`0.30s`) |
| **Exported JNI Symbols** | **42 / 42** (PE export table verified) | **42 / 42** (`nm -D --defined-only` verified) |
| **Server Filter `4c × 12,468 rails`** (`0.1.1` linear -> `0.2.0` grid) | `54.73 → 2.53 µs` (**`21.63×`** speedup) | `56.66 → 2.25 µs` (**`25.14×`** speedup) |
| **Server Filter `64c × 12,468 rails`** (`0.1.1` linear -> `0.2.0` grid) | `1,167.70 → 42.33 µs` (**`27.59×`** speedup) | `1,247.43 → 40.87 µs` (**`30.52×`** speedup) |
| **Frustum Batch Cull (`3,024` BEs)** | **`11.97 µs/frame`** (`263/3,024` visible) | **`12.47 µs/frame`** (`263/3,024` visible) |

### Full Unit Test List (`19 / 19`)
1. `test_abi_struct_sizes` *(0.1.1)*
2. `test_rail_math_and_platform_index_exact` *(0.1.1)*
3. `test_rail_tessellator_and_culler` *(0.1.1)*
4. `test_tessellate_single_rail_overflow_returns_err` *(0.1.1)*
5. `test_vehicle_transforms_and_server_sim` *(0.1.1)*
6. `test_texture_rasterizer_and_png` *(0.1.1)*
7. `test_server_sim_64_clients_no_truncation_and_resync` *(0.1.1)*
8. `test_platform_same_count_replacement_updates_index` *(0.1.1)*
9. `test_server_filter_overflow_encoding_disjoint_from_jni_errors` *(0.1.1)*
10. `test_abi_version_and_self_test_constants` *(0.2.0)*
11. `test_rail_section_index_register_query_reregister_unregister_overflow` *(0.2.0)*
12. `test_rail_section_index_extreme_coords_and_span_guard` *(0.2.0)*
13. `test_frustum_cull_gribb_hartmann_planes_and_batch` *(0.2.0)*
14. `test_frustum_cull_rotated_camera_and_3024_be_batch_perf` *(0.2.0)*
15. `test_pathfinder_shortest_path_angles_oneway_turnback_overflow` *(0.2.0)*
16. `test_pathfinder_parallel_edges_disconnected_and_unconstrained_angles` *(0.2.0)*
17. `test_server_sim_spatial_grid_exact_parity_and_bench_12468` *(0.2.0)*
18. `test_server_sim_dirty_flags_and_visibility_delta_tracking` *(0.2.0)*
19. `test_server_sim_extreme_i64_and_negative_radius_fallback` *(0.2.0)*
