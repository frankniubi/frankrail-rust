package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.VehicleModelBuildBudget;
import com.llamalad7.mixinextras.injector.wrapmethod.WrapMethod;
import com.llamalad7.mixinextras.injector.wrapoperation.Operation;
import org.mtr.mod.resource.VehicleResource;
import org.mtr.mod.resource.VehicleResourceCache;
import org.spongepowered.asm.mixin.Mixin;

/** Scopes the bounded cold-build budget strictly to visible {@link VehicleResource#getCachedVehicleResource} builds. */
@Mixin(value = VehicleResource.class, remap = false)
public abstract class VehicleResourceCacheBuildScopeMixin {

	@WrapMethod(method = "getCachedVehicleResource")
	private VehicleResourceCache frankrail$buildVisibleVehicleCacheWithinBudget(int carNumber, int totalCars, boolean force, Operation<VehicleResourceCache> original) {
		if (!VehicleModelBuildBudget.isActive() || force) {
			return original.call(carNumber, totalCars, force);
		}

		VehicleModelBuildBudget.enterVehicleCacheBuild();
		try {
			return original.call(carNumber, totalCars, false);
		} finally {
			VehicleModelBuildBudget.exitVehicleCacheBuild();
		}
	}
}
