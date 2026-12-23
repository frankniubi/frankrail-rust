package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientPlatformBridge;
import org.mtr.core.data.Platform;
import org.mtr.mapping.holder.BlockPos;
import org.mtr.mod.InitClient;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

import java.util.function.Consumer;

/**
 * Replaces MTR's per-frame O(N) scan over all 1,306+ platforms in {@link InitClient#findClosePlatform}
 * with a zero-allocation JNI call into Rust's O(1) 3D spatial hash grid + L1 cache.
 */
@Mixin(value = InitClient.class, remap = false)
public abstract class InitClientMixin {

	@Inject(method = "findClosePlatform", at = @At("HEAD"), cancellable = true)
	private static void frankrail$findClosePlatform(BlockPos blockPos, int radius, Consumer<Platform> consumer, CallbackInfo ci) {
		if (ClientPlatformBridge.findClosePlatform(blockPos, radius, consumer)) {
			ci.cancel();
		}
	}
}
