package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.VehicleModelBuildBudget;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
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
	@Shadow @Final private static ObjectArrayList<CachedResource<?>> CACHED_RESOURCES;

	@Inject(method = "getData", at = @At("HEAD"), cancellable = true)
	private void frankrail$budgetVehicleModelBuilds(boolean force, CallbackInfoReturnable<T> cir) {
		if (!VehicleModelBuildBudget.isActive()
				|| (!VehicleModelBuildBudget.isVehicleModelCache(this) && !VehicleModelBuildBudget.isInVehicleCacheBuild())) {
			return;
		}

		final long currentMillis = System.currentTimeMillis();
		final boolean expired = currentMillis > expiry;
		final boolean needsBuild = data == null || expired;
		if (needsBuild && !force && !VehicleModelBuildBudget.tryStartBuild()) {
			// Never return expired data when the cold-build budget is full: JCM 2.3+'s
			// CachedResourceMixin untracks expired entries from CACHED_RESOURCES, so tick()
			// will not null out `data`. Returning an expired DynamicVehicleModel whose
			// geometry was already cleared causes VehicleResource to bake empty bogies/cars.
			if (expired) {
				data = null;
			}
			cir.setReturnValue(null);
			return;
		}

		if (needsBuild) {
			data = dataSupplier.get();
			// Keep the original global gate closed for non-vehicle CachedResource instances.
			canFetchCache = false;
			// Re-track in MTR's CACHED_RESOURCES so CachedResource.tick() evicts this entry
			// on expiry even when JCM 2.3+'s CachedResourceMixin previously untracked it.
			if (data != null) {
				final CachedResource<?> self = (CachedResource<?>) (Object) this;
				if (!CACHED_RESOURCES.contains(self)) {
					CACHED_RESOURCES.add(self);
				}
			}
		}
		if (data != null) {
			expiry = currentMillis + lifespan;
		}
		cir.setReturnValue(data);
	}

	@Inject(method = "tick", at = @At("HEAD"))
	private static void frankrail$resetVehicleModelBuildBudget(CallbackInfo ci) {
		if (VehicleModelBuildBudget.isActive()) {
			VehicleModelBuildBudget.resetForClientTick();
		}
	}
}
