package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.ZeroAllocCullingDataProvider;
import org.mtr.libraries.com.logisticscraft.occlusionculling.OcclusionCullingInstance;
import org.mtr.mapping.mapper.MinecraftClientHelper;
import org.mtr.mod.render.WorkerThread;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Installs {@link ZeroAllocCullingDataProvider} directly onto {@link WorkerThread}'s
 * {@link OcclusionCullingInstance} once per render-distance change, eliminating 100% of
 * per-voxel {@code CallbackInfoReturnable} boxing, {@code new BlockPos}/{@code new BlockView}
 * churn, and ModernFix {@code ShapeCache} regeneration on {@code Thread-5} (P3).
 */
@Mixin(value = WorkerThread.class, remap = false)
public abstract class WorkerThreadMixin {

	@Shadow private int renderDistance;
	@Shadow private OcclusionCullingInstance occlusionCullingInstance;

	@Inject(method = "updateInstance()V", at = @At("HEAD"), cancellable = true)
	private void frankrail$installZeroAllocOcclusionInstance(CallbackInfo ci) {
		if (!FrankRailRustBridge.isWorkerZeroAllocEnabled()) {
			return;
		}
		final int newRenderDistance = MinecraftClientHelper.getRenderDistance();
		if (this.renderDistance != newRenderDistance || this.occlusionCullingInstance == null) {
			this.renderDistance = newRenderDistance;
			this.occlusionCullingInstance = new OcclusionCullingInstance(
					Math.min(this.renderDistance, 32) * 16,
					new ZeroAllocCullingDataProvider()
			);
		}
		ci.cancel();
	}
}
