package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.ServerSimBridge;
import org.mtr.core.data.Rail;
import org.mtr.core.data.SignalModification;
import org.mtr.core.generated.data.RailSchema;
import org.mtr.core.serializer.ReaderBase;
import org.mtr.libraries.it.unimi.dsi.fastutil.ints.IntAVLTreeSet;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.LongArrayList;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectOpenHashSet;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

@Mixin(value = Rail.class, remap = false)
public abstract class RailHookMixin extends RailSchema {

	@Unique
	private static final IntAVLTreeSet FRANKRAIL_EMPTY_SIGNALS = new IntAVLTreeSet();

	@Unique
	private transient IntAVLTreeSet frankrail$cachedSignalColors;

	protected RailHookMixin(ReaderBase readerBase) {
		super(readerBase);
	}

	@Inject(method = "getSignalColors", at = @At("HEAD"), cancellable = true)
	private void frankrail$getSignalColors(CallbackInfoReturnable<IntAVLTreeSet> cir) {
		if (!FrankRailRustBridge.isRustActive()) {
			return;
		}
		if (signalColors.isEmpty()) {
			cir.setReturnValue(FRANKRAIL_EMPTY_SIGNALS);
			return;
		}
		IntAVLTreeSet cached = frankrail$cachedSignalColors;
		if (cached == null) {
			cached = new IntAVLTreeSet();
			for (int i = 0, n = signalColors.size(); i < n; i++) {
				cached.add((int) signalColors.getLong(i));
			}
			frankrail$cachedSignalColors = cached;
		}
		cir.setReturnValue(cached);
	}

	@Inject(method = "copySignalColors", at = @At("TAIL"))
	private void frankrail$onCopySignalColors(Rail rail, CallbackInfo ci) {
		frankrail$cachedSignalColors = null;
	}

	@Inject(method = "applyModification", at = @At("TAIL"))
	private void frankrail$onApplyModification(SignalModification signalModification, CallbackInfo ci) {
		frankrail$cachedSignalColors = null;
	}

	@Inject(method = "reserveRail", at = @At("HEAD"))
	private static void frankrail$onReserveRail(long vehicleId, long color, ObjectOpenHashSet<Rail> visitedRails, Rail rail, boolean currentlyBlocked, CallbackInfo ci) {
		if (FrankRailRustBridge.isRustActive() && rail != null) {
			ServerSimBridge.markRailBlocked(rail);
		}
	}

	@Inject(method = "blockRail", at = @At("TAIL"))
	private void frankrail$onBlockRail(LongArrayList colors, CallbackInfo ci) {
		if (FrankRailRustBridge.isRustActive()) {
			ServerSimBridge.markRailManualBlocked((Rail) (Object) this);
		}
	}
}
