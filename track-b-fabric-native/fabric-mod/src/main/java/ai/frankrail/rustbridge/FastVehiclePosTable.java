package ai.frankrail.rustbridge;

import org.mtr.core.data.Position;
import org.mtr.core.tool.Utilities;

import java.util.Arrays;

/**
 * Epoch-stamped open-addressing 2-key {@code (Position p1, Position p2)} vehicle-segment table (P9).
 * <p>
 * Replaces the nested {@code Object2ObjectAVLTreeMap<Position, Object2ObjectAVLTreeMap<Position, VehiclePosition>>}
 * lookup &amp; recycling inside {@code Simulator.tick} + {@code Vehicle.writeVehiclePositions} +
 * {@code Vehicle.railBlockedDistance}:
 * <ul>
 *   <li>{@link #reset()} is O(1) ({@code epoch++}, zero {@code Arrays.fill} / zero tree clear!).</li>
 *   <li>{@link #addSegment} and {@link #getClosestOverlap} are O(1) flat array probes with zero allocations.</li>
 *   <li>Produces bit-for-bit identical {@code getClosestOverlap} results to vanilla {@code VehiclePosition}.</li>
 * </ul>
 */
public final class FastVehiclePosTable {

	private static final int INITIAL_CAP = 2048; // power of 2
	private static final int INITIAL_SEGS = 4;

	private Position[] key1;
	private Position[] key2;
	private int[] slotEpoch;
	private double[][] starts;
	private double[][] ends;
	private long[][] ids;
	private int[] counts;

	private int mask;
	private int size;
	private int maxFill;
	private int curEpoch = 1;

	public FastVehiclePosTable() {
		allocate(INITIAL_CAP);
	}

	private void allocate(int cap) {
		this.key1 = new Position[cap];
		this.key2 = new Position[cap];
		this.slotEpoch = new int[cap];
		this.starts = new double[cap][];
		this.ends = new double[cap][];
		this.ids = new long[cap][];
		this.counts = new int[cap];
		this.mask = cap - 1;
		this.size = 0;
		this.maxFill = (cap * 2) / 3;
	}

	/** O(1) tick reset — zero heap allocation, zero {@code Arrays.fill} unless epoch wraps after 2.1B ticks! */
	public void reset() {
		size = 0;
		if (++curEpoch == 0) {
			Arrays.fill(slotEpoch, 0);
			curEpoch = 1;
		}
	}

	private static int mixHash(Position p1, Position p2) {
		int h = p1.hashCode() * 0x9E3779B9 ^ Integer.rotateLeft(p2.hashCode(), 13);
		h ^= (h >>> 16);
		h *= 0x85EBCA6B;
		h ^= (h >>> 13);
		return h;
	}

	private void rehash() {
		final int oldCap = key1.length;
		final int newCap = oldCap << 1;
		final Position[] oldK1 = key1;
		final Position[] oldK2 = key2;
		final int[] oldEp = slotEpoch;
		final double[][] oldS = starts;
		final double[][] oldE = ends;
		final long[][] oldId = ids;
		final int[] oldCnt = counts;
		final int ep = curEpoch;

		allocate(newCap);
		this.curEpoch = ep;
		final int m = this.mask;

		for (int i = 0; i < oldCap; i++) {
			if (oldEp[i] != ep) {
				continue;
			}
			final Position p1 = oldK1[i];
			final Position p2 = oldK2[i];
			int slot = mixHash(p1, p2) & m;
			while (slotEpoch[slot] == ep) {
				slot = (slot + 1) & m;
			}
			key1[slot] = p1;
			key2[slot] = p2;
			slotEpoch[slot] = ep;
			starts[slot] = oldS[i];
			ends[slot] = oldE[i];
			ids[slot] = oldId[i];
			counts[slot] = oldCnt[i];
			size++;
		}
	}

	public void addSegment(Position p1, Position p2, double startPos, double endPos, long vehicleId) {
		if (size >= maxFill) {
			rehash();
		}
		final int ep = curEpoch;
		final int m = mask;
		int slot = mixHash(p1, p2) & m;
		while (true) {
			if (slotEpoch[slot] != ep) {
				slotEpoch[slot] = ep;
				key1[slot] = p1;
				key2[slot] = p2;
				counts[slot] = 0;
				size++;
				break;
			}
			if ((key1[slot] == p1 || key1[slot].equals(p1)) && (key2[slot] == p2 || key2[slot].equals(p2))) {
				break;
			}
			slot = (slot + 1) & m;
		}

		double[] sArr = starts[slot];
		double[] eArr = ends[slot];
		long[] idArr = ids[slot];
		final int cnt = counts[slot];
		if (sArr == null) {
			sArr = new double[INITIAL_SEGS];
			eArr = new double[INITIAL_SEGS];
			idArr = new long[INITIAL_SEGS];
			starts[slot] = sArr;
			ends[slot] = eArr;
			ids[slot] = idArr;
		} else if (cnt == sArr.length) {
			final int newLen = cnt << 1;
			sArr = Arrays.copyOf(sArr, newLen);
			eArr = Arrays.copyOf(eArr, newLen);
			idArr = Arrays.copyOf(idArr, newLen);
			starts[slot] = sArr;
			ends[slot] = eArr;
			ids[slot] = idArr;
		}
		sArr[cnt] = startPos;
		eArr[cnt] = endPos;
		idArr[cnt] = vehicleId;
		counts[slot] = cnt + 1;
	}

	public double getClosestOverlap(Position p1, Position p2, double startPos, double endPos, boolean reversePositions, long vehicleId) {
		if (size == 0) {
			return -1.0;
		}
		final int ep = curEpoch;
		final int m = mask;
		int slot = mixHash(p1, p2) & m;
		while (true) {
			if (slotEpoch[slot] != ep) {
				return -1.0;
			}
			if ((key1[slot] == p1 || key1[slot].equals(p1)) && (key2[slot] == p2 || key2[slot].equals(p2))) {
				break;
			}
			slot = (slot + 1) & m;
		}

		final int cnt = counts[slot];
		final double[] sArr = starts[slot];
		final double[] eArr = ends[slot];
		final long[] idArr = ids[slot];
		double minOverlap = Double.MAX_VALUE;
		boolean found = false;
		for (int i = 0; i < cnt; i++) {
			if (vehicleId != idArr[i]) {
				final double segStart = sArr[i];
				final double segEnd = eArr[i];
				if (Utilities.isIntersecting(startPos, endPos, segStart, segEnd)) {
					if (reversePositions) {
						minOverlap = Math.min(minOverlap, Math.max(0.0, endPos - segEnd));
					} else {
						minOverlap = Math.min(minOverlap, Math.max(0.0, segStart - startPos));
					}
					found = true;
				}
			}
		}
		return found ? minOverlap : -1.0;
	}

	public int size() {
		return size;
	}
}
