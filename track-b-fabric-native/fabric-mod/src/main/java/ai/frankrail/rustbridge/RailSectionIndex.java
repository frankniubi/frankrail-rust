package ai.frankrail.rustbridge;

import ai.frankrail.rustbridge.mixin.DefaultRailMeshCachePreparedPageAccessor;
import ai.frankrail.rustbridge.mixin.DefaultRailMeshCachePreparedRailAccessor;
import it.unimi.dsi.fastutil.ints.IntArrayList;
import it.unimi.dsi.fastutil.longs.Long2ObjectOpenHashMap;
import it.unimi.dsi.fastutil.longs.LongOpenHashSet;
import net.minecraft.util.math.ChunkPos;
import net.minecraft.util.math.ChunkSectionPos;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;

import java.lang.reflect.Field;
import java.util.Arrays;
import java.util.IdentityHashMap;

/**
 * O(1) chunk-section (16x16x16) and chunk (16x16) spatial index for {@code DefaultRailMeshCache$CacheEntry}.
 * <ul>
 *   <li>When Rust 0.2.0 ABI is active ({@link NativeBridge#hasV2Abi()}), delegates 16x16x16 light-section
 *       indexing &amp; zero-alloc queries directly to Rust's {@code nativeRailSectionRegister/Unregister/Clear/Query}
 *       using dense integer entry IDs (eliminating all boxed Java map churn).</li>
 *   <li>Falls back transparently to a primitive {@link Long2ObjectOpenHashMap} when running without native v2.</li>
 * </ul>
 */
public final class RailSectionIndex {

	private static final Field PREPARED_RAIL_FIELD;

	static {
		Field f = null;
		try {
			final Class<?> cls = Class.forName("org.mtr.mod.render.DefaultRailMeshCache$CacheEntry");
			f = cls.getDeclaredField("preparedRail");
			f.setAccessible(true);
		} catch (Throwable t) {
			FrankRailRustBridge.LOGGER.debug("[frankrail-rust-bridge] DefaultRailMeshCache$CacheEntry not present: {}", t.toString());
		}
		PREPARED_RAIL_FIELD = f;
	}

	// Dense ID slot table for Rust nativeRailSection* (1-based IDs; 0 unused)
	private static RailCacheEntryAccess[] idToEntry = new RailCacheEntryAccess[1024];
	private static final IntArrayList FREE_IDS = new IntArrayList(256);
	private static int nextId = 1;
	private static final IdentityHashMap<RailCacheEntryAccess, Integer> ENTRY_TO_ID = new IdentityHashMap<>(1024);
	private static int[] nativeQueryBuf = new int[64];

	// Java fallback section index + chunk index (for invalidateChunk)
	private static final Long2ObjectOpenHashMap<ObjectArrayList<RailCacheEntryAccess>> BY_SECTION = new Long2ObjectOpenHashMap<>(2048);
	private static final Long2ObjectOpenHashMap<ObjectArrayList<RailCacheEntryAccess>> BY_CHUNK = new Long2ObjectOpenHashMap<>(512);
	private static final IdentityHashMap<RailCacheEntryAccess, long[]> ENTRY_SECTIONS = new IdentityHashMap<>(1024);
	private static final IdentityHashMap<RailCacheEntryAccess, long[]> ENTRY_CHUNKS = new IdentityHashMap<>(1024);

	private static final LongOpenHashSet SCRATCH_SECTIONS = new LongOpenHashSet(64);
	private static final LongOpenHashSet SCRATCH_CHUNKS = new LongOpenHashSet(32);

	private RailSectionIndex() {
	}

	public static ObjectArrayList<?> extractPreparedPages(Object cacheEntry) {
		if (PREPARED_RAIL_FIELD == null || cacheEntry == null) {
			return null;
		}
		try {
			final Object preparedRail = PREPARED_RAIL_FIELD.get(cacheEntry);
			if (preparedRail instanceof DefaultRailMeshCachePreparedRailAccessor acc) {
				return acc.frankrail$getPages();
			}
		} catch (Throwable ignored) {
		}
		return null;
	}

