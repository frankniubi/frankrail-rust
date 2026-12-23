package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.BlockEntityTickFilter;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import net.minecraft.block.BlockState;
import net.minecraft.block.entity.BlockEntity;
import net.minecraft.block.entity.BlockEntityTicker;
import net.minecraft.block.entity.BlockEntityType;
import net.minecraft.world.World;
import org.mtr.mapping.mapper.BlockWithEntity;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Eliminates no-op {@code BlockEntityExtension.blockEntityTick()} registrations on BOTH Server (~47% Server Thread)
 * and Client (~11% Render Thread). Keeps every overriding BlockEntity ticker active on the side(s) it executes.
 */
@Mixin(BlockWithEntity.class)
public interface BlockWithEntityMixin {

	@Inject(method = "getTicker", at = @At("HEAD"), cancellable = true)
	default <T extends BlockEntity> void frankrail$skipNoopTicker(
			World world,
			BlockState state,
			BlockEntityType<T> type,
			CallbackInfoReturnable<BlockEntityTicker<T>> cir
	) {
		if (world == null || !FrankRailRustBridge.isEnabled()) {
			return;
		}
		final boolean isClient = world.isClient;
		if (!isClient && FrankRailRustBridge.hasMtrServerAccel()) {
			return;
		}
		if (!BlockEntityTickFilter.needsTick(type, state, isClient)) {
			if (isClient) {
				FrankRailRustBridge.HOOK_BE_TICKERS_SKIPPED_CLIENT.incrementAndGet();
			} else {
				FrankRailRustBridge.HOOK_BE_TICKERS_SKIPPED_SERVER.incrementAndGet();
			}
			cir.setReturnValue(null);
		}
	}
}
