package ai.frankrail.rustbridge;

import net.fabricmc.api.ModInitializer;
import net.fabricmc.fabric.api.event.lifecycle.v1.ServerTickEvents;
import net.fabricmc.loader.api.FabricLoader;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

import java.util.Arrays;
import java.util.concurrent.atomic.LongAdder;

/**
 * Common entrypoint for {@code frankrail-rust-bridge} 0.3.0 (runs on Dedicated Server and Client/Integrated Server).
 * Supersedes both {@code mtr-server-accel} and {@code jcmaccel} while preserving 100% vanilla MTR/JCM visuals.
 * Controlled via {@code -Dfrankrail.rust=true|false} (default: {@code true}), plus per-subsystem toggles.
 */
public final class FrankRailRustBridge implements ModInitializer {

	public static final Logger LOGGER = LoggerFactory.getLogger("frankrail-rust-bridge");

	/** Master A/B benchmark toggle: -Dfrankrail.rust=false runs pure vanilla MTR paths. */
	public static final boolean RUST_REQUESTED = !"false".equalsIgnoreCase(System.getProperty("frankrail.rust", "true"));
	public static final boolean DEBUG_LOGGING = "true".equalsIgnoreCase(System.getProperty("frankrail.rust.debug", "false"));

	// 0.3.0 Per-optimization system-property toggles (all strictly gated by RUST_REQUESTED!)
	private static final boolean OPT_LIFT_MODEL_CACHE = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.liftModelCache", "true"));
	private static final boolean OPT_TEXT_BATCH = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.textBatch", "true"));
	private static final boolean OPT_WORKER_ZERO_ALLOC = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.workerZeroAlloc", "true"));
	private static final boolean OPT_VOXELMAP_POOL = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.voxelMapPool", "true"));
	private static final boolean OPT_STRING_FAST = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.stringFast", "true"));
	private static final boolean OPT_PARTICLE_OPT = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.particleOpt", "true"));
	private static final boolean OPT_DATA_SPATIAL_SYNC = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.dataSpatialSync", "true"));
	private static final boolean OPT_BE_GLOBAL_OPT = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.beGlobalOpt", "true"));
	private static final boolean OPT_SIM_FAST_V3 = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.simFastV3", "true"));
	private static final boolean OPT_JCM_OPT = RUST_REQUESTED && !"false".equalsIgnoreCase(System.getProperty("frankrail.jcmOpt", "true"));
	public static final double SMOKE_COLLISION_DIST_SQ = parseDoubleSquare(System.getProperty("frankrail.smokeCollisionDist", "20.0"), 20.0);

	private static double parseDoubleSquare(String raw, double defVal) {
		try {
			final double v = Double.parseDouble(raw);
			return v >= 0.0 && Double.isFinite(v) ? v * v : defVal * defVal;
		} catch (Exception ignored) {
			return defVal * defVal;
		}
	}

	private static volatile boolean rustActive = false;
	private static volatile boolean mtrServerAccelLoaded = false;
	private static volatile boolean jcmAccelLoaded = false;

	/**
	 * Zero-contention high-throughput telemetry counter backed by {@link LongAdder} (avoids per-call
	 * {@code LOCK XADD} pipeline stalls and cross-core false sharing under 200M+ hook hits).
	 */
	public static final class FastCounter extends LongAdder {
		public long incrementAndGet() {
			increment();
			return 0L;
		}

		public long get() {
			return sum();
		}
	}

	// Live hook counters (proving exact hooks fired in-game!)
	public static final FastCounter HOOK_PLATFORM_LOOKUPS = new FastCounter();
	public static final FastCounter HOOK_DYN_TEX_HITS = new FastCounter();
	public static final FastCounter HOOK_DYN_TEX_MISSES = new FastCounter();
	public static final FastCounter HOOK_COLOR_STRIP_RASTER = new FastCounter();
	public static final FastCounter HOOK_RAIL_TESSELLATE = new FastCounter();
	public static final FastCounter HOOK_SERVER_SIM_TICKS = new FastCounter();
	public static final FastCounter HOOK_VEHICLE_POS_OPS = new FastCounter();

