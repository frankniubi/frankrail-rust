package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientRenderFrustum;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.LiftModelCache;
import org.mtr.core.data.Lift;
import org.mtr.core.data.LiftFloor;
import org.mtr.core.data.Position;
import org.mtr.core.tool.Vector;
import org.mtr.libraries.com.logisticscraft.occlusionculling.OcclusionCullingInstance;
import org.mtr.libraries.com.logisticscraft.occlusionculling.util.Vec3d;
import org.mtr.libraries.it.unimi.dsi.fastutil.ints.IntObjectImmutablePair;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectBooleanImmutablePair;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectObjectImmutablePair;
import org.mtr.mapping.holder.Box;
import org.mtr.mapping.holder.ClientPlayerEntity;
import org.mtr.mapping.holder.ClientWorld;
import org.mtr.mapping.holder.MinecraftClient;
import org.mtr.mapping.holder.Vector3d;
import org.mtr.mapping.holder.World;
import org.mtr.mapping.mapper.GraphicsHolder;
import org.mtr.mapping.mapper.OptimizedRenderer;
import org.mtr.mod.Items;
import org.mtr.mod.client.MinecraftClientData;
import org.mtr.mod.client.VehicleRidingMovement;
import org.mtr.mod.data.IGui;
import org.mtr.mod.item.ItemLiftRefresher;
import org.mtr.mod.model.ModelLift1;
import org.mtr.mod.model.ModelSmallCube;
import org.mtr.mod.render.MainRenderer;
import org.mtr.mod.render.PositionAndRotation;
import org.mtr.mod.render.QueuedRenderLayer;
import org.mtr.mod.render.RenderLifts;
import org.mtr.mod.render.RenderVehicleHelper;
import org.mtr.mod.render.RenderVehicles;
import org.mtr.mod.render.StoredMatrixTransformations;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

import java.util.function.Function;

/**
 * Eliminates per-frame {@code new ModelLift1(...)} allocation &amp; baking ({@code 11.7%} of steady-state
 * {@code shuyuan_fly} Render thread) via {@link LiftModelCache} and adds conservative camera-frustum culling
 * for off-screen lift cabins while preserving riding physics, door states, and lift-refresher overlays (P1).
 */
@Mixin(value = RenderLifts.class, remap = false)
public abstract class RenderLiftsMixin {

	@Shadow @Final private static ModelSmallCube MODEL_SMALL_CUBE;

	@Shadow
	private static PositionAndRotation getLiftPositionAndRotation(ClientWorld clientWorld, Lift lift) {
		throw new AssertionError();
	}

