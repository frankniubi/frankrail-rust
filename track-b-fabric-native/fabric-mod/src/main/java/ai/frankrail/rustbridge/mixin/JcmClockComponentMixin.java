package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FastStringUtils;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import com.lx862.jcm.mod.data.pids.preset.PIDSContext;
import com.lx862.jcm.mod.data.pids.preset.components.ClockComponent;
import com.lx862.jcm.mod.data.pids.preset.components.base.TextComponent;
import org.mtr.mapping.holder.Direction;
import org.mtr.mapping.mapper.GraphicsHolder;
import org.mtr.mapping.mapper.GuiDrawing;
import org.mtr.mapping.mapper.WorldHelper;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Optional JCM mixin eliminating per-frame {@code String.format("%02d", ...)} allocations inside
 * {@link ClockComponent#render} by caching the formatted time string per in-game minute (P5).
 */
@Mixin(value = ClockComponent.class, remap = false)
public abstract class JcmClockComponentMixin extends TextComponent {

	@Shadow @Final private boolean use24h;
	@Shadow @Final private boolean showHour;
	@Shadow @Final private boolean showMin;
	@Shadow @Final private boolean showAMPM;

	@Unique private long frankrail$cachedHour = Long.MIN_VALUE;
	@Unique private long frankrail$cachedMin = Long.MIN_VALUE;
	@Unique private String frankrail$cachedText;

	protected JcmClockComponentMixin(double x, double y, double width, double height, com.lx862.jcm.mod.data.KVPair extra) {
		super(x, y, width, height, extra);
	}

	@Inject(method = "render", at = @At("HEAD"), cancellable = true, require = 0)
	private void frankrail$renderClockFast(GraphicsHolder graphicsHolder, GuiDrawing guiDrawing, Direction facing, PIDSContext context, CallbackInfo ci) {
		if (!FrankRailRustBridge.isJcmOptEnabled() || !FrankRailRustBridge.isStringFastEnabled()) {
			return;
		}
		final long time = WorldHelper.getTimeOfDay(context.world) + 6000L;
		final long hour = time / 1000L;
		final long min = (long) Math.floor((time - (hour * 1000L)) / 16.8);
		final long h24 = hour % 24L;
		final long m60 = min % 60L;

		String formatted = this.frankrail$cachedText;
		if (formatted == null || h24 != this.frankrail$cachedHour || m60 != this.frankrail$cachedMin) {
			final StringBuilder sb = new StringBuilder(12);
			if (this.showHour) {
				if (this.use24h) {
					sb.append(FastStringUtils.formatTwoDigits(h24));
				} else {
					sb.append(hour % 12L);
				}
			}
			if (this.showHour && this.showMin) {
				sb.append(':');
			}
			if (this.showMin) {
				sb.append(FastStringUtils.formatTwoDigits(m60));
			}
			if (this.showMin && this.showAMPM) {
				sb.append(' ');
			}
			if (this.showAMPM) {
				sb.append(h24 >= 12L ? "PM" : "AM");
			}
			formatted = sb.toString();
			this.frankrail$cachedHour = h24;
			this.frankrail$cachedMin = m60;
			this.frankrail$cachedText = formatted;
		}
		this.drawText(graphicsHolder, guiDrawing, facing, formatted);
		ci.cancel();
	}
}
