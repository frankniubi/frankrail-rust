package ai.frankrail.rustbridge;

import ai.frankrail.rustbridge.mixin.SavedRailBaseAccessor;
import net.minecraft.client.MinecraftClient;
import org.mtr.core.data.Data;
import org.mtr.core.data.Platform;
import org.mtr.core.data.Position;
import org.mtr.core.data.Rail;
import org.mtr.mapping.holder.BlockPos;
import org.mtr.mod.client.MinecraftClientData;

import java.nio.ByteBuffer;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.Consumer;

/**
 * Bridges MTR's {@code InitClient.findClosePlatform} to Rust's O(1) 3D Spatial Hash Grid + L1 cache.
 * Zero Java heap allocation on every query once synced; invalidation uses a lock-free atomic epoch
 * hooked into {@code MinecraftClientData.sync()/reset()} and {@code DynamicTextureCache} invalidators.
 */
public final class ClientPlatformBridge {

	private static final AtomicLong INVALIDATION_EPOCH = new AtomicLong(1L);
	private static long syncedEpoch = 0L;
	private static Platform[] snapshot = new Platform[0];
	private static Rail[] railSnapshot = new Rail[0];
	private static long syncedBoundsHash = 0L;
	private static int syncedPlatformCount = -1;
	private static int syncedRailCount = -1;

	// Reusable Direct ByteBuffers for sync (render-thread owned)
	private static ByteBuffer boundsBuf;
	private static ByteBuffer hasRailBuf;
	private static ByteBuffer railDescsBuf;

	private ClientPlatformBridge() {
	}

	/** Thread-safe invalidation callable from any thread (network, resource reload, or render thread). */
	public static void invalidate(String reason) {
		INVALIDATION_EPOCH.incrementAndGet();
	}

	public static boolean findClosePlatform(BlockPos blockPos, int radius, Consumer<Platform> consumer) {
		if (!FrankRailRustBridge.isRustActive()) {
			return false;
		}
		final MinecraftClient mc = MinecraftClient.getInstance();
		if (mc == null || !mc.isOnThread()) {
			return false;
		}

		final MinecraftClientData clientData = MinecraftClientData.getInstance();
		if (clientData == null) {
			return false;
		}

		final long curEpoch = INVALIDATION_EPOCH.get();
		final int curPlatCount = clientData.platforms.size();
		final int curRailCount = clientData.rails.size();

		if (curEpoch != syncedEpoch || curPlatCount != syncedPlatformCount || curRailCount != syncedRailCount) {
			// Fast O(N_client_platforms) identity+bounds check avoids flushing Rust L1 on vehicle/lift-only syncs,
			// while ALWAYS detecting any same-count platform replacement, move, or rail change immediately!
			if (curPlatCount == syncedPlatformCount && isPlatformSnapshotIdentical(clientData)) {
				syncedEpoch = curEpoch;
				syncedRailCount = curRailCount;
			} else {
				syncToRust(clientData, curEpoch);
			}
		}

		FrankRailRustBridge.HOOK_PLATFORM_LOOKUPS.incrementAndGet();
		final int idx = NativeBridge.nativeFindClosePlatform(blockPos.getX(), blockPos.getY(), blockPos.getZ(), radius);
		if (idx >= 0 && idx < snapshot.length) {
			final Platform p = snapshot[idx];
			if (p != null) {
				consumer.accept(p);
			}
		}
		return true;
	}

	/**
	 * Mixes all 6 platform endpoint coordinates (including {@code p2.getY()}) into the bounds
	 * fingerprint hash so even a Y-only platform edit immediately invalidates the spatial index.
	 */
	public static long mixBoundsHash(long hash, long x1, long y1, long z1, long x2, long y2, long z2) {
		long mixed = hash
				^ (x1 * 0x9E3779B97F4A7C15L)
				^ (y1 * 31L)
				^ (z1 * 131L)
				^ (x2 * 17L)
				^ (y2 * 257L)
				^ (z2 * 4099L);
		return Long.rotateLeft(mixed, 7);
	}

