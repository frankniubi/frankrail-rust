package ai.frankrail.rustbridge;

import ai.frankrail.rustbridge.mixin.RailMathAccessor;
import org.mtr.core.data.Rail;
import org.mtr.core.data.RailMath;

import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.util.Locale;

/**
 * Low-level dual-platform JNI bridge to bundled native libraries:
 * <ul>
 *   <li>Windows x86_64: {@code /natives/windows-x86_64/frankrail_native.dll}</li>
 *   <li>Linux x86_64 (glibc &lt;= 2.36 / Debian 12+): {@code /natives/linux-x86_64/libfrankrail_native.so}</li>
 * </ul>
 * Uses a deterministic SHA-256 keyed cache directory ({@code frankrail-native-0.2.0-<sha16>}) so
 * Windows launches reuse the extracted DLL instead of creating unbounded temp directories.
 * <p>
 * Struct byte sizes match Rust {@code #[repr(C)]} ABI verified by {@code cargo test}:
 * <ul>
 *   <li>{@code RailMathDesc}: 120 bytes</li>
 *   <li>{@code BatchRailInput}: 168 bytes</li>
 *   <li>{@code PackedRailVertex}: 36 bytes</li>
 *   <li>{@code CarriageInput}: 72 bytes</li>
 *   <li>{@code RouteMapSpec}: 40 bytes</li>
 * </ul>
 */
public final class NativeBridge {

	public static final String MOD_VERSION = "0.3.0";
	public static final int MAGIC_OK = 0x4652_0100;
	public static final int ABI_VERSION_0_2_0 = 0x4652_0200;
	public static final byte PF_EDGE_ONE_WAY = 1;
	public static final byte PF_EDGE_CAN_TURN_BACK = 2;
	public static final int SERVER_DELTA_OP_ADDED = 0;
	public static final int SERVER_DELTA_OP_DIRTY = 1;
	public static final int SERVER_DELTA_OP_REMOVED = 2;
	/**
	 * Disjoint offset separating variable-length query overflow returns
	 * ({@code <= -1025}, encoding {@code -(1024 + requiredCount)}) from non-overflow JNI error codes
	 * ({@code -1}, {@code -2}, {@code -3}, {@code -10}, {@code -99}).
	 */
	public static final int SERVER_FILTER_OVERFLOW_OFFSET = 1024;
	public static final int RAIL_MATH_DESC_BYTES = 120;
	public static final int BATCH_RAIL_INPUT_BYTES = 168;
	public static final int PACKED_RAIL_VERTEX_BYTES = 36;
	public static final int CARRIAGE_INPUT_BYTES = 72;
	public static final int ROUTE_MAP_SPEC_BYTES = 40;

	private static volatile boolean loaded = false;
	private static volatile boolean hasV2Abi = false;
	private static volatile int loadedAbiVersion = 0;
	private static volatile String loadedPath = null;
	private static volatile String loadedPlatform = null;
	private static volatile String loadedSha256 = null;
	private static volatile String loadError = null;

	private NativeBridge() {
	}

	/**
	 * Returns {@code true} iff {@code ret} from {@link #nativeServerFilterClientsAll}
	 * encodes a buffer overflow rather than a non-overflow JNI error code ({@code -1/-2/-10/-99}).
	 */
	public static boolean isServerFilterOverflow(int ret) {
		return ret < -SERVER_FILTER_OVERFLOW_OFFSET && ret != Integer.MIN_VALUE;
	}

	/**
	 * Decodes the required pair count from an overflow return value verified by
	 * {@link #isServerFilterOverflow(int)}; returns {@code -1} if {@code ret} is not an overflow code.
	 */
	public static int decodeServerFilterOverflowPairs(int ret) {
		if (!isServerFilterOverflow(ret)) {
			return -1;
		}
		return (-ret) - SERVER_FILTER_OVERFLOW_OFFSET;
	}

