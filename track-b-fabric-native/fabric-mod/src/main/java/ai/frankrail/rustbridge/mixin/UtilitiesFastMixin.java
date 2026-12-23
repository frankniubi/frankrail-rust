package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FastStringUtils;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.core.tool.Utilities;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Eliminates {@code String.format()} / {@code Formatter} churn in {@link Utilities#numberToPaddedHexString(long, int)}
 * ({@code 1.92%} Render CPU + {@code 220 MB/min}) (P5).
 */
@Mixin(value = Utilities.class, remap = false)
public interface UtilitiesFastMixin {

	@Inject(method = "numberToPaddedHexString(JI)Ljava/lang/String;", at = @At("HEAD"), cancellable = true)
	private static void frankrail$numberToPaddedHexStringFast(long value, int length, CallbackInfoReturnable<String> cir) {
		if (!FrankRailRustBridge.isStringFastEnabled() || length <= 0 || length > 64) {
			return;
		}
		FrankRailRustBridge.HOOK_HEX_FAST.increment();
		cir.setReturnValue(FastStringUtils.numberToPaddedHexString(value, length));
	}
}