	// 0.2.0 Server + Client + Render optimization telemetry counters
	public static final FastCounter HOOK_BE_TICKERS_SKIPPED_SERVER = new FastCounter();
	public static final FastCounter HOOK_BE_TICKERS_SKIPPED_CLIENT = new FastCounter();
	public static final FastCounter HOOK_VEHICLE_SIM_FAST = new FastCounter();
	public static final FastCounter HOOK_CLIENT_RAIL_UPDATES = new FastCounter();
	public static final FastCounter HOOK_DOOR_FAST_RENDERS = new FastCounter();
	public static final FastCounter HOOK_BE_FRUSTUM_CULLED = new FastCounter();
	public static final FastCounter HOOK_QUAD_FAST_DRAWS = new FastCounter();
	public static final FastCounter HOOK_RAIL_LIGHT_INVALIDATIONS = new FastCounter();
	public static final FastCounter HOOK_RAIL_LIGHT_SKIPPED = new FastCounter();
	public static final FastCounter HOOK_RAIL_FAST_HITS = new FastCounter();
	public static final FastCounter HOOK_VEHICLE_BUDGET_BUILDS = new FastCounter();

	// 0.3.0 Tier-1 & Tier-2 (P1-P10) telemetry counters
	public static final FastCounter HOOK_LIFT_MODEL_CACHE_HITS = new FastCounter();
	public static final FastCounter HOOK_LIFT_FRUSTUM_CULLED = new FastCounter();
	public static final FastCounter HOOK_TEXT_BATCH_DRAWS = new FastCounter();
	public static final FastCounter HOOK_TEXT_ORDER_CACHE_HITS = new FastCounter();
	public static final FastCounter HOOK_WORKER_CULL_STEPS = new FastCounter();
	public static final FastCounter HOOK_VOXELMAP_DECOMPRESS = new FastCounter();
	public static final FastCounter HOOK_IS_NUMBER_FAST = new FastCounter();
	public static final FastCounter HOOK_HEX_FAST = new FastCounter();
	public static final FastCounter HOOK_NAME_COMBINE_HITS = new FastCounter();
	public static final FastCounter HOOK_PARTICLE_COLLISION_FAST = new FastCounter();
	public static final FastCounter HOOK_PARTICLE_CULLED = new FastCounter();
	public static final FastCounter HOOK_DATA_SPATIAL_SYNC = new FastCounter();
	public static final FastCounter HOOK_EXIT_BOARD_CACHE_HITS = new FastCounter();
	public static final FastCounter HOOK_JCM_PIDS_THROTTLED = new FastCounter();
	public static final FastCounter HOOK_SIM_FAST_POS_OPS = new FastCounter();
	public static final FastCounter HOOK_HAS_RIDING_FAST = new FastCounter();
	public static final FastCounter HOOK_PATHFINDER_RUST_HITS = new FastCounter();

	// Integrated/Dedicated Minecraft server tick MSPT telemetry (measured in both A/B modes)
	private static long serverTickStartNanos = 0L;
	private static final Object SERVER_TICK_LOCK = new Object();
	private static double[] serverTickMsSamples = new double[4096];
	private static int serverTickSampleCount = 0;

	@Override
	public void onInitialize() {
		mtrServerAccelLoaded = FabricLoader.getInstance().isModLoaded("mtrserveraccel");
		jcmAccelLoaded = FabricLoader.getInstance().isModLoaded("jcmaccel");

		if (RUST_REQUESTED) {
			if (NativeBridge.ensureLoaded()) {
				rustActive = true;
				LOGGER.info("[frankrail-rust-bridge] v{} native library loaded ({}, platform={}, abi=0x{}, sha256={}), JNI self-test PASSED (0x{}), active subsystems: [Rust JNI: platform/dynTex/colorStrip/railMath/serverSimDelta/railSectionIndex/pathfinder | 0.3.0 Tier1-2: liftCache={} textBatch={} workerZeroAlloc={} voxelMapPool={} stringFast={} particleOpt={} dataSpatialSync={} beGlobalOpt={} simFastV3={} jcmOpt={}]",
						NativeBridge.MOD_VERSION, NativeBridge.getLoadedPath(), NativeBridge.getLoadedPlatform(),
						Integer.toHexString(NativeBridge.getLoadedAbiVersion()),
						NativeBridge.getLoadedSha256(), Integer.toHexString(NativeBridge.MAGIC_OK),
						OPT_LIFT_MODEL_CACHE, OPT_TEXT_BATCH, OPT_WORKER_ZERO_ALLOC, OPT_VOXELMAP_POOL,
						OPT_STRING_FAST, OPT_PARTICLE_OPT, OPT_DATA_SPATIAL_SYNC, OPT_BE_GLOBAL_OPT,
						OPT_SIM_FAST_V3, OPT_JCM_OPT);
			} else {
				rustActive = false;
				LOGGER.warn("[frankrail-rust-bridge] v{} native library failed to load ({}); running Java/Mixin optimizations with vanilla fallback for JNI kernels",
						NativeBridge.MOD_VERSION, NativeBridge.getLoadError());
			}
			if (mtrServerAccelLoaded) {
				LOGGER.warn("[frankrail-rust-bridge] Detected co-installed 'mtrserveraccel'; deferring server ticker & Vehicle mixins to avoid duplicate hooks. Remove mtr-server-accel to let frankrail-rust-bridge 0.2.0 own all server optimizations.");
			}
			if (jcmAccelLoaded) {
				LOGGER.warn("[frankrail-rust-bridge] Detected co-installed 'jcmaccel'; deferring bounded vehicle-model build budget. Remove jcmaccel to let frankrail-rust-bridge 0.2.0 own all client optimizations.");
			}
		} else {
			rustActive = false;
			LOGGER.info("[frankrail-rust-bridge] -Dfrankrail.rust=false -> ALL Rust + 0.2.0 optimizations DISABLED (pure vanilla A/B baseline mode)");
		}

		// Record Minecraft server tick duration (ms) for integrated/dedicated server A/B comparison
		ServerTickEvents.START_SERVER_TICK.register(server -> serverTickStartNanos = System.nanoTime());
		ServerTickEvents.END_SERVER_TICK.register(server -> {
			if (serverTickStartNanos != 0L) {
				final double ms = (System.nanoTime() - serverTickStartNanos) / 1e6;
				recordServerTickMs(ms);
			}
		});
	}