	/**
	 * Resolves bundled native resource descriptor for the given OS &amp; CPU architecture,
	 * returning {@code {platformId, fileName, resourcePath}} or {@code null} on unsupported platforms.
	 * Uses {@code os.startsWith("win")} so macOS ({@code "Darwin"}) never false-matches.
	 */
	public static String[] resolvePlatformResource(String osName, String osArch) {
		final String os = osName == null ? "" : osName.toLowerCase(Locale.ROOT);
		final String arch = osArch == null ? "" : osArch.toLowerCase(Locale.ROOT);
		final boolean isX86_64 = "amd64".equals(arch) || "x86_64".equals(arch);
		if (!isX86_64) {
			return null;
		}
		if (os.startsWith("win")) {
			return new String[]{"windows-x86_64", "frankrail_native.dll", "/natives/windows-x86_64/frankrail_native.dll"};
		}
		if (os.startsWith("linux")) {
			return new String[]{"linux-x86_64", "libfrankrail_native.so", "/natives/linux-x86_64/libfrankrail_native.so"};
		}
		return null;
	}

	private static String sha256Hex(byte[] data) {
		try {
			final byte[] digest = MessageDigest.getInstance("SHA-256").digest(data);
			final char[] hex = "0123456789abcdef".toCharArray();
			final char[] out = new char[digest.length * 2];
			for (int i = 0; i < digest.length; i++) {
				final int v = digest[i] & 0xFF;
				out[i * 2] = hex[v >>> 4];
				out[i * 2 + 1] = hex[v & 0x0F];
			}
			return new String(out);
		} catch (Exception e) {
			return "unknown";
		}
	}

	private static Path extractOrReuseCachedNative(byte[] nativeBytes, String fileName, String fullSha) throws IOException {
		final String shortSha = fullSha.length() >= 16 ? fullSha.substring(0, 16) : fullSha;
		final String extractDirProp = System.getProperty("frankrail.rust.extractDir");
		final Path baseDir = (extractDirProp != null && !extractDirProp.isEmpty())
				? Path.of(extractDirProp).toAbsolutePath()
				: Path.of(System.getProperty("java.io.tmpdir")).toAbsolutePath();
		final Path cacheDir = baseDir.resolve("frankrail-native-" + MOD_VERSION + "-" + shortSha);
		Files.createDirectories(cacheDir);

		final Path libPath = cacheDir.resolve(fileName);
		if (matchesExistingFile(libPath, nativeBytes.length, fullSha)) {
			return libPath;
		}

		final Path tmpFile = cacheDir.resolve(fileName + ".tmp-" + ProcessHandle.current().pid() + "-" + System.nanoTime());
		Files.write(tmpFile, nativeBytes);
		try {
			Files.move(tmpFile, libPath, StandardCopyOption.REPLACE_EXISTING);
			return libPath;
		} catch (IOException moveErr) {
			// Another JVM process may already hold an open handle to libPath on Windows.
			// If libPath already has the exact matching SHA-256, reuse it cleanly and drop tmpFile.
			if (matchesExistingFile(libPath, nativeBytes.length, fullSha)) {
				Files.deleteIfExists(tmpFile);
				return libPath;
			}
			// Fallback: load directly from our unique temp file and mark deleteOnExit.
			tmpFile.toFile().deleteOnExit();
			return tmpFile;
		}
	}

	private static boolean matchesExistingFile(Path path, int expectedLength, String expectedSha) {
		try {
			if (!Files.isRegularFile(path) || Files.size(path) != expectedLength) {
				return false;
			}
			return expectedSha.equals(sha256Hex(Files.readAllBytes(path)));
		} catch (IOException ignored) {
			return false;
		}
	}