	private static boolean isPlatformSnapshotIdentical(MinecraftClientData clientData) {
		if (clientData.platforms.size() != snapshot.length) {
			return false;
		}
		int i = 0;
		long hash = 0x9e3779b97f4a7c15L;
		for (final Platform p : clientData.platforms) {
			if (p != snapshot[i]) {
				return false;
			}
			final SavedRailBaseAccessor acc = (SavedRailBaseAccessor) (Object) p;
			final Position p1 = acc.frankrail$getPosition1();
			final Position p2 = acc.frankrail$getPosition2();
			final Rail rail = Data.tryGet(clientData.positionsToRail, p1, p2);
			if (rail != railSnapshot[i]) {
				return false;
			}
			hash = mixBoundsHash(hash, p1.getX(), p1.getY(), p1.getZ(), p2.getX(), p2.getY(), p2.getZ());
			i++;
		}
		return hash == syncedBoundsHash;
	}

	private static void syncToRust(MinecraftClientData clientData, long targetEpoch) {
		final int n = clientData.platforms.size();
		final Platform[] arr = new Platform[n];
		final Rail[] rArr = new Rail[n];
		int idx = 0;
		for (final Platform p : clientData.platforms) {
			arr[idx++] = p;
		}
		snapshot = arr;
		railSnapshot = rArr;
		syncedPlatformCount = n;
		syncedRailCount = clientData.rails.size();
		syncedEpoch = targetEpoch;

		if (n == 0) {
			syncedBoundsHash = 0L;
			NativeBridge.nativeInvalidatePlatforms();
			return;
		}

		final int boundsBytes = n * 48; // 6 * i64
		final int hasRailBytes = n;
		final int descsBytes = n * NativeBridge.RAIL_MATH_DESC_BYTES;

		if (boundsBuf == null || boundsBuf.capacity() < boundsBytes) {
			boundsBuf = NativeBridge.allocDirect(Math.max(boundsBytes, 4096 * 48));
		}
		if (hasRailBuf == null || hasRailBuf.capacity() < hasRailBytes) {
			hasRailBuf = NativeBridge.allocDirect(Math.max(hasRailBytes, 4096));
		}
		if (railDescsBuf == null || railDescsBuf.capacity() < descsBytes) {
			railDescsBuf = NativeBridge.allocDirect(Math.max(descsBytes, 4096 * NativeBridge.RAIL_MATH_DESC_BYTES));
		}

		long hash = 0x9e3779b97f4a7c15L;
		for (int i = 0; i < n; i++) {
			final Platform p = arr[i];
			final SavedRailBaseAccessor acc = (SavedRailBaseAccessor) (Object) p;
			final Position p1 = acc.frankrail$getPosition1();
			final Position p2 = acc.frankrail$getPosition2();
			final int bOff = i * 48;
			boundsBuf.putLong(bOff, p1.getX());
			boundsBuf.putLong(bOff + 8, p1.getY());
			boundsBuf.putLong(bOff + 16, p1.getZ());
			boundsBuf.putLong(bOff + 24, p2.getX());
			boundsBuf.putLong(bOff + 32, p2.getY());
			boundsBuf.putLong(bOff + 40, p2.getZ());
			hash = mixBoundsHash(hash, p1.getX(), p1.getY(), p1.getZ(), p2.getX(), p2.getY(), p2.getZ());

			final Rail rail = Data.tryGet(clientData.positionsToRail, p1, p2);
			rArr[i] = rail;
			if (rail != null && rail.railMath != null) {
				hasRailBuf.put(i, (byte) 1);
				NativeBridge.packRailMathDesc(railDescsBuf, i * NativeBridge.RAIL_MATH_DESC_BYTES, rail.railMath, 0);
			} else {
				hasRailBuf.put(i, (byte) 0);
				NativeBridge.packRailMathDesc(railDescsBuf, i * NativeBridge.RAIL_MATH_DESC_BYTES, null, 0);
			}
		}
		syncedBoundsHash = hash;

		final int synced = NativeBridge.nativeSyncPlatforms(n, boundsBuf, hasRailBuf, railDescsBuf);
		if (FrankRailRustBridge.DEBUG_LOGGING) {
			FrankRailRustBridge.LOGGER.info("[frankrail-rust-bridge] Synced {} platforms to Rust O(1) spatial hash grid", synced);
		}
	}
}
