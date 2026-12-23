package ai.frankrail.rustbridge;

import it.unimi.dsi.fastutil.ints.IntArrayList;
import it.unimi.dsi.fastutil.longs.Long2ObjectOpenHashMap;
import org.mtr.core.data.AreaBase;
import org.mtr.core.data.Position;
import org.mtr.core.data.SavedRailBase;
import org.mtr.core.data.Station;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArraySet;

/**
 * Exact-parity 2D XZ spatial grid accelerators for {@code Data.sync()} &amp; {@code AreaBase.intersecting()} (P7).
 * <p>
 * Eliminates:
 * <ul>
 *   <li>O(N^2) {@code mapAreasAndSavedRails} ({@code platforms × stations} and {@code sidings × depots}) while
 *       strictly preserving vanilla's first-matching-area-in-iteration-order tie-breaking.</li>
 *   <li>O(N^2) {@code stations × stations} {@code Station.intersecting()} + 6 {@code new Position} allocs/pair
 *       inside {@code AreaBase.inThis()}.</li>
 * </ul>
 */
public final class DataSpatialIndex {

	private static final int CELL_SHIFT = 6; // 64x64 block cells
	private static final int MAX_CELLS_PER_AREA = 64;

	private DataSpatialIndex() {
	}

	private static long packCell(int cx, int cz) {
		return (((long) cx) << 32) | (cz & 0xFFFF_FFFFL);
	}

	/**
	 * Exact zero-allocation primitive equivalent of {@link AreaBase#intersecting(AreaBase)}.
	 * <p>
	 * Vanilla {@code AreaBase.inThis(other)} tests whether at least one of the 8 corners of {@code other}'s
	 * AABB {@code {ox1, ox2} × {oy1, oy2} × {oz1, oz2}} falls inside {@code this}'s closed AABB
	 * {@code [txMin..txMax] × [tyMin..tyMax] × [tzMin..tzMax]}. Because the 8 corners form a Cartesian product,
	 * such a corner exists if and only if each axis has at least one endpoint of {@code other} within {@code this}'s range!
	 */
	public static boolean boxesCornerIntersect(
			long ax1, long ay1, long az1, long ax2, long ay2, long az2,
			long bx1, long by1, long bz1, long bx2, long by2, long bz2
	) {
		final long aMinX = Math.min(ax1, ax2), aMaxX = Math.max(ax1, ax2);
		final long bMinX = Math.min(bx1, bx2), bMaxX = Math.max(bx1, bx2);
		if (aMaxX < bMinX || aMinX > bMaxX) return false;

		final long aMinZ = Math.min(az1, az2), aMaxZ = Math.max(az1, az2);
		final long bMinZ = Math.min(bz1, bz2), bMaxZ = Math.max(bz1, bz2);
		if (aMaxZ < bMinZ || aMinZ > bMaxZ) return false;

		final long aMinY = Math.min(ay1, ay2), aMaxY = Math.max(ay1, ay2);
		final long bMinY = Math.min(by1, by2), bMaxY = Math.max(by1, by2);
		if (aMaxY < bMinY || aMinY > bMaxY) return false;

		// Check if any of the 8 corners of B lies inside A
		final boolean bCornerInA =
				((bMinX >= aMinX && bMinX <= aMaxX) || (bMaxX >= aMinX && bMaxX <= aMaxX))
						&& ((bMinY >= aMinY && bMinY <= aMaxY) || (bMaxY >= aMinY && bMaxY <= aMaxY))
						&& ((bMinZ >= aMinZ && bMinZ <= aMaxZ) || (bMaxZ >= aMinZ && bMaxZ <= aMaxZ));
		if (bCornerInA) {
			return true;
		}
		// Check if any of the 8 corners of A lies inside B
		return ((aMinX >= bMinX && aMinX <= bMaxX) || (aMaxX >= bMinX && aMaxX <= bMaxX))
				&& ((aMinY >= bMinY && aMinY <= bMaxY) || (aMaxY >= bMinY && aMaxY <= bMaxY))
				&& ((aMinZ >= bMinZ && aMinZ <= bMaxZ) || (aMaxZ >= bMinZ && aMaxZ <= bMaxZ));
	}

