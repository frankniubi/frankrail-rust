package ai.frankrail.rustbridge;

import ai.frankrail.rustbridge.mixin.RailAccessor;
import ai.frankrail.rustbridge.mixin.RailSchemaAccessor;
import org.mtr.core.data.Client;
import org.mtr.core.data.Position;
import org.mtr.core.data.Rail;
import org.mtr.core.data.VehiclePosition;
import org.mtr.core.simulation.Simulator;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.Long2LongAVLTreeMap;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.LongIterator;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.Object2ObjectAVLTreeMap;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArraySet;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectOpenHashSet;

import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.IdentityHashMap;
import java.util.WeakHashMap;
import java.util.concurrent.ConcurrentLinkedQueue;

/**
 * Bridges MTR's server {@link Simulator} tick loop to Rust's native 2D CSR spatial-grid rail
 * proximity filter + {@code 0.2.0} visibility-delta event stream ({@code ADDED / DIRTY / REMOVED}),
 * dirty-rail tracker, and zero-allocation {@link VehiclePosition} + inner-map object pools.
 */
public final class ServerSimBridge {

	public static final int MAX_VP_POOL = 4096;
	public static final int MAX_INNER_MAP_POOL = 2048;
	public static final int MAX_TRANSPORT_MODES = 8;

	public static final class BucketTracker {
		public Object2ObjectAVLTreeMap<Position, VehiclePosition>[] innerMaps = allocInnerMapArray(256);
		public int innerMapCount = 0;
		public VehiclePosition[] vps = new VehiclePosition[512];
		public int vpCount = 0;

		public void trackVp(VehiclePosition vp) {
			if (vpCount == vps.length) {
				vps = Arrays.copyOf(vps, vps.length << 1);
			}
			vps[vpCount++] = vp;
		}

		public void trackInnerMap(Object2ObjectAVLTreeMap<Position, VehiclePosition> map) {
			if (innerMapCount == innerMaps.length) {
				innerMaps = Arrays.copyOf(innerMaps, innerMaps.length << 1);
			}
			innerMaps[innerMapCount++] = map;
		}
	}

	@SuppressWarnings("unchecked")
	private static Object2ObjectAVLTreeMap<Position, VehiclePosition>[] allocInnerMapArray(int len) {
		return (Object2ObjectAVLTreeMap<Position, VehiclePosition>[]) new Object2ObjectAVLTreeMap<?, ?>[len];
	}

	public static final class SimContext {
		public long nativeSimId = -1L;
		public Rail[] railSnapshot = new Rail[0];
		public final IdentityHashMap<Rail, Integer> railIndexMap = new IdentityHashMap<>(4096);
		public byte[] dirtyFlags = new byte[0];
		public long[] clientIdScratch = new long[64];
		public Client[] clientArrScratch = new Client[16];
		public int syncedRailCount = -1;
		public volatile boolean railsDirty = true;
		public ByteBuffer boundsBuf;
		public ByteBuffer clientsBuf = NativeBridge.allocDirect(64 * 32); // grows dynamically for >64 clients
		public ByteBuffer visiblePairsBuf;
		public final ObjectArrayList<Rail> dirtyBlocked = new ObjectArrayList<>(256);
		public final ObjectOpenHashSet<Rail> dirtyBlockedSet = new ObjectOpenHashSet<>(256);
		public final ObjectArrayList<Rail> dirtyManual = new ObjectArrayList<>(32);
		public final ObjectOpenHashSet<Rail> dirtyManualSet = new ObjectOpenHashSet<>(32);
		// Pre-sized raw arrays: zero ObjectArrayList.grow() / Arrays.fill() churn (P9)
		public final VehiclePosition[] vpPool = new VehiclePosition[MAX_VP_POOL];
		public int vpPoolSize = 0;
		public final Object2ObjectAVLTreeMap<Position, VehiclePosition>[] innerMapPool = allocInnerMapArray(MAX_INNER_MAP_POOL);
		public int innerMapPoolSize = 0;
		public final IdentityHashMap<Object, BucketTracker> bucketTrackers = new IdentityHashMap<>(16);
		public Object lastBucketOuter;
		public BucketTracker lastBucketTracker;