	/** True when {@code -Dfrankrail.rust=true} (default). Gates all 0.2.0/0.3.0 Mixin optimizations for exact A/B testing. */
	public static boolean isEnabled() {
		return RUST_REQUESTED;
	}

	public static boolean isLiftModelCacheEnabled() { return OPT_LIFT_MODEL_CACHE; }
	public static boolean isTextBatchEnabled() { return OPT_TEXT_BATCH; }
	public static boolean isWorkerZeroAllocEnabled() { return OPT_WORKER_ZERO_ALLOC; }
	public static boolean isVoxelMapPoolEnabled() { return OPT_VOXELMAP_POOL; }
	public static boolean isStringFastEnabled() { return OPT_STRING_FAST; }
	public static boolean isParticleOptEnabled() { return OPT_PARTICLE_OPT; }
	public static boolean isDataSpatialSyncEnabled() { return OPT_DATA_SPATIAL_SYNC; }
	public static boolean isBeGlobalOptEnabled() { return OPT_BE_GLOBAL_OPT; }
	public static boolean isSimFastV3Enabled() { return OPT_SIM_FAST_V3; }
	public static boolean isJcmOptEnabled() { return OPT_JCM_OPT; }

	/** True when {@code -Dfrankrail.rust=true} AND the bundled Rust JNI native library passed self-test. */
	public static boolean isRustActive() {
		return rustActive;
	}

	public static boolean hasMtrServerAccel() {
		return mtrServerAccelLoaded;
	}

	public static boolean hasJcmAccel() {
		return jcmAccelLoaded;
	}

	public static void resetServerTickSamples() {
		synchronized (SERVER_TICK_LOCK) {
			serverTickSampleCount = 0;
		}
		ServerSimBridge.resetTimings();
	}

	private static void recordServerTickMs(double ms) {
		synchronized (SERVER_TICK_LOCK) {
			if (serverTickSampleCount == serverTickMsSamples.length) {
				serverTickMsSamples = Arrays.copyOf(serverTickMsSamples, serverTickMsSamples.length * 2);
			}
			serverTickMsSamples[serverTickSampleCount++] = ms;
		}
	}

	public static double[] snapshotServerTickMs() {
		synchronized (SERVER_TICK_LOCK) {
			return Arrays.copyOf(serverTickMsSamples, serverTickSampleCount);
		}
	}

	public static long[] snapshotNativeStats() {
		if (!rustActive) {
			return new long[22];
		}
		if (NativeBridge.hasV2Abi()) {
			return NativeBridge.nativeGetStatsV2();
		}
		return NativeBridge.nativeGetStats();
	}

