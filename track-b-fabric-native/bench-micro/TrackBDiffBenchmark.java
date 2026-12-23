package ai.frankrail.rustbridge.bench;

import ai.frankrail.rustbridge.ClientPlatformBridge;
import ai.frankrail.rustbridge.NativeBridge;
import ai.frankrail.rustbridge.ServerSimBridge;
import org.mtr.core.data.Data;
import org.mtr.core.data.Platform;
import org.mtr.core.data.Position;
import org.mtr.core.data.Rail;
import org.mtr.core.data.RailMath;
import org.mtr.core.data.Route;
import org.mtr.core.data.Station;
import org.mtr.core.data.VehiclePosition;
import org.mtr.core.simulation.FileLoader;
import org.mtr.core.tool.Utilities;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.LongArrayList;

import javax.imageio.ImageIO;
import java.awt.BasicStroke;
import java.awt.Color;
import java.awt.Graphics2D;
import java.awt.RenderingHints;
import java.awt.geom.Ellipse2D;
import java.awt.geom.Line2D;
import java.awt.image.BufferedImage;
import java.io.ByteArrayOutputStream;
import java.lang.reflect.Field;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.Random;

/**
 * Real-data Differential Equivalence &amp; Throughput Benchmark (Java MTR 4.0.5 vs Rust JNI).
 * Loads the REAL production {@code jcmbench/mtr/minecraft/overworld} world data directly via
 * MTR's {@link FileLoader} (1,306 platforms, 12,468 rails, 304 routes, 443 stations) and measures:
 * <ol>
 *   <li>Client {@code findClosePlatform} spatial hash index (100% ID parity + cold/hot/batch throughput)</li>
 *   <li>Render parallel Rail Spline Tessellator &amp; Frustum Culler (exact visibility + segment/VBO vertex parity + throughput)</li>
 *   <li>Server Rail Client-Proximity Filter &amp; Signal-Block Tick + VehiclePosition Interval Overlap Solver (100% bit-exact parity + throughput)</li>
 *   <li>Render batch Vehicle/Carriage/Door 4x4 Model Matrix Solver (parity + throughput)</li>
 *   <li>Server/Client 2D Route-Map / Sign / PIDS &amp; Color-Strip Rasterizer (tiny-skia + PNG vs Java AWT + ImageIO)</li>
 * </ol>
 */
public final class TrackBDiffBenchmark {

	private static final class SimpleData extends Data {
		SimpleData() {
			super();
		}
	}

	// Reflection handles for standalone non-Mixin execution against vanilla MTR jar
	private static Field fP1, fP2;
	private static Field fH1, fK1, fH2, fK2, fR1, fR2, fTS1, fTE1, fTS2, fTE2, fVR, fYS, fYE, fRT1, fRT2, fS1, fS2, fShape;
	private static Field fSignalColors;

	private static void initReflect() throws Exception {
		final Class<?> savedRailSchema = Class.forName("org.mtr.core.generated.data.SavedRailBaseSchema");
		fP1 = savedRailSchema.getDeclaredField("position1"); fP1.setAccessible(true);
		fP2 = savedRailSchema.getDeclaredField("position2"); fP2.setAccessible(true);

		final Class<?> rm = RailMath.class;
		fH1 = rm.getDeclaredField("h1"); fH1.setAccessible(true);
		fK1 = rm.getDeclaredField("k1"); fK1.setAccessible(true);
		fH2 = rm.getDeclaredField("h2"); fH2.setAccessible(true);
		fK2 = rm.getDeclaredField("k2"); fK2.setAccessible(true);
		fR1 = rm.getDeclaredField("r1"); fR1.setAccessible(true);
		fR2 = rm.getDeclaredField("r2"); fR2.setAccessible(true);
		fTS1 = rm.getDeclaredField("tStart1"); fTS1.setAccessible(true);
		fTE1 = rm.getDeclaredField("tEnd1"); fTE1.setAccessible(true);
		fTS2 = rm.getDeclaredField("tStart2"); fTS2.setAccessible(true);
		fTE2 = rm.getDeclaredField("tEnd2"); fTE2.setAccessible(true);
		fVR = rm.getDeclaredField("verticalRadius"); fVR.setAccessible(true);
		fYS = rm.getDeclaredField("yStart"); fYS.setAccessible(true);
		fYE = rm.getDeclaredField("yEnd"); fYE.setAccessible(true);
		fRT1 = rm.getDeclaredField("reverseT1"); fRT1.setAccessible(true);
		fRT2 = rm.getDeclaredField("reverseT2"); fRT2.setAccessible(true);
		fS1 = rm.getDeclaredField("isStraight1"); fS1.setAccessible(true);
		fS2 = rm.getDeclaredField("isStraight2"); fS2.setAccessible(true);
		fShape = rm.getDeclaredField("shape"); fShape.setAccessible(true);

		final Class<?> railSchema = Class.forName("org.mtr.core.generated.data.RailSchema");
		fSignalColors = railSchema.getDeclaredField("signalColors"); fSignalColors.setAccessible(true);
	}

	private static void packRailMathReflect(ByteBuffer buf, int off, RailMath rm, int light) throws Exception {
		if (rm == null) {
			for (int i = 0; i < NativeBridge.RAIL_MATH_DESC_BYTES; i += 8) buf.putLong(off + i, 0L);
			return;
		}
		final Rail.Shape shape = (Rail.Shape) fShape.get(rm);
		NativeBridge.packRailMathDescRaw(
				buf, off,
				fH1.getDouble(rm), fK1.getDouble(rm), fH2.getDouble(rm), fK2.getDouble(rm),
				fR1.getDouble(rm), fR2.getDouble(rm),
				fTS1.getDouble(rm), fTE1.getDouble(rm), fTS2.getDouble(rm), fTE2.getDouble(rm),
				fVR.getDouble(rm), fYS.getLong(rm), fYE.getLong(rm),
				fRT1.getBoolean(rm), fRT2.getBoolean(rm), fS1.getBoolean(rm), fS2.getBoolean(rm),
				shape != null ? shape.ordinal() : 0, light
		);
	}

	private static boolean javaIsPageVisible(
			double minX, double minY, double minZ, double maxX, double maxY, double maxZ,
			double camX, double camY, double camZ, double renderDist,
			float yawCos, float yawSin, float pitchCos, float pitchSin
	) {
		final double cx = Math.max(minX, Math.min(maxX, camX));
		final double cz = Math.max(minZ, Math.min(maxZ, camZ));
		final double dx = cx - camX;
		final double dz = cz - camZ;
		final double distSq = dx * dx + dz * dz;
		if (distSq > renderDist * renderDist) return false;
		if (distSq <= 1024.0) return true;
		final double fx = -yawSin * pitchCos;
		final double fy = -pitchSin;
		final double fz = yawCos * pitchCos;
		final double px = fx >= 0.0 ? maxX : minX;
		final double py = fy >= 0.0 ? maxY : minY;
		final double pz = fz >= 0.0 ? maxZ : minZ;
		return (px - camX) * fx + (py - camY) * fy + (pz - camZ) * fz >= 0.0;
	}

