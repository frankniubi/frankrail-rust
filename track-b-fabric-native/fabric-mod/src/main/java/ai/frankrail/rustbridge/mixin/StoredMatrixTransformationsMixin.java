package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.mapping.holder.Vector3d;
import org.mtr.mapping.mapper.GraphicsHolder;
import org.mtr.mod.render.StoredMatrixTransformations;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

import java.util.function.Consumer;

/**
 * Eliminates the per-call capturing lambda allocation and megamorphic {@code ObjectArrayList.forEach}
 * hop in {@link StoredMatrixTransformations#transform} (~7.6% of Render Thread, 4.8% self leaf!).
 */
@Mixin(value = StoredMatrixTransformations.class, remap = false)
public abstract class StoredMatrixTransformationsMixin {

	@Shadow @Final public boolean useDefaultOffset;
	@Shadow @Final private ObjectArrayList<Consumer<GraphicsHolder>> transformations;
	@Shadow @Final private double initialTranslateX;
	@Shadow @Final private double initialTranslateY;
	@Shadow @Final private double initialTranslateZ;

	@Inject(method = "transform", at = @At("HEAD"), cancellable = true)
	private void frankrail$transformIndexed(GraphicsHolder graphicsHolder, Vector3d offset, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		graphicsHolder.push();
		if (useDefaultOffset) {
			graphicsHolder.translate(
					initialTranslateX - offset.getXMapped(),
					initialTranslateY - offset.getYMapped(),
					initialTranslateZ - offset.getZMapped()
			);
		}
		final ObjectArrayList<Consumer<GraphicsHolder>> list = transformations;
		for (int i = 0, n = list.size(); i < n; i++) {
			list.get(i).accept(graphicsHolder);
		}
		ci.cancel();
	}
}