	@Inject(method = "render(JLorg/mtr/mapping/holder/Vector3d;)V", at = @At("HEAD"), cancellable = true)
	private static void frankrail$renderLiftsCachedAndCulled(long millisElapsed, Vector3d cameraShakeOffset, CallbackInfo ci) {
		if (!FrankRailRustBridge.isLiftModelCacheEnabled()) {
			return;
		}
		final MinecraftClient minecraftClient = MinecraftClient.getInstance();
		final ClientWorld clientWorld = minecraftClient.getWorldMapped();
		final ClientPlayerEntity clientPlayerEntity = minecraftClient.getPlayerMapped();
		if (clientWorld == null || clientPlayerEntity == null) {
			ci.cancel();
			return;
		}

		final ObjectArrayList<Function<OcclusionCullingInstance, Runnable>> cullingTasks = new ObjectArrayList<>();
		final Vector3d cameraPosition = minecraftClient.getGameRendererMapped().getCamera().getPos();
		final double camX = cameraPosition.getXMapped();
		final double camY = cameraPosition.getYMapped();
		final double camZ = cameraPosition.getZMapped();
		final Vec3d camera = new Vec3d(camX, camY, camZ);

		final boolean canRide = !clientPlayerEntity.isSpectator();
		final boolean isHoldingRefresher = clientPlayerEntity.isHolding(Items.LIFT_REFRESHER.get());
		final boolean renderingShadows = OptimizedRenderer.renderingShadows();

		for (final MinecraftClientData.LiftWrapper liftWrapper : MinecraftClientData.getInstance().liftWrapperList.values()) {
			final Lift lift = liftWrapper.getLift();

			if (isHoldingRefresher) {
				final LiftFloor[] previousLiftFloor = {null};
				lift.iterateFloors(liftFloor -> {
					final Position position = liftFloor.getPosition();
					final StoredMatrixTransformations smt = new StoredMatrixTransformations(position.getX(), position.getY(), position.getZ());
					MODEL_SMALL_CUBE.render(smt, GraphicsHolder.getDefaultLight());

					if (previousLiftFloor[0] != null) {
						final Position position1 = liftFloor.getPosition();
						final Position position2 = previousLiftFloor[0].getPosition();
						MainRenderer.scheduleRender(QueuedRenderLayer.LINES, (graphicsHolder, offset) -> {
							final ObjectArrayList<Vector> trackPositions = ItemLiftRefresher.findPath(new World(clientWorld.data), position1, position2);
							for (int i = 1; i < trackPositions.size(); i++) {
								graphicsHolder.drawLineInWorld(
										(float) (trackPositions.get(i - 1).x - offset.getXMapped() + 0.5),
										(float) (trackPositions.get(i - 1).y - offset.getYMapped() + 0.5),
										(float) (trackPositions.get(i - 1).z - offset.getZMapped() + 0.5),
										(float) (trackPositions.get(i).x - offset.getXMapped() + 0.5),
										(float) (trackPositions.get(i).y - offset.getYMapped() + 0.5),
										(float) (trackPositions.get(i).z - offset.getZMapped() + 0.5),
										IGui.ARGB_WHITE
								);
							}
						});
					}
					previousLiftFloor[0] = liftFloor;
				});
			}

			final PositionAndRotation absolutePositionAndRotation = getLiftPositionAndRotation(clientWorld, lift);
			final double longestDimension = Math.max(lift.getHeight(), Math.max(lift.getWidth(), lift.getDepth()));
			final double px = absolutePositionAndRotation.position.x;
			final double py = absolutePositionAndRotation.position.y;
			final double pz = absolutePositionAndRotation.position.z;
			final double frustumPad = longestDimension + 2.0;
			final boolean inFrustum = ClientRenderFrustum.isBoxVisible(
					px - frustumPad, py - frustumPad, pz - frustumPad,
					px + frustumPad, py + frustumPad, pz + frustumPad
			);

			if (inFrustum) {
				cullingTasks.add(occlusionCullingInstance -> {
					final boolean shouldRender = occlusionCullingInstance.isAABBVisible(
							new Vec3d(px - longestDimension, py - longestDimension, pz - longestDimension),
							new Vec3d(px + longestDimension, py + longestDimension, pz + longestDimension),
							camera
					);
					return () -> liftWrapper.shouldRender = shouldRender;
				});
			}

			final IntObjectImmutablePair<ObjectObjectImmutablePair<Vector3d, Double>> ridingVehicleCarNumberAndOffset =
					VehicleRidingMovement.getRidingVehicleCarNumberAndOffset(lift.getId());
			final boolean isRiding = ridingVehicleCarNumberAndOffset != null;

			if (!inFrustum && !isRiding) {
				final double dx = px - camX;
				final double dy = py - camY;
				final double dz = pz - camZ;
				final double distSq = dx * dx + dy * dy + dz * dz;
				// Far & outside frustum: skip cabin model, displays, and door probes completely
				if (distSq > 24.0 * 24.0) {
					FrankRailRustBridge.HOOK_LIFT_FRUSTUM_CULLED.incrementAndGet();
					continue;
				}
				// Nearby off-screen lift: still keep door-open checks & riding entry responsive
				if (liftWrapper.shouldRender && lift.hasCoolDown()) {
					final double halfDepth = lift.getDepth() / 2.0;
					final Box doorway1 = new Box(-0.75, 0, -halfDepth + 0.25, 0.75, 0, -halfDepth);
					final double doorVal = Math.min(lift.getDoorValue(), 0.75F);
					final boolean d1 = RenderVehicleHelper.canOpenDoors(doorway1, absolutePositionAndRotation, doorVal);
					final Box doorway2 = new Box(-0.75, 0, halfDepth - 0.25, 0.75, 0, halfDepth);
					final boolean d2 = lift.getIsDoubleSided() && RenderVehicleHelper.canOpenDoors(doorway2, absolutePositionAndRotation, doorVal);
					if (canRide && (d1 || d2)) {
						final ObjectArrayList<Box> openDoorways = new ObjectArrayList<>(2);
						if (d1) openDoorways.add(doorway1);
						if (d2) openDoorways.add(doorway2);
						final Vector3d playerPosition = absolutePositionAndRotation.transformBackwards(
								clientPlayerEntity.getPos(), Vector3d::rotateX, Vector3d::rotateY, Vector3d::add
						);
						VehicleRidingMovement.startRiding(
								openDoorways, 0, 0, lift.getId(), 0,
								playerPosition.getXMapped(), playerPosition.getYMapped(), playerPosition.getZMapped(),
								absolutePositionAndRotation.yaw
						);
					}
				}
				FrankRailRustBridge.HOOK_LIFT_FRUSTUM_CULLED.incrementAndGet();
				continue;
			}

			if (liftWrapper.shouldRender || isRiding) {
				final PositionAndRotation ridingCarPositionAndRotation;
				final Vector3d offsetVector;
				final Double offsetRotation;
				if (ridingVehicleCarNumberAndOffset == null) {
					ridingCarPositionAndRotation = null;
					offsetVector = null;
					offsetRotation = null;
				} else {
					ridingCarPositionAndRotation = absolutePositionAndRotation;
					offsetVector = ridingVehicleCarNumberAndOffset.right().left();
					offsetRotation = ridingVehicleCarNumberAndOffset.right().right();
				}

				final PositionAndRotation renderingPositionAndRotation = RenderVehicles.getRenderPositionAndRotation(
						offsetVector, offsetRotation, ridingCarPositionAndRotation, absolutePositionAndRotation, cameraShakeOffset
				);

				final ObjectArrayList<ObjectBooleanImmutablePair<Box>> floorsAndDoorways = new ObjectArrayList<>();
				final ObjectArrayList<Box> openDoorways = new ObjectArrayList<>();

				final double halfDepth = lift.getDepth() / 2.0;
				final Box doorway1 = new Box(-0.75, 0, -halfDepth + 0.25, 0.75, 0, -halfDepth);
				final Box doorway2 = new Box(-0.75, 0, halfDepth - 0.25, 0.75, 0, halfDepth);
				final boolean doorway1Open;
				final boolean doorway2Open;
				if (lift.hasCoolDown()) {
					final double doorVal = Math.min(lift.getDoorValue(), 0.75F);
					doorway1Open = RenderVehicleHelper.canOpenDoors(doorway1, absolutePositionAndRotation, doorVal);
					doorway2Open = lift.getIsDoubleSided() && RenderVehicleHelper.canOpenDoors(doorway2, absolutePositionAndRotation, doorVal);
					if (doorway1Open) openDoorways.add(doorway1);
					if (doorway2Open) openDoorways.add(doorway2);
				} else {
					doorway1Open = false;
					doorway2Open = false;
				}

				if (canRide) {
					final Vector3d playerPosition = absolutePositionAndRotation.transformBackwards(
							clientPlayerEntity.getPos(), Vector3d::rotateX, Vector3d::rotateY, Vector3d::add
					);
					VehicleRidingMovement.startRiding(
							openDoorways, 0, 0, lift.getId(), 0,
							playerPosition.getXMapped(), playerPosition.getYMapped(), playerPosition.getZMapped(),
							absolutePositionAndRotation.yaw
					);

					final Box floor = new Box(
							-lift.getWidth() / 2.0 + 0.25, 0, -halfDepth + 0.25,
							lift.getWidth() / 2.0 - 0.25, 0, halfDepth - 0.25
					);
					floorsAndDoorways.add(new ObjectBooleanImmutablePair<>(floor, true));
					RenderVehicleHelper.renderFloorOrDoorway(floor, IGui.ARGB_WHITE, playerPosition, renderingPositionAndRotation, offsetVector == null);

					for (int d = 0; d < openDoorways.size(); d++) {
						final Box doorway = openDoorways.get(d);
						floorsAndDoorways.add(new ObjectBooleanImmutablePair<>(doorway, false));
						RenderVehicleHelper.renderFloorOrDoorway(doorway, 0xFFFF0000, playerPosition, renderingPositionAndRotation, offsetVector == null);
					}
				}

				// Render the lift using cached ModelLift1 (zero per-frame model rebuild!)
				final StoredMatrixTransformations storedMatrixTransformations =
						RenderVehicles.getStoredMatrixTransformations(offsetVector == null, renderingPositionAndRotation, 0);
				final ModelLift1 cachedModel = LiftModelCache.getOrCreate(
						(int) Math.round(lift.getHeight() * 2.0),
						(int) Math.round(lift.getWidth()),
						(int) Math.round(lift.getDepth()),
						lift.getIsDoubleSided()
				);
				cachedModel.render(
						storedMatrixTransformations,
						null,
						RenderLifts.getLiftResource(lift.getStyle()).getTexture(),
						absolutePositionAndRotation.light,
						doorway1Open ? lift.getDoorValue() / 0.75F : 0,
						doorway2Open ? lift.getDoorValue() / 0.75F : 0,
						false,
						0, 1, true, true, false, true, false
				);

				// Render the floor display inside the lift
				final World wrappedWorld = new World(clientWorld.data);
				final int sides = lift.getIsDoubleSided() ? 2 : 1;
				for (int i = 0; i < sides; i++) {
					final boolean shouldRotate = i == 0;
					final StoredMatrixTransformations smtNew = storedMatrixTransformations.copy();
					smtNew.add(graphicsHolder -> {
						if (shouldRotate) {
							graphicsHolder.rotateYDegrees(180);
						}
						graphicsHolder.translate(0.875F, -1.5, halfDepth - 0.25 - IGui.SMALL_OFFSET);
					});
					RenderLifts.renderLiftDisplay(smtNew, wrappedWorld, lift, 0.1875F, 0.3125F);
				}

				if (canRide) {
					VehicleRidingMovement.movePlayer(
							millisElapsed, lift.getId(), 0,
							floorsAndDoorways,
							null, null, null,
							absolutePositionAndRotation
					);
				}
			}
		}

		if (!renderingShadows && !cullingTasks.isEmpty()) {
			MainRenderer.WORKER_THREAD.scheduleLifts(occlusionCullingInstance -> {
				final ObjectArrayList<Runnable> tasks = new ObjectArrayList<>(cullingTasks.size());
				for (int i = 0, n = cullingTasks.size(); i < n; i++) {
					tasks.add(cullingTasks.get(i).apply(occlusionCullingInstance));
				}
				minecraftClient.execute(() -> {
					for (int i = 0, n = tasks.size(); i < n; i++) {
						tasks.get(i).run();
					}
				});
			});
		}

		ci.cancel();
	}
}
