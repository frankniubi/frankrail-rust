package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.NativeBridge;
import org.mtr.core.data.SimplifiedRoute;
import org.mtr.libraries.it.unimi.dsi.fastutil.ints.IntArrayList;
import org.mtr.mapping.holder.NativeImage;
import org.mtr.mapping.holder.NativeImageFormat;
import org.mtr.mod.client.RouteMapGenerator;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.util.function.BiConsumer;

/**
 * Routes {@link RouteMapGenerator#generateColorStrip(long)} through Rust's native ABGR rasterizer,
 * producing pixel-exact {@link NativeImage} output on cold dynamic texture builds.
 */
@Mixin(value = RouteMapGenerator.class, remap = false)
public abstract class RouteMapGeneratorMixin {

	@Shadow
	private static IntArrayList getRouteStream(long platformId, BiConsumer<SimplifiedRoute, Integer> callback) {
		throw new AssertionError();
	}

	@Inject(method = "generateColorStrip", at = @At("HEAD"), cancellable = true)
	private static void frankrail$generateColorStrip(long platformId, CallbackInfoReturnable<NativeImage> cir) {
		if (!FrankRailRustBridge.isRustActive()) {
			return;
		}
		final IntArrayList colors = getRouteStream(platformId, (route, index) -> {});
		final int[] rgb = colors.toIntArray();
		final int[] abgr = new int[Math.max(1, rgb.length)];
		final int written = NativeBridge.nativeRasterizeColorStrip(rgb, abgr);
		if (written <= 0) {
			return; // fallback
		}
		final NativeImage img = new NativeImage(NativeImageFormat.getAbgrMapped(), 1, written, false);
		for (int i = 0; i < written; i++) {
			img.setPixelColor(0, i, abgr[i]);
		}
		FrankRailRustBridge.HOOK_COLOR_STRIP_RASTER.incrementAndGet();
		cir.setReturnValue(img);
	}
}
