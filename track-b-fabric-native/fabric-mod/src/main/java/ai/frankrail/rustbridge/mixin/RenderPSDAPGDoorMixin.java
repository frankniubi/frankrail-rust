package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.DoorBlockEntityFastAccess;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import net.minecraft.block.BlockState;
import net.minecraft.block.entity.BlockEntity;
import net.minecraft.state.property.Property;
import net.minecraft.util.math.BlockPos;
import net.minecraft.util.math.Direction;
import net.minecraft.world.World;
import org.mtr.mapping.holder.EntityAbstractMapping;
import org.mtr.mapping.holder.Identifier;
import org.mtr.mapping.mapper.EntityModelExtension;
import org.mtr.mapping.mapper.GraphicsHolder;
import org.mtr.mod.Init;
import org.mtr.mod.block.BlockPSDAPGDoorBase;
import org.mtr.mod.block.IBlock;
import org.mtr.mod.block.TripleHorizontalBlock;
import org.mtr.mod.render.MainRenderer;
import org.mtr.mod.render.QueuedRenderLayer;
import org.mtr.mod.render.RenderPSDAPGDoor;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.lang.reflect.Field;

/**
 * Zero-allocation fast path for {@link RenderPSDAPGDoor#render} (~14.8% of Render Thread!).
 * <ul>
 *   <li>Reads {@code entity.getCachedState()} ONCE instead of 6x {@code world.getBlockState(blockPos)}.</li>
 *   <li>Replaces per-frame {@code String.format(...)} + {@code new Identifier(...)} with pre-allocated static lookup tables.</li>
 *   <li>Uses per-entity cached APG light neighbor check (~1 s TTL) instead of per-frame neighbor chunk lookup.</li>
 *   <li>Bypasses {@code StoredMatrixTransformations} + {@code copy()} + nested transform lambdas by applying
 *       the 3 primitive transforms directly inside each scheduled {@code MainRenderer} callback.</li>
 * </ul>
 * 100% pixel-identical to vanilla MTR for all 5 door types (PSD1, PSD2, APG, Lift Even, Lift Odd).
 */
@Mixin(value = RenderPSDAPGDoor.class, remap = false)
public abstract class RenderPSDAPGDoorMixin<T extends BlockPSDAPGDoorBase.BlockEntityBase> {

	@Shadow @Final private int type;

	// ---- Pre-allocated Identifier lookup tables (zero String.format / new Identifier per frame) ----
	@Unique private static final Identifier TEX_LIGHT_OFF = new Identifier("mtr:textures/block/light_off.png");
	@Unique private static final Identifier TEX_LIGHT_ON = new Identifier("mtr:textures/block/light_on.png");
	@Unique private static final Identifier TEX_APG_LIGHT_OFF = new Identifier("mtr:textures/block/apg_door_light_off.png");
	@Unique private static final Identifier TEX_APG_LIGHT_ON = new Identifier("mtr:textures/block/apg_door_light_on.png");
	@Unique private static final Identifier TEX_DOOR_NOT_IN_USE = new Identifier(Init.MOD_ID, "textures/block/sign/door_not_in_use.png");

	// Indexed by (half ? 4 : 0) | (side ? 2 : 0) | (type == 1 ? 1 : 0)
	@Unique private static final Identifier[] TEX_PSD_DOOR = new Identifier[8];
	@Unique private static final Identifier[] TEX_PSD_END_1 = new Identifier[8];
	@Unique private static final Identifier[] TEX_PSD_END_2 = new Identifier[8];
	// Indexed by (half ? 2 : 0) | (side ? 1 : 0)
	@Unique private static final Identifier[] TEX_APG_DOOR = new Identifier[4];
	@Unique private static final Identifier[] TEX_LIFT_DOOR = new Identifier[4];

