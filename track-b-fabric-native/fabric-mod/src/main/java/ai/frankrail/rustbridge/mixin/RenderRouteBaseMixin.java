package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.mod.block.BlockPSDTop;
import org.mtr.mod.render.RenderAPGGlass;
import org.mtr.mod.render.RenderPSDTop;
import org.mtr.mod.render.RenderRouteBase;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * {@link RenderAPGGlass} and {@link RenderPSDTop} draw strictly inside their own 1x1x1 block.
 * Returning {@code false} for {@code rendersOutsideBoundingBox2} moves thousands of APG/PSD route-strip
 * block entities out of Sodium's unculled {@code globalBlockEntities} loop into section-occluded
 * {@code culledBlockEntities} with zero visual change (P8).
 */
@Mixin(value = RenderRouteBase.class, remap = false)
public abstract class RenderRouteBaseMixin {

	@Inject(method = "rendersOutsideBoundingBox2(Lorg/mtr/mod/block/BlockPSDTop$BlockEntityBase;)Z", at = @At("HEAD"), cancellable = true)
	private void frankrail$apgGlassNotGlobal(BlockPSDTop.BlockEntityBase blockEntity, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		final Class<?> cls = ((Object) this).getClass();
		if (cls == RenderAPGGlass.class || (FrankRailRustBridge.isBeGlobalOptEnabled() && cls == RenderPSDTop.class)) {
			cir.setReturnValue(false);
		}
	}
}