	public static void main(String[] args) throws Exception {
		if (args.length < 2) {
			System.err.println("Usage: TrackBDiffBenchmark <overworld_mtr_dir> <out_json_path>");
			System.exit(1);
		}
		final Path mtrDir = Path.of(args[0]).toAbsolutePath();
		final Path outJson = Path.of(args[1]).toAbsolutePath();

		initReflect();
		if (!NativeBridge.ensureLoaded()) {
			throw new IllegalStateException("Failed to load native library: " + NativeBridge.getLoadError());
		}
		final int selfTestMagic = NativeBridge.nativeSelfTest();
		if (selfTestMagic != NativeBridge.MAGIC_OK) {
			throw new IllegalStateException(String.format(Locale.ROOT, "nativeSelfTest mismatch: 0x%08X", selfTestMagic));
		}
		// Verify OS/arch resolution matrix (Windows x86_64, Linux x86_64, and clean null fallback on unsupported targets)
		final String[] winPlat = NativeBridge.resolvePlatformResource("Windows 11", "amd64");
		final String[] linPlat = NativeBridge.resolvePlatformResource("Linux", "amd64");
		final String[] linX86 = NativeBridge.resolvePlatformResource("Linux", "x86_64");
		final String[] macArm = NativeBridge.resolvePlatformResource("Mac OS X", "aarch64");
		final String[] linArm = NativeBridge.resolvePlatformResource("Linux", "aarch64");
		final boolean platformMatrixOk = winPlat != null && "windows-x86_64".equals(winPlat[0])
				&& linPlat != null && "linux-x86_64".equals(linPlat[0])
				&& linX86 != null && "linux-x86_64".equals(linX86[0])
				&& macArm == null && linArm == null;
		if (!platformMatrixOk) {
			throw new IllegalStateException("NativeBridge.resolvePlatformResource matrix check failed!");
		}
		System.out.printf(Locale.ROOT, "[bench] Loaded native library: %s (platform=%s, sha256=%s, selfTest=0x%08X, os=%s/%s)%n",
				NativeBridge.getLoadedPath(), NativeBridge.getLoadedPlatform(), NativeBridge.getLoadedSha256(),
				selfTestMagic, System.getProperty("os.name"), System.getProperty("os.arch"));

		// Load REAL production jcmbench overworld data via MTR's FileLoader
		final long loadT0 = System.nanoTime();
		final SimpleData data = new SimpleData();
		new FileLoader<>(data.stations, r -> new Station(r, data), mtrDir, "stations", true);
		new FileLoader<>(data.platforms, r -> new Platform(r, data), mtrDir, "platforms", true);
		new FileLoader<>(data.rails, Rail::new, mtrDir, "rails", true);
		new FileLoader<>(data.routes, r -> new Route(r, data), mtrDir, "routes", true);
		data.sync();
		final double loadMs = (System.nanoTime() - loadT0) / 1e6;
		System.out.printf(Locale.ROOT, "[bench] Loaded REAL jcmbench data in %.1f ms: %d stations, %d platforms, %d rails, %d routes%n",
				loadMs, data.stations.size(), data.platforms.size(), data.rails.size(), data.routes.size());

		final List<Platform> platforms = new ArrayList<>(data.platforms);
		final List<Rail> rails = new ArrayList<>(data.rails);
		final List<Route> routes = new ArrayList<>(data.routes);

		final StringBuilder json = new StringBuilder();
		json.append("{\n");
		json.append(String.format(Locale.ROOT,
				"  \"dataset\": {\"dir\": \"%s\", \"stations\": %d, \"platforms\": %d, \"rails\": %d, \"routes\": %d, \"load_ms\": %.2f},\n",
				mtrDir.toString().replace("\\", "\\\\"), data.stations.size(), platforms.size(), rails.size(), routes.size(), loadMs));

		// =========================================================================
		// 1. Client findClosePlatform (O(N) Java vs Rust O(1) Spatial Hash + L1)
		// =========================================================================
		System.out.println("\n=== [1] Client findClosePlatform Differential & Throughput ===");
		final int pCount = platforms.size();
		final ByteBuffer pBounds = NativeBridge.allocDirect(pCount * 48);
		final ByteBuffer pHasRail = NativeBridge.allocDirect(pCount);
		final ByteBuffer pDescs = NativeBridge.allocDirect(pCount * NativeBridge.RAIL_MATH_DESC_BYTES);
		for (int i = 0; i < pCount; i++) {
			final Platform p = platforms.get(i);
			final Position p1 = (Position) fP1.get(p);
			final Position p2 = (Position) fP2.get(p);
			pBounds.putLong(i * 48, p1.getX());
			pBounds.putLong(i * 48 + 8, p1.getY());
			pBounds.putLong(i * 48 + 16, p1.getZ());
			pBounds.putLong(i * 48 + 24, p2.getX());
			pBounds.putLong(i * 48 + 32, p2.getY());
			pBounds.putLong(i * 48 + 40, p2.getZ());
			final Rail r = Data.tryGet(data.positionsToRail, p1, p2);
			if (r != null && r.railMath != null) {
				pHasRail.put(i, (byte) 1);
				packRailMathReflect(pDescs, i * NativeBridge.RAIL_MATH_DESC_BYTES, r.railMath, 0);
			} else {
				pHasRail.put(i, (byte) 0);
				packRailMathReflect(pDescs, i * NativeBridge.RAIL_MATH_DESC_BYTES, null, 0);
			}
		}
		final long syncT0 = System.nanoTime();
		final int syncedP = NativeBridge.nativeSyncPlatforms(pCount, pBounds, pHasRail, pDescs);
		final double syncMs = (System.nanoTime() - syncT0) / 1e6;

		// Build 2,000 realistic query points: 1,000 in 树园北/都会中心 cluster + 1,000 near random platforms
		final Random rng = new Random(20261219L);
		final int Q = 2000;
		final int[] qx = new int[Q], qy = new int[Q], qz = new int[Q], qr = new int[Q];
		final ByteBuffer qBuf = NativeBridge.allocDirect(Q * 16);
		final ByteBuffer qOutBuf = NativeBridge.allocDirect(Q * 4);
		for (int i = 0; i < Q; i++) {
			if (i < 1000) {
				qx[i] = 100 + rng.nextInt(210);
				qy[i] = 66 + rng.nextInt(26);
				qz[i] = -395 + rng.nextInt(55);
				qr[i] = (i % 2 == 0) ? 5 : 15;
			} else {
				final Platform p = platforms.get(rng.nextInt(pCount));
				final Position mid = p.getMidPosition();
				qx[i] = (int) mid.getX() + rng.nextInt(25) - 12;
				qy[i] = (int) mid.getY() + rng.nextInt(9) - 4;
				qz[i] = (int) mid.getZ() + rng.nextInt(25) - 12;
				qr[i] = (i % 3 == 0) ? 15 : 5;
			}
			qBuf.putInt(i * 16, qx[i]);
			qBuf.putInt(i * 16 + 4, qy[i]);
			qBuf.putInt(i * 16 + 8, qz[i]);
			qBuf.putInt(i * 16 + 12, qr[i]);
		}

		// Differential check: Java exact vs Rust single & batch
		final int[] javaIdx = new int[Q];
		for (int i = 0; i < Q; i++) {
			final Position pos = new Position(qx[i], qy[i], qz[i]);
			int best = -1;
			double bestDist = Double.MAX_VALUE;
			for (int j = 0; j < pCount; j++) {
				final Platform p = platforms.get(j);
				if (p.closeTo(pos, qr[i])) {
					final double d = p.getApproximateClosestDistance(pos, data);
					if (best == -1 || Double.compare(d, bestDist) < 0) {
						best = j;
						bestDist = d;
					}
				}
			}
			javaIdx[i] = best;
		}
		NativeBridge.nativeFindClosePlatformBatch(Q, qBuf, qOutBuf);
		int singleMatches = 0, batchMatches = 0, nonNullHits = 0;
		for (int i = 0; i < Q; i++) {
			final int rSingle = NativeBridge.nativeFindClosePlatform(qx[i], qy[i], qz[i], qr[i]);
			final int rBatch = qOutBuf.getInt(i * 4);
			if (javaIdx[i] >= 0) nonNullHits++;
			if (rSingle == javaIdx[i]) singleMatches++;
			if (rBatch == javaIdx[i]) batchMatches++;
		}
		System.out.printf(Locale.ROOT, "  Sync %d platforms: %.3f ms | Parity: single=%d/%d batch=%d/%d (nonNull=%d)%n",
				syncedP, syncMs, singleMatches, Q, batchMatches, Q, nonNullHits);

		// Warmup + 5 timed runs for Java O(N) vs Rust Cold Batch vs Rust Single L1 Hot
		final int ITERS = 5;
		// Java O(N)
		for (int w = 0; w < 2; w++) {
			int sink = 0;
			for (int i = 0; i < Q; i++) {
				final Position pos = new Position(qx[i], qy[i], qz[i]);
				int best = -1; double bestDist = Double.MAX_VALUE;
				for (int j = 0; j < pCount; j++) {
					final Platform p = platforms.get(j);
					if (p.closeTo(pos, qr[i])) {
						final double d = p.getApproximateClosestDistance(pos, data);
						if (best == -1 || Double.compare(d, bestDist) < 0) { best = j; bestDist = d; }
					}
				}
				sink += best;
			}
			if (sink == Integer.MIN_VALUE) System.out.println(sink);
		}
		final double[] javaPlatMs = new double[ITERS];
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			int sink = 0;
			for (int i = 0; i < Q; i++) {
				final Position pos = new Position(qx[i], qy[i], qz[i]);
				int best = -1; double bestDist = Double.MAX_VALUE;
				for (int j = 0; j < pCount; j++) {
					final Platform p = platforms.get(j);
					if (p.closeTo(pos, qr[i])) {
						final double d = p.getApproximateClosestDistance(pos, data);
						if (best == -1 || Double.compare(d, bestDist) < 0) { best = j; bestDist = d; }
					}
				}
				sink += best;
			}
			javaPlatMs[it] = (System.nanoTime() - t0) / 1e6;
			if (sink == Integer.MIN_VALUE) System.out.println(sink);
		}

