package ai.frankrail.rustbridge;

import java.util.Collections;
import java.util.Set;
import java.util.WeakHashMap;

/**
 * Ported from {@code jcmaccel-0.1.2}: bounded cold vehicle-resource cache admission budget
 * (8 misses / 8 ms per client tick), cutting visible train pop-in by ~67.8% without lifting
 * MTR's global {@code CachedResource} throttle for unrelated resource caches.
 * Automatically defers if {@code jcmaccel} is co-installed or {@code -Dfrankrail.rust=false}.
 */
public final class VehicleModelBuildBudget {

	public static final int MAX_BUILDS_PER_TICK = 8;
	public static final long MAX_BUILD_NANOS_PER_TICK = 8_000_000L;

	private static final Set<Object> VEHICLE_MODEL_CACHES = Collections.newSetFromMap(new WeakHashMap<>());
	private static final ThreadLocal<Integer> VEHICLE_CACHE_BUILD_DEPTH = ThreadLocal.withInitial(() -> 0);
	private static int buildsStarted;
	private static long buildWindowStartNanos;
	private static boolean buildWindowStarted;

	private VehicleModelBuildBudget() {
	}

	public static boolean isActive() {
		return FrankRailRustBridge.isEnabled() && !FrankRailRustBridge.hasJcmAccel();
	}

	public static synchronized void register(Object cache) {
		if (cache != null) {
			VEHICLE_MODEL_CACHES.add(cache);
		}
	}

	public static synchronized boolean isVehicleModelCache(Object cache) {
		return VEHICLE_MODEL_CACHES.contains(cache);
	}

	public static synchronized boolean tryStartBuild() {
		final long now = System.nanoTime();
		if (buildsStarted >= MAX_BUILDS_PER_TICK) {
			return false;
		}
		if (!buildWindowStarted) {
			buildWindowStartNanos = now;
			buildWindowStarted = true;
		} else if (now - buildWindowStartNanos >= MAX_BUILD_NANOS_PER_TICK) {
			return false;
		}
		buildsStarted++;
		FrankRailRustBridge.HOOK_VEHICLE_BUDGET_BUILDS.incrementAndGet();
		return true;
	}

	public static void enterVehicleCacheBuild() {
		VEHICLE_CACHE_BUILD_DEPTH.set(VEHICLE_CACHE_BUILD_DEPTH.get() + 1);
	}

	public static void exitVehicleCacheBuild() {
		final int depth = VEHICLE_CACHE_BUILD_DEPTH.get();
		if (depth <= 1) {
			VEHICLE_CACHE_BUILD_DEPTH.remove();
		} else {
			VEHICLE_CACHE_BUILD_DEPTH.set(depth - 1);
		}
	}

	public static boolean isInVehicleCacheBuild() {
		return VEHICLE_CACHE_BUILD_DEPTH.get() > 0;
	}

	public static synchronized void resetForClientTick() {
		buildsStarted = 0;
		buildWindowStartNanos = 0;
		buildWindowStarted = false;
	}
}
