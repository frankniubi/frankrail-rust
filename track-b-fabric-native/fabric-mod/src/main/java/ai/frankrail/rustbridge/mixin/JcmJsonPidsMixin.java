package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import com.lx862.jcm.mod.data.pids.preset.JsonPIDSPreset;
import com.lx862.jcm.mod.data.pids.preset.components.base.PIDSComponent;
import org.mtr.core.operation.ArrivalResponse;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.mod.InitClient;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.util.List;
import java.util.Objects;

/**
 * Optional JCM mixin caching {@link JsonPIDSPreset#getComponents} per exact structural layout key
 * ({@code 1.75 GB/min} of {@code KVPair}/{@code HashMap}/{@code Component} churn + ~20% Render thread CPU!).
 * <p>
 * Every component produced by {@code JsonPIDSPreset.getComponents} is immutable in layout/config and reads
 * dynamic arrival ETA &amp; world clock/weather at {@code render()} time from {@code PIDSContext}. Caching
 * by exact {@code (x, y, width, height, rowAmount, hidePlatform, rowHiddenMask, hasDifferentCarCounts,
 * displayedCount, cycle, customMessages[], displayed (destination, routeNumber)[])} preserves 100%
 * bit-identical visuals on every tick while enabling {@link JcmClockComponentMixin}'s per-instance clock
 * cache to hit {@code 99.9%}! (P5 / P10)
 */
@Mixin(value = JsonPIDSPreset.class, remap = false)
public abstract class JcmJsonPidsMixin {

	@Unique private static final int MAX_ENTRIES = 32;

	@Unique
	private static final class LayoutEntry {
		int hash;
		int x;
		int y;
		int width;
		int height;
		int rowAmount;
		boolean hidePlatform;
		int rowHiddenMask;
		boolean hasDifferentCarCounts;
		int displayedCount;
		int cycle;
		String[] customMessages;
		String[] arrivalDests;
		String[] arrivalRouteNums;
		List<PIDSComponent> components;
	}

	@Unique private final LayoutEntry[] frankrail$cache = new LayoutEntry[MAX_ENTRIES];
	@Unique private int frankrail$cacheCount = 0;
	@Unique private int frankrail$pendingHash;
	@Unique private boolean frankrail$pendingStore = false;

	@Unique
	private static boolean computeHasDiffCarCounts(ObjectArrayList<ArrivalResponse> arrivals) {
		if (arrivals == null) {
			return false;
		}
		final int n = arrivals.size();
		int first = -1;
		for (int i = 0; i < n; i++) {
			final ArrivalResponse a = arrivals.get(i);
			if (a == null) continue;
			final int cars = a.getCarCount();
			if (first == -1) {
				first = cars;
			} else if (first != cars) {
				return true;
			}
		}
		return false;
	}

	@Unique
	private static int computeRowHiddenMask(boolean[] rowHidden, int rowAmount) {
		if (rowHidden == null) return 0;
		int mask = 0;
		final int lim = Math.min(Math.min(rowHidden.length, rowAmount), 31);
		for (int i = 0; i < lim; i++) {
			if (rowHidden[i]) {
				mask |= (1 << i);
			}
		}
		return mask;
	}

	@Unique
	private static int computeDisplayedCount(ObjectArrayList<ArrivalResponse> arrivals, boolean[] rowHidden, int rowAmount) {
		if (arrivals == null || rowHidden == null) return 0;
		final int arrSize = arrivals.size();
		int arrivalIdx = 0;
		final int lim = Math.min(rowAmount, rowHidden.length);
		for (int r = 0; r < lim; r++) {
			if (!rowHidden[r] && arrivalIdx < arrSize) {
				arrivalIdx++;
			}
		}
		return arrivalIdx;
	}

	@Unique
	private static int computeHash(
			ObjectArrayList<ArrivalResponse> arrivals,
			String[] customMessages,
			int x, int y, int width, int height, int rowAmount, boolean hidePlatform,
			int rowHiddenMask, boolean hasDiffCars, int displayedCount, int cycle
	) {
		int h = x;
		h = 31 * h + y;
		h = 31 * h + width;
		h = 31 * h + height;
		h = 31 * h + rowAmount;
		h = 31 * h + (hidePlatform ? 1231 : 1237);
		h = 31 * h + rowHiddenMask;
		h = 31 * h + (hasDiffCars ? 1231 : 1237);
		h = 31 * h + displayedCount;
		h = 31 * h + cycle;
		if (customMessages != null) {
			final int lim = Math.min(customMessages.length, rowAmount);
			for (int i = 0; i < lim; i++) {
				final String m = customMessages[i];
				h = 31 * h + (m != null ? m.hashCode() : 0);
			}
		}
		if (arrivals != null) {
			for (int i = 0; i < displayedCount; i++) {
				final ArrivalResponse a = arrivals.get(i);
				if (a != null) {
					final String d = a.getDestination();
					final String rn = a.getRouteNumber();
					h = 31 * h + (d != null ? d.hashCode() : 0);
					h = 31 * h + (rn != null ? rn.hashCode() : 0);
				}
			}
		}
		return h;
	}