		// 0.3.0 O(1) epoch-stamped vehicle segment tables replacing nested Object2ObjectAVLTreeMap (P9)
		public final FastVehiclePosTable[][] fastPosTables = new FastVehiclePosTable[MAX_TRANSPORT_MODES][2];
		public final int[] fastPosCurSlot = new int[MAX_TRANSPORT_MODES];
		public boolean fastPosInitialized = false;
		public boolean fastPosActive = false;

		public FastVehiclePosTable getOrCreateFastPosTable(int mode, int slot) {
			FastVehiclePosTable t = fastPosTables[mode][slot];
			if (t == null) {
				t = new FastVehiclePosTable();
				fastPosTables[mode][slot] = t;
			}
			return t;
		}
	}

	private static final WeakHashMap<Simulator, SimContext> CONTEXTS = new WeakHashMap<>();
	private static final ThreadLocal<SimContext> CURRENT = new ThreadLocal<>();
	private static final ConcurrentLinkedQueue<Rail> OFF_THREAD_MANUAL_RAILS = new ConcurrentLinkedQueue<>();

	// Simulator.tick(long) duration samples (microseconds), recorded in BOTH rust=false and rust=true
	private static final Object TIMING_LOCK = new Object();
	private static double[] simTickMicros = new double[8192];
	private static int simTickCount = 0;

	private ServerSimBridge() {
	}

	public static void recordSimTickMicros(double us) {
		synchronized (TIMING_LOCK) {
			if (simTickCount == simTickMicros.length) {
				simTickMicros = Arrays.copyOf(simTickMicros, simTickMicros.length * 2);
			}
			simTickMicros[simTickCount++] = us;
		}
	}

	public static void resetTimings() {
		synchronized (TIMING_LOCK) {
			simTickCount = 0;
		}
	}

	public static double[] snapshotSimTickMicros() {
		synchronized (TIMING_LOCK) {
			return Arrays.copyOf(simTickMicros, simTickCount);
		}
	}

	public static SimContext getOrCreate(Simulator sim) {
		synchronized (CONTEXTS) {
			return CONTEXTS.computeIfAbsent(sim, k -> new SimContext());
		}
	}

	/** Called from {@code DataSyncMixin} whenever {@code Simulator.sync()} executes (catches same-count edits/replacements). */
	public static void markRailsDirty(Simulator sim) {
		final SimContext ctx;
		synchronized (CONTEXTS) {
			ctx = CONTEXTS.get(sim);
		}
		if (ctx != null) {
			ctx.railsDirty = true;
		}
	}

	public static void destroy(Simulator sim) {
		final SimContext ctx;
		synchronized (CONTEXTS) {
			ctx = CONTEXTS.remove(sim);
		}
		if (ctx != null && ctx.nativeSimId > 0L && FrankRailRustBridge.isRustActive()) {
			NativeBridge.nativeServerDestroySim(ctx.nativeSimId);
			ctx.nativeSimId = -1L;
		}
	}

	public static void enter(SimContext ctx) {
		CURRENT.set(ctx);
		Rail pending;
		while ((pending = OFF_THREAD_MANUAL_RAILS.poll()) != null) {
			if (ctx.dirtyManualSet.add(pending)) {
				ctx.dirtyManual.add(pending);
			}
		}
	}

	public static void exit() {
		CURRENT.remove();
	}

	public static void markRailBlocked(Rail rail) {
		final SimContext ctx = CURRENT.get();
		if (ctx != null && rail != null && ctx.dirtyBlockedSet.add(rail)) {
			ctx.dirtyBlocked.add(rail);
		}
	}

	public static void markRailManualBlocked(Rail rail) {
		if (rail == null) {
			return;
		}
		final SimContext ctx = CURRENT.get();
		if (ctx == null) {
			OFF_THREAD_MANUAL_RAILS.add(rail);
			return;
		}
		if (ctx.dirtyManualSet.add(rail)) {
			ctx.dirtyManual.add(rail);
		}
	}