	public static synchronized boolean ensureLoaded() {
		if (loaded) {
			return true;
		}
		if (loadError != null) {
			return false;
		}
		try {
			final String explicitPath = System.getProperty("frankrail.rust.lib", System.getProperty("frankrail.rust.dll"));
			if (explicitPath != null && !explicitPath.isEmpty()) {
				final Path p = Path.of(explicitPath).toAbsolutePath();
				final byte[] bytes = Files.readAllBytes(p);
				System.load(p.toString());
				loadedPath = p.toString();
				loadedPlatform = "explicit";
				loadedSha256 = sha256Hex(bytes);
			} else {
				final String osName = System.getProperty("os.name", "");
				final String osArch = System.getProperty("os.arch", "");
				final String[] plat = resolvePlatformResource(osName, osArch);
				if (plat == null) {
					loadError = "Unsupported platform for bundled native library: os=" + osName + ", arch=" + osArch;
					return false;
				}
				final String platformId = plat[0];
				final String fileName = plat[1];
				final String resourcePath = plat[2];
				final byte[] nativeBytes;
				try (InputStream in = NativeBridge.class.getResourceAsStream(resourcePath)) {
					if (in == null) {
						loadError = "Bundled native library resource missing: " + resourcePath;
						return false;
					}
					nativeBytes = in.readAllBytes();
				}
				final String fullSha = sha256Hex(nativeBytes);
				final Path libPath = extractOrReuseCachedNative(nativeBytes, fileName, fullSha);
				System.load(libPath.toAbsolutePath().toString());
				loadedPath = libPath.toAbsolutePath().toString();
				loadedPlatform = platformId;
				loadedSha256 = fullSha;
			}
			final int magic = nativeSelfTest();
			if (magic != MAGIC_OK) {
				loadError = String.format("nativeSelfTest returned 0x%08X (expected 0x%08X)", magic, MAGIC_OK);
				return false;
			}
			try {
				final int abi = nativeGetAbiVersion();
				loadedAbiVersion = abi;
				hasV2Abi = (abi >= ABI_VERSION_0_2_0);
			} catch (UnsatisfiedLinkError ignored) {
				// Graceful compatibility if a 0.1.1 native binary is loaded explicitly via -Dfrankrail.rust.lib
				loadedAbiVersion = MAGIC_OK;
				hasV2Abi = false;
			}
			loaded = true;
			return true;
		} catch (Throwable t) {
			loadError = t.getClass().getSimpleName() + ": " + t.getMessage();
			return false;
		}
	}

	public static boolean isLoaded() {
		return loaded;
	}

	/** True when the loaded native library exports all 16 {@code 0.2.0} JNI kernels ({@code ABI >= 0x46520200}). */
	public static boolean hasV2Abi() {
		return loaded && hasV2Abi;
	}

	public static int getLoadedAbiVersion() {
		return loadedAbiVersion;
	}

	public static String getLoadedPath() {
		return loadedPath;
	}

	public static String getLoadedPlatform() {
		return loadedPlatform;
	}

	public static String getLoadedSha256() {
		return loadedSha256;
	}

	public static String getLoadError() {
		return loadError;
	}

	public static ByteBuffer allocDirect(int bytes) {
		return ByteBuffer.allocateDirect(bytes).order(ByteOrder.nativeOrder());
	}

	/**
	 * Packs one MTR {@link RailMath} into 120 bytes at {@code byteOffset} matching Rust {@code RailMathDesc}.
	 */
	public static void packRailMathDesc(ByteBuffer buf, int byteOffset, RailMath railMath, int light) {
		if (railMath == null) {
			for (int i = 0; i < RAIL_MATH_DESC_BYTES; i += 8) {
				buf.putLong(byteOffset + i, 0L);
			}
			return;
		}
		final RailMathAccessor acc = (RailMathAccessor) railMath;
		buf.putDouble(byteOffset, acc.frankrail$getH1());
		buf.putDouble(byteOffset + 8, acc.frankrail$getK1());
		buf.putDouble(byteOffset + 16, acc.frankrail$getH2());
		buf.putDouble(byteOffset + 24, acc.frankrail$getK2());
		buf.putDouble(byteOffset + 32, acc.frankrail$getR1());
		buf.putDouble(byteOffset + 40, acc.frankrail$getR2());
		buf.putDouble(byteOffset + 48, acc.frankrail$getTStart1());
		buf.putDouble(byteOffset + 56, acc.frankrail$getTEnd1());
		buf.putDouble(byteOffset + 64, acc.frankrail$getTStart2());
		buf.putDouble(byteOffset + 72, acc.frankrail$getTEnd2());
		buf.putDouble(byteOffset + 80, acc.frankrail$getVerticalRadius());
		buf.putLong(byteOffset + 88, acc.frankrail$getYStart());
		buf.putLong(byteOffset + 96, acc.frankrail$getYEnd());
		int flags = 0;
		if (acc.frankrail$getReverseT1()) flags |= 1;
		if (acc.frankrail$getReverseT2()) flags |= 2;
		if (acc.frankrail$getIsStraight1()) flags |= 4;
		if (acc.frankrail$getIsStraight2()) flags |= 8;
		buf.putInt(byteOffset + 104, flags);
		final Rail.Shape shape = acc.frankrail$getShape();
		buf.putInt(byteOffset + 108, shape != null ? shape.ordinal() : 0);
		buf.putInt(byteOffset + 112, light);
		buf.putInt(byteOffset + 116, 0);
	}

