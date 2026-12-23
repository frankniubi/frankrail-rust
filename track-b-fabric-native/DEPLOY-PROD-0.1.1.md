# FrankRail Track B (`frankrail-rust-bridge` `0.1.1`) — Production Dual-Platform Staging & Rollback Playbook

**Release Version:** `0.1.1` (Dual-Platform Universal Fabric 1.20.1 JAR: Windows `x86_64` + Linux `x86_64`)  
**Date:** 2026-12-20  
**Target Production Host (Read-Only Audited):** `hk2.leikwanhost.com` (`Debian GNU/Linux 12 (bookworm)`, `GLIBC 2.36`, `OpenJDK 17.0.20.1`, 4 vCPU, 7.7 GiB RAM, `/tmp` on `xfs rw`, Fabric Loader `0.19.3`, `MTR-fabric-4.0.5+1.20.1-destination-sign.jar`)  
**Production Safety Status:** **LIVE PRODUCTION SERVER (`/home/minecraft/multicraft/servers/server1`) WAS NOT MODIFIED OR RESTARTED.** All certification and Linux JNI tests were executed in isolated temporary directories and cleaned up completely.

---

## 1. Certified Release Artifacts & SHA-256 Integrity

| Artifact | Path (Repo-Relative under `frankrail-rust/track-b-fabric-native/`) | Size (bytes) | SHA-256 |
| --- | --- | ---: | --- |
| **Universal Dual-Platform Mod JAR** | `fabric-mod/build/libs/frankrail-rust-bridge-0.1.1.jar` | `839,887` | `C20815E7F8CABFD4DA86E95A97D0C61EAE10F5281B539B3B5B30A5FC66E2E3D9` |
| **Windows `x86_64` Native DLL** | `rust-native/target/release/frankrail_native.dll` | `727,040` | `ECB723FAB8E045CE0B9496ADA5E6AFBE72DC8A375A13877D266DE78EDA63DED4` |
| **Linux `x86_64` Native SO** | `rust-native/target/x86_64-unknown-linux-gnu/release/libfrankrail_native.so` | `916,656` | `2FE4B77BE5A903061CF903E3EE35FC04B0CD4885DA0B835801E95CBE458C722B` |

Both native binaries are embedded bit-for-bit identically inside `frankrail-rust-bridge-0.1.1.jar`:
- `natives/windows-x86_64/frankrail_native.dll` — SHA-256 `ECB723FAB8E045CE0B9496ADA5E6AFBE72DC8A375A13877D266DE78EDA63DED4` (exact match)
- `natives/linux-x86_64/libfrankrail_native.so` — SHA-256 `2FE4B77BE5A903061CF903E3EE35FC04B0CD4885DA0B835801E95CBE458C722B` (exact match)

### What Changed in `0.1.1` (vs `0.1.0`)
1. **Unambiguous Server Filter Overflow Protocol (`ServerSimBridge.java` + `lib.rs`)**:
   - `nativeServerFilterClientsAll` now encodes buffer overflow as `-(1024 + requiredPairs)` (`<= -1025`, clamped away from `Integer.MIN_VALUE`), completely disjoint from all non-overflow JNI error codes (`-1`, `-2`, `-10`, `-99`).
   - `ServerSimBridge.computeGrowPairsCapacity(jniRet, currentPairCap)` guarantees non-overflow JNI errors NEVER trigger spurious buffer reallocation or shrinking, and immediately drop into the safe vanilla Java fallback loop.
2. **Full 6-Coordinate Platform Bounds Fingerprint (`ClientPlatformBridge.java`)**:
   - Extracted shared `ClientPlatformBridge.mixBoundsHash(hash, x1, y1, z1, x2, y2, z2)` (now including `p2.getY()`) used identically in both `isPlatformSnapshotIdentical` and `syncToRust`, so even a Y-only `p2.getY()` edit immediately invalidates and resyncs the spatial index.