	public static String formatHookSummary() {
		final long[] nativeStats = rustActive ? snapshotNativeStats() : null;
		final StringBuilder sb = new StringBuilder();
		sb.append("enabled=").append(RUST_REQUESTED)
				.append(" rustActive=").append(rustActive)
				.append(" v2Abi=").append(NativeBridge.hasV2Abi())
				.append(" platformLookups=").append(HOOK_PLATFORM_LOOKUPS.get())
				.append(" dynTexHits=").append(HOOK_DYN_TEX_HITS.get())
				.append(" dynTexMisses=").append(HOOK_DYN_TEX_MISSES.get())
				.append(" colorStripRaster=").append(HOOK_COLOR_STRIP_RASTER.get())
				.append(" railTessellate=").append(HOOK_RAIL_TESSELLATE.get())
				.append(" serverSimTicks=").append(HOOK_SERVER_SIM_TICKS.get())
				.append(" vehiclePosOps=").append(HOOK_VEHICLE_POS_OPS.get())
				.append(" beSkipSrv=").append(HOOK_BE_TICKERS_SKIPPED_SERVER.get())
				.append(" beSkipCli=").append(HOOK_BE_TICKERS_SKIPPED_CLIENT.get())
				.append(" vehSimFast=").append(HOOK_VEHICLE_SIM_FAST.get())
				.append(" cliRailUpd=").append(HOOK_CLIENT_RAIL_UPDATES.get())
				.append(" doorFast=").append(HOOK_DOOR_FAST_RENDERS.get())
				.append(" beFrustumCull=").append(HOOK_BE_FRUSTUM_CULLED.get())
				.append(" quadFast=").append(HOOK_QUAD_FAST_DRAWS.get())
				.append(" railLightInv=").append(HOOK_RAIL_LIGHT_INVALIDATIONS.get())
				.append(" railLightSkip=").append(HOOK_RAIL_LIGHT_SKIPPED.get())
				.append(" railFastHit=").append(HOOK_RAIL_FAST_HITS.get())
				.append(" vehBudget=").append(HOOK_VEHICLE_BUDGET_BUILDS.get())
				.append(" liftCache=").append(HOOK_LIFT_MODEL_CACHE_HITS.get())
				.append(" liftCull=").append(HOOK_LIFT_FRUSTUM_CULLED.get())
				.append(" textBatch=").append(HOOK_TEXT_BATCH_DRAWS.get())
				.append(" textOrderHit=").append(HOOK_TEXT_ORDER_CACHE_HITS.get())
				.append(" workerSteps=").append(HOOK_WORKER_CULL_STEPS.get())
				.append(" vmDecomp=").append(HOOK_VOXELMAP_DECOMPRESS.get())
				.append(" isNum=").append(HOOK_IS_NUMBER_FAST.get())
				.append(" hexFast=").append(HOOK_HEX_FAST.get())
				.append(" nameComb=").append(HOOK_NAME_COMBINE_HITS.get())
				.append(" partFast=").append(HOOK_PARTICLE_COLLISION_FAST.get())
				.append(" partCull=").append(HOOK_PARTICLE_CULLED.get())
				.append(" dataSync=").append(HOOK_DATA_SPATIAL_SYNC.get())
				.append(" exitCache=").append(HOOK_EXIT_BOARD_CACHE_HITS.get())
				.append(" jcmPids=").append(HOOK_JCM_PIDS_THROTTLED.get())
				.append(" simPos=").append(HOOK_SIM_FAST_POS_OPS.get())
				.append(" ridingFast=").append(HOOK_HAS_RIDING_FAST.get())
				.append(" pfRust=").append(HOOK_PATHFINDER_RUST_HITS.get());
		if (nativeStats != null && nativeStats.length >= 12) {
			sb.append(" | native[platQ=").append(nativeStats[0])
					.append(",platL1=").append(nativeStats[1])
					.append(",platSyncs=").append(nativeStats[2])
					.append(",texQ=").append(nativeStats[3])
					.append(",texHits=").append(nativeStats[4])
					.append(",railsTess=").append(nativeStats[5])
					.append(",segs=").append(nativeStats[6])
					.append(",vehMats=").append(nativeStats[7])
					.append(",texRaster=").append(nativeStats[8])
					.append(",strips=").append(nativeStats[9])
					.append(",srvTicks=").append(nativeStats[10])
					.append(",srvVis=").append(nativeStats[11]);
			if (nativeStats.length >= 22) {
				sb.append(",secReg=").append(nativeStats[12])
						.append(",secQ=").append(nativeStats[13])
						.append(",secHit=").append(nativeStats[14])
						.append(",fruUpd=").append(nativeStats[15])
						.append(",fruTest=").append(nativeStats[16])
						.append(",fruCull=").append(nativeStats[17])
						.append(",pfQ=").append(nativeStats[18])
						.append(",pfHit=").append(nativeStats[19])
						.append(",deltaTicks=").append(nativeStats[20])
						.append(",deltaEv=").append(nativeStats[21]);
			}
			sb.append("]");
		}
		return sb.toString();
	}
}