		// Rust JNI single-call L1 hot (2000 calls per iter, 50x inner repeat to measure cleanly)
		final double[] rustPlatSingleMs = new double[ITERS];
		for (int w = 0; w < 20; w++) {
			for (int i = 0; i < Q; i++) NativeBridge.nativeFindClosePlatform(qx[i], qy[i], qz[i], qr[i]);
		}
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			int sink = 0;
			for (int r = 0; r < 50; r++) {
				for (int i = 0; i < Q; i++) {
					sink += NativeBridge.nativeFindClosePlatform(qx[i], qy[i], qz[i], qr[i]);
				}
			}
			rustPlatSingleMs[it] = ((System.nanoTime() - t0) / 1e6) / 50.0;
			if (sink == Integer.MIN_VALUE) System.out.println(sink);
		}

		// Rust JNI batch cold spatial hash (no L1 cache!)
		final double[] rustPlatBatchMs = new double[ITERS];
		for (int w = 0; w < 10; w++) NativeBridge.nativeFindClosePlatformBatch(Q, qBuf, qOutBuf);
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			for (int r = 0; r < 50; r++) {
				NativeBridge.nativeFindClosePlatformBatch(Q, qBuf, qOutBuf);
			}
			rustPlatBatchMs[it] = ((System.nanoTime() - t0) / 1e6) / 50.0;
		}
		final double jPlatMean = mean(javaPlatMs), rPlatSingleMean = mean(rustPlatSingleMs), rPlatBatchMean = mean(rustPlatBatchMs);
		System.out.printf(Locale.ROOT, "  2,000 queries: Java O(N)=%.3f ms | Rust Single JNI=%.4f ms (%.1fx) | Rust Cold Batch=%.4f ms (%.1fx)%n",
				jPlatMean, rPlatSingleMean, jPlatMean / rPlatSingleMean, rPlatBatchMean, jPlatMean / rPlatBatchMean);

		json.append(String.format(Locale.ROOT,
				"  \"platform_index\": {\"queries\": %d, \"non_null_hits\": %d, \"single_parity\": %d, \"batch_parity\": %d, \"sync_ms\": %.3f, \"java_ms\": %.3f, \"rust_single_jni_ms\": %.4f, \"rust_cold_batch_ms\": %.4f, \"speedup_single\": %.2f, \"speedup_batch\": %.2f},\n",
				Q, nonNullHits, singleMatches, batchMatches, syncMs, jPlatMean, rPlatSingleMean, rPlatBatchMean, jPlatMean / rPlatSingleMean, jPlatMean / rPlatBatchMean));

		// =========================================================================
		// 2. Render Parallel Rail Spline Tessellator & Frustum Culler (12,468 rails!)
		// =========================================================================
		System.out.println("\n=== [2] Render Rail Spline Tessellator & Frustum Culler (12,468 real rails) ===");
		final int rCount = rails.size();
		final ByteBuffer batchRailsBuf = NativeBridge.allocDirect(rCount * NativeBridge.BATCH_RAIL_INPUT_BYTES);
		for (int i = 0; i < rCount; i++) {
			final Rail r = rails.get(i);
			final int off = i * NativeBridge.BATCH_RAIL_INPUT_BYTES;
			packRailMathReflect(batchRailsBuf, off, r.railMath, 0x00F000F0);
			batchRailsBuf.putDouble(off + 120, r.railMath.minX);
			batchRailsBuf.putDouble(off + 128, r.railMath.minY);
			batchRailsBuf.putDouble(off + 136, r.railMath.minZ);
			batchRailsBuf.putDouble(off + 144, r.railMath.maxX);
			batchRailsBuf.putDouble(off + 152, r.railMath.maxY);
			batchRailsBuf.putDouble(off + 160, r.railMath.maxZ);
		}
		// Camera at 树园北 facing east (-90 deg yaw, +10 deg pitch), renderDistance=192m
		final double camX = 186.5, camY = 78.0, camZ = -370.5, renderDist = 192.0;
		final float yawRad = (float) Math.toRadians(-90.0), pitchRad = (float) Math.toRadians(10.0);
		final float yawCos = (float) Math.cos(yawRad), yawSin = (float) Math.sin(yawRad);
		final float pitchCos = (float) Math.cos(pitchRad), pitchSin = (float) Math.sin(pitchRad);

		// Differential check: visibility count + exact segment coords on first 500 visible rails
		final ByteBuffer desc1 = NativeBridge.allocDirect(NativeBridge.RAIL_MATH_DESC_BYTES);
		final ByteBuffer segOut = NativeBridge.allocDirect(8192 * 80);
		int javaVisRails = 0, javaTotalSegs = 0, segCountMatches = 0, checkedRails = 0;
		double maxSegCoordErr = 0.0;
		for (int i = 0; i < rCount; i++) {
			final Rail r = rails.get(i);
			final RailMath rm = r.railMath;
			if (!javaIsPageVisible(rm.minX, rm.minY, rm.minZ, rm.maxX, rm.maxY, rm.maxZ,
					camX, camY, camZ, renderDist, yawCos, yawSin, pitchCos, pitchSin)) {
				continue;
			}
			javaVisRails++;
			final List<double[]> jSegs = new ArrayList<>();
			rm.render((x1, z1, x2, z2, x3, z3, x4, z4, y1, y2) ->
					jSegs.add(new double[]{x1, z1, x2, z2, x3, z3, x4, z4, y1, y2}), 0.5, -0.5f, 0.5f);
			javaTotalSegs += jSegs.size();
			if (checkedRails < 500) {
				packRailMathReflect(desc1, 0, rm, 0);
				final int rSegs = NativeBridge.nativeTessellateSingleRail(desc1, 0.5, -0.5f, 0.5f, segOut);
				if (rSegs == jSegs.size()) {
					segCountMatches++;
					for (int s = 0; s < rSegs; s++) {
						final double[] js = jSegs.get(s);
						for (int k = 0; k < 10; k++) {
							final double err = Math.abs(js[k] - segOut.getDouble(s * 80 + k * 8));
							if (err > maxSegCoordErr) maxSegCoordErr = err;
						}
					}
				}
				checkedRails++;
			}
		}

		final int maxVerts = Math.max(javaTotalSegs * 4 + 4096, 1_000_000);
		final ByteBuffer outVbo = NativeBridge.allocDirect(maxVerts * NativeBridge.PACKED_RAIL_VERTEX_BYTES);
		final int[] summary3 = new int[3];
		NativeBridge.nativeTessellateAndCullBatch(
				rCount, batchRailsBuf, camX, camY, camZ, renderDist,
				yawCos, yawSin, pitchCos, pitchSin,
				0.5, 0.5f, 0.065f, false, null, outVbo, summary3
		);
		System.out.printf(Locale.ROOT, "  Visible rails: Java=%d vs Rust=%d | Total segments: Java=%d vs Rust=%d (verts=%d)%n",
				javaVisRails, summary3[0], javaTotalSegs, summary3[1], summary3[2]);
		System.out.printf(Locale.ROOT, "  Segment diff across %d rails: exactCountMatches=%d/%d maxCoordErr=%.3e%n",
				checkedRails, segCountMatches, checkedRails, maxSegCoordErr);

		// Throughput: Java cull + RailMath.render + VBO pack into Direct ByteBuffer vs Rust Rayon-parallel
		final ByteBuffer javaVbo = NativeBridge.allocDirect(maxVerts * NativeBridge.PACKED_RAIL_VERTEX_BYTES);
		final double[] javaTessMs = new double[ITERS];
		for (int w = 0; w < 2; w++) {
			runJavaCullAndTessellate(rails, camX, camY, camZ, renderDist, yawCos, yawSin, pitchCos, pitchSin, javaVbo);
		}
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			final int v = runJavaCullAndTessellate(rails, camX, camY, camZ, renderDist, yawCos, yawSin, pitchCos, pitchSin, javaVbo);
			javaTessMs[it] = (System.nanoTime() - t0) / 1e6;
			if (v < 0) System.out.println(v);
		}
		final double[] rustTessMs = new double[ITERS];
		for (int w = 0; w < 5; w++) {
			NativeBridge.nativeTessellateAndCullBatch(rCount, batchRailsBuf, camX, camY, camZ, renderDist,
					yawCos, yawSin, pitchCos, pitchSin, 0.5, 0.5f, 0.065f, false, null, outVbo, summary3);
		}
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			for (int r = 0; r < 5; r++) {
				NativeBridge.nativeTessellateAndCullBatch(rCount, batchRailsBuf, camX, camY, camZ, renderDist,
						yawCos, yawSin, pitchCos, pitchSin, 0.5, 0.5f, 0.065f, false, null, outVbo, summary3);
			}
			rustTessMs[it] = ((System.nanoTime() - t0) / 1e6) / 5.0;
		}
		final double jTessMean = mean(javaTessMs), rTessMean = mean(rustTessMs);
		System.out.printf(Locale.ROOT, "  Cull+Tessellate 12,468 rails -> %d VBO verts: Java=%.3f ms | Rust Rayon=%.3f ms (%.2fx)%n",
				summary3[2], jTessMean, rTessMean, jTessMean / rTessMean);

		json.append(String.format(Locale.ROOT,
				"  \"rail_tessellator\": {\"total_rails\": %d, \"java_visible_rails\": %d, \"rust_visible_rails\": %d, \"java_segments\": %d, \"rust_segments\": %d, \"vbo_vertices\": %d, \"checked_rails\": %d, \"exact_seg_count_matches\": %d, \"max_coord_err\": %.3e, \"java_ms\": %.3f, \"rust_rayon_ms\": %.3f, \"speedup\": %.2f},\n",
				rCount, javaVisRails, summary3[0], javaTotalSegs, summary3[1], summary3[2], checkedRails, segCountMatches, maxSegCoordErr, jTessMean, rTessMean, jTessMean / rTessMean));

		// =========================================================================
		// 3. Server Client-Proximity Rail Filter (4 + 64 Concurrent Clients!) + VehiclePosition Overlap Solver
		// =========================================================================
		System.out.println("\n=== [3] Server Proximity Filter (4 & 64 Concurrent Clients) & Vehicle Interval Overlap Solver ===");
		final long simId = NativeBridge.nativeServerCreateSim();
		final ByteBuffer sBounds = NativeBridge.allocDirect(rCount * 48);
		for (int i = 0; i < rCount; i++) {
			final RailMath rm = rails.get(i).railMath;
			sBounds.putLong(i * 48, rm.minX);
			sBounds.putLong(i * 48 + 8, rm.minY);
			sBounds.putLong(i * 48 + 16, rm.minZ);
			sBounds.putLong(i * 48 + 24, rm.maxX);
			sBounds.putLong(i * 48 + 32, rm.maxY);
			sBounds.putLong(i * 48 + 40, rm.maxZ);
		}
		NativeBridge.nativeServerSyncRails(simId, rCount, sBounds, null, null, 0, null, null, 0);

		final Position[] simClients = {
				new Position(186, 78, -370),
				new Position(262, 88, -372),
				new Position(-145, 65, 127),
				new Position(-414, 70, 59)
		};
		final double clientRad = 128.0;
		final ByteBuffer cBuf = NativeBridge.allocDirect(simClients.length * 32);
		for (int i = 0; i < simClients.length; i++) {
			cBuf.putLong(i * 32, simClients[i].getX());
			cBuf.putLong(i * 32 + 8, simClients[i].getY());
			cBuf.putLong(i * 32 + 16, simClients[i].getZ());
			cBuf.putLong(i * 32 + 24, (long) clientRad);
		}
		final ByteBuffer visPairsBuf = NativeBridge.allocDirect(rCount * 8);

		// Differential check (4 clients): exact (rail_idx, client_idx) parity
		final java.util.BitSet[] javaVis4 = new java.util.BitSet[simClients.length];
		for (int c = 0; c < simClients.length; c++) javaVis4[c] = new java.util.BitSet(rCount);
		int javaPairs4 = 0;
		for (int i = 0; i < rCount; i++) {
			final Rail r = rails.get(i);
			for (int c = 0; c < simClients.length; c++) {
				if (r.closeTo(simClients[c], clientRad)) {
					javaVis4[c].set(i);
					javaPairs4++;
				}
			}
		}
		final int rustPairs4 = NativeBridge.nativeServerFilterClientsAll(simId, simClients.length, cBuf, visPairsBuf);
		int pairMatches4 = 0;
		for (int i = 0; i < rustPairs4; i++) {
			final int ridx = visPairsBuf.getInt(i * 8);
			final int cid = visPairsBuf.getInt(i * 8 + 4);
			if (cid >= 0 && cid < simClients.length && javaVis4[cid].get(ridx)) pairMatches4++;
		}

		// Differential check (64 CONCURRENT CLIENTS #0..#63 across all 12,468 real rails!)
		final int N64 = 64;
		final Position[] clients64 = new Position[N64];
		final ByteBuffer cBuf64 = NativeBridge.allocDirect(N64 * 32);
		final java.util.BitSet[] javaVis64 = new java.util.BitSet[N64];
		for (int c = 0; c < N64; c++) {
			final Platform p = platforms.get((c * 19) % pCount);
			final Position mp = p.getMidPosition();
			clients64[c] = new Position(mp.getX(), mp.getY(), mp.getZ());
			cBuf64.putLong(c * 32, mp.getX());
			cBuf64.putLong(c * 32 + 8, mp.getY());
			cBuf64.putLong(c * 32 + 16, mp.getZ());
			cBuf64.putLong(c * 32 + 24, (long) clientRad);
			javaVis64[c] = new java.util.BitSet(rCount);
		}
		int javaPairs64 = 0;
		for (int i = 0; i < rCount; i++) {
			final Rail r = rails.get(i);
			for (int c = 0; c < N64; c++) {
				if (r.closeTo(clients64[c], clientRad)) {
					javaVis64[c].set(i);
					javaPairs64++;
				}
			}
		}
		// First call with intentionally small buffer (128 pairs) -> MUST return -(1024 + javaPairs64) (unambiguous overflow signaling!)
		final ByteBuffer tinyPairs64 = NativeBridge.allocDirect(128 * 8);
		final int overflowSig64 = NativeBridge.nativeServerFilterClientsAll(simId, N64, cBuf64, tinyPairs64);
		final boolean overflowSignaled64 = NativeBridge.isServerFilterOverflow(overflowSig64)
				&& NativeBridge.decodeServerFilterOverflowPairs(overflowSig64) == javaPairs64
				&& ServerSimBridge.computeGrowPairsCapacity(overflowSig64, 128) >= javaPairs64;
		// Verify non-overflow JNI error codes (-10 unknown simId, -1/-2/-99/MIN_VALUE) NEVER trigger buffer growth!
		final int unknownSimErr = NativeBridge.nativeServerFilterClientsAll(999_999_999L, N64, cBuf64, tinyPairs64);
		final boolean jniErrorNoSpuriousGrowOk = (unknownSimErr == -10)
				&& !NativeBridge.isServerFilterOverflow(unknownSimErr)
				&& ServerSimBridge.computeGrowPairsCapacity(unknownSimErr, 4) == -1
				&& ServerSimBridge.computeGrowPairsCapacity(-1, 0) == -1
				&& ServerSimBridge.computeGrowPairsCapacity(-2, 0) == -1
				&& ServerSimBridge.computeGrowPairsCapacity(-99, 0) == -1
				&& ServerSimBridge.computeGrowPairsCapacity(Integer.MIN_VALUE, 0) == -1
				&& ServerSimBridge.computeGrowPairsCapacity(-(NativeBridge.SERVER_FILTER_OVERFLOW_OFFSET + 4), 8) == -1;
		// Retry with exact grown buffer -> MUST match 100% of pairs across ALL 64 clients (#0..#63)!
		final ByteBuffer fullPairs64 = NativeBridge.allocDirect(Math.max(javaPairs64, 1) * 8);
		final int rustPairs64 = NativeBridge.nativeServerFilterClientsAll(simId, N64, cBuf64, fullPairs64);
		final java.util.BitSet[] rustVis64 = new java.util.BitSet[N64];
		for (int c = 0; c < N64; c++) rustVis64[c] = new java.util.BitSet(rCount);
		for (int i = 0; i < rustPairs64; i++) {
			final int ridx = fullPairs64.getInt(i * 8);
			final int cid = fullPairs64.getInt(i * 8 + 4);
			if (cid >= 0 && cid < N64 && ridx >= 0 && ridx < rCount) rustVis64[cid].set(ridx);
		}
		int clients64Exact = 0;
		for (int c = 0; c < N64; c++) {
			if (javaVis64[c].equals(rustVis64[c])) clients64Exact++;
		}
		// Verify legacy 31-client mask rejects 64 clients with -3 (never silently truncates!)
		final int legacyReject64 = NativeBridge.nativeServerFilterClientRails(simId, N64, cBuf64, fullPairs64);
		// Verify tessellator overflow returns -1 via JNI (never silently truncates!)
		final ByteBuffer tinySegOut = NativeBridge.allocDirect(4 * 80);
		int tessOverflowCode = 0;
		for (final Rail r : rails) {
			if (r.railMath.getLength() > 20.0) {
				packRailMathReflect(desc1, 0, r.railMath, 0);
				tessOverflowCode = NativeBridge.nativeTessellateSingleRail(desc1, 0.5, -0.5f, 0.5f, tinySegOut);
				break;
			}
		}
		// Verify same-count platform replacement AND Y-only (p2.getY()) edit invalidate both hash and Rust spatial index!
		final long hBase = ClientPlatformBridge.mixBoundsHash(0x9e3779b97f4a7c15L, 100, 64, -200, 140, 64, -200);
		final long hY2Edit = ClientPlatformBridge.mixBoundsHash(0x9e3779b97f4a7c15L, 100, 64, -200, 140, 65, -200);
		final long hY1Edit = ClientPlatformBridge.mixBoundsHash(0x9e3779b97f4a7c15L, 100, 65, -200, 140, 64, -200);
		final boolean p2YHashEditOk = (hBase != hY2Edit) && (hBase != hY1Edit) && (hY2Edit != hY1Edit);

		final int testQ = 0;
		final int origIdx = NativeBridge.nativeFindClosePlatform(qx[testQ], qy[testQ], qz[testQ], qr[testQ]);
		boolean sameCountReplaceOk = false;
		boolean p2YIndexEditOk = false;
		if (origIdx >= 0) {
			// Move origIdx platform far away while keeping total platform count == pCount
			final long savedX1 = pBounds.getLong(origIdx * 48);
			final long savedY1 = pBounds.getLong(origIdx * 48 + 8);
			final long savedZ1 = pBounds.getLong(origIdx * 48 + 16);
			final long savedX2 = pBounds.getLong(origIdx * 48 + 24);
			final long savedY2 = pBounds.getLong(origIdx * 48 + 32);
			final long savedZ2 = pBounds.getLong(origIdx * 48 + 40);
			final byte savedHasRail = pHasRail.get(origIdx);
			pBounds.putLong(origIdx * 48, 888_000L);
			pBounds.putLong(origIdx * 48 + 8, 64L);
			pBounds.putLong(origIdx * 48 + 16, 100L);
			pBounds.putLong(origIdx * 48 + 24, 888_020L);
			pBounds.putLong(origIdx * 48 + 32, 64L);
			pBounds.putLong(origIdx * 48 + 40, 100L);
			pHasRail.put(origIdx, (byte) 0);
			NativeBridge.nativeSyncPlatforms(pCount, pBounds, pHasRail, pDescs);
			final int afterOld = NativeBridge.nativeFindClosePlatform(qx[testQ], qy[testQ], qz[testQ], qr[testQ]);
			final int afterNew = NativeBridge.nativeFindClosePlatform(888_010, 64, 100, 5);
			sameCountReplaceOk = (afterOld != origIdx && afterNew == origIdx);

			// Y-only p2.y edit: extend p2.y from 64 -> 76 while keeping count, X, Z, y1 identical
			final int beforeY2Extend = NativeBridge.nativeFindClosePlatform(888_010, 75, 100, 2);
			pBounds.putLong(origIdx * 48 + 32, 76L);
			NativeBridge.nativeSyncPlatforms(pCount, pBounds, pHasRail, pDescs);
			final int afterY2Extend = NativeBridge.nativeFindClosePlatform(888_010, 75, 100, 2);
			pBounds.putLong(origIdx * 48 + 32, 64L);
			NativeBridge.nativeSyncPlatforms(pCount, pBounds, pHasRail, pDescs);
			final int afterY2Shrink = NativeBridge.nativeFindClosePlatform(888_010, 75, 100, 2);
			p2YIndexEditOk = (beforeY2Extend == -1 && afterY2Extend == origIdx && afterY2Shrink == -1);

			// Restore
			pBounds.putLong(origIdx * 48, savedX1);
			pBounds.putLong(origIdx * 48 + 8, savedY1);
			pBounds.putLong(origIdx * 48 + 16, savedZ1);
			pBounds.putLong(origIdx * 48 + 24, savedX2);
			pBounds.putLong(origIdx * 48 + 32, savedY2);
			pBounds.putLong(origIdx * 48 + 40, savedZ2);
			pHasRail.put(origIdx, savedHasRail);
			NativeBridge.nativeSyncPlatforms(pCount, pBounds, pHasRail, pDescs);
		}
		System.out.printf(Locale.ROOT, "  64-client parity (#0..#63): %d/64 clients exact (pairs Java=%d Rust=%d, overflowSig=%s [raw=%d], jniErrNoGrow=%s, legacyReject=%d)%n",
				clients64Exact, javaPairs64, rustPairs64, overflowSignaled64, overflowSig64, jniErrorNoSpuriousGrowOk, legacyReject64);
		System.out.printf(Locale.ROOT, "  Tessellator overflow JNI code=%d (expected -1) | Same-count replace=%s | p2.y hash=%s, index=%s%n",
				tessOverflowCode, sameCountReplaceOk, p2YHashEditOk, p2YIndexEditOk);
		if (clients64Exact != N64 || !overflowSignaled64 || !jniErrorNoSpuriousGrowOk || legacyReject64 != -3
				|| tessOverflowCode != -1 || !sameCountReplaceOk || !p2YHashEditOk || !p2YIndexEditOk) {
			throw new IllegalStateException("One or more Track B differential/safety assertions failed!");
		}

		// Throughput: 100 server ticks of 12,468 rail client proximity scans (4 clients + 64 clients)
		final double[] javaSrvFilterMs = new double[ITERS];
		final double[] rustSrvFilterMs = new double[ITERS];
		final double[] javaSrv64Ms = new double[ITERS];
		final double[] rustSrv64Ms = new double[ITERS];
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			int sink = 0;
			for (int t = 0; t < 100; t++) {
				for (int i = 0; i < rCount; i++) {
					final Rail r = rails.get(i);
					for (final Position cp : simClients) {
						if (r.closeTo(cp, clientRad)) sink++;
					}
				}
			}
			javaSrvFilterMs[it] = ((System.nanoTime() - t0) / 1e6) / 100.0;
			if (sink == Integer.MIN_VALUE) System.out.println(sink);
		}
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			int sink = 0;
			for (int t = 0; t < 100; t++) {
				sink += NativeBridge.nativeServerFilterClientsAll(simId, simClients.length, cBuf, visPairsBuf);
			}
			rustSrvFilterMs[it] = ((System.nanoTime() - t0) / 1e6) / 100.0;
			if (sink == Integer.MIN_VALUE) System.out.println(sink);
		}
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			int sink = 0;
			for (int t = 0; t < 20; t++) {
				for (int i = 0; i < rCount; i++) {
					final Rail r = rails.get(i);
					for (final Position cp : clients64) {
						if (r.closeTo(cp, clientRad)) sink++;
					}
				}
			}
			javaSrv64Ms[it] = ((System.nanoTime() - t0) / 1e6) / 20.0;
			if (sink == Integer.MIN_VALUE) System.out.println(sink);
		}
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			int sink = 0;
			for (int t = 0; t < 20; t++) {
				sink += NativeBridge.nativeServerFilterClientsAll(simId, N64, cBuf64, fullPairs64);
			}
			rustSrv64Ms[it] = ((System.nanoTime() - t0) / 1e6) / 20.0;
			if (sink == Integer.MIN_VALUE) System.out.println(sink);
		}

		// VehiclePosition interval overlap differential + throughput (10,000 intervals across 500 active rails)
		final int VQ = 10000;
		final int ACTIVE_RAILS = 500;
		final int[] vRail = new int[VQ];
		final double[] vStart = new double[VQ], vEnd = new double[VQ];
		final byte[] vRev = new byte[VQ];
		final long[] vId = new long[VQ];
		final ByteBuffer vrBuf = NativeBridge.allocDirect(VQ * 4);
		final ByteBuffer vsBuf = NativeBridge.allocDirect(VQ * 8);
		final ByteBuffer veBuf = NativeBridge.allocDirect(VQ * 8);
		final ByteBuffer vrevBuf = NativeBridge.allocDirect(VQ);
		final ByteBuffer vidBuf = NativeBridge.allocDirect(VQ * 8);
		final ByteBuffer vOutBuf = NativeBridge.allocDirect(VQ * 8);
		for (int i = 0; i < VQ; i++) {
			vRail[i] = rng.nextInt(ACTIVE_RAILS);
			final double a = rng.nextDouble() * 120.0;
			vStart[i] = a;
			vEnd[i] = a + 5.0 + rng.nextDouble() * 35.0;
			vRev[i] = (byte) (rng.nextBoolean() ? 1 : 0);
			vId[i] = 1 + rng.nextInt(80);
			vrBuf.putInt(i * 4, vRail[i]);
			vsBuf.putDouble(i * 8, vStart[i]);
			veBuf.putDouble(i * 8, vEnd[i]);
			vrevBuf.put(i, vRev[i]);
			vidBuf.putLong(i * 8, vId[i]);
		}
		final VehiclePosition[] jVps = new VehiclePosition[ACTIVE_RAILS];
		for (int i = 0; i < ACTIVE_RAILS; i++) jVps[i] = new VehiclePosition();
		for (int i = 0; i < VQ; i++) jVps[vRail[i]].addSegment(vStart[i], vEnd[i], vId[i]);
		final double[] jOverlaps = new double[VQ];
		for (int i = 0; i < VQ; i++) {
			jOverlaps[i] = jVps[vRail[i]].getClosestOverlap(vStart[i], vEnd[i], vRev[i] != 0, vId[i]);
		}
		NativeBridge.nativeServerResetVehicleSegments(simId);
		NativeBridge.nativeServerAddVehicleSegments(simId, VQ, vrBuf, vsBuf, veBuf, vidBuf);
		NativeBridge.nativeServerSolveVehicleOverlaps(simId, VQ, vrBuf, vsBuf, veBuf, vrevBuf, vidBuf, vOutBuf);
		int ovExactMatches = 0;
		double ovMaxErr = 0.0;
		for (int i = 0; i < VQ; i++) {
			final double rOv = vOutBuf.getDouble(i * 8);
			final double err = Math.abs(jOverlaps[i] - rOv);
			if (err > ovMaxErr) ovMaxErr = err;
			if (Double.compare(jOverlaps[i], rOv) == 0) ovExactMatches++;
		}
		final double[] javaVpMs = new double[ITERS];
		final double[] rustVpMs = new double[ITERS];
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			double sink = 0.0;
			for (int rep = 0; rep < 10; rep++) {
				for (int i = 0; i < ACTIVE_RAILS; i++) jVps[i] = new VehiclePosition();
				for (int i = 0; i < VQ; i++) jVps[vRail[i]].addSegment(vStart[i], vEnd[i], vId[i]);
				for (int i = 0; i < VQ; i++) sink += jVps[vRail[i]].getClosestOverlap(vStart[i], vEnd[i], vRev[i] != 0, vId[i]);
			}
			javaVpMs[it] = ((System.nanoTime() - t0) / 1e6) / 10.0;
			if (sink == Double.NaN) System.out.println(sink);
		}
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			for (int rep = 0; rep < 10; rep++) {
				NativeBridge.nativeServerResetVehicleSegments(simId);
				NativeBridge.nativeServerAddVehicleSegments(simId, VQ, vrBuf, vsBuf, veBuf, vidBuf);
				NativeBridge.nativeServerSolveVehicleOverlaps(simId, VQ, vrBuf, vsBuf, veBuf, vrevBuf, vidBuf, vOutBuf);
			}
			rustVpMs[it] = ((System.nanoTime() - t0) / 1e6) / 10.0;
		}
		NativeBridge.nativeServerDestroySim(simId);
		final double jSrvMean = mean(javaSrvFilterMs), rSrvMean = mean(rustSrvFilterMs);
		final double jSrv64Mean = mean(javaSrv64Ms), rSrv64Mean = mean(rustSrv64Ms);
		final double jVpMean = mean(javaVpMs), rVpMean = mean(rustVpMs);
		System.out.printf(Locale.ROOT, "  Client filter (4 clients x 12,468 rails): JavaPairs=%d RustPairs=%d matches=%d/%d | Java=%.3f ms Rust=%.4f ms (%.2fx)%n",
				javaPairs4, rustPairs4, pairMatches4, javaPairs4, jSrvMean, rSrvMean, jSrvMean / rSrvMean);
		System.out.printf(Locale.ROOT, "  Client filter (64 clients x 12,468 rails): %d/64 clients exact (pairs=%d) | Java=%.3f ms Rust=%.4f ms (%.2fx)%n",
				clients64Exact, rustPairs64, jSrv64Mean, rSrv64Mean, jSrv64Mean / rSrv64Mean);
		System.out.printf(Locale.ROOT, "  VehiclePosition (10k add+overlap): exact=%d/%d maxErr=%.3e | Java=%.3f ms Rust=%.3f ms (%.2fx)%n",
				ovExactMatches, VQ, ovMaxErr, jVpMean, rVpMean, jVpMean / rVpMean);

		json.append(String.format(Locale.ROOT,
				"  \"server_sim\": {\"platform\": \"%s\", \"platform_matrix_ok\": %s, \"clients_4\": %d, \"java_pairs_4\": %d, \"rust_pairs_4\": %d, \"filter_4_exact_matches\": %d, \"filter_4_java_ms\": %.3f, \"filter_4_rust_ms\": %.4f, \"filter_4_speedup\": %.2f, \"clients_64_exact\": %d, \"java_pairs_64\": %d, \"rust_pairs_64\": %d, \"overflow_64_signaled\": %s, \"overflow_64_raw_code\": %d, \"jni_err_no_spurious_grow_ok\": %s, \"legacy_64_rejected_code\": %d, \"filter_64_java_ms\": %.3f, \"filter_64_rust_ms\": %.4f, \"filter_64_speedup\": %.2f, \"tess_overflow_jni_code\": %d, \"same_count_platform_replace_ok\": %s, \"p2_y_hash_edit_ok\": %s, \"p2_y_index_edit_ok\": %s, \"vp_queries\": %d, \"vp_exact_matches\": %d, \"vp_max_err\": %.3e, \"vp_java_ms\": %.3f, \"vp_rust_ms\": %.3f, \"vp_speedup\": %.2f},\n",
				NativeBridge.getLoadedPlatform(), platformMatrixOk,
				simClients.length, javaPairs4, rustPairs4, pairMatches4, jSrvMean, rSrvMean, jSrvMean / rSrvMean,
				clients64Exact, javaPairs64, rustPairs64, overflowSignaled64, overflowSig64, jniErrorNoSpuriousGrowOk, legacyReject64, jSrv64Mean, rSrv64Mean, jSrv64Mean / rSrv64Mean,
				tessOverflowCode, sameCountReplaceOk, p2YHashEditOk, p2YIndexEditOk, VQ, ovExactMatches, ovMaxErr, jVpMean, rVpMean, jVpMean / rVpMean));

		// =========================================================================
		// 4. Render Batch Vehicle/Carriage/Door 4x4 Model Matrix Solver (2,048 cars)
		// =========================================================================
		System.out.println("\n=== [4] Render Batch Vehicle/Door 4x4 Transform Matrix Solver (2,048 carriages = 6,144 matrices) ===");
		final int NCARS = 2048;
		final ByteBuffer carIn = NativeBridge.allocDirect(NCARS * NativeBridge.CARRIAGE_INPUT_BYTES);
		final ByteBuffer matOut = NativeBridge.allocDirect(NCARS * 48 * 4);
		final double[] fx = new double[NCARS], fy = new double[NCARS], fz = new double[NCARS];
		final double[] rx = new double[NCARS], ry = new double[NCARS], rz = new double[NCARS];
		final double[] dl = new double[NCARS], dr = new double[NCARS], ds = new double[NCARS];
		for (int i = 0; i < NCARS; i++) {
			rx[i] = rng.nextDouble() * 800.0 - 400.0;
			ry[i] = 64.0 + rng.nextDouble() * 30.0;
			rz[i] = rng.nextDouble() * 800.0 - 400.0;
			final double ang = rng.nextDouble() * Math.PI * 2.0;
			fx[i] = rx[i] + Math.sin(ang) * 18.0;
			fy[i] = ry[i] + (rng.nextDouble() - 0.5) * 1.2;
			fz[i] = rz[i] + Math.cos(ang) * 18.0;
			dl[i] = rng.nextDouble();
			dr[i] = rng.nextDouble();
			ds[i] = 0.85;
			final int off = i * NativeBridge.CARRIAGE_INPUT_BYTES;
			carIn.putDouble(off, fx[i]); carIn.putDouble(off + 8, fy[i]); carIn.putDouble(off + 16, fz[i]);
			carIn.putDouble(off + 24, rx[i]); carIn.putDouble(off + 32, ry[i]); carIn.putDouble(off + 40, rz[i]);
			carIn.putDouble(off + 48, dl[i]); carIn.putDouble(off + 56, dr[i]); carIn.putDouble(off + 64, ds[i]);
		}
		final float[] jMats = new float[NCARS * 48];
		solveJavaVehicleMatrices(NCARS, fx, fy, fz, rx, ry, rz, dl, dr, ds, camX, camY, camZ, jMats);
		NativeBridge.nativeSolveVehicleTransforms(NCARS, carIn, camX, camY, camZ, matOut);
		double matMaxErr = 0.0;
		for (int i = 0; i < NCARS * 48; i++) {
			final double err = Math.abs(jMats[i] - matOut.getFloat(i * 4));
			if (err > matMaxErr) matMaxErr = err;
		}
		final double[] javaMatMs = new double[ITERS];
		final double[] rustMatMs = new double[ITERS];
		for (int w = 0; w < 20; w++) {
			solveJavaVehicleMatrices(NCARS, fx, fy, fz, rx, ry, rz, dl, dr, ds, camX, camY, camZ, jMats);
			NativeBridge.nativeSolveVehicleTransforms(NCARS, carIn, camX, camY, camZ, matOut);
		}
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			for (int r = 0; r < 100; r++) solveJavaVehicleMatrices(NCARS, fx, fy, fz, rx, ry, rz, dl, dr, ds, camX, camY, camZ, jMats);
			javaMatMs[it] = ((System.nanoTime() - t0) / 1e6) / 100.0;
		}
		for (int it = 0; it < ITERS; it++) {
			final long t0 = System.nanoTime();
			for (int r = 0; r < 100; r++) NativeBridge.nativeSolveVehicleTransforms(NCARS, carIn, camX, camY, camZ, matOut);
			rustMatMs[it] = ((System.nanoTime() - t0) / 1e6) / 100.0;
		}
		final double jMatMean = mean(javaMatMs), rMatMean = mean(rustMatMs);
		System.out.printf(Locale.ROOT, "  2,048 carriages (6,144 4x4 mats): maxErr=%.3e | Java=%.4f ms Rust Rayon=%.4f ms (%.2fx)%n",
				matMaxErr, jMatMean, rMatMean, jMatMean / rMatMean);

		json.append(String.format(Locale.ROOT,
				"  \"vehicle_transforms\": {\"carriages\": %d, \"matrices\": %d, \"max_err\": %.3e, \"java_ms\": %.4f, \"rust_rayon_ms\": %.4f, \"speedup\": %.2f},\n",
				NCARS, NCARS * 3, matMaxErr, jMatMean, rMatMean, jMatMean / rMatMean));

		// =========================================================================
		// 5. 2D Route-Map & Color-Strip Rasterizer (tiny-skia + PNG vs Java AWT + ImageIO)
		// =========================================================================
		System.out.println("\n=== [5] 2D Route-Map & Color-Strip Texture Rasterizer (304 real routes + 1,306 color strips) ===");
		// 5a. Color-strip exact pixel parity across all 1,306 platforms
		int stripExact = 0;
		for (final Platform p : platforms) {
			final int[] rgb = p.routeColors.toIntArray();
			final int[] rAbgr = new int[Math.max(1, rgb.length)];
			final int written = NativeBridge.nativeRasterizeColorStrip(rgb, rAbgr);
			boolean ok = written == Math.max(1, rgb.length);
			if (rgb.length == 0) {
				ok = ok && rAbgr[0] == 0;
			} else {
				for (int i = 0; i < rgb.length; i++) {
					final int c = rgb[i];
					final int expected = 0xFF000000 | ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF);
					if (rAbgr[i] != expected) ok = false;
				}
			}
			if (ok) stripExact++;
		}

		// 5b. 304 real route diagrams (512x128 RGBA + PNG) Java AWT Graphics2D + ImageIO vs Rust tiny-skia + png (Rayon)
		final int nRoutes = routes.size();
		final ByteBuffer specBuf = NativeBridge.allocDirect(nRoutes * NativeBridge.ROUTE_MAP_SPEC_BYTES);
		final int[] rColors = new int[nRoutes];
		final int[] rStops = new int[nRoutes];
		for (int i = 0; i < nRoutes; i++) {
			final Route rt = routes.get(i);
			rColors[i] = rt.getColor();
			rStops[i] = Math.max(2, Math.min(32, rt.getRoutePlatforms().size()));
			final int off = i * NativeBridge.ROUTE_MAP_SPEC_BYTES;
			specBuf.putInt(off, 512);
			specBuf.putInt(off + 4, 128);
			specBuf.putInt(off + 8, rColors[i]);
			specBuf.putInt(off + 12, 0xFFFFFFFF);
			specBuf.putInt(off + 16, rStops[i]);
			specBuf.putInt(off + 20, rStops[i] / 2);
			specBuf.putLong(off + 24, 0x5555_5555L);
			specBuf.putInt(off + 32, 4); // draw_arrow
			specBuf.putInt(off + 36, 0x2563EB);
		}
		// Verify PNG signature & dimensions on sample route
		final byte[] samplePng = NativeBridge.nativeRasterizeRouteMapPng(512, 128, rColors[0], 0xFFFFFFFF, rStops[0], rStops[0] / 2, 0x5555L, 4, 0x2563EB);
		final BufferedImage decodedRust = ImageIO.read(new java.io.ByteArrayInputStream(samplePng));
		final boolean pngValid = decodedRust != null && decodedRust.getWidth() == 512 && decodedRust.getHeight() == 128;

		// Warmup + timed 304 route maps (AWT + ImageIO PNG vs Rust tiny-skia + png Rayon)
		final long[] rTexSummary = new long[3];
		rasterizeJavaAwtBatch(Math.min(16, nRoutes), rColors, rStops);
		NativeBridge.nativeRasterizeRouteMapsBatch(nRoutes, specBuf, true, rTexSummary);

		final double[] javaTexMs = new double[3];
		final double[] rustTexPngMs = new double[3];
		final double[] rustTexRgbaMs = new double[3];
		long javaPngBytes = 0;
		for (int it = 0; it < 3; it++) {
			final long t0 = System.nanoTime();
			javaPngBytes = rasterizeJavaAwtBatch(nRoutes, rColors, rStops);
			javaTexMs[it] = (System.nanoTime() - t0) / 1e6;
		}
		for (int it = 0; it < 3; it++) {
			final long t0 = System.nanoTime();
			NativeBridge.nativeRasterizeRouteMapsBatch(nRoutes, specBuf, true, rTexSummary);
			rustTexPngMs[it] = (System.nanoTime() - t0) / 1e6;
		}
		final long[] rRgbaSummary = new long[3];
		for (int it = 0; it < 3; it++) {
			final long t0 = System.nanoTime();
			NativeBridge.nativeRasterizeRouteMapsBatch(nRoutes, specBuf, false, rRgbaSummary);
			rustTexRgbaMs[it] = (System.nanoTime() - t0) / 1e6;
		}
		final double jTexMean = mean(javaTexMs), rTexPngMean = mean(rustTexPngMs), rTexRgbaMean = mean(rustTexRgbaMs);
		System.out.printf(Locale.ROOT, "  Color-strip parity: %d/%d | Sample PNG 512x128 valid=%s (%d bytes)%n",
				stripExact, pCount, pngValid, samplePng.length);
		System.out.printf(Locale.ROOT, "  %d route maps (512x128): Java AWT+PNG=%.1f ms (%d KB) | Rust tiny-skia+PNG=%.1f ms (%d KB, %.1fx) | Rust RGBA-only=%.1f ms (%.1fx)%n",
				nRoutes, jTexMean, javaPngBytes / 1024, rTexPngMean, rTexSummary[1] / 1024, jTexMean / rTexPngMean, rTexRgbaMean, jTexMean / rTexRgbaMean);

		json.append(String.format(Locale.ROOT,
				"  \"texture_rasterizer\": {\"color_strip_parity\": %d, \"color_strip_total\": %d, \"sample_png_valid\": %s, \"sample_png_bytes\": %d, \"route_maps\": %d, \"java_awt_png_ms\": %.2f, \"rust_tinyskia_png_ms\": %.2f, \"rust_tinyskia_rgba_ms\": %.2f, \"speedup_png\": %.2f, \"speedup_rgba\": %.2f, \"rust_png_total_bytes\": %d, \"rust_checksum\": \"%016x\"}\n",
				stripExact, pCount, pngValid, samplePng.length, nRoutes, jTexMean, rTexPngMean, rTexRgbaMean, jTexMean / rTexPngMean, jTexMean / rTexRgbaMean, rTexSummary[1], rTexSummary[2]));

		json.append("}\n");
		Files.createDirectories(outJson.getParent());
		Files.writeString(outJson, json.toString(), StandardCharsets.UTF_8);
		System.out.println("\n[bench] Wrote JSON results to: " + outJson);
	}

	private static int runJavaCullAndTessellate(
			List<Rail> rails, double camX, double camY, double camZ, double renderDist,
			float yawCos, float yawSin, float pitchCos, float pitchSin, ByteBuffer outVbo
	) {
		final int capVerts = outVbo.capacity() / NativeBridge.PACKED_RAIL_VERTEX_BYTES;
		final int[] cursor = {0};
		for (int i = 0, n = rails.size(); i < n; i++) {
			final RailMath rm = rails.get(i).railMath;
			if (!javaIsPageVisible(rm.minX, rm.minY, rm.minZ, rm.maxX, rm.maxY, rm.maxZ,
					camX, camY, camZ, renderDist, yawCos, yawSin, pitchCos, pitchSin)) {
				continue;
			}
			rm.render((x1, z1, x2, z2, x3, z3, x4, z4, y1, y2) -> {
				if (cursor[0] + 4 > capVerts) return;
				final float texOff = (((int) (x1 + z1)) % 4) * 0.25f;
				final float v0 = 0.1875f + texOff, v1 = 0.3125f + texOff;
				final float lx1 = (float) (x1 - camX), lx2 = (float) (x2 - camX), lx3 = (float) (x3 - camX), lx4 = (float) (x4 - camX);
				final float ly1 = (float) (y1 - camY) + 0.065f, ly2 = (float) (y2 - camY) + 0.065f;
				final float lz1 = (float) (z1 - camZ), lz2 = (float) (z2 - camZ), lz3 = (float) (z3 - camZ), lz4 = (float) (z4 - camZ);
				putVert(outVbo, cursor[0]++, lx1, ly1, lz1, 0f, v1, 0x00F000F0);
				putVert(outVbo, cursor[0]++, lx2, ly1 + 0.003125f, lz2, 1f, v1, 0x00F000F0);
				putVert(outVbo, cursor[0]++, lx3, ly2, lz3, 1f, v0, 0x00F000F0);
				putVert(outVbo, cursor[0]++, lx4, ly2 + 0.003125f, lz4, 0f, v0, 0x00F000F0);
			}, 0.5, -0.5f, 0.5f);
		}
		return cursor[0];
	}

	private static void putVert(ByteBuffer buf, int idx, float x, float y, float z, float u, float v, int light) {
		final int o = idx * 36;
		buf.putFloat(o, x); buf.putFloat(o + 4, y); buf.putFloat(o + 8, z);
		buf.putFloat(o + 12, u); buf.putFloat(o + 16, v);
		buf.putFloat(o + 20, 0f); buf.putFloat(o + 24, 1f); buf.putFloat(o + 28, 0f);
		buf.putInt(o + 32, light);
	}

	private static void solveJavaVehicleMatrices(
			int n, double[] fx, double[] fy, double[] fz, double[] rx, double[] ry, double[] rz,
			double[] dl, double[] dr, double[] ds, double camX, double camY, double camZ, float[] out
	) {
		for (int i = 0; i < n; i++) {
			final double midX = (fx[i] + rx[i]) * 0.5 - camX;
			final double midY = (fy[i] + ry[i]) * 0.5 - camY;
			final double midZ = (fz[i] + rz[i]) * 0.5 - camZ;
			final double dx = fx[i] - rx[i], dy = fy[i] - ry[i], dz = fz[i] - rz[i];
			final double hlen = Math.sqrt(dx * dx + dz * dz);
			final double yaw = Math.atan2(dx, dz);
			final double pitch = Math.atan2(dy, Math.max(hlen, 1e-9));
			final double sy = Math.sin(yaw), cy = Math.cos(yaw);
			final double sp = Math.sin(pitch), cp = Math.cos(pitch);
			final float r00 = (float) cy, r20 = (float) (-sy);
			final float r01 = (float) (sy * sp), r11 = (float) cp, r21 = (float) (cy * sp);
			final float r02 = (float) (sy * cp), r12 = (float) (-sp), r22 = (float) (cy * cp);
			final float tx = (float) midX, ty = (float) midY, tz = (float) midZ;
			final int b = i * 48;
			out[b] = r00; out[b + 1] = 0f; out[b + 2] = r20; out[b + 3] = 0f;
			out[b + 4] = r01; out[b + 5] = r11; out[b + 6] = r21; out[b + 7] = 0f;
			out[b + 8] = r02; out[b + 9] = r12; out[b + 10] = r22; out[b + 11] = 0f;
			out[b + 12] = tx; out[b + 13] = ty; out[b + 14] = tz; out[b + 15] = 1f;
			final float dLeft = (float) (dl[i] * ds[i]);
			System.arraycopy(out, b, out, b + 16, 12);
			out[b + 28] = tx + r02 * dLeft; out[b + 29] = ty + r12 * dLeft; out[b + 30] = tz + r22 * dLeft; out[b + 31] = 1f;
			final float dRight = (float) (-(dr[i] * ds[i]));
			System.arraycopy(out, b, out, b + 32, 12);
			out[b + 44] = tx + r02 * dRight; out[b + 45] = ty + r12 * dRight; out[b + 46] = tz + r22 * dRight; out[b + 47] = 1f;
		}
	}

	private static long rasterizeJavaAwtBatch(int n, int[] colors, int[] stops) throws Exception {
		long totalBytes = 0;
		final ByteArrayOutputStream baos = new ByteArrayOutputStream(16384);
		for (int i = 0; i < n; i++) {
			final BufferedImage img = new BufferedImage(512, 128, BufferedImage.TYPE_INT_ARGB);
			final Graphics2D g = img.createGraphics();
			g.setRenderingHint(RenderingHints.KEY_ANTIALIASING, RenderingHints.VALUE_ANTIALIAS_ON);
			g.setColor(Color.WHITE);
			g.fillRect(0, 0, 512, 128);
			final int st = stops[i];
			final int cur = st / 2;
			final float margin = 512f * 0.08f;
			final float step = (512f - 2f * margin) / (st - 1);
			final float y = 128f * 0.52f;
			final float sw = 8.32f;
			g.setStroke(new BasicStroke(sw, BasicStroke.CAP_ROUND, BasicStroke.JOIN_ROUND));
			g.setColor(new Color(156, 163, 175));
			g.draw(new Line2D.Float(margin, y, margin + cur * step, y));
			g.setColor(new Color(colors[i] & 0xFFFFFF));
			g.draw(new Line2D.Float(margin + cur * step, y, margin + (st - 1) * step, y));
			for (int s = 0; s < st; s++) {
				final float px = margin + s * step;
				final float rad = (s == cur) ? sw * 0.85f * 1.45f : sw * 0.85f;
				g.setColor(s == cur ? new Color(0x2563EB) : (s < cur ? new Color(156, 163, 175) : new Color(30, 41, 59)));
				g.fill(new Ellipse2D.Float(px - rad, y - rad, rad * 2, rad * 2));
				final float ir = rad * 0.58f;
				g.setColor(Color.WHITE);
				g.fill(new Ellipse2D.Float(px - ir, y - ir, ir * 2, ir * 2));
			}
			g.dispose();
			baos.reset();
			ImageIO.write(img, "png", baos);
			totalBytes += baos.size();
		}
		return totalBytes;
	}

	private static double mean(double[] arr) {
		double s = 0.0;
		for (double v : arr) s += v;
		return s / arr.length;
	}
}