	private static BucketTracker getOrCreateTracker(SimContext ctx, Object outer) {
		if (outer == ctx.lastBucketOuter && ctx.lastBucketTracker != null) {
			return ctx.lastBucketTracker;
		}
		BucketTracker tracker = ctx.bucketTrackers.get(outer);
		if (tracker == null) {
			tracker = new BucketTracker();
			ctx.bucketTrackers.put(outer, tracker);
		}
		ctx.lastBucketOuter = outer;
		ctx.lastBucketTracker = tracker;
		return tracker;
	}

	public static SimContext current() {
		return CURRENT.get();
	}

	/**
	 * Prepares the O(1) epoch-stamped {@link FastVehiclePosTable} pair for the current simulator tick.
	 * On tick #1 after startup, migrates any initial segments populated by {@code Siding.initVehiclePositions}
	 * so train spacing is 100% continuous from tick 0.
	 */
	public static void prepareFastPosForTick(
			SimContext ctx,
			org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectImmutableList<ObjectArrayList<Object2ObjectAVLTreeMap<Position, Object2ObjectAVLTreeMap<Position, VehiclePosition>>>> vehiclePositions
	) {
		final int modeCount = Math.min(vehiclePositions.size(), MAX_TRANSPORT_MODES);
		if (!ctx.fastPosInitialized) {
			ctx.fastPosInitialized = true;
			for (int mode = 0; mode < modeCount; mode++) {
				final ObjectArrayList<Object2ObjectAVLTreeMap<Position, Object2ObjectAVLTreeMap<Position, VehiclePosition>>> list = vehiclePositions.get(mode);
				final FastVehiclePosTable prev = ctx.getOrCreateFastPosTable(mode, 0);
				final FastVehiclePosTable cur = ctx.getOrCreateFastPosTable(mode, 1);
				prev.reset();
				cur.reset();
				ctx.fastPosCurSlot[mode] = 0;
				// Migrate any startup segments from vanilla buckets into prev table (slot 1 after flip below)
				for (int b = 0, bn = list.size(); b < bn; b++) {
					final Object2ObjectAVLTreeMap<Position, Object2ObjectAVLTreeMap<Position, VehiclePosition>> outer = list.get(b);
					if (outer != null && !outer.isEmpty()) {
						for (final var e1 : outer.object2ObjectEntrySet()) {
							final Position p1 = e1.getKey();
							final Object2ObjectAVLTreeMap<Position, VehiclePosition> inner = e1.getValue();
							if (inner != null) {
								for (final var e2 : inner.object2ObjectEntrySet()) {
									final VehiclePosition vp = e2.getValue();
									if (vp instanceof VehiclePositionResettable res) {
										res.frankrail$copyTo(prev, p1, e2.getKey());
									}
								}
							}
						}
						recycleOuterMap(outer, ctx);
					}
				}
			}
		}
		// Flip prev <-> cur and O(1) reset the new cur table!
		for (int mode = 0; mode < modeCount; mode++) {
			final int nextCur = ctx.fastPosCurSlot[mode] ^ 1;
			ctx.fastPosCurSlot[mode] = nextCur;
			ctx.getOrCreateFastPosTable(mode, nextCur).reset();
		}
		ctx.fastPosActive = true;
	}

	public static void addFastSegment(SimContext ctx, int modeOrdinal, Position p1, Position p2, double left, double right, long vehicleId) {
		if (modeOrdinal >= 0 && modeOrdinal < MAX_TRANSPORT_MODES) {
			ctx.getOrCreateFastPosTable(modeOrdinal, ctx.fastPosCurSlot[modeOrdinal]).addSegment(p1, p2, left, right, vehicleId);
			FrankRailRustBridge.HOOK_SIM_FAST_POS_OPS.incrementAndGet();
		}
	}

