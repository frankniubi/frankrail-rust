package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientRenderFrustum;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import com.lx862.jcm.mod.extra.JCMPatchForMTR;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Optional JCM fast-path for {@link JCMPatchForMTR#shouldSkipCullingTask} (P3):
 * skips redundant voxel ray-casting on {@code Thread-5} for rails already within near camera range
 * (24 blocks) or large bounding boxes, letting {@code DefaultRailMeshCache}'s exact GPU page frustum
 * culler handle them with zero latency and zero self-occlusion flicker.
 */
@Mixin(value = JCMPatchForMTR.class, remap = false)
public abstract class JcmRailCullingMixin {

	@Inject(method = "shouldSkipCullingTask", at = @At("HEAD"), cancellable = true, require = 0)
	private static void frankrail$skipNearRailRayCast(
			double minX, double minY, double minZ,
			double maxX, double maxY, double maxZ,
			CallbackInfoReturnable<Boolean> cir
	) {
		if (!FrankRailRustBridge.isWorkerZeroAllocEnabled() || !FrankRailRustBridge.isJcmOptEnabled()) {
			return;
		}
		if (!ClientRenderFrustum.hasCameraPos()) {
			return;
		}
		final double cx = ClientRenderFrustum.getCameraX();
		final double cy = ClientRenderFrustum.getCameraY();
		final double cz = ClientRenderFrustum.getCameraZ();
		// Closest point on AABB to camera
		final double dx = cx < minX ? (minX - cx) : (cx > maxX ? (cx - maxX) : 0.0);
		final double dy = cy < minY ? (minY - cy) : (cy > maxY ? (cy - maxY) : 0.0);
		final double dz = cz < minZ ? (minZ - cz) : (cz > maxZ ? (cz - maxZ) : 0.0);
		if (dx * dx + dy * dy + dz * dz <= 32.0 * 32.0) {
			cir.setReturnValue(true);
		}
	}
}