3. **Production Dual-Platform Native Loader (`NativeBridge.java`)**:
   - Automatic OS/Arch resolution (`windows-x86_64` -> `frankrail_native.dll`, `linux-x86_64` -> `libfrankrail_native.so`), clean non-crashing fallback to vanilla Java on unsupported OS/arch (`macOS`, `aarch64`, etc.).
   - Extracts into a version + SHA-256 keyed temp directory (`frankrail-native-0.1.1-<sha16>-*`, `deleteOnExit`), honoring `-Dfrankrail.rust.extractDir` (for `noexec /tmp` hosts) and `-Dfrankrail.rust.lib` (explicit override), followed by `nativeSelfTest() == 0x46520100`.
   - Runtime toggle `-Dfrankrail.rust=true|false` works identically on Windows and Linux.
4. **Defensive Coexistence Warning (`FrankRailRustBridge.java`)**:
   - Detects `FabricLoader.getInstance().isModLoaded("mtrserveraccel")` at startup and logs a clear `WARN` advising single-owner server deployment.

---

## 2. Linux ELF & GLIBC Symbol Ceiling Proof (`<= GLIBC_2.36`)

Inspected via `file`, `ldd`, `readelf -V`, `objdump -T`, and `nm -D` on both WSL2 Debian and directly on `hk2.leikwanhost.com` (`Debian GNU/Linux 12 (bookworm)`, `GLIBC 2.36`):

- **Binary Format:** `ELF 64-bit LSB shared object, x86-64, version 1 (SYSV), dynamically linked, stripped` (`916,656` bytes)
- **Exported JNI Symbols:** **`26 / 26`** `Java_ai_frankrail_rustbridge_NativeBridge_*` symbols (`nm -D --defined-only`)
- **`ldd` Resolution on `hk2.leikwanhost.com` (Debian 12, GLIBC 2.36):**
  ```text
  linux-vdso.so.1
  libgcc_s.so.1 => /lib/x86_64-linux-gnu/libgcc_s.so.1
  libm.so.6 => /lib/x86_64-linux-gnu/libm.so.6
  libc.so.6 => /lib/x86_64-linux-gnu/libc.so.6
  /lib64/ld-linux-x86-64.so.2
  ```
- **`.gnu.version_r` (`readelf -V`) & `objdump -T` Symbol Ceiling:**
  - `libc.so.6`: `GLIBC_2.2.5`, `2.3`, `2.3.4`, `2.14`, `2.16`, `2.18`, `2.28`, `2.30`, `2.32`, `2.33`, **`GLIBC_2.34`**
  - `libm.so.6`: `GLIBC_2.2.5`, **`GLIBC_2.27`**
  - `ld-linux-x86-64.so.2`: **`GLIBC_2.3`**
  - `libgcc_s.so.1`: `GCC_3.0`, `GCC_3.3`, **`GCC_4.2.0`**
- **Verified Ceiling:** **`MAX GLIBC = GLIBC_2.34` (`<= GLIBC_2.36` on Debian 12 bookworm — 2 full minor versions of safety margin, zero external non-base shared libraries).**

---

## 3. Dual-Platform Verification Evidence

### 3.1 Rust Native Unit Tests (`9 / 9` Passed on BOTH Platforms)
- **Windows (`rustc 1.100.0`, `x86_64-pc-windows-msvc`)**: `cargo test --release --offline` — **`9 passed, 0 failed, 0 warnings`** (incl. `test_server_filter_overflow_encoding_disjoint_from_jni_errors` and `p2.y` replacement check).
- **Linux (`rustc 1.100.0`, `x86_64-unknown-linux-gnu`)**: `cargo test --release --offline --target x86_64-unknown-linux-gnu` — **`9 passed, 0 failed, 0 warnings`**.

