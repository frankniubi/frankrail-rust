package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.DataSpatialIndex;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.core.data.AreaBase;
import org.mtr.core.data.Data;
import org.mtr.core.data.Position;
import org.mtr.core.data.SavedRailBase;
import org.mtr.core.data.TransportMode;
import org.mtr.core.generated.data.AreaBaseSchema;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Eliminates the 6 {@code new Position(...)} heap allocations per call inside {@link AreaBase#intersecting(AreaBase)}
 * via an exact mathematically equivalent primitive corner-containment test (P7).
 */
@Mixin(value = AreaBase.class, remap = false)
public abstract class AreaBaseMixin<T extends AreaBase<T, U>, U extends SavedRailBase<U, T>> extends AreaBaseSchema {

	protected AreaBaseMixin(TransportMode transportMode, Data data) {
		super(transportMode, data);
	}

	@Inject(method = "intersecting", at = @At("HEAD"), cancellable = true)
	private void frankrail$intersectingZeroAlloc(AreaBase<T, U> otherArea, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isDataSpatialSyncEnabled()) {
			return;
		}
		final Position a1 = this.position1;
		final Position a2 = this.position2;
		if (a1 == null || a2 == null || otherArea == null) {
			cir.setReturnValue(false);
			return;
		}
		final AreaBaseMixin<?, ?> otherMixin = (AreaBaseMixin<?, ?>) (Object) otherArea;
		final Position b1 = otherMixin.position1;
		final Position b2 = otherMixin.position2;
		if (b1 == null || b2 == null) {
			cir.setReturnValue(false);
			return;
		}
		cir.setReturnValue(DataSpatialIndex.boxesCornerIntersect(
				a1.getX(), a1.getY(), a1.getZ(), a2.getX(), a2.getY(), a2.getZ(),
				b1.getX(), b1.getY(), b1.getZ(), b2.getX(), b2.getY(), b2.getZ()
		));
	}
}