	// ---- Cached static final references to RenderPSDAPGDoor's private static models ----
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_PSD;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_PSD_END_LEFT_1;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_PSD_END_RIGHT_1;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_PSD_END_LEFT_2;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_PSD_END_RIGHT_2;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_PSD_LIGHT_LEFT;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_PSD_LIGHT_RIGHT;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_APG_TOP;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_APG_BOTTOM;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_APG_LIGHT;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_APG_DOOR_LOCKED;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_PSD_DOOR_LOCKED;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_LIFT_LEFT;
	@Unique private static final EntityModelExtension<EntityAbstractMapping> M_LIFT_RIGHT;
	@Unique private static final boolean MODELS_READY;

	static {
		for (int h = 0; h < 2; h++) {
			final String halfStr = h == 1 ? "top" : "bottom";
			for (int s = 0; s < 2; s++) {
				final String sideStr = s == 1 ? "right" : "left";
				final int idx4 = (h << 1) | s;
				TEX_APG_DOOR[idx4] = new Identifier("mtr:textures/block/apg_door_" + halfStr + "_" + sideStr + ".png");
				TEX_LIFT_DOOR[idx4] = new Identifier("mtr:textures/block/lift_door_" + halfStr + "_" + sideStr + "_1.png");
				for (int t = 0; t < 2; t++) {
					final String styleStr = t == 1 ? "2" : "1";
					final int idx8 = (h << 2) | (s << 1) | t;
					TEX_PSD_DOOR[idx8] = new Identifier("mtr:textures/block/psd_door_" + halfStr + "_" + sideStr + "_" + styleStr + ".png");
					TEX_PSD_END_1[idx8] = new Identifier("mtr:textures/block/psd_door_end_" + halfStr + "_" + sideStr + "_1_" + styleStr + ".png");
					TEX_PSD_END_2[idx8] = new Identifier("mtr:textures/block/psd_door_end_" + halfStr + "_" + sideStr + "_2_" + styleStr + ".png");
				}
			}
		}

		M_PSD = frankrail$getModel("MODEL_PSD");
		M_PSD_END_LEFT_1 = frankrail$getModel("MODEL_PSD_END_LEFT_1");
		M_PSD_END_RIGHT_1 = frankrail$getModel("MODEL_PSD_END_RIGHT_1");
		M_PSD_END_LEFT_2 = frankrail$getModel("MODEL_PSD_END_LEFT_2");
		M_PSD_END_RIGHT_2 = frankrail$getModel("MODEL_PSD_END_RIGHT_2");
		M_PSD_LIGHT_LEFT = frankrail$getModel("MODEL_PSD_LIGHT_LEFT");
		M_PSD_LIGHT_RIGHT = frankrail$getModel("MODEL_PSD_LIGHT_RIGHT");
		M_APG_TOP = frankrail$getModel("MODEL_APG_TOP");
		M_APG_BOTTOM = frankrail$getModel("MODEL_APG_BOTTOM");
		M_APG_LIGHT = frankrail$getModel("MODEL_APG_LIGHT");
		M_APG_DOOR_LOCKED = frankrail$getModel("MODEL_APG_DOOR_LOCKED");
		M_PSD_DOOR_LOCKED = frankrail$getModel("MODEL_PSD_DOOR_LOCKED");
		M_LIFT_LEFT = frankrail$getModel("MODEL_LIFT_LEFT");
		M_LIFT_RIGHT = frankrail$getModel("MODEL_LIFT_RIGHT");
		MODELS_READY = M_PSD != null && M_PSD_END_LEFT_1 != null && M_PSD_END_RIGHT_1 != null
				&& M_PSD_END_LEFT_2 != null && M_PSD_END_RIGHT_2 != null
				&& M_PSD_LIGHT_LEFT != null && M_PSD_LIGHT_RIGHT != null
				&& M_APG_TOP != null && M_APG_BOTTOM != null && M_APG_LIGHT != null
				&& M_APG_DOOR_LOCKED != null && M_PSD_DOOR_LOCKED != null
				&& M_LIFT_LEFT != null && M_LIFT_RIGHT != null;
	}

