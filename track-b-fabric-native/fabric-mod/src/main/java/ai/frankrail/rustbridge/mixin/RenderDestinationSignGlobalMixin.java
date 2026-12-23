package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.mod.block.BlockDestinationSign;
import org.mtr.mod.block.DestinationSignConfig;
import org.mtr.mod.render.RenderDestinationSign;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Moves strictly chunk-section-interior {@link RenderDestinationSign} boards out of Sodium's unculled
 * {@code globalBlockEntities} loop while keeping section-straddling large boards global (P8).
 */
@Mixin(value = RenderDestinationSign.class, remap = false)
public abstract class RenderDestinationSignGlobalMixin {

	@Inject(method = "rendersOutsideBoundingBox2(Lorg/mtr/mod/block/BlockDestinationSign$BlockEntity;)Z", at = @At("HEAD"), cancellable = true, require = 0)
	private void frankrail$destSignInteriorNotGlobal(BlockDestinationSign.BlockEntity blockEntity, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isBeGlobalOptEnabled() || blockEntity == null) {
			return;
		}
		final DestinationSignConfig cfg = blockEntity.getConfig();
		if (cfg == null) {
			return;
		}
		final int w = Math.max(1, cfg.getWidth());
		final int h = Math.max(1, cfg.getHeight());
		final int lx = blockEntity.getPos().getX() & 15;
		final int ly = blockEntity.getPos().getY() & 15;
		final int lz = blockEntity.getPos().getZ() & 15;
		if (lx >= w && lx + w <= 15 && lz >= w && lz + w <= 15 && ly + h <= 15) {
			cir.setReturnValue(false);
		}
	}
}
