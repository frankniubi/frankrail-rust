package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.RailCacheEntryAccess;
import ai.frankrail.rustbridge.RailSectionIndex;
import org.mtr.core.data.Rail;
import org.mtr.core.data.TransportMode;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.mapping.holder.ClientWorld;
import org.mtr.mapping.mapper.OptimizedRenderer;
import org.mtr.mod.config.Config;
import org.mtr.mod.render.DefaultRailMeshCache;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.util.LinkedHashMap;

/**
 * Optimizes {@link DefaultRailMeshCache} (~10.0% of Render Thread combined):
 * <ol>
 *   <li>O(1) spatial section/chunk index for {@code invalidateLightSection} &amp; {@code invalidateChunk}
 *       (eliminates 2.4% self leaf linear scan over all cached rails!).</li>
 *   <li>Zero-churn steady-state {@code tryRender} fast path: when {@code entry.rail == rail} (immutable
 *       geometry), skips {@code getGeometryFingerprint}, skips {@code PREPARING.get}, skips
 *       {@code CACHE.remove/put} LRU thrash below 75% of the 128 MiB budget, and collects visible pages
 *       in a single pass (1 {@code isVisible()} check per page instead of 2).</li>
 *   <li>Allows up to 4 visible pages/rail (24 pages/frame, +1.5 ms grace) to re-upload immediately after
 *       light invalidations instead of falling back to 10x slower CPU immediate-mode rendering.</li>
 * </ol>
 */
@Mixin(value = DefaultRailMeshCache.class, remap = false)
public abstract class DefaultRailMeshCacheMixin {

	@Unique private static final long LRU_TOUCH_THRESHOLD_BYTES = 96L * 1024L * 1024L;
	@Unique private static final int FAST_MAX_PAGE_UPLOADS_PER_FRAME = 24;
	@Unique private static final long FAST_UPLOAD_EXTRA_NANOS = 1_500_000L;

	@Shadow @Final private static LinkedHashMap<String, ?> CACHE;
	@Shadow @Final private static ObjectArrayList<?> VISIBLE_PAGES;
	@Shadow private static ClientWorld currentWorld;
	@Shadow private static long estimatedCacheBytes;
	@Shadow private static int pageUploadsThisFrame;
	@Shadow private static long uploadDeadlineNanos;
	@Shadow private static boolean shadowPass;

	@Shadow
	static boolean isEligible(boolean normalRenderState, TransportMode transportMode, Iterable<String> styles, boolean defaultRail3D) {
		throw new AssertionError();
	}

	@Inject(method = "invalidateLightSection", at = @At("HEAD"), cancellable = true)
	private static void frankrail$invalidateLightSectionO1(int sectionX, int sectionY, int sectionZ, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		RailSectionIndex.invalidateLightSection(sectionX, sectionY, sectionZ);
		ci.cancel();
	}

	@Inject(method = "invalidateChunk", at = @At("HEAD"), cancellable = true)
	private static void frankrail$invalidateChunkO1(int chunkX, int chunkZ, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		RailSectionIndex.invalidateChunk(chunkX, chunkZ);
		ci.cancel();
	}

	@Inject(method = "clear", at = @At("TAIL"))
	private static void frankrail$onClear(CallbackInfo ci) {
		RailSectionIndex.clear();
	}

	@SuppressWarnings("unchecked")
	@Inject(method = "tryRender", at = @At("HEAD"), cancellable = true)
	private static void frankrail$tryRenderFastHit(ClientWorld clientWorld, Rail rail, boolean normalRenderState, float railWidth, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		if (currentWorld == null || !currentWorld.equals(clientWorld) || !OptimizedRenderer.hasOptimizedRendering()
				|| !isEligible(normalRenderState, rail.getTransportMode(), rail.getStyles(), Config.getClient().getDefaultRail3D())) {
			cir.setReturnValue(false);
			return;
		}

		final String id = rail.getHexId();
		final Object rawEntry = CACHE.get(id);
		if (!(rawEntry instanceof RailCacheEntryAccess entry) || entry.frankrail$getRail() != rail) {
			return; // Cold rail or replaced Rail instance: let vanilla prepare/fingerprint/insert
		}

		// Only pay LinkedHashMap remove+put LRU cost when approaching the 128 MiB memory ceiling
		if (estimatedCacheBytes >= LRU_TOUCH_THRESHOLD_BYTES) {
			final LinkedHashMap<String, Object> rawMap = (LinkedHashMap<String, Object>) (Object) CACHE;
			rawMap.remove(id);
			rawMap.put(id, rawEntry);
		}

		final ObjectArrayList<Object> visibleOut = (ObjectArrayList<Object>) (Object) VISIBLE_PAGES;
		if (entry.frankrail$tryFastCollectVisible(visibleOut)) {
			FrankRailRustBridge.HOOK_RAIL_FAST_HITS.incrementAndGet();
			cir.setReturnValue(true);
			return;
		}

		// Visible page missing (e.g. light-section invalidated): upload promptly to avoid expensive CPU fallback
		if (shadowPass) {
			cir.setReturnValue(false);
			return;
		}
		final long extendedDeadline = uploadDeadlineNanos + FAST_UPLOAD_EXTRA_NANOS;
		if (pageUploadsThisFrame >= FAST_MAX_PAGE_UPLOADS_PER_FRAME
				|| (pageUploadsThisFrame > 0 && System.nanoTime() >= extendedDeadline)) {
			cir.setReturnValue(false);
			return;
		}
		try {
			pageUploadsThisFrame += entry.frankrail$uploadMissingVisiblePages(clientWorld, 4, extendedDeadline);
		} catch (RuntimeException | Error e) {
			return; // Let vanilla handle failure bookkeeping cleanly
		}
		if (entry.frankrail$tryFastCollectVisible(visibleOut)) {
			FrankRailRustBridge.HOOK_RAIL_FAST_HITS.incrementAndGet();
			cir.setReturnValue(true);
		} else {
			cir.setReturnValue(false);
		}
	}
}
