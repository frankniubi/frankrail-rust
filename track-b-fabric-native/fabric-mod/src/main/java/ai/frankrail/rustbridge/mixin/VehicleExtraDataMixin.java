package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.core.data.VehicleExtraData;
import org.mtr.core.data.VehicleRidingEntity;
import org.mtr.core.generated.data.VehicleExtraDataSchema;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.util.UUID;

/**
 * Replaces {@code ridingEntities.stream().anyMatch(...)} in {@link VehicleExtraData#hasRidingEntity(UUID)}
 * ({@code 164 MB/min} of Stream/Spliterator allocations on {@code pool-47} server simulator!) with a
 * zero-allocation indexed loop (P9).
 */
@Mixin(value = VehicleExtraData.class, remap = false)
public abstract class VehicleExtraDataMixin extends VehicleExtraDataSchema {

	protected VehicleExtraDataMixin(org.mtr.core.serializer.ReaderBase readerBase) {
		super(readerBase);
	}

	@Inject(method = "hasRidingEntity", at = @At("HEAD"), cancellable = true)
	private void frankrail$hasRidingEntityZeroAlloc(UUID uuid, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isSimFastV3Enabled()) {
			return;
		}
		FrankRailRustBridge.HOOK_HAS_RIDING_FAST.incrementAndGet();
		final int n = this.ridingEntities.size();
		if (n == 0 || uuid == null) {
			cir.setReturnValue(false);
			return;
		}
		for (int i = 0; i < n; i++) {
			final VehicleRidingEntity e = this.ridingEntities.get(i);
			if (e != null && uuid.equals(e.uuid)) {
				cir.setReturnValue(true);
				return;
			}
		}
		cir.setReturnValue(false);
	}
}
