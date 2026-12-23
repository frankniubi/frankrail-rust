package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.RailCacheEntryAccess;
import ai.frankrail.rustbridge.RailSectionIndex;
import org.mtr.core.data.Rail;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.mapping.holder.ClientWorld;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Hooks {@code DefaultRailMeshCache$CacheEntry} lifecycle ({@code <init>} and {@code close()}) to keep
 * {@link RailSectionIndex} 100% synchronized with {@code DefaultRailMeshCache.CACHE} and provides
 * single-pass visible-page collection with zero duplicate {@code isVisible()} checks.
 */
@Mixin(targets = "org.mtr.mod.render.DefaultRailMeshCache$CacheEntry", remap = false)
public abstract class DefaultRailMeshCacheEntryMixin implements RailCacheEntryAccess {

	@Shadow private Rail rail;
	@Shadow @Final private ObjectArrayList<?> pages;

	@Shadow
	private void invalidateBounds(double minX, double minY, double minZ, double maxX, double maxY, double maxZ) {
		throw new AssertionError();
	}

	@Shadow
	private int uploadMissingVisiblePages(ClientWorld clientWorld, int maximumPages, long deadlineNanos) {
		throw new AssertionError();
	}

	@Unique
	private ObjectArrayList<?> frankrail$preparedPages;

	@Inject(method = "<init>", at = @At("TAIL"))
	private void frankrail$onConstruct(CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		final ObjectArrayList<?> pp = RailSectionIndex.extractPreparedPages(this);
		this.frankrail$preparedPages = pp;
		RailSectionIndex.register(this, pp);
	}

	@Inject(method = "close", at = @At("HEAD"))
	private void frankrail$onClose(CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		RailSectionIndex.unregister(this);
	}

	@Override
	public Rail frankrail$getRail() {
		return rail;
	}

	@Override
	public ObjectArrayList<?> frankrail$getPreparedPages() {
		return frankrail$preparedPages;
	}

	@Override
	public void frankrail$invalidateBounds(double minX, double minY, double minZ, double maxX, double maxY, double maxZ) {
		invalidateBounds(minX, minY, minZ, maxX, maxY, maxZ);
	}

	@Override
	public int frankrail$uploadMissingVisiblePages(ClientWorld clientWorld, int maxPages, long deadlineNanos) {
		return uploadMissingVisiblePages(clientWorld, maxPages, deadlineNanos);
	}

	@Override
	public boolean frankrail$tryFastCollectVisible(ObjectArrayList<Object> visiblePagesOut) {
		final ObjectArrayList<?> uploaded = this.pages;
		final ObjectArrayList<?> prepared = this.frankrail$preparedPages;
		if (uploaded == null || prepared == null) {
			return false;
		}
		final int mark = visiblePagesOut.size();
		final int n = uploaded.size();
		for (int i = 0; i < n; i++) {
			final Object up = uploaded.get(i);
			if (up == null) {
				final Object pp = prepared.get(i);
				if (pp != null && ((DefaultRailMeshCachePreparedPageAccessor) pp).frankrail$isVisible()) {
					visiblePagesOut.size(mark);
					return false;
				}
			} else if (((DefaultRailMeshCacheUploadedPageAccessor) up).frankrail$isVisible()) {
				visiblePagesOut.add(up);
			}
		}
		return true;
	}
}