	/**
	 * Packs raw RailMath parameters into 120 bytes (usable outside Mixin/Minecraft runtime in standalone benchmarks).
	 */
	public static void packRailMathDescRaw(
			ByteBuffer buf, int byteOffset,
			double h1, double k1, double h2, double k2,
			double r1, double r2,
			double tStart1, double tEnd1, double tStart2, double tEnd2,
			double verticalRadius, long yStart, long yEnd,
			boolean reverseT1, boolean reverseT2, boolean isStraight1, boolean isStraight2,
			int shapeOrdinal, int light
	) {
		buf.putDouble(byteOffset, h1);
		buf.putDouble(byteOffset + 8, k1);
		buf.putDouble(byteOffset + 16, h2);
		buf.putDouble(byteOffset + 24, k2);
		buf.putDouble(byteOffset + 32, r1);
		buf.putDouble(byteOffset + 40, r2);
		buf.putDouble(byteOffset + 48, tStart1);
		buf.putDouble(byteOffset + 56, tEnd1);
		buf.putDouble(byteOffset + 64, tStart2);
		buf.putDouble(byteOffset + 72, tEnd2);
		buf.putDouble(byteOffset + 80, verticalRadius);
		buf.putLong(byteOffset + 88, yStart);
		buf.putLong(byteOffset + 96, yEnd);
		int flags = (reverseT1 ? 1 : 0) | (reverseT2 ? 2 : 0) | (isStraight1 ? 4 : 0) | (isStraight2 ? 8 : 0);
		buf.putInt(byteOffset + 104, flags);
		buf.putInt(byteOffset + 108, shapeOrdinal);
		buf.putInt(byteOffset + 112, light);
		buf.putInt(byteOffset + 116, 0);
	}

	// ---- 0. Health / ABI Version / Telemetry ----
	public static native int nativeSelfTest();
	public static native long[] nativeGetStats();
	public static native int nativeGetAbiVersion();
	public static native long[] nativeGetStatsV2();

	// ---- 1. Client O(1) Spatial Hash Platform Index ----
	public static native int nativeSyncPlatforms(int count, ByteBuffer boundsBuf, ByteBuffer hasRailBuf, ByteBuffer railDescsBuf);
	public static native void nativeInvalidatePlatforms();
	public static native int nativeFindClosePlatform(int x, int y, int z, int radius);
	public static native int nativeFindClosePlatformBatch(int count, ByteBuffer queriesBuf, ByteBuffer resultsBuf);

	// ---- 2. Client Zero-Alloc DynamicTextureCache Native TTL Table ----
	public static native int nativeDynTexLookup(long keyLo, long keyHi, long nowMs);
	public static native int nativeDynTexStore(long keyLo, long keyHi, long nowMs, long ttlMs);
	public static native void nativeDynTexInvalidate();

	// ---- 3. Client/Render Parallel Rail Spline Tessellator & Frustum Culler ----
	public static native int nativeTessellateSingleRail(ByteBuffer descBuf, double interval, float offsetRadius1, float offsetRadius2, ByteBuffer outSegmentsBuf);
	public static native int nativeTessellateAndCullBatch(
			int railCount, ByteBuffer railsBuf,
			double camX, double camY, double camZ, double renderDist,
			float yawCos, float yawSin, float pitchCos, float pitchSin,
			double interval, float halfWidth, float yOffset,
			boolean useFrustumPlanes, double[] frustumPlanes24,
			ByteBuffer outVboBuf, int[] outSummary3
	);

	// ---- 4. Client/Render Batch Vehicle 4x4 Transform Matrix Solver ----
	public static native int nativeSolveVehicleTransforms(int count, ByteBuffer carriagesBuf, double camX, double camY, double camZ, ByteBuffer outMatricesBuf);

