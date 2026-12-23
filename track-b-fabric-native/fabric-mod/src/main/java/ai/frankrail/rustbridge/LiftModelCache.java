package ai.frankrail.rustbridge;

import it.unimi.dsi.fastutil.longs.Long2ObjectOpenHashMap;
import org.mtr.mod.model.ModelLift1;

/**
 * Render-thread cache for {@link ModelLift1} instances keyed by {@code (height2, width, depth, isDoubleSided)}.
 * <p>
 * Vanilla MTR {@code RenderLifts} constructs a brand-new {@code ModelLift1} (allocating 28 {@code ModelPartExtension}
 * cuboids + random part names + baking a full {@code ModelPart} tree) EVERY SINGLE FRAME for every visible lift
 * ({@code 11.7%} of steady-state {@code shuyuan_fly} Render thread). Since {@code ModelLift1} only reads its immutable
 * geometry fields during sequential Render-thread {@code render()} calls, caching by exact dimensions gives 100%
 * identical visuals with zero per-frame model builds.
 */
public final class LiftModelCache {

	private static final int MAX_ENTRIES = 128;
	private static final Long2ObjectOpenHashMap<ModelLift1> CACHE = new Long2ObjectOpenHashMap<>(32);

	private LiftModelCache() {
	}

	public static long packKey(int height2, int width, int depth, boolean isDoubleSided) {
		return (((long) (height2 & 0xFFFFF)) << 41)
				| (((long) (width & 0xFFFFF)) << 21)
				| (((long) (depth & 0xFFFFF)) << 1)
				| (isDoubleSided ? 1L : 0L);
	}

	public static ModelLift1 getOrCreate(int height2, int width, int depth, boolean isDoubleSided) {
		final long key = packKey(height2, width, depth, isDoubleSided);
		ModelLift1 model = CACHE.get(key);
		if (model != null) {
			FrankRailRustBridge.HOOK_LIFT_MODEL_CACHE_HITS.incrementAndGet();
			return model;
		}
		if (CACHE.size() >= MAX_ENTRIES) {
			CACHE.clear();
		}
		model = new ModelLift1(height2, width, depth, isDoubleSided);
		CACHE.put(key, model);
		return model;
	}

	public static void clear() {
		CACHE.clear();
	}
}
