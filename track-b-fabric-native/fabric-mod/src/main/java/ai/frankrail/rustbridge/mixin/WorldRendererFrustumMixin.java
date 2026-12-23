package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientRenderFrustum;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.TextBatchBridge;
import net.minecraft.client.render.Camera;
import net.minecraft.client.render.Frustum;
import net.minecraft.client.render.GameRenderer;
import net.minecraft.client.render.LightmapTextureManager;
import net.minecraft.client.render.WorldRenderer;
import net.minecraft.client.util.math.MatrixStack;
import net.minecraft.util.math.Vec3d;
import org.joml.Matrix4f;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Captures Minecraft's exact per-frame {@link Frustum} immediately after {@code WorldRenderer.setupFrustum}
 * and clears it upon exiting {@code WorldRenderer.render} so GUI / off-world renders are never affected.
 */
@Mixin(WorldRenderer.class)
public abstract class WorldRendererFrustumMixin {

	@Shadow private Frustum frustum;
	@Shadow private Frustum capturedFrustum;

	@Inject(method = "setupFrustum", at = @At("TAIL"))
	private void frankrail$onSetupFrustum(MatrixStack matrices, Vec3d pos, Matrix4f projectionMatrix, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		ClientRenderFrustum.setActiveFrustum(capturedFrustum != null ? capturedFrustum : frustum);
		if (pos != null) {
			ClientRenderFrustum.setCameraPos(pos.x, pos.y, pos.z);
		}
	}

	@Inject(method = "render", at = @At("RETURN"))
	private void frankrail$onRenderReturn(
			MatrixStack matrices, float tickDelta, long limitTime, boolean renderBlockOutline,
			Camera camera, GameRenderer gameRenderer, LightmapTextureManager lightmapTextureManager,
			Matrix4f projectionMatrix, CallbackInfo ci
	) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		ClientRenderFrustum.clearActiveFrustum();
		TextBatchBridge.flushCurrentStage();
	}
}
