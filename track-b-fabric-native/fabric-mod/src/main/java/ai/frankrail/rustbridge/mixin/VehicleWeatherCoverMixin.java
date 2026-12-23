package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientRenderFrustum;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.mod.client.MinecraftClientData;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Pseudo;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Optional mixin for {@code MTR-20261211}'s {@code VehicleWeatherCover} adding a cheap
 * empty-vehicle &amp; camera-distance pre-filter before running per-car weather-cover cache builds (P8).
 * Safely skipped via {@code @Pseudo} + {@code require = 0} on older MTR builds where {@code VehicleWeatherCover} does not exist.
 */
@Pseudo
@Mixin(targets = "org.mtr.mod.client.VehicleWeatherCover", remap = false)
public abstract class VehicleWeatherCoverMixin {

	@Inject(method = "hasWeatherCoverAt(DDD)Z", at = @At("HEAD"), cancellable = true, require = 0)
	private static void frankrail$preFilterWeatherCover(double x, double y, double z, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isBeGlobalOptEnabled()) {
			return;
		}
		if (MinecraftClientData.getInstance().vehicles.isEmpty()) {
			cir.setReturnValue(false);
			return;
		}
		if (ClientRenderFrustum.hasCameraPos() && ClientRenderFrustum.distanceSqToCamera(x, y, z) > 96.0 * 96.0) {
			cir.setReturnValue(false);
		}
	}
}