	public static void register(RailCacheEntryAccess entry, ObjectArrayList<?> preparedPages) {
		if (entry == null || preparedPages == null || preparedPages.isEmpty()) {
			return;
		}
		if (ENTRY_TO_ID.containsKey(entry) || ENTRY_SECTIONS.containsKey(entry)) {
			unregister(entry);
		}

		final boolean useNative = NativeBridge.hasV2Abi();
		int minSxAll = Integer.MAX_VALUE, minSyAll = Integer.MAX_VALUE, minSzAll = Integer.MAX_VALUE;
		int maxSxAll = Integer.MIN_VALUE, maxSyAll = Integer.MIN_VALUE, maxSzAll = Integer.MIN_VALUE;

		SCRATCH_CHUNKS.clear();
		if (!useNative) {
			SCRATCH_SECTIONS.clear();
		}

		for (int i = 0, n = preparedPages.size(); i < n; i++) {
			final Object rawPage = preparedPages.get(i);
			if (!(rawPage instanceof DefaultRailMeshCachePreparedPageAccessor page)) {
				continue;
			}
			// Strict closed-interval equivalence with PreparedPage.intersects ([sec*16, (sec+1)*16] using <= / >=):
			// min <= (sec + 1) * 16  <=>  sec >= ceil(min / 16) - 1;  max >= sec * 16  <=>  sec <= floor(max / 16).
			final int minSx = (int) Math.ceil(page.frankrail$getMinX() / 16.0) - 1;
			final int maxSx = (int) Math.floor(page.frankrail$getMaxX() / 16.0);
			final int minSy = (int) Math.ceil(page.frankrail$getMinY() / 16.0) - 1;
			final int maxSy = (int) Math.floor(page.frankrail$getMaxY() / 16.0);
			final int minSz = (int) Math.ceil(page.frankrail$getMinZ() / 16.0) - 1;
			final int maxSz = (int) Math.floor(page.frankrail$getMaxZ() / 16.0);

			if (minSx < minSxAll) minSxAll = minSx;
			if (minSy < minSyAll) minSyAll = minSy;
			if (minSz < minSzAll) minSzAll = minSz;
			if (maxSx > maxSxAll) maxSxAll = maxSx;
			if (maxSy > maxSyAll) maxSyAll = maxSy;
			if (maxSz > maxSzAll) maxSzAll = maxSz;

			for (int sx = minSx; sx <= maxSx; sx++) {
				for (int sz = minSz; sz <= maxSz; sz++) {
					SCRATCH_CHUNKS.add(ChunkPos.toLong(sx, sz));
					if (!useNative) {
						for (int sy = minSy; sy <= maxSy; sy++) {
							SCRATCH_SECTIONS.add(ChunkSectionPos.asLong(sx, sy, sz));
						}
					}
				}
			}
		}

		final long[] chunkKeys = SCRATCH_CHUNKS.toLongArray();
		ENTRY_CHUNKS.put(entry, chunkKeys);
		for (final long ck : chunkKeys) {
			ObjectArrayList<RailCacheEntryAccess> bucket = BY_CHUNK.get(ck);
			if (bucket == null) {
				bucket = new ObjectArrayList<>(8);
				BY_CHUNK.put(ck, bucket);
			}
			bucket.add(entry);
		}

		if (useNative && minSxAll <= maxSxAll) {
			final int id = allocateId(entry);
			ENTRY_TO_ID.put(entry, id);
			NativeBridge.nativeRailSectionRegister(id, minSxAll, minSyAll, minSzAll, maxSxAll, maxSyAll, maxSzAll);
		} else if (!useNative) {
			final long[] sectionKeys = SCRATCH_SECTIONS.toLongArray();
			ENTRY_SECTIONS.put(entry, sectionKeys);
			for (final long sk : sectionKeys) {
				ObjectArrayList<RailCacheEntryAccess> bucket = BY_SECTION.get(sk);
				if (bucket == null) {
					bucket = new ObjectArrayList<>(4);
					BY_SECTION.put(sk, bucket);
				}
				bucket.add(entry);
			}
		}
	}

	private static int allocateId(RailCacheEntryAccess entry) {
		final int id = FREE_IDS.isEmpty() ? nextId++ : FREE_IDS.popInt();
		if (id >= idToEntry.length) {
			idToEntry = Arrays.copyOf(idToEntry, idToEntry.length * 2);
		}
		idToEntry[id] = entry;
		return id;
	}

	public static void unregister(RailCacheEntryAccess entry) {
		if (entry == null) {
			return;
		}
		final Integer id = ENTRY_TO_ID.remove(entry);
		if (id != null) {
			final int idx = id;
			if (idx > 0 && idx < idToEntry.length) {
				idToEntry[idx] = null;
				FREE_IDS.push(idx);
			}
			if (NativeBridge.hasV2Abi()) {
				NativeBridge.nativeRailSectionUnregister(idx);
			}
		}
		final long[] sectionKeys = ENTRY_SECTIONS.remove(entry);
		if (sectionKeys != null) {
			for (final long sk : sectionKeys) {
				removeFromBucket(BY_SECTION, sk, entry);
			}
		}
		final long[] chunkKeys = ENTRY_CHUNKS.remove(entry);
		if (chunkKeys != null) {
			for (final long ck : chunkKeys) {
				removeFromBucket(BY_CHUNK, ck, entry);
			}
		}
	}

