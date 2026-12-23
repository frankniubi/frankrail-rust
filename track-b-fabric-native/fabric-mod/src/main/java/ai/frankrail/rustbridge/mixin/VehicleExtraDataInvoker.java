package ai.frankrail.rustbridge.mixin;

import org.mtr.core.data.Depot;
import org.mtr.core.data.VehicleExtraData;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Invoker;

import java.util.UUID;

@Mixin(value = VehicleExtraData.class, remap = false)
public interface VehicleExtraDataInvoker {

	@Invoker("checkForUpdate")
	boolean frankrail$checkForUpdate();

	@Invoker("hasRidingEntity")
	boolean frankrail$hasRidingEntity(UUID uuid);

	@Invoker("setRoutePlatformInfo")
	void frankrail$setRoutePlatformInfo(Depot depot, int currentIndex);
}