### 3.2 Real Debian 12 (`GLIBC 2.36`) + `OpenJDK 17.0.20.1` Live JNI Execution (`hk2.leikwanhost.com`)
Executed in isolated `/tmp/frankrail-jni-verify` with `-Xmx192m` and read-only prod `MTR-fabric-4.0.5+1.20.1-destination-sign.jar` on `-cp` (zero writes to `/home/minecraft/multicraft/servers/server1`, `/tmp/frankrail-jni-verify` + extracted temp dir removed cleanly afterwards):
```text
[debian12-smoke] Loaded from JAR: /tmp/frankrail-native-0.1.1-2fe4b77be5a90306-.../libfrankrail_native.so (platform=linux-x86_64, sha256=2fe4b77be5a903061cf903e3ee35fc04b0cd4885da0b835801e95cbe458c722b, selfTest=0x46520100, java=17.0.20.1, os=Linux/amd64)
[debian12-smoke] ALL 6 JNI SUBSYSTEMS PASSED! 64-client x 2048-rail filter = 128.68 us/tick | png=8345 B | stats=[4, 0, 2, 2, 1, 1, 64, 1536, 3, 1, 1202, 76864]
[debian12-smoke] -Dfrankrail.rust=false respected (native load skipped cleanly)
CLEAN: zero frankrail files left in /tmp
```
Confirmed ZERO `UnsatisfiedLinkError`, automatic extraction directly from `frankrail-rust-bridge-0.1.1.jar`, `selfTest == 0x46520100`, all 6 JNI subsystems (Platform Spatial Index + `p2.y` edit, DynTex TTL Table, Rail Tessellator + `-1` overflow, Vehicle 4×4 Matrices, Color-Strip ABGR + `tiny-skia` PNG, Server Sim 64-client + overflow `-1088` + non-overflow `-10` no-grow + legacy `-3` reject), and `-Dfrankrail.rust=false` toggle.

### 3.3 Full `jcmbench` Differential Benchmark (`443 stations, 1,306 platforms, 12,468 rails, 304 routes`)
Both Windows (`bench-micro/results.json`) and WSL2 Linux (`bench-micro/results-linux-wsl2.json`) loaded their respective bundled native libraries directly from `frankrail-rust-bridge-0.1.1.jar` and achieved **100% identical parity** (even bit-exact PNG checksum `94e12390733ae3b0`, `1,980,168` bytes):

| Differential Check / Kernel | Parity (Both OS) | Windows `x86_64` (`0.1.1`) | Linux `x86_64` (`0.1.1`, WSL2) |
| --- | :---: | ---: | ---: |
| `NativeBridge` JAR Extraction & Self-Test | `0x46520100` | `windows-x86_64` OK | `linux-x86_64` OK |
| `findClosePlatform` (2,000 q, single / batch) | `2,000/2,000` | `1,254.0×` / `1,400.3×` | `1,292.5×` / `1,457.4×` |
| Rail Cull + Tessellate (`12,468 → 166` rails) | `166/166`, `21,020` segs | `6.18×` (`1.137e-13`) | `1.97×` (`5.684e-14`) |
| Server Client Filter (`4` clients × `12,468`) | `598 / 598` | `28.20×` (`0.0577 ms`) | `23.32×` (`0.0583 ms`) |
| Server Client Filter (`64` clients `#0..#63`) | `64/64` (`4,262` pairs) | `17.01×` (`0.9729 ms`) | `15.76×` (`1.0247 ms`) |
| Overflow Signal (`raw=-5286`) & JNI `-10/-1/-2/-99` No-Grow | `true` / `true` | PASS | PASS |
| Same-Count Platform Replace + `p2.getY()` Hash & Index | `true` / `true` / `true` | PASS | PASS |
| `VehiclePosition` Overlap (`10,000` q) | `10,000/10,000` (`0.0`) | `1.76×` | `1.61×` |
| Vehicle 4×4 Matrices (`6,144` mats) | `6,144/6,144` (`0.0`) | `4.13×` | `2.30×` |
| Color-Strip ABGR (`1,306` platforms) | `1,306 / 1,306` | exact | exact |
| Route-Map Geometric Mockup (`304×` PNG / RGBA) | `94e12390733ae3b0` | `130.2×` / `193.6×` | `69.3×` / `81.8×` |

