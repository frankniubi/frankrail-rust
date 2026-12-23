package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FastStringUtils;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import com.lx862.jcm.mod.data.pids.preset.components.DestinationMessageComponent;
import org.mtr.core.operation.ArrivalResponse;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.mod.InitClient;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Optional JCM mixin eliminating regex {@code String.split("\\|")} and {@code String.format("%s %s", ...)}
 * allocations inside {@link DestinationMessageComponent#getDisplayString(ArrivalResponse)} (P5).
 */
@Mixin(value = DestinationMessageComponent.class, remap = false)
public abstract class JcmDestinationComponentMixin {

	@Shadow @Final private String customMessageOverride;

	@Inject(method = "getDisplayString", at = @At("HEAD"), cancellable = true, require = 0)
	private void frankrail$getDisplayStringFast(ArrivalResponse arrival, CallbackInfoReturnable<DestinationMessageComponent.PIDSDisplay> cir) {
		if (!FrankRailRustBridge.isJcmOptEnabled() || !FrankRailRustBridge.isStringFastEnabled()) {
			return;
		}
		final String custom = this.customMessageOverride == null ? "" : this.customMessageOverride;
		final int cycle = ((int) Math.floor(InitClient.getGameTick())) / 60;
		final String[] customSplit = custom.isEmpty() ? null : FastStringUtils.splitByPipe(custom);
		final String[] destSplit = FastStringUtils.splitByPipe(arrival.getDestination());
		final String routeNum = arrival.getRouteNumber();

		final String[] merged;
		if (routeNum == null || routeNum.isEmpty()) {
			merged = destSplit;
		} else {
			final String[] routeSplit = FastStringUtils.splitByPipe(routeNum);
			final int rLen = routeSplit.length;
			final int dLen = destSplit.length;
			final ObjectArrayList<String> list = new ObjectArrayList<>(Math.max(rLen, dLen));
			int di = 0;
			int ri = 0;
			while (true) {
				final String combined = routeSplit[ri % rLen] + " " + destSplit[di % dLen];
				if (list.contains(combined)) {
					break;
				}
				list.add(combined);
				di++;
				ri++;
			}
			merged = list.toArray(new String[0]);
		}

		final int totalLen = merged.length + (customSplit == null ? 0 : customSplit.length);
		final int mod = cycle % totalLen;
		final boolean isCustom = customSplit != null && mod >= merged.length;
		final String text = isCustom ? customSplit[mod - merged.length] : merged[mod];
		cir.setReturnValue(new DestinationMessageComponent.PIDSDisplay(text, isCustom));
	}
}
