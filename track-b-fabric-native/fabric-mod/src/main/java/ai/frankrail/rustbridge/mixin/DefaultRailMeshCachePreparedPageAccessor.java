package ai.frankrail.rustbridge.mixin;

import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Accessor;
import org.spongepowered.asm.mixin.gen.Invoker;

@Mixin(targets = "org.mtr.mod.render.DefaultRailMeshCache$PreparedPage", remap = false)
public interface DefaultRailMeshCachePreparedPageAccessor {

	@Accessor("minX") double frankrail$getMinX();
	@Accessor("minY") double frankrail$getMinY();
	@Accessor("minZ") double frankrail$getMinZ();
	@Accessor("maxX") double frankrail$getMaxX();
	@Accessor("maxY") double frankrail$getMaxY();
	@Accessor("maxZ") double frankrail$getMaxZ();

	@Invoker("isVisible")
	boolean frankrail$isVisible();
}