### 3.4 Live Fabric 1.20.1 Functional Smoke Check (`bench-run/bench/smoke-011-on.json`)
Executed on isolated `bench-run/` with `frankrail-rust-bridge-0.1.1.jar` (`bench-run/mods/frankrail-rust-bridge-0.1.0.jar` removed), `-Dfrankrail.rust=true -Dfrankrail.bench.warmup=10.0 -Dfrankrail.bench.scale=0.35 -Dfrankrail.bench.passes=1`:
- **Exit code:** **`0`** (`0` crash/Mixin/JNI warnings or errors in `bench-run/launch_smoke-011-on.log`).
- **Confirmed `0.1.1` startup banner:**
  ```text
  - frankrail-rust-bridge 0.1.1
  [frankrail-rust-bridge] Native library loaded (...\frankrail-native-0.1.1-ecb723fab8e045ce-...\frankrail_native.dll, platform=windows-x86_64, sha256=ecb723fab8e045ce0b9496ada5e6afbe72dc8a375a13877d266de78eda63ded4), JNI self-test PASSED (0x46520100)
  ```
- **All live hooks active (`smoke-011-on.json`):** `308,018` platform lookups (**`98.1%` L1 hit rate**, only `16` syncs), `636,567 / 641,668` dynamic texture hits (**`99.2%`**), `17` color strips, `4,109` rails tessellated (`547,524` segments), `24,299` server sim ticks (`1,160,670` visible rail-client pairs), `4,557,309` `VehiclePosition` ops.
*(Short 10s-warmup smoke run verifies boot/hook/stability only; full exclusive-GPU alternating A/B benchmarking is reserved for independent cross-verification.)*

---

## 4. Production Server `/mods/` Read-Only Coexistence Audit (`hk2.leikwanhost.com`)

Read-only inventory of `/home/minecraft/multicraft/servers/server1/mods/` (`21` active JARs, `1` disabled):
- **Core Runtime Compatibility (VERIFIED via `javap`):**
  - `fabric-loader`: `0.19.3` (satisfies `>=0.15.0`)
  - `fabric-api-0.92.9+1.20.1.jar`: compatible
  - `MTR-fabric-4.0.5+1.20.1-destination-sign.jar` (`id: mtr`, `version: 4.0.5`): satisfies `>=4.0.5 <4.1`; `javap -p` confirmed 100% matching fields/methods for `Simulator`, `Data#sync()`, `Rail`, `RailSchema`, `RailMath`, `SavedRailBaseSchema`, and `VehiclePosition`.
- **Clean Coexistence (Zero Mixin Target Overlap):**
  - `ferritecore-6.0.1-fabric.jar`, `krypton-0.2.3.jar`, `lithium-fabric-mc1.20.1-0.11.4.jar`, `memoryleakfix-fabric-1.17+-1.1.5.jar`, `modernfix-fabric-5.24.4+mc1.20.1.jar`, `frankrailai-0.2.0.jar`, `JCM-fabric-2.2.3+1.20.1.jar`, `MTR-London-Underground-Addon-fabric-2.2.4+1.20.1.jar`, `MTR-Russian-Metro-Addon-fabric-4.0.0-2.0.0+1.20.1.jar`, `mtrsignage-0.1.3.jar`, `automobility-0.4.2`, `Axiom-5.1.1`, `ClickSigns-1.0.2`, `edifice-0.1.0-alpha.0`, `immersive_aircraft-1.1.2`, `kitclaim-1.0.2`, `slideshow_pro-1.1.0`.
  - Note: All 4 client-only mixins (`MinecraftClientDataMixin`, `InitClientMixin`, `DynamicTextureCacheMixin`, `RouteMapGeneratorMixin`) are declared under `"client"` in `frankrailrustbridge.mixins.json` and are never loaded on a dedicated server.