	public static double getClosestOverlapFast(
			SimContext ctx, int modeOrdinal, Position p1, Position p2,
			double left, double right, boolean reversePositions, long vehicleId
	) {
		if (modeOrdinal < 0 || modeOrdinal >= MAX_TRANSPORT_MODES) {
			return -1.0;
		}
		final int cur = ctx.fastPosCurSlot[modeOrdinal];
		final int prev = cur ^ 1;
		final FastVehiclePosTable prevTbl = ctx.fastPosTables[modeOrdinal][prev];
		if (prevTbl != null) {
			final double ov0 = prevTbl.getClosestOverlap(p1, p2, left, right, reversePositions, vehicleId);
			if (ov0 >= 0.0) {
				FrankRailRustBridge.HOOK_SIM_FAST_POS_OPS.incrementAndGet();
				return ov0;
			}
		}
		final FastVehiclePosTable curTbl = ctx.fastPosTables[modeOrdinal][cur];
		if (curTbl != null) {
			final double ov1 = curTbl.getClosestOverlap(p1, p2, left, right, reversePositions, vehicleId);
			if (ov1 >= 0.0) {
				FrankRailRustBridge.HOOK_SIM_FAST_POS_OPS.incrementAndGet();
				return ov1;
			}
		}
		return -1.0;
	}

	/** Acquires a pooled {@link VehiclePosition} from the active simulator thread's pre-sized raw pool. */
	public static VehiclePosition acquireVehiclePosition(Object outerBucket) {
		final SimContext ctx = CURRENT.get();
		final VehiclePosition vp;
		if (ctx != null && ctx.vpPoolSize > 0) {
			final int idx = --ctx.vpPoolSize;
			vp = ctx.vpPool[idx];
			ctx.vpPool[idx] = null;
		} else {
			vp = new VehiclePosition();
		}
		if (ctx != null && outerBucket != null) {
			getOrCreateTracker(ctx, outerBucket).trackVp(vp);
		}
		return vp;
	}

	/** Acquires a pooled inner {@link Object2ObjectAVLTreeMap} from the active simulator thread's pre-sized raw pool. */
	public static Object2ObjectAVLTreeMap<Position, VehiclePosition> acquireInnerMap(Object outerBucket) {
		final SimContext ctx = CURRENT.get();
		final Object2ObjectAVLTreeMap<Position, VehiclePosition> inner;
		if (ctx != null && ctx.innerMapPoolSize > 0) {
			final int idx = --ctx.innerMapPoolSize;
			inner = ctx.innerMapPool[idx];
			ctx.innerMapPool[idx] = null;
		} else {
			inner = new Object2ObjectAVLTreeMap<>();
		}
		if (ctx != null && outerBucket != null) {
			getOrCreateTracker(ctx, outerBucket).trackInnerMap(inner);
		}
		return inner;
	}

	/**
	 * Recycles tracked {@link VehiclePosition} and inner map instances from an evicted tick bucket
	 * via pre-sized raw array pools (zero {@code ObjectArrayList.grow} / {@code Arrays.fill} churn!).
	 */
	public static void recycleOuterMap(
			Object2ObjectAVLTreeMap<Position, Object2ObjectAVLTreeMap<Position, VehiclePosition>> outer,
			SimContext ctx
	) {
		final BucketTracker tracker = ctx.bucketTrackers.get(outer);
		if (tracker != null) {
			final int vpCount = tracker.vpCount;
			if (vpCount > 0) {
				final VehiclePosition[] arr = tracker.vps;
				int poolSize = ctx.vpPoolSize;
				final VehiclePosition[] pool = ctx.vpPool;
				for (int i = 0; i < vpCount; i++) {
					final VehiclePosition vp = arr[i];
					arr[i] = null;
					if (poolSize < MAX_VP_POOL && vp instanceof VehiclePositionResettable resettable) {
						resettable.frankrail$reset();
						pool[poolSize++] = vp;
					}
				}
				ctx.vpPoolSize = poolSize;
				tracker.vpCount = 0;
			}

			final int mapCount = tracker.innerMapCount;
			if (mapCount > 0) {
				final Object2ObjectAVLTreeMap<Position, VehiclePosition>[] arr = tracker.innerMaps;
				int poolSize = ctx.innerMapPoolSize;
				final Object2ObjectAVLTreeMap<Position, VehiclePosition>[] pool = ctx.innerMapPool;
				for (int i = 0; i < mapCount; i++) {
					final Object2ObjectAVLTreeMap<Position, VehiclePosition> inner = arr[i];
					arr[i] = null;
					if (poolSize < MAX_INNER_MAP_POOL && inner != null) {
						inner.clear();
						pool[poolSize++] = inner;
					}
				}
				ctx.innerMapPoolSize = poolSize;
				tracker.innerMapCount = 0;
			}
		}
		outer.clear();
	}

