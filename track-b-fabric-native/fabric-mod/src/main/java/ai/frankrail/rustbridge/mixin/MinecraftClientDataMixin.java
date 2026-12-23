package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientPlatformBridge;
import ai.frankrail.rustbridge.FrankRailRustBridgeClient;
import org.mtr.mod.client.MinecraftClientData;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Hooks {@link MinecraftClientData#sync()} and {@link MinecraftClientData#reset()} so any same-count
 * platform/rail edit or world reset immediately invalidates the native client spatial index.
 */
@Mixin(value = MinecraftClientData.class, remap = false)
public abstract class MinecraftClientDataMixin {

	@Inject(method = "sync", at = @At("TAIL"))
	private void frankrail$onClientDataSync(CallbackInfo ci) {
		if ((Object) this == MinecraftClientData.getInstance()) {
			ClientPlatformBridge.invalidate("clientDataSync");
		}
	}

	@Inject(method = "reset", at = @At("TAIL"))
	private static void frankrail$onClientDataReset(CallbackInfo ci) {
		FrankRailRustBridgeClient.invalidateAllClientNative("clientDataReset");
	}
}