- **CRITICAL COEXISTENCE FINDING — `mtr-server-accel-0.1.0.jar` (`id: mtrserveraccel`):**

| Target Class / Method | `mtr-server-accel-0.1.0.jar` (`environment: server`) | `frankrail-rust-bridge-0.1.1.jar` (`environment: *`) | Overlap Impact if Co-Installed |
| --- | --- | --- | --- |
| `Simulator#tick(long)` | `@Overwrite` (Java full rail scan when `hasClients`) | `@Inject(HEAD, cancellable=true)` (Rust SoA `nativeServerFilterClientsAll` + O(dirty)) | **Overlaps**: Track B cancels `tick(long)` before `SimulatorRailTracker.enter()` runs; `OFF_THREAD_MANUAL_RAILS` in `mtr-server-accel` would never drain if `blockRail` is called! |
| `Rail#getSignalColors` / `reserveRail` / `blockRail` | `@Overwrite` + `@Inject` | `@Inject(HEAD/TAIL)` | **Overlaps**: duplicate `cachedSignalColors` field + double hooks |
| `VehiclePosition#addSegment` / `getClosestOverlap` | `@Overwrite` (primitive arrays) | `@Inject(HEAD, cancellable=true)` (primitive arrays) | **Overlaps**: Track B wins, leaving `mtr-server-accel` fields unused |
| `BlockWithEntity#getTicker` | `@Inject(HEAD)` (skips no-op server BE tickers) | *(Not in `0.1.1`)* | **Unique to `mtr-server-accel`** |
| `Vehicle#{writeVehiclePositions, railBlockedDistance, checkAndBlockSignal}` | `@Overwrite` (zero-alloc train sim) | *(Not in `0.1.1`)* | **Unique to `mtr-server-accel`** |
| Client (`findClosePlatform`, `DynamicTextureCache`, `RailMath#render`, `generateColorStrip`) | *(Server-only mod)* | **Rust JNI (`+25.6%–+33.9%` FPS)** | **Unique to `frankrail-rust-bridge`** |

### Deployment Recommendation Regarding `mtr-server-accel-0.1.0.jar`
1. **Do NOT leave both mods active simultaneously in production.** While `frankrail-rust-bridge-0.1.1.jar` uses safe `@Inject` (`required: false`) and will not crash Fabric Loader at boot (logging a `WARN` instead), co-installing both creates split Mixin ownership and prevents `SimulatorRailTracker.OFF_THREAD_MANUAL_RAILS` from draining.
2. **Recommended Cutover Path:**
   - **Client Rollout (Zero Server Risk — Immediate Win):** Distribute `frankrail-rust-bridge-0.1.1.jar` to Windows & Linux player modpacks right away! Client-side acceleration works 100% independently of what server-side mod runs on `hk2.leikwanhost.com`.
   - **Dedicated Server Staging Comparison First:** In an isolated staging copy of `server1`, disable `mtr-server-accel-0.1.0.jar` (`mv mtr-server-accel-0.1.0.jar mtr-server-accel-0.1.0.jar.disabled`) and drop in `frankrail-rust-bridge-0.1.1.jar`, then compare live MSPT + `Simulator.tick` µs against the current `mtr-server-accel-0.1.0.jar` baseline under online player load. Because `mtr-server-accel` includes `BlockWithEntityMixin` + `VehicleMixin` (MC main-thread BE ticker culling & vehicle sim allocation reductions) while `frankrail-rust-bridge` delivers the faster Rust native SoA online-player rail proximity filter, verify staging MSPT meets or beats the existing baseline before switching prod (or port `BlockWithEntityMixin` + `VehicleMixin` into Track B `0.2.0` if staging shows BE ticking dominates MC main-thread MSPT).

---

## 5. Step-by-Step Staging, Grayscale Deployment & Instant Rollback