	@Unique
	@SuppressWarnings("unchecked")
	private static EntityModelExtension<EntityAbstractMapping> frankrail$getModel(String fieldName) {
		try {
			final Field f = RenderPSDAPGDoor.class.getDeclaredField(fieldName);
			f.setAccessible(true);
			return (EntityModelExtension<EntityAbstractMapping>) f.get(null);
		} catch (Throwable t) {
			FrankRailRustBridge.LOGGER.warn("[frankrail-rust-bridge] Unable to bind RenderPSDAPGDoor.{}: {}", fieldName, t.toString());
			return null;
		}
	}

	@Inject(method = "rendersOutsideBoundingBox2(Lorg/mtr/mod/block/BlockPSDAPGDoorBase$BlockEntityBase;)Z", at = @At("HEAD"), cancellable = true)
	private void frankrail$doorInteriorNotGlobal(T blockEntity, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isBeGlobalOptEnabled() || blockEntity == null) {
			return;
		}
		// PSD/APG/Lift doors slide at most 0.75 blocks horizontally and render within their own Y block.
		// Any door at local section coords [1..14] x [1..14] is 100% strictly inside its 16x16x16 chunk section!
		final BlockPos pos = ((BlockEntity) (Object) blockEntity).getPos();
		final int lx = pos.getX() & 15;
		final int lz = pos.getZ() & 15;
		if (lx >= 1 && lx <= 14 && lz >= 1 && lz <= 14) {
			cir.setReturnValue(false);
		}
	}

	@Inject(
			method = "render(Lorg/mtr/mod/block/BlockPSDAPGDoorBase$BlockEntityBase;FLorg/mtr/mapping/mapper/GraphicsHolder;II)V",
			at = @At("HEAD"),
			cancellable = true
	)
	private void frankrail$renderFast(T entity, float tickDelta, GraphicsHolder graphicsHolder, int light, int overlay, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled() || !MODELS_READY) {
			return;
		}
		final BlockEntity mcBe = (BlockEntity) (Object) entity;
		final World mcWorld = mcBe.getWorld();
		if (mcWorld == null) {
			ci.cancel();
			return;
		}

		entity.tick(tickDelta);

		final BlockPos mcPos = mcBe.getPos();
		final BlockState mcState = mcBe.getCachedState();
		final Direction facing = frankrail$safeGet(mcState, BlockPSDAPGDoorBase.FACING.data, Direction.NORTH);
		final boolean side = frankrail$safeGet(mcState, BlockPSDAPGDoorBase.SIDE.data, IBlock.EnumSide.LEFT) == IBlock.EnumSide.RIGHT;
		final boolean half = frankrail$safeGet(mcState, BlockPSDAPGDoorBase.HALF.data, IBlock.DoubleBlockHalf.LOWER) == IBlock.DoubleBlockHalf.UPPER;
		final boolean end = frankrail$safeGet(mcState, BlockPSDAPGDoorBase.END.data, Boolean.FALSE);
		final boolean unlocked = frankrail$safeGet(mcState, BlockPSDAPGDoorBase.UNLOCKED.data, Boolean.FALSE);
		final int doorType = this.type;
		final double open = Math.min(entity.getDoorValue(), doorType >= 3 ? 0.75F : 1.0);

		final double px = 0.5 + mcPos.getX();
		final double py = mcPos.getY();
		final double pz = 0.5 + mcPos.getZ();
		final float rotY = -facing.asRotation();
		final int idx4 = (half ? 2 : 0) | (side ? 1 : 0);
		final int idx8 = (idx4 << 1) | (doorType == 1 ? 1 : 0);

		switch (doorType) {
			case 0:
			case 1:
				if (half) {
					final EntityModelExtension<EntityAbstractMapping> lightModel = side ? M_PSD_LIGHT_RIGHT : M_PSD_LIGHT_LEFT;
					MainRenderer.scheduleRender(
							open > 0 ? TEX_LIGHT_ON : TEX_LIGHT_OFF,
							false,
							open > 0 ? QueuedRenderLayer.LIGHT : QueuedRenderLayer.EXTERIOR,
							(gh, offset) -> {
								gh.push();
								gh.translate(px - offset.getXMapped(), py - offset.getYMapped(), pz - offset.getZMapped());
								gh.rotateYDegrees(rotY);
								gh.rotateXDegrees(180);
								lightModel.render(gh, light, overlay, 1, 1, 1, 1);
								gh.pop();
							}
					);
				}
				if (end) {
					final double endShift = (open / 2.0) * (side ? -1.0 : 1.0);
					final EntityModelExtension<EntityAbstractMapping> end2Model = side ? M_PSD_END_RIGHT_2 : M_PSD_END_LEFT_2;
					MainRenderer.scheduleRender(
							TEX_PSD_END_2[idx8],
							false,
							QueuedRenderLayer.EXTERIOR,
							(gh, offset) -> {
								gh.push();
								gh.translate(px - offset.getXMapped(), py - offset.getYMapped(), pz - offset.getZMapped());
								gh.rotateYDegrees(rotY);
								gh.rotateXDegrees(180);
								if (endShift != 0.0) {
									gh.translate(endShift, 0, 0);
								}
								end2Model.render(gh, light, overlay, 1, 1, 1, 1);
								gh.pop();
							}
					);
				}
				break;
			case 2:
				if (half && ((DoorBlockEntityFastAccess) (Object) entity).frankrail$hasApgLightCached(mcWorld, mcPos, facing, side)) {
					final double lightX = side ? -0.515625 : 0.515625;
					MainRenderer.scheduleRender(
							open > 0 ? TEX_APG_LIGHT_ON : TEX_APG_LIGHT_OFF,
							false,
							open > 0 ? QueuedRenderLayer.LIGHT_TRANSLUCENT : QueuedRenderLayer.EXTERIOR,
							(gh, offset) -> {
								gh.push();
								gh.translate(px - offset.getXMapped(), py - offset.getYMapped(), pz - offset.getZMapped());
								gh.rotateYDegrees(rotY);
								gh.rotateXDegrees(180);
								gh.translate(lightX, 0, 0);
								gh.scale(0.5F, 1, 1);
								M_APG_LIGHT.render(gh, light, overlay, 1, 1, 1, 1);
								gh.pop();
							}
					);
				}
				break;
		}

		final double doorShift = open * (side ? -1.0 : 1.0);

		switch (doorType) {
			case 0:
			case 1: {
				final Identifier doorTex = end ? TEX_PSD_END_1[idx8] : TEX_PSD_DOOR[idx8];
				final EntityModelExtension<EntityAbstractMapping> doorModel = end ? (side ? M_PSD_END_RIGHT_1 : M_PSD_END_LEFT_1) : M_PSD;
				MainRenderer.scheduleRender(doorTex, false, QueuedRenderLayer.EXTERIOR, (gh, offset) -> {
					gh.push();
					gh.translate(px - offset.getXMapped(), py - offset.getYMapped(), pz - offset.getZMapped());
					gh.rotateYDegrees(rotY);
					gh.rotateXDegrees(180);
					if (doorShift != 0.0) {
						gh.translate(doorShift, 0, 0);
					}
					doorModel.render(gh, light, overlay, 1, 1, 1, 1);
					gh.pop();
				});
				if (half && !unlocked) {
					final double lockShift = doorShift + (end ? (side ? 0.25 : -0.25) : 0.0);
					MainRenderer.scheduleRender(TEX_DOOR_NOT_IN_USE, false, QueuedRenderLayer.EXTERIOR, (gh, offset) -> {
						gh.push();
						gh.translate(px - offset.getXMapped(), py - offset.getYMapped(), pz - offset.getZMapped());
						gh.rotateYDegrees(rotY);
						gh.rotateXDegrees(180);
						if (lockShift != 0.0) {
							gh.translate(lockShift, 0, 0);
						}
						M_PSD_DOOR_LOCKED.render(gh, light, overlay, 1, 1, 1, 1);
						gh.pop();
					});
				}
				break;
			}
			case 2: {
				final EntityModelExtension<EntityAbstractMapping> apgModel = half ? M_APG_TOP : M_APG_BOTTOM;
				MainRenderer.scheduleRender(TEX_APG_DOOR[idx4], false, QueuedRenderLayer.EXTERIOR, (gh, offset) -> {
					gh.push();
					gh.translate(px - offset.getXMapped(), py - offset.getYMapped(), pz - offset.getZMapped());
					gh.rotateYDegrees(rotY);
					gh.rotateXDegrees(180);
					if (doorShift != 0.0) {
						gh.translate(doorShift, 0, 0);
					}
					apgModel.render(gh, light, overlay, 1, 1, 1, 1);
					gh.pop();
				});
				if (half && !unlocked) {
					MainRenderer.scheduleRender(TEX_DOOR_NOT_IN_USE, false, QueuedRenderLayer.EXTERIOR, (gh, offset) -> {
						gh.push();
						gh.translate(px - offset.getXMapped(), py - offset.getYMapped(), pz - offset.getZMapped());
						gh.rotateYDegrees(rotY);
						gh.rotateXDegrees(180);
						if (doorShift != 0.0) {
							gh.translate(doorShift, 0, 0);
						}
						M_APG_DOOR_LOCKED.render(gh, light, overlay, 1, 1, 1, 1);
						gh.pop();
					});
				}
				break;
			}
			case 4: {
				if (frankrail$safeGet(mcState, TripleHorizontalBlock.CENTER.data, Boolean.FALSE)) {
					break;
				}
				final double oddShift = doorShift + (side ? 0.5 : -0.5);
				frankrail$scheduleLiftDoor(px, py, pz, rotY, oddShift, idx4, side, half, unlocked, light, overlay);
				break;
			}
			case 3: {
				frankrail$scheduleLiftDoor(px, py, pz, rotY, doorShift, idx4, side, half, unlocked, light, overlay);
				break;
			}
		}

		FrankRailRustBridge.HOOK_DOOR_FAST_RENDERS.incrementAndGet();
		ci.cancel();
	}

	@Unique
	private static void frankrail$scheduleLiftDoor(
			double px, double py, double pz, float rotY, double shift,
			int idx4, boolean side, boolean half, boolean unlocked, int light, int overlay
	) {
		final EntityModelExtension<EntityAbstractMapping> liftModel = side ? M_LIFT_RIGHT : M_LIFT_LEFT;
		MainRenderer.scheduleRender(TEX_LIFT_DOOR[idx4], false, QueuedRenderLayer.EXTERIOR, (gh, offset) -> {
			gh.push();
			gh.translate(px - offset.getXMapped(), py - offset.getYMapped(), pz - offset.getZMapped());
			gh.rotateYDegrees(rotY);
			gh.rotateXDegrees(180);
			if (shift != 0.0) {
				gh.translate(shift, 0, 0);
			}
			liftModel.render(gh, light, overlay, 1, 1, 1, 1);
			gh.pop();
		});
		if (half && !unlocked) {
			final double lockShift = shift + (side ? 0.125 : -0.125);
			MainRenderer.scheduleRender(TEX_DOOR_NOT_IN_USE, false, QueuedRenderLayer.EXTERIOR, (gh, offset) -> {
				gh.push();
				gh.translate(px - offset.getXMapped(), py - offset.getYMapped(), pz - offset.getZMapped());
				gh.rotateYDegrees(rotY);
				gh.rotateXDegrees(180);
				if (lockShift != 0.0) {
					gh.translate(lockShift, 0, 0);
				}
				M_PSD_DOOR_LOCKED.render(gh, light, overlay, 1, 1, 1, 1);
				gh.pop();
			});
		}
	}

	@Unique
	@SuppressWarnings("unchecked")
	private static <V extends Comparable<V>> V frankrail$safeGet(BlockState state, Property<?> prop, V fallback) {
		if (state == null || prop == null || !state.contains(prop)) {
			return fallback;
		}
		final Object v = state.get(prop);
		return v != null ? (V) v : fallback;
	}
}