	public static final int MAX_VISIBLE_PAIRS = 16_777_216;

	/**
	 * Decides whether a negative return value from variable-length native query kernels
	 * represents a genuine output-buffer overflow requiring growth beyond {@code currentPairCap}.
	 * Non-overflow JNI error codes ({@code -1}, {@code -2}, {@code -3}, {@code -10}, {@code -99}) ALWAYS return {@code -1}.
	 */
	public static int computeGrowPairsCapacity(int jniRet, int currentPairCap) {
		if (!NativeBridge.isServerFilterOverflow(jniRet)) {
			return -1;
		}
		final int neededPairs = NativeBridge.decodeServerFilterOverflowPairs(jniRet);
		if (neededPairs <= currentPairCap || neededPairs > MAX_VISIBLE_PAIRS) {
			return -1;
		}
		final long doubled = (long) Math.max(currentPairCap, 1) * 2L;
		final long target = Math.min((long) MAX_VISIBLE_PAIRS, Math.max((long) neededPairs, doubled));
		return (int) target;
	}

	/**
	 * Syncs simulator rail AABBs to Rust whenever the rail set changes, then runs Rust's 0.2.0
	 * 2D spatial-grid visibility-delta filter (emitting ONLY {@code ADDED / DIRTY / REMOVED} events!),
	 * falling back cleanly to {@code nativeServerFilterClientsAll} on 0.1.1 natives.
	 */
	public static void runNativeRailPhase(
			SimContext ctx,
			ObjectArraySet<Rail> rails,
			ObjectArraySet<Client> clients,
			long millisElapsed
	) {
		if (ctx.nativeSimId <= 0L) {
			ctx.nativeSimId = NativeBridge.nativeServerCreateSim();
		}

		final int railCount = rails.size();
		if (ctx.railsDirty || railCount != ctx.syncedRailCount) {
			syncRailsToRust(ctx, rails);
		}

		final int totalClients = clients.size();
		if (totalClients > 0) {
			final int neededClientBytes = totalClients * 32;
			if (ctx.clientsBuf == null || ctx.clientsBuf.capacity() < neededClientBytes) {
				ctx.clientsBuf = NativeBridge.allocDirect(Math.max(neededClientBytes, totalClients * 64));
			}
			if (ctx.clientIdScratch.length < totalClients) {
				ctx.clientIdScratch = new long[Math.max(totalClients, ctx.clientIdScratch.length * 2)];
			}

			if (ctx.clientArrScratch.length < totalClients) {
				ctx.clientArrScratch = new Client[Math.max(totalClients, ctx.clientArrScratch.length * 2)];
			}
			final Client[] clientArr = ctx.clientArrScratch;
			boolean allSupportDelta = NativeBridge.hasV2Abi();
			int ci = 0;
			for (final Client c : clients) {
				clientArr[ci] = c;
				final Position pos = c.getPosition();
				final int off = ci * 32;
				ctx.clientsBuf.putLong(off, pos.getX());
				ctx.clientsBuf.putLong(off + 8, pos.getY());
				ctx.clientsBuf.putLong(off + 16, pos.getZ());
				ctx.clientsBuf.putLong(off + 24, (long) Math.ceil(c.getUpdateRadius()));
				if (allSupportDelta) {
					if (c instanceof ClientDeltaAccess deltaClient) {
						ctx.clientIdScratch[ci] = deltaClient.frankrail$getStableClientId();
					} else {
						allSupportDelta = false;
					}
				}
				ci++;
			}

			boolean deltaHandled = false;
			if (allSupportDelta && railCount > 0) {
				deltaHandled = runNativeDeltaFilter(ctx, railCount, clientArr, totalClients);
			}

			if (!deltaHandled) {
				runNativeFullFilter(ctx, clientArr, totalClients);
			}
		}

		// 2. Tick1 state swap ONLY on O(dirtyBlocked) rails (instead of all 12,468 rails!)
		for (int i = ctx.dirtyBlocked.size() - 1; i >= 0; i--) {
			final Rail rail = ctx.dirtyBlocked.get(i);
			if (!swapBlockedMaps(rail)) {
				ctx.dirtyBlockedSet.remove(rail);
				final int last = ctx.dirtyBlocked.size() - 1;
				if (i != last) {
					ctx.dirtyBlocked.set(i, ctx.dirtyBlocked.get(last));
				}
				ctx.dirtyBlocked.remove(last);
			}
		}

		// 3. Tick2 manual cooldown ONLY on O(dirtyManual) rails (usually 0!)
		for (int i = ctx.dirtyManual.size() - 1; i >= 0; i--) {
			final Rail rail = ctx.dirtyManual.get(i);
			rail.tick2(millisElapsed);
			final RailAccessor acc = (RailAccessor) (Object) rail;
			if (acc.frankrail$getManualBlockCooldown() <= 0L) {
				ctx.dirtyManualSet.remove(rail);
				final int last = ctx.dirtyManual.size() - 1;
				if (i != last) {
					ctx.dirtyManual.set(i, ctx.dirtyManual.get(last));
				}
				ctx.dirtyManual.remove(last);
			}
		}

		FrankRailRustBridge.HOOK_SERVER_SIM_TICKS.incrementAndGet();
	}

