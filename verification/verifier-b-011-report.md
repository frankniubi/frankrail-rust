# Independent Release Certification Report: `frankrail-rust-bridge` `0.1.1` (Dual-Platform Windows + Linux `x86_64`)

**Certifier:** Independent Cross-Verifier B-R3 (`Gemini Neon (XHigh)`)  
**Date:** 2026-12-20  
**Scope:** Independent code/nit audit, artifact SHA-256 & ELF/GLIBC audit, Windows + WSL2 Debian + `hk2.leikwanhost.com` Debian 12 (`OpenJDK 17.0.20.1`, `GLIBC 2.36`) live JNI verification, and exclusive-GPU live Fabric 1.20.1 A/B certification of [`frankrail-rust/track-b-fabric-native`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native) (`0.1.1`).  
**Safety & Isolation Compliance:**
- Source tree `frankrail-rust/track-b-fabric-native` kept **100% READ-ONLY** (zero edits to builder source/build artifacts).
- Production server `/home/minecraft/multicraft/servers/server1` on `hk2.leikwanhost.com` was **NEVER modified, written to, or restarted** (read-only `-cp` & `unzip -p` inspection only); isolated `/tmp/frankrail-verify-r3` was deleted via `rm -rf` and verified `0` leftovers in `/tmp`.
- Local hardware: **100% exclusive CPU + NVIDIA GeForce RTX 5060 Laptop GPU** (zero concurrent builders/verifiers).  
**Raw Verification Logs:** [`frankrail-rust/verification/logs-b-011/`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/)

---

## 1. Final Release Verdict

| Release Gate | Status | Evidence Summary |
| --- | :---: | --- |
| **Overall Verdict (`frankrail-rust-bridge` `0.1.1`)** | **`CERTIFIED PASS`** | **Zero blocking defects; dual-platform Windows + Linux `x86_64` release certified for client rollout and staged dedicated-server cutover.** |
| **1. Code & Round 2 Nit Audit** | **PASS** | Disjoint `-(1024 + requiredPairs)` overflow encoding (`lib.rs`, `NativeBridge.java`, `ServerSimBridge.java`), full 6-coord `mixBoundsHash` incl. `p2.getY()` (`ClientPlatformBridge.java`), SHA-keyed dual-platform loader, `-Dfrankrail.rust=false` kill-switch, graceful unsupported-OS fallback, and `mtrserveraccel` coexistence warning all verified cleanly. *(2 minor non-blocking hygiene notes logged for `0.1.2`.)* |
| **2. Artifact SHA-256 & Linux ELF/GLIBC Audit** | **PASS** | 100% byte-for-byte SHA-256 identity across `build/libs`, `bench-run/mods`, `rust-native/target`, `src/main/resources`, and binaries extracted from inside the JAR; **MAX GLIBC = `GLIBC_2.34` (`<= 2.36` on Debian 12)**, **`0`** missing deps, **`26/26`** JNI symbols; `cargo test --release --offline` **`9/9` PASS** on BOTH Windows and Linux. |
| **3. Real Linux JVM Verification (WSL2 + `hk2` Debian 12)** | **PASS** | WSL2 Debian (`OpenJDK 21.0.11`): full `TrackBDiffBenchmark` loaded `.so` directly from `0.1.1` JAR, `selfTest=0x46520100`, **`64/64` clients exact**, `jniErrNoGrow=true`, `p2.y` exact, bit-exact PNG checksum **`94e12390733ae3b0`**, `deleteOnExit` clean (`0` leftovers), `-Dfrankrail.rust=false` & unsupported-OS fallback verified. **`hk2.leikwanhost.com` (`Debian 12`, `GLIBC 2.36`, `OpenJDK 17.0.20.1`)**: loaded `.so` directly from `0.1.1` JAR, `0` missing `ldd` deps, `selfTest=0x46520100`, all 6 JNI subsystems passed (`64c×2048r = 131.09 µs/tick`), `/tmp/frankrail-verify-r3` cleaned with `0` leftovers. |
| **4. Windows Differential + Exclusive-GPU Live Fabric 1.20.1 A/B** | **PASS** | Windows `TrackBDiffBenchmark`: 100% parity incl. overflow `-5286`, `jniErrNoGrow=true`, `p2.y` hash+index, bit-exact PNG `94e12390733ae3b0` matching Linux. Live 4-run A/B (`cert011-off-1 → on-1 → off-2 → on-2`): **4/4 exit `0`**, **0** mod/Mixin/JNI warnings/errors, **`0`** hooks in OFF vs full active hooks in ON, **`+23.25%` overall FPS (`66.59 → 82.08 FPS`, `+15.49 FPS`)**, **`2.76×` faster `Simulator.tick` (`-63.80%`)**, **`-14.29%` MSPT mean** (`-18.99%` p95, `-21.99%` p99). |

