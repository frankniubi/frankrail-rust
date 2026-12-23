package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FastVehiclePosTable;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.VehiclePositionResettable;
import org.mtr.core.data.Position;
import org.mtr.core.data.VehiclePosition;
import org.mtr.core.tool.Utilities;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.util.Arrays;

/**
 * Eliminates {@code VehiclePosition$BlockedSegment} heap allocations during server train simulation
 * via safe {@code @Inject} and implements {@link VehiclePositionResettable} for zero-alloc pooling.
 * Honors {@code -Dfrankrail.rust=false} A/B baseline.
 */
@Mixin(value = VehiclePosition.class, remap = false)
public abstract class VehiclePositionMixin implements VehiclePositionResettable {

	@Unique private double[] frankrail$starts = new double[4];
	@Unique private double[] frankrail$ends = new double[4];
	@Unique private long[] frankrail$ids = new long[4];
	@Unique private int frankrail$count = 0;

	@Override
	public void frankrail$reset() {
		frankrail$count = 0;
	}

	@Override
	public void frankrail$copyTo(FastVehiclePosTable table, Position p1, Position p2) {
		final double[] starts = frankrail$starts;
		final double[] ends = frankrail$ends;
		final long[] ids = frankrail$ids;
		for (int i = 0, n = frankrail$count; i < n; i++) {
			table.addSegment(p1, p2, starts[i], ends[i], ids[i]);
		}
	}

	@Inject(method = "addSegment", at = @At("HEAD"), cancellable = true)
	private void frankrail$addSegment(double startPosition, double endPosition, long vehicleId, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		final int idx = frankrail$count;
		if (idx == frankrail$starts.length) {
			final int newLen = idx << 1;
			frankrail$starts = Arrays.copyOf(frankrail$starts, newLen);
			frankrail$ends = Arrays.copyOf(frankrail$ends, newLen);
			frankrail$ids = Arrays.copyOf(frankrail$ids, newLen);
		}
		frankrail$starts[idx] = startPosition;
		frankrail$ends[idx] = endPosition;
		frankrail$ids[idx] = vehicleId;
		frankrail$count = idx + 1;
		FrankRailRustBridge.HOOK_VEHICLE_POS_OPS.incrementAndGet();
		ci.cancel();
	}

	@Inject(method = "getClosestOverlap", at = @At("HEAD"), cancellable = true)
	private void frankrail$getClosestOverlap(double startPosition, double endPosition, boolean reversePositions, long vehicleId, CallbackInfoReturnable<Double> cir) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		double minOverlap = Double.MAX_VALUE;
		boolean foundOverlap = false;
		final double[] starts = frankrail$starts;
		final double[] ends = frankrail$ends;
		final long[] ids = frankrail$ids;
		for (int i = 0, n = frankrail$count; i < n; i++) {
			if (vehicleId != ids[i]) {
				final double segStart = starts[i];
				final double segEnd = ends[i];
				if (Utilities.isIntersecting(startPosition, endPosition, segStart, segEnd)) {
					if (reversePositions) {
						minOverlap = Math.min(minOverlap, Math.max(0.0, endPosition - segEnd));
					} else {
						minOverlap = Math.min(minOverlap, Math.max(0.0, segStart - startPosition));
					}
					foundOverlap = true;
				}
			}
		}
		FrankRailRustBridge.HOOK_VEHICLE_POS_OPS.incrementAndGet();
		cir.setReturnValue(foundOverlap ? minOverlap : -1.0);
	}
}