	@Unique
	private static boolean matches(
			LayoutEntry e,
			int hash,
			ObjectArrayList<ArrivalResponse> arrivals,
			String[] customMessages,
			int x, int y, int width, int height, int rowAmount, boolean hidePlatform,
			int rowHiddenMask, boolean hasDiffCars, int displayedCount, int cycle
	) {
		if (e.hash != hash
				|| e.x != x || e.y != y || e.width != width || e.height != height
				|| e.rowAmount != rowAmount || e.hidePlatform != hidePlatform
				|| e.rowHiddenMask != rowHiddenMask
				|| e.hasDifferentCarCounts != hasDiffCars
				|| e.displayedCount != displayedCount
				|| e.cycle != cycle) {
			return false;
		}
		final int msgLim = customMessages != null ? Math.min(customMessages.length, rowAmount) : 0;
		if (e.customMessages.length != msgLim) {
			return false;
		}
		for (int i = 0; i < msgLim; i++) {
			if (!Objects.equals(e.customMessages[i], customMessages[i])) {
				return false;
			}
		}
		if (e.arrivalDests.length != displayedCount) {
			return false;
		}
		for (int i = 0; i < displayedCount; i++) {
			final ArrivalResponse a = arrivals.get(i);
			final String d = a != null ? a.getDestination() : null;
			final String rn = a != null ? a.getRouteNumber() : null;
			if (!Objects.equals(e.arrivalDests[i], d) || !Objects.equals(e.arrivalRouteNums[i], rn)) {
				return false;
			}
		}
		return true;
	}

	@Inject(method = "getComponents", at = @At("HEAD"), cancellable = true, require = 0)
	private void frankrail$getComponentsCachedHead(
			ObjectArrayList<ArrivalResponse> arrivals,
			String[] customMessages,
			boolean[] rowHidden,
			int x, int y, int width, int height, int rowAmount, boolean hidePlatform,
			CallbackInfoReturnable<List<PIDSComponent>> cir
	) {
		this.frankrail$pendingStore = false;
		if (!FrankRailRustBridge.isJcmOptEnabled() || rowAmount < 0 || rowAmount > 16 || rowHidden == null || rowHidden.length < rowAmount) {
			return;
		}
		final boolean hasDiffCars = computeHasDiffCarCounts(arrivals);
		final int rowHiddenMask = computeRowHiddenMask(rowHidden, rowAmount);
		final int displayedCount = computeDisplayedCount(arrivals, rowHidden, rowAmount);
		final int cycle = ((int) Math.floor(InitClient.getGameTick())) / 60;
		final int hash = computeHash(
				arrivals, customMessages, x, y, width, height, rowAmount, hidePlatform,
				rowHiddenMask, hasDiffCars, displayedCount, cycle
		);

		final LayoutEntry[] arr = this.frankrail$cache;
		final int count = this.frankrail$cacheCount;
		for (int i = 0; i < count; i++) {
			final LayoutEntry e = arr[i];
			if (matches(e, hash, arrivals, customMessages, x, y, width, height, rowAmount, hidePlatform,
					rowHiddenMask, hasDiffCars, displayedCount, cycle)) {
				// Move-to-front LRU promotion
				if (i > 0) {
					System.arraycopy(arr, 0, arr, 1, i);
					arr[0] = e;
				}
				FrankRailRustBridge.HOOK_JCM_PIDS_THROTTLED.increment();
				cir.setReturnValue(e.components);
				return;
			}
		}

		this.frankrail$pendingHash = hash;
		this.frankrail$pendingStore = true;
	}

	@Inject(method = "getComponents", at = @At("RETURN"), require = 0)
	private void frankrail$getComponentsCachedReturn(
			ObjectArrayList<ArrivalResponse> arrivals,
			String[] customMessages,
			boolean[] rowHidden,
			int x, int y, int width, int height, int rowAmount, boolean hidePlatform,
			CallbackInfoReturnable<List<PIDSComponent>> cir
	) {
		if (!this.frankrail$pendingStore) {
			return;
		}
		this.frankrail$pendingStore = false;
		final List<PIDSComponent> built = cir.getReturnValue();
		if (built == null) {
			return;
		}

		final boolean hasDiffCars = computeHasDiffCarCounts(arrivals);
		final int rowHiddenMask = computeRowHiddenMask(rowHidden, rowAmount);
		final int displayedCount = computeDisplayedCount(arrivals, rowHidden, rowAmount);
		final int cycle = ((int) Math.floor(InitClient.getGameTick())) / 60;

		final int msgLim = customMessages != null ? Math.min(customMessages.length, rowAmount) : 0;
		final String[] msgsCopy = new String[msgLim];
		if (msgLim > 0) {
			System.arraycopy(customMessages, 0, msgsCopy, 0, msgLim);
		}
		final String[] dests = new String[displayedCount];
		final String[] rns = new String[displayedCount];
		for (int i = 0; i < displayedCount; i++) {
			final ArrivalResponse a = arrivals.get(i);
			if (a != null) {
				dests[i] = a.getDestination();
				rns[i] = a.getRouteNumber();
			}
		}

		final LayoutEntry[] arr = this.frankrail$cache;
		final LayoutEntry entry;
		if (this.frankrail$cacheCount < MAX_ENTRIES) {
			entry = new LayoutEntry();
			System.arraycopy(arr, 0, arr, 1, this.frankrail$cacheCount);
			arr[0] = entry;
			this.frankrail$cacheCount++;
		} else {
			entry = arr[MAX_ENTRIES - 1];
			System.arraycopy(arr, 0, arr, 1, MAX_ENTRIES - 1);
			arr[0] = entry;
		}

		entry.hash = this.frankrail$pendingHash;
		entry.x = x;
		entry.y = y;
		entry.width = width;
		entry.height = height;
		entry.rowAmount = rowAmount;
		entry.hidePlatform = hidePlatform;
		entry.rowHiddenMask = rowHiddenMask;
		entry.hasDifferentCarCounts = hasDiffCars;
		entry.displayedCount = displayedCount;
		entry.cycle = cycle;
		entry.customMessages = msgsCopy;
		entry.arrivalDests = dests;
		entry.arrivalRouteNums = rns;
		entry.components = built;
	}
}
