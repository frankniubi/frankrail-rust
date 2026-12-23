package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FastStringUtils;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.core.data.SavedRailBase;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Replaces exception-throwing {@code Double.parseDouble()} inside {@link SavedRailBase#isNumber(String)}
 * ({@code 986 MB/min} of {@code NumberFormatException.fillInStackTrace()} allocations!) with a
 * zero-exception, 100%-parity ASCII validator (P5).
 */
@Mixin(value = SavedRailBase.class, remap = false)
public abstract class SavedRailBaseMixin {

	@Inject(method = "isNumber", at = @At("HEAD"), cancellable = true)
	private static void frankrail$isNumberZeroException(String text, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isStringFastEnabled()) {
			return;
		}
		FrankRailRustBridge.HOOK_IS_NUMBER_FAST.incrementAndGet();
		cir.setReturnValue(FastStringUtils.isJavaDouble(text));
	}
}