	/**
	 * Exact-parity O(N) replacement for {@code Data.mapAreasAndSavedRails(savedRails, areas)}.
	 * Preserves vanilla's exact first-match priority when multiple areas overlap at {@code savedRail.getMidPosition()}.
	 */
	@SuppressWarnings("unchecked")
	public static <U extends SavedRailBase<U, V>, V extends AreaBase<V, U>> void mapAreasAndSavedRailsFast(
			ObjectArraySet<U> savedRails,
			ObjectArraySet<V> areas
	) {
		final int areaCount = areas.size();
		if (areaCount == 0) {
			for (final U sr : savedRails) {
				sr.area = null;
			}
			return;
		}

		final AreaBase<V, U>[] areaArr = new AreaBase[areaCount];
		final Long2ObjectOpenHashMap<IntArrayList> grid = new Long2ObjectOpenHashMap<>(Math.max(32, areaCount * 2));
		final IntArrayList overflow = new IntArrayList(16);

		int idx = 0;
		for (final V area : areas) {
			area.savedRails.clear();
			areaArr[idx] = area;
			if (AreaBase.validCorners(area)) {
				final int cx0 = (int) (area.getMinX() >> CELL_SHIFT);
				final int cx1 = (int) (area.getMaxX() >> CELL_SHIFT);
				final int cz0 = (int) (area.getMinZ() >> CELL_SHIFT);
				final int cz1 = (int) (area.getMaxZ() >> CELL_SHIFT);
				final long span = ((long) (cx1 - cx0) + 1L) * ((long) (cz1 - cz0) + 1L);
				if (span > MAX_CELLS_PER_AREA || span <= 0L) {
					overflow.add(idx);
				} else {
					for (int cx = cx0; cx <= cx1; cx++) {
						for (int cz = cz0; cz <= cz1; cz++) {
							final long key = packCell(cx, cz);
							IntArrayList bucket = grid.get(key);
							if (bucket == null) {
								bucket = new IntArrayList(4);
								grid.put(key, bucket);
							}
							bucket.add(idx);
						}
					}
				}
			}
			idx++;
		}

		final int overflowCount = overflow.size();
		for (final U savedRail : savedRails) {
			savedRail.area = null;
			final Position mid = savedRail.getMidPosition();
			final long cellKey = packCell((int) (mid.getX() >> CELL_SHIFT), (int) (mid.getZ() >> CELL_SHIFT));
			final IntArrayList bucket = grid.get(cellKey);

			int bestIdx = Integer.MAX_VALUE;
			if (bucket != null) {
				final int bSize = bucket.size();
				for (int i = 0; i < bSize; i++) {
					final int aIdx = bucket.getInt(i);
					// Bucket is sorted by ascending aIdx, so first match is the minimum in bucket!
					final V area = (V) areaArr[aIdx];
					if (area.isTransportMode(savedRail) && area.inArea(mid)) {
						bestIdx = aIdx;
						break;
					}
				}
			}

			for (int i = 0; i < overflowCount; i++) {
				final int aIdx = overflow.getInt(i);
				if (aIdx >= bestIdx) {
					// overflow is also sorted by ascending aIdx -> cannot beat bestIdx!
					break;
				}
				final V area = (V) areaArr[aIdx];
				if (area.isTransportMode(savedRail) && area.inArea(mid)) {
					bestIdx = aIdx;
					break;
				}
			}

			if (bestIdx != Integer.MAX_VALUE) {
				final V matched = (V) areaArr[bestIdx];
				savedRail.area = matched;
				matched.savedRails.add(savedRail);
			}
		}

		FrankRailRustBridge.HOOK_DATA_SPATIAL_SYNC.incrementAndGet();
	}

