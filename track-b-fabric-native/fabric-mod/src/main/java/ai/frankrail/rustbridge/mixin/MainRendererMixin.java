package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.TextBatchBridge;
import org.mtr.mapping.holder.Vector3d;
import org.mtr.mapping.mapper.GraphicsHolder;
import org.mtr.mod.render.MainRenderer;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Scopes {@link TextBatchBridge} batching around {@link MainRenderer#render(GraphicsHolder, Vector3d)}
 * so all MTR / JCM world-space text draws flush cleanly in minimal batched calls BEFORE
 * {@code OPTIMIZED_RENDERER_WRAPPER.render(...)} and before {@code WorldRenderer} ends the pass.
 */
@Mixin(value = MainRenderer.class, remap = false)
public abstract class MainRendererMixin {

	@Inject(method = "render(Lorg/mtr/mapping/mapper/GraphicsHolder;Lorg/mtr/mapping/holder/Vector3d;)V", at = @At("HEAD"))
	private static void frankrail$beginTextBatch(GraphicsHolder graphicsHolder, Vector3d offset, CallbackInfo ci) {
		TextBatchBridge.beginBatch();
	}

	@Inject(
			method = "render(Lorg/mtr/mapping/mapper/GraphicsHolder;Lorg/mtr/mapping/holder/Vector3d;)V",
			at = @At(value = "INVOKE", target = "Lorg/mtr/mod/resource/OptimizedRendererWrapper;render(Z)V")
	)
	private static void frankrail$flushBeforeOptimizedRenderer(GraphicsHolder graphicsHolder, Vector3d offset, CallbackInfo ci) {
		TextBatchBridge.flushCurrentStage();
	}

	@Inject(method = "render(Lorg/mtr/mapping/mapper/GraphicsHolder;Lorg/mtr/mapping/holder/Vector3d;)V", at = @At("RETURN"))
	private static void frankrail$endTextBatch(GraphicsHolder graphicsHolder, Vector3d offset, CallbackInfo ci) {
		TextBatchBridge.endBatch();
	}
}
