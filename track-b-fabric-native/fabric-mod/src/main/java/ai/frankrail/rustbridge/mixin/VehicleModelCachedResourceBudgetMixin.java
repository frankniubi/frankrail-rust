package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.VehicleModelBuildBudget;
import org.mtr.mod.resource.CachedResource;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.util.function.Supplier;

/**
 * Allows up to 8 cold vehicle-model cache misses (max 8 ms) per client tick while preserving
 * MTR's global {@code canFetchCache} throttle for unrelated resource caches.
 */
@Mixin(value = CachedResource.class, remap = false)
public abstract class VehicleModelCachedResourceBudgetMixin<T> {

	@Shadow private T data;
	@Shadow private long expiry;
	@Shadow @Final private long lifespan;
	@Shadow @Final private Supplier<T> dataSupplier;
	@Shadow private static boolean canFetchCache;

	@Inject(method = "getData", at = @At("HEAD"), cancellable = true)
	private void frankrail$budgetVehicleModelBuilds(boolean force, CallbackInfoReturnable<T> cir) {
		if (!VehicleModelBuildBudget.isActive()
				|| (!VehicleModelBuildBudget.isVehicleModelCache(this) && !VehicleModelBuildBudget.isInVehicleCacheBuild())) {
			return;
		}

		final long currentMillis = System.currentTimeMillis();
		final boolean needsBuild = data == null || currentMillis > expiry;
		if (needsBuild && !force && !VehicleModelBuildBudget.tryStartBuild()) {
			// Preserve already-built data if it crossed expiry mid-tick while budget is full (avoids 1-frame flicker).
			cir.setReturnValue(data);
			return;
		}

		if (needsBuild) {
			data = dataSupplier.get();
			// Keep the original global gate closed for non-vehicle CachedResource instances.
			canFetchCache = false;
		}
		expiry = currentMillis + lifespan;
		cir.setReturnValue(data);
	}

	@Inject(method = "tick", at = @At("HEAD"))
	private static void frankrail$resetVehicleModelBuildBudget(CallbackInfo ci) {
		if (VehicleModelBuildBudget.isActive()) {
			VehicleModelBuildBudget.resetForClientTick();
		}
	}
}