	/**
	 * Reusable spatial lookup context built once per {@code Data.sync()} to accelerate
	 * {@code Station.connectedStations} pairwise intersection discovery from O(N^2) to O(N).
	 */
	public static final class StationGrid {
		private final Station[] stations;
		private final Long2ObjectOpenHashMap<IntArrayList> grid;
		private final IntArrayList overflow;
		private final int[] seenEpoch;
		private int curEpoch = 0;

		public StationGrid(ObjectArraySet<Station> stationSet) {
			final int n = stationSet.size();
			this.stations = new Station[n];
			this.grid = new Long2ObjectOpenHashMap<>(Math.max(32, n * 2));
			this.overflow = new IntArrayList(16);
			this.seenEpoch = new int[n];

			int idx = 0;
			for (final Station s : stationSet) {
				stations[idx] = s;
				if (AreaBase.validCorners(s)) {
					final int cx0 = (int) (s.getMinX() >> CELL_SHIFT);
					final int cx1 = (int) (s.getMaxX() >> CELL_SHIFT);
					final int cz0 = (int) (s.getMinZ() >> CELL_SHIFT);
					final int cz1 = (int) (s.getMaxZ() >> CELL_SHIFT);
					final long span = ((long) (cx1 - cx0) + 1L) * ((long) (cz1 - cz0) + 1L);
					if (span > MAX_CELLS_PER_AREA || span <= 0L) {
						overflow.add(idx);
					} else {
						for (int cx = cx0; cx <= cx1; cx++) {
							for (int cz = cz0; cz <= cz1; cz++) {
								final long key = packCell(cx, cz);
								IntArrayList bucket = grid.get(key);
								if (bucket == null) {
									bucket = new IntArrayList(4);
									grid.put(key, bucket);
								}
								bucket.add(idx);
							}
						}
					}
				}
				idx++;
			}
		}

		public void populateConnectedStations(Station station) {
			station.connectedStations.clear();
			if (!AreaBase.validCorners(station)) {
				return;
			}
			final int cx0 = (int) (station.getMinX() >> CELL_SHIFT);
			final int cx1 = (int) (station.getMaxX() >> CELL_SHIFT);
			final int cz0 = (int) (station.getMinZ() >> CELL_SHIFT);
			final int cz1 = (int) (station.getMaxZ() >> CELL_SHIFT);
			final long span = ((long) (cx1 - cx0) + 1L) * ((long) (cz1 - cz0) + 1L);

			if (span > MAX_CELLS_PER_AREA || span <= 0L) {
				// Huge station: linear scan (still uses zero-alloc primitive intersecting!)
				for (final Station other : stations) {
					if (station != other && station.intersecting(other)) {
						station.connectedStations.add(other);
					}
				}
				return;
			}

			int ep = ++curEpoch;
			if (ep == 0) {
				java.util.Arrays.fill(seenEpoch, 0);
				ep = ++curEpoch;
			}

			for (int cx = cx0; cx <= cx1; cx++) {
				for (int cz = cz0; cz <= cz1; cz++) {
					final IntArrayList bucket = grid.get(packCell(cx, cz));
					if (bucket == null) {
						continue;
					}
					final int bSize = bucket.size();
					for (int i = 0; i < bSize; i++) {
						final int oIdx = bucket.getInt(i);
						if (seenEpoch[oIdx] == ep) {
							continue;
						}
						seenEpoch[oIdx] = ep;
						final Station other = stations[oIdx];
						if (station != other && station.intersecting(other)) {
							station.connectedStations.add(other);
						}
					}
				}
			}

			final int ovSize = overflow.size();
			for (int i = 0; i < ovSize; i++) {
				final int oIdx = overflow.getInt(i);
				if (seenEpoch[oIdx] == ep) {
					continue;
				}
				seenEpoch[oIdx] = ep;
				final Station other = stations[oIdx];
				if (station != other && station.intersecting(other)) {
					station.connectedStations.add(other);
				}
			}
		}
	}
}