	private static boolean runNativeDeltaFilter(SimContext ctx, int railCount, Client[] clientArr, int totalClients) {
		final byte[] flags = ctx.dirtyFlags;
		final int dirtyCount = ctx.dirtyBlocked.size();
		// Mark only dirtyBlocked rails whose signal-block state changed this tick (O(dirty) instead of O(12,468)!)
		for (int i = 0; i < dirtyCount; i++) {
			final Rail r = ctx.dirtyBlocked.get(i);
			if (computeNeedsUpdate(r)) {
				final Integer idx = ctx.railIndexMap.get(r);
				if (idx != null && idx >= 0 && idx < railCount) {
					flags[idx] = 1;
				}
			}
		}

		final int syncRes = NativeBridge.nativeServerSyncRailDirtyFlags(ctx.nativeSimId, railCount, flags);

		// Reset only the touched dirtyFlags entries back to 0 in O(dirty)
		for (int i = 0; i < dirtyCount; i++) {
			final Integer idx = ctx.railIndexMap.get(ctx.dirtyBlocked.get(i));
			if (idx != null && idx >= 0 && idx < railCount) {
				flags[idx] = 0;
			}
		}

		if (syncRes < 0) {
			return false;
		}

		int events = NativeBridge.nativeServerFilterClientsDelta(
				ctx.nativeSimId, totalClients, ctx.clientIdScratch, ctx.clientsBuf, ctx.visiblePairsBuf
		);
		if (events < 0) {
			final int currentCapPairs = ctx.visiblePairsBuf != null ? ctx.visiblePairsBuf.capacity() / 8 : 0;
			final int growPairs = computeGrowPairsCapacity(events, currentCapPairs);
			if (growPairs > 0) {
				ctx.visiblePairsBuf = NativeBridge.allocDirect(growPairs * 8);
				events = NativeBridge.nativeServerFilterClientsDelta(
						ctx.nativeSimId, totalClients, ctx.clientIdScratch, ctx.clientsBuf, ctx.visiblePairsBuf
				);
			}
		}
		if (events < 0) {
			return false;
		}

		for (int c = 0; c < totalClients; c++) {
			((ClientDeltaAccess) (Object) clientArr[c]).frankrail$beginDeltaTick();
		}

		for (int i = 0; i < events; i++) {
			final int ridx = ctx.visiblePairsBuf.getInt(i * 8);
			final int packed = ctx.visiblePairsBuf.getInt(i * 8 + 4);
			final int clientIdx = packed & 0x3FFF_FFFF;
			final int op = (packed >>> 30) & 3;
			if (clientIdx < 0 || clientIdx >= totalClients) {
				continue;
			}
			final ClientDeltaAccess client = (ClientDeltaAccess) (Object) clientArr[clientIdx];
			if (op == NativeBridge.SERVER_DELTA_OP_REMOVED) {
				client.frankrail$onRailDeltaRemoved();
			} else if (ridx >= 0 && ridx < ctx.railSnapshot.length) {
				client.frankrail$onRailDeltaUpdate(ctx.railSnapshot[ridx]);
			}
		}
		return true;
	}

