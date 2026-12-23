package ai.frankrail.rustbridge;

import net.minecraft.client.MinecraftClient;
import org.mtr.mod.client.DynamicTextureCache;

import java.util.Arrays;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Bridges MTR's {@link DynamicTextureCache} hot lookups to Rust's native 128-bit TTL slot table.
 * Eliminates per-frame {@code String.format}, canonical route-asset regex validation, and {@code MemoKeys}
 * object allocation on primitive lookups while keeping exact 1 s / 0.25 s MTR cooldown freshness.
 * Off-thread invalidations bump an {@link AtomicLong} epoch and are applied exclusively on the render thread.
 */
public final class ClientDynTexBridge {

	public static final int SLOTS = 16384;
	public static final long TTL_READY_MS = 1000L;
	public static final long TTL_PENDING_MS = 250L;

	private static final AtomicLong INVALIDATION_EPOCH = new AtomicLong(1L);
	private static long renderThreadEpoch = 0L;

	// Render-thread-only slot arrays (never mutated off-thread!)
	private static final DynamicTextureCache.DynamicResource[] RESOURCES = new DynamicTextureCache.DynamicResource[SLOTS];
	private static final long[] SLOT_KEY_LO = new long[SLOTS];
	private static final long[] SLOT_KEY_HI = new long[SLOTS];
	private static final String[] SLOT_EXTRA_STR = new String[SLOTS];

	private ClientDynTexBridge() {
	}

	public static boolean usable() {
		if (!FrankRailRustBridge.isRustActive()) {
			return false;
		}
		final MinecraftClient mc = MinecraftClient.getInstance();
		return mc != null && mc.isOnThread();
	}

	/** Thread-safe from any thread: bumps atomic epoch so render thread flushes slot arrays safely. */
	public static void invalidate(String reason) {
		INVALIDATION_EPOCH.incrementAndGet();
	}

	private static void ensureEpochFreshOnRenderThread() {
		final long cur = INVALIDATION_EPOCH.get();
		if (cur != renderThreadEpoch) {
			Arrays.fill(RESOURCES, null);
			Arrays.fill(SLOT_EXTRA_STR, null);
			if (FrankRailRustBridge.isRustActive()) {
				NativeBridge.nativeDynTexInvalidate();
			}
			renderThreadEpoch = cur;
		}
	}

	public static DynamicTextureCache.DynamicResource lookup(long keyLo, long keyHi, String extraVerify) {
		ensureEpochFreshOnRenderThread();
		final long now = System.currentTimeMillis();
		final int slot = NativeBridge.nativeDynTexLookup(keyLo, keyHi, now);
		if (slot >= 0 && slot < SLOTS) {
			if (SLOT_KEY_LO[slot] == keyLo && SLOT_KEY_HI[slot] == keyHi) {
				final String stored = SLOT_EXTRA_STR[slot];
				if (extraVerify == stored || (extraVerify != null && extraVerify.equals(stored))) {
					final DynamicTextureCache.DynamicResource res = RESOURCES[slot];
					if (res != null) {
						FrankRailRustBridge.HOOK_DYN_TEX_HITS.incrementAndGet();
						return res;
					}
				}
			}
		}
		FrankRailRustBridge.HOOK_DYN_TEX_MISSES.incrementAndGet();
		return null;
	}

	public static void store(long keyLo, long keyHi, String extraVerify, DynamicTextureCache.DynamicResource resource) {
		ensureEpochFreshOnRenderThread();
		if (resource == null) {
			return;
		}
		final long now = System.currentTimeMillis();
		final long ttl = resource.isReady() ? TTL_READY_MS : TTL_PENDING_MS;
		final int slot = NativeBridge.nativeDynTexStore(keyLo, keyHi, now, ttl);
		if (slot >= 0 && slot < SLOTS) {
			SLOT_KEY_LO[slot] = keyLo;
			SLOT_KEY_HI[slot] = keyHi;
			SLOT_EXTRA_STR[slot] = extraVerify;
			RESOURCES[slot] = resource;
		}
	}

	public static long mix64(long z) {
		z = (z ^ (z >>> 30)) * 0xbf58476d1ce4e5b9L;
		z = (z ^ (z >>> 27)) * 0x94d049bb133111ebL;
		return z ^ (z >>> 31);
	}
}
