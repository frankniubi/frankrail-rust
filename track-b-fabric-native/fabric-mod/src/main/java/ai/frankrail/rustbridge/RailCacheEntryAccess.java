package ai.frankrail.rustbridge;

import org.mtr.core.data.Rail;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.mapping.holder.ClientWorld;

/**
 * Implemented by {@code DefaultRailMeshCacheEntryMixin} on {@code DefaultRailMeshCache$CacheEntry}
 * for O(1) light-section invalidation and single-pass visible-page collection.
 */
public interface RailCacheEntryAccess {

	Rail frankrail$getRail();

	ObjectArrayList<?> frankrail$getPreparedPages();

	void frankrail$invalidateBounds(double minX, double minY, double minZ, double maxX, double maxY, double maxZ);

	int frankrail$uploadMissingVisiblePages(ClientWorld clientWorld, int maxPages, long deadlineNanos);

	boolean frankrail$tryFastCollectVisible(ObjectArrayList<Object> visiblePagesOut);
}
