package ai.frankrail.rustbridge.mixin;

import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Accessor;

@Mixin(targets = "org.mtr.mod.render.DefaultRailMeshCache$PreparedRail", remap = false)
public interface DefaultRailMeshCachePreparedRailAccessor {

	@Accessor("pages")
	ObjectArrayList<?> frankrail$getPages();
}
