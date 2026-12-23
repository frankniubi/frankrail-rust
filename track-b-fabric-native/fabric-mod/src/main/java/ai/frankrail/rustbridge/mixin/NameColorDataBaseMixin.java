package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.core.data.Data;
import org.mtr.core.data.NameColorDataBase;
import org.mtr.core.data.TransportMode;
import org.mtr.core.generated.data.NameColorDataBaseSchema;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.util.Locale;

/**
 * Caches {@link NameColorDataBase#combineNameColorId()} per instance keyed by exact {@code (name, color, id)}
 * identity/values — eliminates {@code 321 MB/min} of {@code StringBuilder + toLowerCase} allocations during
 * {@code TimSort} / {@code compareTo} while remaining 100% reactive to any rename or recolor (P5).
 */
@Mixin(value = NameColorDataBase.class, remap = false)
public abstract class NameColorDataBaseMixin extends NameColorDataBaseSchema {

	@Unique private String frankrail$cachedCombine;
	@Unique private String frankrail$cachedName;
	@Unique private long frankrail$cachedColor;
	@Unique private long frankrail$cachedId;

	protected NameColorDataBaseMixin(TransportMode transportMode, Data data) {
		super(transportMode, data);
	}

	@Inject(method = "combineNameColorId", at = @At("HEAD"), cancellable = true)
	private void frankrail$combineNameColorIdCached(CallbackInfoReturnable<String> cir) {
		if (!FrankRailRustBridge.isStringFastEnabled()) {
			return;
		}
		final String curName = this.name;
		final long curColor = this.color;
		final long curId = this.id;
		final String cached = this.frankrail$cachedCombine;
		if (cached != null && curName == this.frankrail$cachedName
				&& curColor == this.frankrail$cachedColor
				&& curId == this.frankrail$cachedId) {
			FrankRailRustBridge.HOOK_NAME_COMBINE_HITS.incrementAndGet();
			cir.setReturnValue(cached);
			return;
		}
		final String computed = (curName + curColor + curId).toLowerCase(Locale.ENGLISH);
		this.frankrail$cachedName = curName;
		this.frankrail$cachedColor = curColor;
		this.frankrail$cachedId = curId;
		this.frankrail$cachedCombine = computed;
		cir.setReturnValue(computed);
	}
}