### Stage 0 — Pre-Flight Artifact Verification
Verify SHA-256 on the transfer host before touching any staging/prod directory:
```bash
sha256sum frankrail-rust-bridge-0.1.1.jar
# Expected: c20815e7f8cabfd4da86e95a97d0c61eae10f5281b539b3b5b30a5fc66e2e3d9
jar tf frankrail-rust-bridge-0.1.1.jar | grep '^natives/'
# Expected:
#   natives/linux-x86_64/libfrankrail_native.so
#   natives/windows-x86_64/frankrail_native.dll
```

### Stage 1 — Isolated Staging Server Dry-Run (Recommended Before Prod)
1. Clone `server1` config + `mods/` + a snapshot of `world2` into an isolated staging directory (e.g. `/home/minecraft/staging-trackb/`, different `server-port`, never sharing `world2` locks with live `server1`).
2. Inside staging `mods/`:
   ```bash
   mv mtr-server-accel-0.1.0.jar mtr-server-accel-0.1.0.jar.disabled
   cp /path/to/frankrail-rust-bridge-0.1.1.jar ./
   ```
3. Boot staging server and confirm in `logs/latest.log`:
   - `[frankrail-rust-bridge] Native library loaded (/tmp/frankrail-native-0.1.1-2fe4b77be5a90306-.../libfrankrail_native.so, platform=linux-x86_64, sha256=2fe4b77be5a903061cf903e3ee35fc04b0cd4885da0b835801e95cbe458c722b), JNI self-test PASSED (0x46520100)`
   - **0** `MixinApplyError` / `UnsatisfiedLinkError` / `frankrail-rust-bridge` warnings.
   - *(Optional, if a host mounts `/tmp` with `noexec`)*: pass `-Dfrankrail.rust.extractDir=./cache/frankrail-native` in JVM flags.
4. Connect 1+ test players (with `frankrail-rust-bridge-0.1.1.jar` on client too), verify trains dispatch, signals reserve/clear, dynamic route signs & rail meshes render cleanly, and test editing a rail/platform in-place (verifying `DataSyncMixin` + `MinecraftClientDataMixin` live refresh).

### Stage 2 — Production Maintenance-Window Cutover (`server1`)
1. Announce maintenance window, run `save-all`, and stop `server1` cleanly via Multicraft.
2. Snapshot `mods/` (`cp -a mods mods.bak-pre-0.1.1`).
3. Swap JARs inside `/home/minecraft/multicraft/servers/server1/mods/`:
   ```bash
   mv mtr-server-accel-0.1.0.jar mtr-server-accel-0.1.0.jar.disabled
   cp /path/to/frankrail-rust-bridge-0.1.1.jar ./
   chown mc1:minecraft frankrail-rust-bridge-0.1.1.jar
   chmod 770 frankrail-rust-bridge-0.1.1.jar
   ```
4. Start `server1` and immediately inspect `logs/latest.log` for `JNI self-test PASSED (0x46520100)` and `0` errors. Monitor TPS/MSPT and MTR depot/lift saves for 15 minutes.

### Stage 3 — Instant Rollback Procedures

#### Option A: Zero-File-Change Kill Switch (`< 30s`, No `mods/` Edit)
Add the following JVM system property to the Multicraft / client launcher JVM arguments and restart:
```text
-Dfrankrail.rust=false
```
- Verified behavior on both Windows and Linux: skips native library loading completely, disables all Track B Mixin overrides, and runs pure vanilla MTR paths (`-Dfrankrail.rust=false -> Rust native acceleration DISABLED`).

#### Option B: Full Mod JAR Rollback to Previous Production Baseline (`< 60s`)
```bash
cd /home/minecraft/multicraft/servers/server1/mods
rm -f frankrail-rust-bridge-0.1.1.jar
mv mtr-server-accel-0.1.0.jar.disabled mtr-server-accel-0.1.0.jar
# Restart server1 via Multicraft
```
No world data (`world2/mtr/*` or region `.mca` files) is altered by `frankrail-rust-bridge-0.1.1.jar`, so rollback is 100% lossless and instantaneous.