	private static void runNativeFullFilter(SimContext ctx, Client[] clientArr, int totalClients) {
		int visiblePairs = NativeBridge.nativeServerFilterClientsAll(
				ctx.nativeSimId, totalClients, ctx.clientsBuf, ctx.visiblePairsBuf
		);
		if (visiblePairs < 0) {
			final int currentCapPairs = ctx.visiblePairsBuf != null ? ctx.visiblePairsBuf.capacity() / 8 : 0;
			final int growPairs = computeGrowPairsCapacity(visiblePairs, currentCapPairs);
			if (growPairs > 0) {
				ctx.visiblePairsBuf = NativeBridge.allocDirect(growPairs * 8);
				visiblePairs = NativeBridge.nativeServerFilterClientsAll(
						ctx.nativeSimId, totalClients, ctx.clientsBuf, ctx.visiblePairsBuf
				);
			}
		}

		if (visiblePairs >= 0) {
			int lastRidx = -1;
			Rail cachedRail = null;
			boolean cachedNeedsUpdate = false;
			for (int i = 0; i < visiblePairs; i++) {
				final int ridx = ctx.visiblePairsBuf.getInt(i * 8);
				final int clientIdx = ctx.visiblePairsBuf.getInt(i * 8 + 4);
				if (ridx < 0 || ridx >= ctx.railSnapshot.length || clientIdx < 0 || clientIdx >= totalClients) {
					continue;
				}
				if (ridx != lastRidx) {
					lastRidx = ridx;
					cachedRail = ctx.railSnapshot[ridx];
					cachedNeedsUpdate = computeNeedsUpdate(cachedRail);
					if (hasAnyBlocked(cachedRail) && ctx.dirtyBlockedSet.add(cachedRail)) {
						ctx.dirtyBlocked.add(cachedRail);
					}
				}
				clientArr[clientIdx].update(cachedRail, cachedNeedsUpdate);
			}
		} else {
			for (final Rail rail : ctx.railSnapshot) {
				final boolean needsUpdate = computeNeedsUpdate(rail);
				for (int c = 0; c < totalClients; c++) {
					if (rail.closeTo(clientArr[c].getPosition(), clientArr[c].getUpdateRadius())) {
						clientArr[c].update(rail, needsUpdate);
					}
				}
				if (hasAnyBlocked(rail) && ctx.dirtyBlockedSet.add(rail)) {
					ctx.dirtyBlocked.add(rail);
				}
			}
		}
	}

	private static void syncRailsToRust(SimContext ctx, ObjectArraySet<Rail> rails) {
		ctx.railsDirty = false;
		ctx.dirtyBlocked.clear();
		ctx.dirtyBlockedSet.clear();
		ctx.dirtyManual.clear();
		ctx.dirtyManualSet.clear();
		ctx.railIndexMap.clear();
		final int n = rails.size();
		final Rail[] snap = new Rail[n];
		if (ctx.dirtyFlags.length < n) {
			ctx.dirtyFlags = new byte[Math.max(n, 256)];
		} else {
			Arrays.fill(ctx.dirtyFlags, 0, n, (byte) 0);
		}
		int idx = 0;
		for (final Rail r : rails) {
			snap[idx] = r;
			ctx.railIndexMap.put(r, idx);
			idx++;
			if (hasAnyBlocked(r) && ctx.dirtyBlockedSet.add(r)) {
				ctx.dirtyBlocked.add(r);
			}
			if (((RailAccessor) (Object) r).frankrail$getManualBlockCooldown() > 0L && ctx.dirtyManualSet.add(r)) {
				ctx.dirtyManual.add(r);
			}
		}
		ctx.railSnapshot = snap;
		ctx.syncedRailCount = n;

		final int boundsBytes = Math.max(n * 48, 48);
		final int visBytes = Math.max(n * 8, 64);
		if (ctx.boundsBuf == null || ctx.boundsBuf.capacity() < boundsBytes) {
			ctx.boundsBuf = NativeBridge.allocDirect(boundsBytes);
		}
		if (ctx.visiblePairsBuf == null || ctx.visiblePairsBuf.capacity() < visBytes) {
			ctx.visiblePairsBuf = NativeBridge.allocDirect(visBytes);
		}

		for (int i = 0; i < n; i++) {
			final Rail rail = snap[i];
			final int off = i * 48;
			if (rail.railMath != null) {
				ctx.boundsBuf.putLong(off, rail.railMath.minX);
				ctx.boundsBuf.putLong(off + 8, rail.railMath.minY);
				ctx.boundsBuf.putLong(off + 16, rail.railMath.minZ);
				ctx.boundsBuf.putLong(off + 24, rail.railMath.maxX);
				ctx.boundsBuf.putLong(off + 32, rail.railMath.maxY);
				ctx.boundsBuf.putLong(off + 40, rail.railMath.maxZ);
			} else {
				final RailSchemaAccessor acc = (RailSchemaAccessor) (Object) rail;
				final Position p1 = acc.frankrail$getPosition1();
				final Position p2 = acc.frankrail$getPosition2();
				ctx.boundsBuf.putLong(off, p1.getX());
				ctx.boundsBuf.putLong(off + 8, p1.getY());
				ctx.boundsBuf.putLong(off + 16, p1.getZ());
				ctx.boundsBuf.putLong(off + 24, p2.getX());
				ctx.boundsBuf.putLong(off + 32, p2.getY());
				ctx.boundsBuf.putLong(off + 40, p2.getZ());
			}
		}

		NativeBridge.nativeServerSyncRails(ctx.nativeSimId, n, ctx.boundsBuf, null, null, 0, null, null, 0);
	}