---

## 2. Independent Code & Round 2 Nit Audit

Audited every changed file directly from source:
- [`rust-native/src/lib.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/lib.rs), [`rust-native/src/server_sim.rs`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/server_sim.rs)
- [`NativeBridge.java`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/NativeBridge.java), [`ServerSimBridge.java`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ServerSimBridge.java), [`ClientPlatformBridge.java`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ClientPlatformBridge.java), [`ClientDynTexBridge.java`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ClientDynTexBridge.java), [`FrankRailRustBridge.java`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/FrankRailRustBridge.java), [`FrankRailRustBridgeClient.java`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/FrankRailRustBridgeClient.java), all 13 Mixins, [`fabric.mod.json`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/resources/fabric.mod.json), [`frankrailrustbridge.mixins.json`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/resources/frankrailrustbridge.mixins.json), [`build.gradle`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/build.gradle), and [`DEPLOY-PROD-0.1.1.md`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/DEPLOY-PROD-0.1.1.md).

### 2.1 Verification of Both Round 2 Nit Fixes
1. **Disjoint Server Filter Overflow Encoding (`PASS`, Zero Edge-Case Bugs)**
   - Rust [`lib.rs:682-692`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/lib.rs#L682-L692): `SERVER_FILTER_OVERFLOW_OFFSET = 1024`; `encode_server_filter_overflow(needed)` computes `-(needed.saturating_add(1024).min(i32::MAX as usize) as jint)`. Because [`server_sim.rs:219-269`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/rust-native/src/server_sim.rs#L219-L269) only sets `overflow = true` on a match (`count >= 1`), every genuine overflow maps strictly into `[-i32::MAX, -1025]`, completely disjoint from all non-overflow JNI error codes (`-1` bad clientsBuf, `-2` bad outPairsBuf, `-10` unknown simId, `-99` unwind panic) and strictly clamped away from `i32::MIN`.
   - Java [`NativeBridge.java:56-71`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/NativeBridge.java#L56-L71): `isServerFilterOverflow(ret)` enforces `ret < -1024 && ret != Integer.MIN_VALUE` (avoiding Java's `-Integer.MIN_VALUE == Integer.MIN_VALUE` trap and rejecting `-1024` which would decode to 0 pairs).
   - Java [`ServerSimBridge.java:132-142`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ServerSimBridge.java#L132-L142): `computeGrowPairsCapacity(jniRet, currentPairCap)` rejects non-overflow codes, rejects `neededPairs <= currentPairCap` (never shrinks), caps at `MAX_VISIBLE_PAIRS = 16_777_216` (`128 MiB`, zero `growPairs * 8` int overflow), and drops straight into the safe vanilla Java fallback loop on any non-overflow error or cap breach.

2. **Full 6-Coordinate Platform Bounds Fingerprint (`PASS`, Zero Edge-Case Bugs)**
   - [`ClientPlatformBridge.java:86-95`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ClientPlatformBridge.java#L86-L95): `mixBoundsHash(hash, x1, y1, z1, x2, y2, z2)` mixes all 6 coordinates with distinct odd multipliers (`0x9E3779B97F4A7C15L`, `31L`, `131L`, `17L`, `257L`, `4099L`, including `y2 * 257L`) followed by `Long.rotateLeft(mixed, 7)`.
   - Both [`isPlatformSnapshotIdentical`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ClientPlatformBridge.java#L112) and [`syncToRust`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/ClientPlatformBridge.java#L161) share the exact same seed (`0x9e3779b97f4a7c15L`) and helper call. Verified both via `ClientPlatformBridge.mixBoundsHash` unit assertion and live Rust spatial-index Y-only `p2.y` extend/shrink tests on Windows, WSL2 Linux, and `hk2` Debian 12.

### 2.2 Loader, Toggle & Production Coexistence Audit
- **SHA-keyed Dual-Platform Loader ([`NativeBridge.java:77-171`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/NativeBridge.java#L77-L171))**: Resolves `windows-x86_64` and `linux-x86_64`, extracts into `frankrail-native-0.1.1-<sha16>-*` with `deleteOnExit()` in LIFO order (file deleted before dir — empirically verified `0` files left on Linux!), honors `-Dfrankrail.rust.extractDir` (for `noexec /tmp`) and `-Dfrankrail.rust.lib` / `-Dfrankrail.rust.dll`, and enforces `nativeSelfTest() == 0x46520100`.
- **`-Dfrankrail.rust=false` Kill-Switch & Unsupported-OS Fallback**: [`FrankRailRustBridge.java:43-59`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/FrankRailRustBridge.java#L43-L59) skips `NativeBridge.ensureLoaded()` entirely when `-Dfrankrail.rust=false`, and all 13 Mixins guard on `FrankRailRustBridge.isRustActive()`. Empirically verified graceful fallback (`ensureLoaded() == false`, `loadError = "Unsupported platform for bundled native library: os=Mac OS X, arch=aarch64"`) with zero crash ([`wsl2_toggle_check.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/wsl2_toggle_check.log)).
- **`mtrserveraccel` Coexistence Warning**: [`FrankRailRustBridge.java:42, 49-51`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/FrankRailRustBridge.java#L42-L51) checks `FabricLoader.getInstance().isModLoaded("mtrserveraccel")` and logs a clear `WARN` when Track B is active. Read-only `unzip -p` on `hk2.leikwanhost.com` prod `/home/minecraft/multicraft/servers/server1/mods/mtr-server-accel-0.1.0.jar` independently confirmed `"id": "mtrserveraccel"`, `"environment": "server"`, and the exact 7 overlapping/unique server mixins documented in [`DEPLOY-PROD-0.1.1.md`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/DEPLOY-PROD-0.1.1.md) ([`hk2_debian12_smoke.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/hk2_debian12_smoke.log)).

### 2.3 Minor Non-Blocking Hygiene Notes (Recommended for `0.1.2`)
1. **`os.contains("win")` vs `os.startsWith("win")` ([`NativeBridge.java:84`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/NativeBridge.java#L84))**: Empirically confirmed in [`wsl2_toggle_check.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/wsl2_toggle_check.log) that `resolvePlatformResource("Darwin", "x86_64")` returns `windows-x86_64` because `"darwin"` contains `"win"`. Standard macOS JVMs report `"Mac OS X"` (returns `null` cleanly, verified), and even if a non-standard JVM reported `"Darwin"`, `System.load` of a PE `.dll` throws `UnsatisfiedLinkError`, which `ensureLoaded()` catches and falls back cleanly to vanilla Java. Changing `os.contains("win")` → `os.startsWith("win")` in `0.1.2` eliminates this edge case cleanly.
2. **Windows `%TEMP%` Cleanup Behavior ([`NativeBridge.java:142-151`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/fabric-mod/src/main/java/ai/frankrail/rustbridge/NativeBridge.java#L142-L151))**: Because `createTempDirectory` appends a random suffix on every launch and Windows file-locks loaded DLLs during JVM shutdown, `deleteOnExit()` cleans up `0` leftover files on Linux (verified on both WSL2 & Debian 12) but leaves one `727 KB` `frankrail-native-0.1.1-<sha16>-*` folder per launch in `%TEMP%` on Windows. Reusing a deterministic SHA-keyed path (with SHA re-check) in `0.1.2` would prevent repeated Windows temp-folder accumulation.

---

## 3. Artifact Integrity, Unit Tests & Linux ELF/GLIBC Audit

### 3.1 Byte-for-Byte SHA-256 Matrix ([`artifact_integrity.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/artifact_integrity.log))

| Artifact & Location | Size (bytes) | Independently Computed SHA-256 | Matches `DEPLOY-PROD-0.1.1.md` & JAR? |
| --- | ---: | --- | :---: |
| `fabric-mod/build/libs/frankrail-rust-bridge-0.1.1.jar` | `839,887` | `C20815E7F8CABFD4DA86E95A97D0C61EAE10F5281B539B3B5B30A5FC66E2E3D9` | **EXACT** |
| `bench-run/mods/frankrail-rust-bridge-0.1.1.jar` *(0.1.0 absent)* | `839,887` | `C20815E7F8CABFD4DA86E95A97D0C61EAE10F5281B539B3B5B30A5FC66E2E3D9` | **EXACT** |
| `rust-native/target/release/frankrail_native.dll` | `727,040` | `ECB723FAB8E045CE0B9496ADA5E6AFBE72DC8A375A13877D266DE78EDA63DED4` | **EXACT** |
| `fabric-mod/src/main/resources/natives/windows-x86_64/frankrail_native.dll` | `727,040` | `ECB723FAB8E045CE0B9496ADA5E6AFBE72DC8A375A13877D266DE78EDA63DED4` | **EXACT** |
| **Extracted from JAR** `natives/windows-x86_64/frankrail_native.dll` | `727,040` | `ECB723FAB8E045CE0B9496ADA5E6AFBE72DC8A375A13877D266DE78EDA63DED4` | **EXACT** |
| `rust-native/target/x86_64-unknown-linux-gnu/release/libfrankrail_native.so` | `916,656` | `2FE4B77BE5A903061CF903E3EE35FC04B0CD4885DA0B835801E95CBE458C722B` | **EXACT** |
| `fabric-mod/src/main/resources/natives/linux-x86_64/libfrankrail_native.so` | `916,656` | `2FE4B77BE5A903061CF903E3EE35FC04B0CD4885DA0B835801E95CBE458C722B` | **EXACT** |
| **Extracted from JAR** `natives/linux-x86_64/libfrankrail_native.so` | `916,656` | `2FE4B77BE5A903061CF903E3EE35FC04B0CD4885DA0B835801E95CBE458C722B` | **EXACT** |

JAR-embedded `fabric.mod.json` verified `"id": "frankrail-rust-bridge"`, `"version": "0.1.1"`, `"environment": "*"`.

### 3.2 Linux ELF & GLIBC Ceiling Proof ([`linux_elf_audit.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/linux_elf_audit.log) + [`hk2_debian12_smoke.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/hk2_debian12_smoke.log))
Audited directly on `libfrankrail_native.so` extracted from inside `frankrail-rust-bridge-0.1.1.jar` in both WSL2 Debian (`trixie`) and `hk2.leikwanhost.com` (`Debian 12 bookworm`, `GLIBC 2.36`):
- **ELF Header (`file`)**: `ELF 64-bit LSB shared object, x86-64, version 1 (SYSV), dynamically linked, BuildID[sha1]=09f02c07ed84ab72aa06d8819eb09287ec77d32d, stripped`
- **Dynamic Dependencies (`readelf -d` / `ldd`)**: ONLY 4 base system libs (`libgcc_s.so.1`, `libm.so.6`, `libc.so.6`, `ld-linux-x86-64.so.2`), zero `RPATH`/`RUNPATH`, **`0` missing deps** on `hk2.leikwanhost.com` Debian 12.
- **Version Requirements (`readelf -V` & `objdump -T`)**:
  - `GLIBC_*`: `2.2.5`, `2.3`, `2.3.4`, `2.14`, `2.16`, `2.18`, `2.27`, `2.28`, `2.30`, `2.32`, `2.33`, **`GLIBC_2.34`**
  - `GCC_*`: `GCC_3.0`, `GCC_3.3`, `GCC_4.2.0`
  - **Independently Proved Ceiling:** **`MAX GLIBC = GLIBC_2.34 <= GLIBC_2.36`** (Debian 12 bookworm compatible with 2 minor versions headroom).
- **Exported JNI Symbols (`nm -D --defined-only`)**: **`26 / 26`** `Java_ai_frankrail_rustbridge_NativeBridge_*` functions — exact 1:1 match with all 26 `native` declarations in `NativeBridge.java`.

### 3.3 Rust Native Unit Tests (`9/9` Passed on Both OSes)
- **Windows (`rustc 1.100.0`, [`win_cargo_test.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/win_cargo_test.log))**: `cargo test --release --offline` → **`9 passed, 0 failed`**, exit `0`.
- **Linux (`rustc 1.100.0`, WSL2 isolated `--target-dir /tmp/...`, [`linux_cargo_test.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/linux_cargo_test.log))**: `cargo test --release --offline --target x86_64-unknown-linux-gnu` → **`9 passed, 0 failed`**, exit `0`.

---

## 4. Dual-Platform JVM Verification (Linux Debian 12 + WSL2 + Windows)

### 4.1 Real Production-Target Debian 12 (`hk2.leikwanhost.com`) Isolated Smoke Test ([`hk2_debian12_smoke.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/hk2_debian12_smoke.log))
- **Host:** `Debian GNU/Linux 12 (bookworm)`, `ldd (Debian GLIBC 2.36-9+deb12u14) 2.36`, `OpenJDK 17.0.20.1`.
- **Isolation:** Uploaded `frankrail-rust-bridge-0.1.1.jar` to `/tmp/frankrail-verify-r3` only; compiled & executed independent `Hk2SmokeR3` (`-Xmx192m`, read-only prod `MTR-fabric-4.0.5+1.20.1-destination-sign.jar` on `-cp`):
  ```text
  [hk2-r3] Loaded from JAR: /tmp/frankrail-verify-r3/extract/frankrail-native-0.1.1-2fe4b77be5a90306-.../libfrankrail_native.so (platform=linux-x86_64, sha256=2fe4b77be5a903061cf903e3ee35fc04b0cd4885da0b835801e95cbe458c722b, selfTest=0x46520100, java=17.0.20.1, os=Linux/amd64)
  [hk2-r3] ALL 6 JNI SUBSYSTEMS PASSED! 64c x 2048r = 131.09 us/tick | png=8345 B | ov=-1088 | badSim=-10 | statsLen=12
  [hk2-r3] -Dfrankrail.rust=false respected (native load skipped, isLoaded=false)
  VERIFIED_REMOVED: /tmp/frankrail-verify-r3
  CLEAN_TMP: zero frankrail files left in /tmp
  ```
- Verified `deleteOnExit()` left `total 0` files in `extract/` after JVM exit, and `rm -rf /tmp/frankrail-verify-r3` left zero `frankrail` files anywhere in `/tmp`.

### 4.2 Full `TrackBDiffBenchmark` Differential & Throughput Parity (Freshly Compiled Against `0.1.1` JAR on Both OSes)
Both WSL2 Debian Linux ([`wsl2_trackb_micro_results.json`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/wsl2_trackb_micro_results.json)) and Windows 11 ([`win_trackb_micro_results.json`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/win_trackb_micro_results.json)) loaded their bundled natives directly from inside `frankrail-rust-bridge-0.1.1.jar` on real `jcmbench` data (`443 stations, 1,306 platforms, 12,468 rails, 304 routes`):

| Differential Check / Kernel | Verified Parity (Both OS) | Windows `x86_64` (`OpenJDK 17`) | WSL2 Linux `x86_64` (`OpenJDK 21`) |
| --- | :---: | ---: | ---: |
| **JAR Extraction + `nativeSelfTest()`** | `0x46520100` | `windows-x86_64` OK | `linux-x86_64` OK (`0` leftovers) |
| **`findClosePlatform` (2,000 q, single / batch)** | `2,000 / 2,000` | `1,217.5×` (`0.0816 ms`) / `1,475.1×` (`0.0674 ms`) | `1,019.1×` (`0.0932 ms`) / `1,072.3×` (`0.0886 ms`) |
| **Rail Cull + Tessellate (`12,468 → 166`, `21,020` segs)** | `166 / 166` (`<=1.14e-13`) | `5.09×` (`3.441 → 0.676 ms`) | `1.99×` (`1.865 → 0.935 ms`) |
| **Server Client Filter (`4` clients × `12,468`)** | `598 / 598` | `28.69×` (`1.645 → 0.0573 ms`) | `23.07×` (`1.338 → 0.0580 ms`) |
| **Server Client Filter (`64` clients `#0..#63`)** | **`64 / 64` (`4,262` pairs)** | `15.63×` (`15.403 → 0.9852 ms`) | `15.88×` (`16.149 → 1.0171 ms`) |
| **Overflow (`raw=-5286`) + JNI Error No-Grow + Legacy `-3`** | `true` / `true` / `-3` | PASS | PASS |
| **Tess Overflow `-1` + Same-Count Replace + `p2.y` Hash & Index** | `-1` / `true` / `true` / `true` | PASS | PASS |
| **`VehiclePosition` Overlap (`10,000` q)** | `10,000 / 10,000` (`0.0`) | `1.82×` (`2.412 → 1.325 ms`) | `1.69×` (`2.450 → 1.448 ms`) |
| **Vehicle 4×4 Matrices (`6,144` mats)** | `6,144 / 6,144` (`0.0`) | `4.24×` (`0.2640 → 0.0623 ms`) | `2.37×` (`0.1231 → 0.0519 ms`) |
| **Color-Strip ABGR (`1,306` platforms)** | `1,306 / 1,306` | exact | exact |
| **304 Route Maps (`512×128`, PNG / RGBA)** | **Bit-exact `94e12390733ae3b0`** (`1,980,168` B) | `164.1×` (`4.97 ms`) / `263.4×` (`3.10 ms`) | `68.1×` (`5.97 ms`) / `91.3×` (`4.46 ms`) |

---

## 5. Exclusive-GPU Live Fabric 1.20.1 A/B Certification (`0.1.1`)

Executed a fresh 4-run alternating A/B pair (`cert011-off-1 → cert011-on-1 → cert011-off-2 → cert011-on-2`) via `bench-run/launch_trackb.py` on 100% exclusive CPU + RTX 5060 GPU (`1600×900`, render distance `12`, `warmup=20.0s`, `scale=0.75`, `passes=2`, `24` mods with `frankrail-rust-bridge-0.1.1.jar` only).  
**Raw artifacts:** [`logs-b-011/live_ab/`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/live_ab/) and [`live_ab_audit.log`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/verification/logs-b-011/live_ab_audit.log).

### 5.1 Stability, Startup Banner & Hook Verification
- **Exit codes:** **4 / 4 exited with code `0`** (`143.7s`, `144.0s`, `143.2s`, `140.1s`).
- **Log hygiene:** **0** `frankrail-rust-bridge`, Mixin, or JNI warnings/errors/exceptions across all 4 logs (`launch_cert011-*.log`).
- **Confirmed `0.1.1` load in `on-1`/`on-2`:** `frankrail-rust-bridge 0.1.1` → extracted `frankrail-native-0.1.1-ecb723fab8e045ce-*/frankrail_native.dll` (`platform=windows-x86_64`, `sha256=ecb723fab8...`, `JNI self-test PASSED (0x46520100)`).
- **Hook Activity:**
  - `cert011-off-1` & `cert011-off-2`: **strictly `0`** across all 7 hook counters and all 12 `native_stats` slots.
  - `cert011-on-1` / `cert011-on-2`: **`1,704,139` / `1,660,946`** platform lookups (**`99.08%` / `99.02%`** L1 hit rate, only `25`/`26` syncs), **`3,541,641` / `3,455,731`** dynTex hits (**`99.70%`** hit rate), **`32` / `34`** color strips, **`3,857` / `3,389`** rails tessellated (`524,920` / `462,100` segments), **`34,953` / `33,771`** server sim ticks (`3.33M` / `3.20M` visible pairs), **`6,886,908` / `6,788,134`** `VehiclePosition` ops.

### 5.2 Reproduced Live Performance Gains (`cert011-on-*` vs `cert011-off-*`)

| Live Metric (Exclusive CPU + RTX 5060) | `cert011-off-1` / `off-2` (**OFF Mean**) | `cert011-on-1` / `on-2` (**ON Mean**) | **Verified Delta (`0.1.1` ON vs OFF)** |
| --- | ---: | ---: | ---: |
| **Overall Client Mean FPS** | `67.22 / 65.96` (**`66.59 FPS`**) | `81.77 / 82.38` (**`82.08 FPS`**) | **`+23.25%` (`+15.49 FPS`)** |
| **Overall Client Mean Frame Time** | `14.88 / 15.16` (**`15.02 ms`**) | `12.23 / 12.14` (**`12.19 ms`**) | **`-18.87%`** |
| **`shuyuan_fly` Mean FPS** *(p95 ms)* | `39.67 / 39.81` (**`39.74`**) *(`57.34`)* | `47.62 / 51.15` (**`49.38`**) *(`50.56`)* | **`+24.27%`** *(`-11.82%` p95)* |
| **`duhui_fly` Mean FPS** *(p95 / p99 ms)* | `91.48 / 92.19` (**`91.84`**) *(`20.00` / `26.86`)* | `114.21 / 110.30` (**`112.25`**) *(`15.75` / `22.57`)* | **`+22.24%`** *(`-21.24%` / `-15.96%`)* |
| **`shuyuan_hold` Mean FPS** *(p95 / p99 ms)* | `64.65 / 63.87` (**`64.26`**) *(`21.44` / `30.19`)* | `74.75 / 74.05` (**`74.40`**) *(`18.62` / `25.10`)* | **`+15.78%`** *(`-13.18%` / `-16.85%`)* |
| **`duhui_hold` Mean FPS** *(p95 / p99 ms)* | `102.39 / 95.86` (**`99.12`**) *(`15.05` / `20.78`)* | `126.75 / 127.11` (**`126.93`**) *(`11.78` / `17.05`)* | **`+28.05%`** *(`-21.70%` / `-17.97%`)* |
| **MTR `Simulator.tick` Mean** | `1,826.12 / 1,907.90` (**`1,867.01 µs`**) | `689.97 / 661.71` (**`675.84 µs`**) | **`-63.80%` (`2.76×` faster)** |
| **MTR `Simulator.tick` p95 / p99** | `6,550.85` / `10,652.65 µs` | `2,880.00` / `5,305.00 µs` | **`-56.04%` (`2.27×`)** / **`-50.20%` (`2.01×`)** |
| **Integrated Server MSPT Mean** | `5.846 / 6.089` (**`5.968 ms`**) | `5.168 / 5.062` (**`5.115 ms`**) | **`-14.29%` (`1.17×` faster)** |
| **Integrated Server MSPT p50 / p95 / p99** | `2.987` / `26.784` / `44.899 ms` | `2.710` / `21.697` / `35.024 ms` | **`-9.31%`** / **`-18.99%`** / **`-21.99%`** |

*(Note: Both ON runs beat both OFF runs cleanly across every primary metric — `81.77`/`82.38` vs `67.22`/`65.96` FPS, `689.97`/`661.71` vs `1,826.12`/`1,907.90` µs `Simulator.tick`, and `5.168`/`5.062` vs `5.846`/`6.089` ms MSPT — confirming zero order bias and zero regressions from the `0.1.1` safety/dual-platform changes.)*

---

## 6. Deployment Sign-Off & Guidance

- **Client Modpacks (Windows + Linux `x86_64`)**: **APPROVED FOR IMMEDIATE ROLLOUT** (`frankrail-rust-bridge-0.1.1.jar`, SHA-256 `C20815E7F8CABFD4DA86E95A97D0C61EAE10F5281B539B3B5B30A5FC66E2E3D9`).
- **Dedicated Production Server (`hk2.leikwanhost.com` `server1`)**: **APPROVED FOR STAGED CUTOVER** per [`DEPLOY-PROD-0.1.1.md`](file:///C:/Users/frankniubi/Downloads/mtr-optimize/frankrail-rust/track-b-fabric-native/DEPLOY-PROD-0.1.1.md) §4–5: disable `mtr-server-accel-0.1.0.jar` in staging first (never co-install both active) and verify staging MC main-thread MSPT against the current `mtr-server-accel` baseline (which additionally includes `BlockWithEntityMixin` + `VehicleMixin`); instant rollback via `-Dfrankrail.rust=false` or JAR swap is verified lossless.
