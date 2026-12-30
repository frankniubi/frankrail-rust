package ai.frankrail.rustbridge;

import net.minecraft.util.math.BlockPos;
import net.minecraft.util.math.Direction;
import net.minecraft.world.World;

/**
 * Implemented by {@code DoorBlockEntityMixin} on {@code BlockPSDAPGDoorBase$BlockEntityBase}
 * to expose raw animation state and cached neighbor lookups with zero allocations.
 */
public interface DoorBlockEntityFastAccess {

	double frankrail$getRawDoorValue();

	int frankrail$getDoorTarget();

	boolean frankrail$isActivelyAnimating();

	boolean frankrail$hasApgLightCached(World world, BlockPos pos, Direction facing, boolean sideRight);

	boolean frankrail$getEffectiveSideRight();
}