	private static boolean hasAnyBlocked(Rail rail) {
		final RailAccessor acc = (RailAccessor) (Object) rail;
		return !acc.frankrail$getPreBlockedVehicleIds().isEmpty()
				|| !acc.frankrail$getPreBlockedVehicleIdsOld().isEmpty()
				|| !acc.frankrail$getCurrentlyBlockedVehicleIds().isEmpty()
				|| !acc.frankrail$getCurrentlyBlockedVehicleIdsOld().isEmpty();
	}

	private static boolean computeNeedsUpdate(Rail rail) {
		final RailAccessor acc = (RailAccessor) (Object) rail;
		final Long2LongAVLTreeMap pre = acc.frankrail$getPreBlockedVehicleIds();
		final Long2LongAVLTreeMap preOld = acc.frankrail$getPreBlockedVehicleIdsOld();
		final Long2LongAVLTreeMap cur = acc.frankrail$getCurrentlyBlockedVehicleIds();
		final Long2LongAVLTreeMap curOld = acc.frankrail$getCurrentlyBlockedVehicleIdsOld();
		if (pre.isEmpty() && preOld.isEmpty() && cur.isEmpty() && curOld.isEmpty()) {
			return false;
		}
		return !sameKeys(pre, preOld) || !sameKeys(cur, curOld);
	}

	private static boolean swapBlockedMaps(Rail rail) {
		final RailAccessor acc = (RailAccessor) (Object) rail;
		final Long2LongAVLTreeMap pre = acc.frankrail$getPreBlockedVehicleIds();
		final Long2LongAVLTreeMap preOld = acc.frankrail$getPreBlockedVehicleIdsOld();
		final Long2LongAVLTreeMap cur = acc.frankrail$getCurrentlyBlockedVehicleIds();
		final Long2LongAVLTreeMap curOld = acc.frankrail$getCurrentlyBlockedVehicleIdsOld();

		if (!pre.isEmpty() || !preOld.isEmpty()) {
			preOld.clear();
			preOld.putAll(pre);
			pre.clear();
		}
		if (!cur.isEmpty() || !curOld.isEmpty()) {
			curOld.clear();
			curOld.putAll(cur);
			cur.clear();
		}
		return !preOld.isEmpty() || !curOld.isEmpty();
	}

	private static boolean sameKeys(Long2LongAVLTreeMap a, Long2LongAVLTreeMap b) {
		final int s = a.size();
		if (s != b.size()) return false;
		if (s == 0) return true;
		final LongIterator it = a.keySet().iterator();
		while (it.hasNext()) {
			if (!b.containsKey(it.nextLong())) return false;
		}
		return true;
	}
}
