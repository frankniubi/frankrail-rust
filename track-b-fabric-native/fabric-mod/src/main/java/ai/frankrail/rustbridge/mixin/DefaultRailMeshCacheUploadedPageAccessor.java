package ai.frankrail.rustbridge.mixin;

import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Invoker;

@Mixin(targets = "org.mtr.mod.render.DefaultRailMeshCache$UploadedPage", remap = false)
public interface DefaultRailMeshCacheUploadedPageAccessor {

	@Invoker("isVisible")
	boolean frankrail$isVisible();
}
