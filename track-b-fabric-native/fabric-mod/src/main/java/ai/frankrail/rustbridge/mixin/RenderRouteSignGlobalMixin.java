package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.mod.block.BlockRouteSignBase;
import org.mtr.mod.render.RenderRouteSign;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Moves strictly chunk-section-interior {@link RenderRouteSign} block entities ({@code (y & 15) < 15},
 * 15/16 = 93.75% of all route signs!) out of Sodium's unculled {@code globalBlockEntities} loop into
 * hardware-occluded {@code culledBlockEntities} with zero possible seam clipping (P8).
 */
@Mixin(value = RenderRouteSign.class, remap = false)
public abstract class RenderRouteSignGlobalMixin {

	@Inject(method = "rendersOutsideBoundingBox2(Lorg/mtr/mod/block/BlockRouteSignBase$BlockEntityBase;)Z", at = @At("HEAD"), cancellable = true)
	private void frankrail$routeSignInteriorNotGlobal(BlockRouteSignBase.BlockEntityBase blockEntity, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isBeGlobalOptEnabled() || blockEntity == null) {
			return;
		}
		// Route sign spans [y, y+1] strictly inside its own X/Z column
		if ((blockEntity.getPos().getY() & 15) < 15) {
			cir.setReturnValue(false);
		}
	}
}