	// ---- 5. Server/Client Native 2D Texture Rasterizer (tiny-skia + PNG) ----
	public static native int nativeRasterizeColorStrip(int[] routeColorsRgb, int[] outAbgr);
	public static native int nativeRasterizeRouteMapRgba(
			int width, int height, int routeColorRgb, int bgColorRgba,
			int stationCount, int currentStationIdx, long interchangeMask,
			int flags, int secondaryColorRgb, ByteBuffer outRgbaBuf
	);
	public static native byte[] nativeRasterizeRouteMapPng(
			int width, int height, int routeColorRgb, int bgColorRgba,
			int stationCount, int currentStationIdx, long interchangeMask,
			int flags, int secondaryColorRgb
	);
	public static native int nativeRasterizeRouteMapsBatch(int count, ByteBuffer specsBuf, boolean encodePng, long[] outSummary3);

	// ---- 6. Server-side Native Rail/Signal Batch Tick & Vehicle Interval Solver ----
	public static native long nativeServerCreateSim();
	public static native void nativeServerDestroySim(long simId);
	public static native int nativeServerSyncRails(
			long simId, int railCount, ByteBuffer boundsBuf,
			ByteBuffer sigOffsetsBuf, ByteBuffer sigColorsBuf, int sigColorsCount,
			ByteBuffer adjOffsetsBuf, ByteBuffer adjTargetsBuf, int adjTargetsCount
	);
	public static native int nativeServerFilterClientRails(long simId, int clientCount, ByteBuffer clientsBuf, ByteBuffer outPairsBuf);
	public static native int nativeServerFilterClientsAll(long simId, int clientCount, ByteBuffer clientsBuf, ByteBuffer outPairsBuf);
	public static native int nativeServerReserveSignalBlock(long simId, int startRail, long vehicleId, long color, boolean currentlyBlocked);
	public static native int nativeServerTickBatch(long simId, long millisElapsed, int clientCount, ByteBuffer clientsBuf, ByteBuffer outEventsBuf);
	public static native void nativeServerResetVehicleSegments(long simId);
	public static native int nativeServerAddVehicleSegments(long simId, int count, ByteBuffer railIndicesBuf, ByteBuffer startsBuf, ByteBuffer endsBuf, ByteBuffer vehicleIdsBuf);
	public static native int nativeServerSolveVehicleOverlaps(
			long simId, int count, ByteBuffer railIndicesBuf, ByteBuffer startsBuf,
			ByteBuffer endsBuf, ByteBuffer reverseFlagsBuf, ByteBuffer vehicleIdsBuf, ByteBuffer outOverlapsBuf
	);

	// ---- 7. O(1) Light-Section Invalidation Index (DefaultRailMeshCache, 0.2.0) ----
	public static native void nativeRailSectionRegister(
			int id, int minSecX, int minSecY, int minSecZ,
			int maxSecX, int maxSecY, int maxSecZ
	);
	public static native void nativeRailSectionUnregister(int id);
	public static native void nativeRailSectionClear();
	public static native int nativeRailSectionQuery(int secX, int secY, int secZ, int[] outIds);

	// ---- 8. 6-Plane Gribb-Hartmann Camera Frustum + Distance Culler (0.2.0) ----
	public static native void nativeFrustumSetMatrix(
			float[] m, double camX, double camY, double camZ, double maxDistSq
	);
	public static native int nativeFrustumTestAabbBatch(float[] aabbs, int count, byte[] outMask);
	public static native void nativeFrustumGetPlanes(float[] outPlanes24);
	public static native int nativeFrustumTestRelativeAabbBatch(float[] relAabbs, int count, byte[] outMask);

	// ---- 9. Dense-ID Directed Rail-Graph Dijkstra Pathfinder (0.2.0) ----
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

	// ---- 10. Server-Side Rail Dirty Flags & Visibility Delta Tracking (0.2.0) ----
	public static native int nativeServerSyncRailDirtyFlags(long simId, int railCount, byte[] dirtyFlags);
	public static native int nativeServerFilterClientsDelta(
			long simId, int clientCount, long[] clientIds,
			ByteBuffer clientsBuf, ByteBuffer outEventsBuf
	);
}
