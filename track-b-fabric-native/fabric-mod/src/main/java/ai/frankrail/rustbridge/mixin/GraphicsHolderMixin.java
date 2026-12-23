package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.TextBatchBridge;
import net.minecraft.client.gui.DrawContext;
import net.minecraft.client.render.OverlayTexture;
import net.minecraft.client.render.VertexConsumer;
import net.minecraft.client.util.math.MatrixStack;
import org.joml.Matrix3f;
import org.joml.Matrix4f;
import org.mtr.mapping.holder.Direction;
import org.mtr.mapping.holder.MutableText;
import org.mtr.mapping.holder.OrderedText;
import org.mtr.mapping.mapper.GraphicsHolder;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Optimizes {@link GraphicsHolder} world-space rendering:
 * <ol>
 *   <li>Eliminates the 22-argument capturing {@code ColorHelper$ColorUnpacker} lambda and {@code Vector3i}
 *       wrapper allocation on every {@code drawTextureInWorld} quad (0.2.0).</li>
 *   <li>Routes world-space {@code drawText} ({@code drawContext == null}) through {@link TextBatchBridge}'s
 *       reusable frame-scoped {@code VertexConsumerProvider.Immediate} and bounded LRU {@code OrderedText}
 *       cache (0.3.0 P2 — kills ~7.6 GB/min allocations + merges hundreds of tiny text draw calls).</li>
 * </ol>
 */
@Mixin(value = GraphicsHolder.class, remap = false)
public abstract class GraphicsHolderMixin {

	@Shadow VertexConsumer vertexConsumer;
	@Shadow @Final MatrixStack matrixStack;
	@Shadow @Final DrawContext drawContext;

	@Inject(method = "drawText(Lorg/mtr/mapping/holder/MutableText;IIIZI)V", at = @At("HEAD"), cancellable = true)
	private void frankrail$drawTextMutableBatched(MutableText mutableText, int x, int y, int color, boolean shadow, int light, CallbackInfo ci) {
		if (!FrankRailRustBridge.isTextBatchEnabled() || this.drawContext != null) {
			return;
		}
		if (this.matrixStack != null && mutableText != null) {
			TextBatchBridge.drawTextOrdered(
					TextBatchBridge.getCachedOrderedText(mutableText.data),
					x, y, color, shadow, light,
					this.matrixStack.peek().getPositionMatrix()
			);
		}
		ci.cancel();
	}

	@Inject(method = "drawText(Lorg/mtr/mapping/holder/OrderedText;IIIZI)V", at = @At("HEAD"), cancellable = true)
	private void frankrail$drawTextOrderedBatched(OrderedText orderedText, int x, int y, int color, boolean shadow, int light, CallbackInfo ci) {
		if (!FrankRailRustBridge.isTextBatchEnabled() || this.drawContext != null) {
			return;
		}
		if (this.matrixStack != null && orderedText != null) {
			TextBatchBridge.drawTextOrdered(
					orderedText.data,
					x, y, color, shadow, light,
					this.matrixStack.peek().getPositionMatrix()
			);
		}
		ci.cancel();
	}

	@Inject(method = "drawText(Ljava/lang/String;IIIZI)V", at = @At("HEAD"), cancellable = true)
	private void frankrail$drawTextStringBatched(String text, int x, int y, int color, boolean shadow, int light, CallbackInfo ci) {
		if (!FrankRailRustBridge.isTextBatchEnabled() || this.drawContext != null) {
			return;
		}
		if (this.matrixStack != null && text != null) {
			TextBatchBridge.drawTextString(
					text,
					x, y, color, shadow, light,
					this.matrixStack.peek().getPositionMatrix()
			);
		}
		ci.cancel();
	}

	@Inject(method = "drawTextureInWorld", at = @At("HEAD"), cancellable = true)
	private void frankrail$drawTextureInWorldFast(
			float x1, float y1, float z1,
			float x2, float y2, float z2,
			float x3, float y3, float z3,
			float x4, float y4, float z4,
			float u1, float v1, float u2, float v2,
			Direction facing, int color, int light,
			CallbackInfo ci
	) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		final MatrixStack stack = this.matrixStack;
		final VertexConsumer vc = this.vertexConsumer;
		if (stack == null || vc == null) {
			ci.cancel();
			return;
		}
		final int a = (color >> 24) & 0xFF;
		if (a == 0) {
			ci.cancel();
			return;
		}
		final int r = (color >> 16) & 0xFF;
		final int g = (color >> 8) & 0xFF;
		final int b = color & 0xFF;

		final net.minecraft.util.math.Direction mcDir = facing.data;
		final float nx = mcDir.getOffsetX();
		final float ny = mcDir.getOffsetY();
		final float nz = mcDir.getOffsetZ();

		final MatrixStack.Entry entry = stack.peek();
		final Matrix4f posMat = entry.getPositionMatrix();
		final Matrix3f normMat = entry.getNormalMatrix();

		vc.vertex(posMat, x1, y1, z1).color(r, g, b, a).texture(u1, v2).overlay(OverlayTexture.DEFAULT_UV).light(light).normal(normMat, nx, ny, nz).next();
		vc.vertex(posMat, x2, y2, z2).color(r, g, b, a).texture(u2, v2).overlay(OverlayTexture.DEFAULT_UV).light(light).normal(normMat, nx, ny, nz).next();
		vc.vertex(posMat, x3, y3, z3).color(r, g, b, a).texture(u2, v1).overlay(OverlayTexture.DEFAULT_UV).light(light).normal(normMat, nx, ny, nz).next();
		vc.vertex(posMat, x4, y4, z4).color(r, g, b, a).texture(u1, v1).overlay(OverlayTexture.DEFAULT_UV).light(light).normal(normMat, nx, ny, nz).next();

		FrankRailRustBridge.HOOK_QUAD_FAST_DRAWS.incrementAndGet();
		ci.cancel();
	}
}