	private static void removeFromBucket(
			Long2ObjectOpenHashMap<ObjectArrayList<RailCacheEntryAccess>> map,
			long key,
			RailCacheEntryAccess entry
	) {
		final ObjectArrayList<RailCacheEntryAccess> bucket = map.get(key);
		if (bucket == null) {
			return;
		}
		for (int i = bucket.size() - 1; i >= 0; i--) {
			if (bucket.get(i) == entry) {
				final int last = bucket.size() - 1;
				if (i != last) {
					bucket.set(i, bucket.get(last));
				}
				bucket.remove(last);
				break;
			}
		}
		if (bucket.isEmpty()) {
			map.remove(key);
		}
	}

	public static void invalidateLightSection(int sectionX, int sectionY, int sectionZ) {
		if (NativeBridge.hasV2Abi()) {
			int count = NativeBridge.nativeRailSectionQuery(sectionX, sectionY, sectionZ, nativeQueryBuf);
			if (count < 0 && NativeBridge.isServerFilterOverflow(count)) {
				final int needed = NativeBridge.decodeServerFilterOverflowPairs(count);
				if (needed > nativeQueryBuf.length && needed <= 65536) {
					nativeQueryBuf = new int[Math.max(needed, nativeQueryBuf.length * 2)];
					count = NativeBridge.nativeRailSectionQuery(sectionX, sectionY, sectionZ, nativeQueryBuf);
				}
			}
			if (count == 0) {
				FrankRailRustBridge.HOOK_RAIL_LIGHT_SKIPPED.incrementAndGet();
				return;
			}
			if (count > 0) {
				final double minX = sectionX * 16.0;
				final double minY = sectionY * 16.0;
				final double minZ = sectionZ * 16.0;
				final double maxX = (sectionX + 1) * 16.0;
				final double maxY = (sectionY + 1) * 16.0;
				final double maxZ = (sectionZ + 1) * 16.0;
				for (int i = 0; i < count; i++) {
					final int id = nativeQueryBuf[i];
					if (id > 0 && id < idToEntry.length) {
						final RailCacheEntryAccess entry = idToEntry[id];
						if (entry != null) {
							entry.frankrail$invalidateBounds(minX, minY, minZ, maxX, maxY, maxZ);
						}
					}
				}
				FrankRailRustBridge.HOOK_RAIL_LIGHT_INVALIDATIONS.incrementAndGet();
				return;
			}
		}

		final ObjectArrayList<RailCacheEntryAccess> bucket = BY_SECTION.get(ChunkSectionPos.asLong(sectionX, sectionY, sectionZ));
		if (bucket == null || bucket.isEmpty()) {
			FrankRailRustBridge.HOOK_RAIL_LIGHT_SKIPPED.incrementAndGet();
			return;
		}
		final double minX = sectionX * 16.0;
		final double minY = sectionY * 16.0;
		final double minZ = sectionZ * 16.0;
		final double maxX = (sectionX + 1) * 16.0;
		final double maxY = (sectionY + 1) * 16.0;
		final double maxZ = (sectionZ + 1) * 16.0;
		for (int i = 0, n = bucket.size(); i < n; i++) {
			bucket.get(i).frankrail$invalidateBounds(minX, minY, minZ, maxX, maxY, maxZ);
		}
		FrankRailRustBridge.HOOK_RAIL_LIGHT_INVALIDATIONS.incrementAndGet();
	}

	public static void invalidateChunk(int chunkX, int chunkZ) {
		final ObjectArrayList<RailCacheEntryAccess> bucket = BY_CHUNK.get(ChunkPos.toLong(chunkX, chunkZ));
		if (bucket == null || bucket.isEmpty()) {
			FrankRailRustBridge.HOOK_RAIL_LIGHT_SKIPPED.incrementAndGet();
			return;
		}
		final double minX = chunkX * 16.0;
		final double minZ = chunkZ * 16.0;
		final double maxX = (chunkX + 1) * 16.0;
		final double maxZ = (chunkZ + 1) * 16.0;
		for (int i = 0, n = bucket.size(); i < n; i++) {
			bucket.get(i).frankrail$invalidateBounds(minX, Double.NEGATIVE_INFINITY, minZ, maxX, Double.POSITIVE_INFINITY, maxZ);
		}
		FrankRailRustBridge.HOOK_RAIL_LIGHT_INVALIDATIONS.incrementAndGet();
	}

	public static void clear() {
		if (NativeBridge.hasV2Abi()) {
			NativeBridge.nativeRailSectionClear();
		}
		Arrays.fill(idToEntry, 0, Math.min(nextId, idToEntry.length), null);
		FREE_IDS.clear();
		nextId = 1;
		ENTRY_TO_ID.clear();
		BY_SECTION.clear();
		BY_CHUNK.clear();
		ENTRY_SECTIONS.clear();
		ENTRY_CHUNKS.clear();
	}
}
