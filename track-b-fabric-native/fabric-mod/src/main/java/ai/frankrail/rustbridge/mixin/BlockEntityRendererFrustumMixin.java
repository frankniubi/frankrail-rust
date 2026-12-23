package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientRenderFrustum;
import ai.frankrail.rustbridge.DoorBlockEntityFastAccess;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import net.minecraft.block.entity.BlockEntity;
import net.minecraft.util.math.BlockPos;
import net.minecraft.util.math.Vec3d;
import org.mtr.mapping.mapper.BlockEntityExtension;
import org.mtr.mapping.mapper.BlockEntityRenderer;
import org.mtr.mod.block.BlockDestinationSign;
import org.mtr.mod.block.BlockPSDAPGDoorBase;
import org.mtr.mod.block.DestinationSignConfig;
import org.mtr.mod.render.RenderDestinationSign;
import org.mtr.mod.render.RenderPIDS;
import org.mtr.mod.render.RenderPSDAPGDoor;
import org.mtr.mod.render.RenderRailwaySign;
import org.mtr.mod.render.RenderRouteBase;
import org.mtr.mod.render.RenderRouteSign;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Conservative frustum + zero-alloc distance pre-filter on {@link BlockEntityRenderer#isInRenderDistance}
 * for the exact allowlist of bounded MTR renderers ({@code RenderPSDAPGDoor}, {@code RenderRouteBase},
 * {@code RenderRouteSign}, {@code RenderRailwaySign}, {@code RenderPIDS}, {@code RenderDestinationSign},
 * and optional {@code mtrsignage} {@code RenderExitBoard}).
 * <p>
 * Never frustum-culls {@code RenderEyeCandy} or unknown third-party/addon renderers (so giant custom
 * scenery models never pop out). Preserves door closing animations for off-screen doors that are open/closing.
 */
@Mixin(BlockEntityRenderer.class)
public abstract class BlockEntityRendererFrustumMixin<T extends BlockEntityExtension> {

	@Unique
	private static final Class<?> FRANKRAIL_EXIT_BOARD_RENDERER = loadOptionalClass("ai.frankrail.mtrsignage.client.RenderExitBoard");
	@Unique
	private static final Class<?> FRANKRAIL_JCM_PIDS_RENDERER = loadOptionalClass("com.lx862.jcm.mod.render.block.PIDSRenderer");
	@Unique
	private static final Class<?> FRANKRAIL_JCM_PIDS_PROJECTOR_RENDERER = loadOptionalClass("com.lx862.jcm.mod.render.block.PIDSProjectorRenderer");

	@Unique
	private static Class<?> loadOptionalClass(String name) {
		try {
			return Class.forName(name, false, BlockEntityRendererFrustumMixin.class.getClassLoader());
		} catch (Throwable ignored) {
			return null;
		}
	}

	@Shadow(remap = false)
	public abstract int getRenderDistance2();

	@Inject(
			method = "isInRenderDistance(Lnet/minecraft/block/entity/BlockEntity;Lnet/minecraft/util/math/Vec3d;)Z",
			at = @At("HEAD"),
			cancellable = true
	)
	private void frankrail$frustumAndDistancePreFilter(BlockEntity blockEntity, Vec3d camPos, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isEnabled() || blockEntity == null || camPos == null) {
			return;
		}
		final Object self = this;

		if (self instanceof RenderPSDAPGDoor<?>) {
			final BlockPos pos = blockEntity.getPos();
			final double x = pos.getX();
			final double y = pos.getY();
			final double z = pos.getZ();
			final double maxDist = getRenderDistance2();
			final double dx = x + 0.5 - camPos.x;
			final double dy = y + 0.5 - camPos.y;
			final double dz = z + 0.5 - camPos.z;
			if (dx * dx + dy * dy + dz * dz > maxDist * maxDist) {
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.incrementAndGet();
				cir.setReturnValue(false);
				return;
			}
			// Generous +/-2.0 horizontal, [-1..+2] vertical margin covers full open slide + lift odd offset + APG light
			if (!ClientRenderFrustum.isBoxVisible(x - 2.0, y - 1.0, z - 2.0, x + 3.0, y + 2.0, z + 3.0)) {
				// Keep off-screen doors ticking if they are currently open or closing
				if (blockEntity instanceof BlockPSDAPGDoorBase.BlockEntityBase
						&& ((DoorBlockEntityFastAccess) blockEntity).frankrail$isActivelyAnimating()) {
					cir.setReturnValue(true);
					return;
				}
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.incrementAndGet();
				cir.setReturnValue(false);
				return;
			}
			cir.setReturnValue(true);
			return;
		}

		if (self instanceof RenderRouteBase<?>) {
			final BlockPos pos = blockEntity.getPos();
			final double x = pos.getX();
			final double y = pos.getY();
			final double z = pos.getZ();
			final double maxDist = getRenderDistance2();
			final double dx = x + 0.5 - camPos.x;
			final double dy = y + 0.5 - camPos.y;
			final double dz = z + 0.5 - camPos.z;
			if (dx * dx + dy * dy + dz * dz > maxDist * maxDist
					|| !ClientRenderFrustum.isBoxVisible(x - 1.5, y - 1.0, z - 1.5, x + 2.5, y + 2.0, z + 2.5)) {
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.incrementAndGet();
				cir.setReturnValue(false);
				return;
			}
			cir.setReturnValue(true);
			return;
		}

		if (self instanceof RenderRouteSign<?>) {
			final BlockPos pos = blockEntity.getPos();
			final double x = pos.getX();
			final double y = pos.getY();
			final double z = pos.getZ();
			final double maxDist = getRenderDistance2();
			final double dx = x + 0.5 - camPos.x;
			final double dy = y + 0.5 - camPos.y;
			final double dz = z + 0.5 - camPos.z;
			if (dx * dx + dy * dy + dz * dz > maxDist * maxDist
					|| !ClientRenderFrustum.isBoxVisible(x - 2.0, y - 1.0, z - 2.0, x + 3.0, y + 3.0, z + 3.0)) {
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.incrementAndGet();
				cir.setReturnValue(false);
				return;
			}
			cir.setReturnValue(true);
			return;
		}

		if (self instanceof RenderRailwaySign<?>) {
			final BlockPos pos = blockEntity.getPos();
			final double x = pos.getX();
			final double y = pos.getY();
			final double z = pos.getZ();
			final double maxDist = getRenderDistance2();
			final double dx = x + 0.5 - camPos.x;
			final double dy = y + 0.5 - camPos.y;
			final double dz = z + 0.5 - camPos.z;
			// Even the widest 7-odd railway sign is 5 blocks wide; +/-6 blocks guarantees zero clipping
			if (dx * dx + dy * dy + dz * dz > maxDist * maxDist
					|| !ClientRenderFrustum.isBoxVisible(x - 6.0, y - 1.5, z - 6.0, x + 7.0, y + 2.5, z + 7.0)) {
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.incrementAndGet();
				cir.setReturnValue(false);
				return;
			}
			cir.setReturnValue(true);
			return;
		}

		if (self instanceof RenderPIDS<?>) {
			final BlockPos pos = blockEntity.getPos();
			final double x = pos.getX();
			final double y = pos.getY();
			final double z = pos.getZ();
			final double maxDist = getRenderDistance2();
			final double dx = x + 0.5 - camPos.x;
			final double dy = y + 0.5 - camPos.y;
			final double dz = z + 0.5 - camPos.z;
			if (dx * dx + dy * dy + dz * dz > maxDist * maxDist
					|| !ClientRenderFrustum.isBoxVisible(x - 3.0, y - 2.0, z - 3.0, x + 4.0, y + 3.0, z + 4.0)) {
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.incrementAndGet();
				cir.setReturnValue(false);
				return;
			}
			cir.setReturnValue(true);
			return;
		}

		if (self instanceof RenderDestinationSign<?> && blockEntity instanceof BlockDestinationSign.BlockEntity destBe) {
			final BlockPos pos = blockEntity.getPos();
			final DestinationSignConfig cfg = destBe.getConfig();
			final int w = cfg != null ? Math.max(1, cfg.getWidth()) : 4;
			final int h = cfg != null ? Math.max(1, cfg.getHeight()) : 3;
			final double x = pos.getX();
			final double y = pos.getY();
			final double z = pos.getZ();
			final double dx = x + 0.5 - camPos.x;
			final double dy = y + h * 0.5 - camPos.y;
			final double dz = z + 0.5 - camPos.z;
			// Match RenderDestinationSign.RENDER_DISTANCE = 256
			if (dx * dx + dy * dy + dz * dz > 256.0 * 256.0) {
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.incrementAndGet();
				cir.setReturnValue(false);
				return;
			}
			final double pad = w + 2.0;
			if (!ClientRenderFrustum.isBoxVisible(x - pad, y - 2.0, z - pad, x + pad + 1.0, y + h + 2.0, z + pad + 1.0)) {
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.incrementAndGet();
				cir.setReturnValue(false);
				return;
			}
			cir.setReturnValue(true);
			return;
		}

		if (FrankRailRustBridge.isBeGlobalOptEnabled()
				&& FRANKRAIL_EXIT_BOARD_RENDERER != null
				&& FRANKRAIL_EXIT_BOARD_RENDERER.isInstance(self)) {
			final BlockPos pos = blockEntity.getPos();
			final double x = pos.getX();
			final double y = pos.getY();
			final double z = pos.getZ();
			final double maxDist = getRenderDistance2();
			final double dx = x + 0.5 - camPos.x;
			final double dy = y + 1.5 - camPos.y;
			final double dz = z + 0.5 - camPos.z;
			// Generous +/-10 horizontal, [-2..+8] vertical margin covers largest exit boards with zero clipping
			if (dx * dx + dy * dy + dz * dz > maxDist * maxDist
					|| !ClientRenderFrustum.isBoxVisible(x - 10.0, y - 2.0, z - 10.0, x + 11.0, y + 8.0, z + 11.0)) {
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.incrementAndGet();
				cir.setReturnValue(false);
				return;
			}
			cir.setReturnValue(true);
			return;
		}

		if (FrankRailRustBridge.isJcmOptEnabled()
				&& FRANKRAIL_JCM_PIDS_RENDERER != null
				&& FRANKRAIL_JCM_PIDS_RENDERER.isInstance(self)
				&& (FRANKRAIL_JCM_PIDS_PROJECTOR_RENDERER == null || !FRANKRAIL_JCM_PIDS_PROJECTOR_RENDERER.isInstance(self))) {
			final BlockPos pos = blockEntity.getPos();
			final double x = pos.getX();
			final double y = pos.getY();
			final double z = pos.getZ();
			final double maxDist = getRenderDistance2();
			final double dx = x + 0.5 - camPos.x;
			final double dy = y + 0.5 - camPos.y;
			final double dz = z + 0.5 - camPos.z;
			// Non-projector JCM PIDS (LCD/RV/1A/SIL) are <= 2.5 blocks wide x 1 block tall; +/-4 horizontal & [-2..+3] vertical guarantees zero clipping
			if (dx * dx + dy * dy + dz * dz > maxDist * maxDist
					|| !ClientRenderFrustum.isBoxVisible(x - 4.0, y - 2.0, z - 4.0, x + 5.0, y + 3.0, z + 5.0)) {
				FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.increment();
				cir.setReturnValue(false);
				return;
			}
			cir.setReturnValue(true);
		}
	}
}
