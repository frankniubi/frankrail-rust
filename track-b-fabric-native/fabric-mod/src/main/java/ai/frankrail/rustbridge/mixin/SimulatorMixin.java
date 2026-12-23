package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.ServerSimBridge;
import org.mtr.core.Main;
import org.mtr.core.data.Client;
import org.mtr.core.data.Data;
import org.mtr.core.data.Depot;
import org.mtr.core.data.Lift;
import org.mtr.core.data.Position;
import org.mtr.core.data.Siding;
import org.mtr.core.data.VehiclePosition;
import org.mtr.core.directions.DirectionsFinder;
import org.mtr.core.servlet.MessageQueue;
import org.mtr.core.servlet.OperationProcessor;
import org.mtr.core.servlet.QueueObject;
import org.mtr.core.simulation.Simulator;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.Object2ObjectAVLTreeMap;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArraySet;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectImmutableList;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Hooks MTR's server {@link Simulator#tick(long)} via safe {@code @Inject} (no {@code @Overwrite}):
 * - In baseline mode ({@code -Dfrankrail.rust=false}): times vanilla MTR ticks unmodified.
 * - In Rust mode ({@code -Dfrankrail.rust=true}): delegates the O(12k+ rails) client proximity scan
 *   to Rust native SoA AABB filter + O(dirty) signal-block state swap.
 */
@Mixin(value = Simulator.class, remap = false)
public abstract class SimulatorMixin extends Data {

	@Shadow private long lastMillis;
	@Shadow private boolean autoSave;
	@Shadow @Final public ObjectArraySet<Client> clients;
	@Shadow @Final public DirectionsFinder directionsFinder;
	@Shadow @Final private MessageQueue<Runnable> queuedRuns;
	@Shadow @Final private ObjectImmutableList<ObjectArrayList<Object2ObjectAVLTreeMap<Position, Object2ObjectAVLTreeMap<Position, VehiclePosition>>>> vehiclePositions;
	@Shadow @Final private MessageQueue<QueueObject> messageQueueC2S;

	@Shadow
	protected abstract void save(boolean useReducedHash);

	@Unique
	private long frankrail$vanillaTickStartNanos = 0L;

	@Inject(method = "tick(J)V", at = @At("HEAD"), cancellable = true)
	private void frankrail$onTickHead(long millisElapsed, CallbackInfo ci) {
		final long t0 = System.nanoTime();
		if (!FrankRailRustBridge.isRustActive()) {
			frankrail$vanillaTickStartNanos = t0;
			return;
		}

		lastMillis = getCurrentMillis();
		setCurrentMillis(lastMillis + millisElapsed);

		final Simulator self = (Simulator) (Object) this;
		final ServerSimBridge.SimContext ctx = ServerSimBridge.getOrCreate(self);
		ServerSimBridge.enter(ctx);
		try {
			// 1. Rotate vehiclePositions in-place (O(1) epoch-stamped FastVehiclePosTable when simFastV3 enabled!)
			if (FrankRailRustBridge.isSimFastV3Enabled() && !FrankRailRustBridge.hasMtrServerAccel()) {
				ServerSimBridge.prepareFastPosForTick(ctx, vehiclePositions);
			} else {
				ctx.fastPosActive = false;
				for (int i = 0, n = vehiclePositions.size(); i < n; i++) {
					final ObjectArrayList<Object2ObjectAVLTreeMap<Position, Object2ObjectAVLTreeMap<Position, VehiclePosition>>> list = vehiclePositions.get(i);
					if (!list.isEmpty()) {
						final Object2ObjectAVLTreeMap<Position, Object2ObjectAVLTreeMap<Position, VehiclePosition>> recycled = list.remove(0);
						ServerSimBridge.recycleOuterMap(recycled, ctx);
						list.add(recycled);
					} else {
						list.add(new Object2ObjectAVLTreeMap<>());
					}
				}
			}

			// 2 & 3. Native Rust SoA client-proximity rail filter + O(dirty) rail tick1/tick2
			ServerSimBridge.runNativeRailPhase(ctx, rails, clients, millisElapsed);

			// 4. Depots
			for (final Depot depot : depots) {
				depot.tick();
			}

			// 5. Sidings tick & cleanup
			if (sidings.removeIf(Siding::tick)) {
				sync();
			}

			// 6. Simulate trains
			for (final Siding siding : sidings) {
				siding.simulateTrain(millisElapsed, vehiclePositions.get(siding.getTransportModeOrdinal()));
			}

			// 7. Client updates
			if (!clients.isEmpty()) {
				for (final Client client : clients) {
					client.sendUpdates(self);
				}
			}

			// 8. Autosave
			if (autoSave) {
				save(true);
				autoSave = false;
			}

			// 9. Lifts
			for (final Lift lift : lifts) {
				lift.tick(millisElapsed);
			}

			// 10. Queued runs, directions, C2S messages
			queuedRuns.process(Runnable::run);
			directionsFinder.tick();
			messageQueueC2S.process(queueObject -> queueObject.runCallback(OperationProcessor.process(queueObject.key, queueObject.data, self)));
		} catch (Throwable e) {
			Main.LOGGER.fatal("[frankrail-rust-bridge] Error during native Simulator.tick", e);
		} finally {
			ServerSimBridge.exit();
			ServerSimBridge.recordSimTickMicros((System.nanoTime() - t0) / 1e3);
		}
		ci.cancel();
	}

	@Inject(method = "tick(J)V", at = @At("RETURN"))
	private void frankrail$onTickReturn(long millisElapsed, CallbackInfo ci) {
		if (!FrankRailRustBridge.isRustActive() && frankrail$vanillaTickStartNanos != 0L) {
			ServerSimBridge.recordSimTickMicros((System.nanoTime() - frankrail$vanillaTickStartNanos) / 1e3);
			frankrail$vanillaTickStartNanos = 0L;
		}
	}

	@Inject(method = "stop", at = @At("TAIL"))
	private void frankrail$onStop(CallbackInfo ci) {
		ServerSimBridge.destroy((Simulator) (Object) this);
	}
}
