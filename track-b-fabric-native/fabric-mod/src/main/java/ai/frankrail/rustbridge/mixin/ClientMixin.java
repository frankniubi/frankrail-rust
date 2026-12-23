package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientDeltaAccess;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.core.data.Client;
import org.mtr.core.data.Lift;
import org.mtr.core.data.Rail;
import org.mtr.core.operation.PlayerPresentResponse;
import org.mtr.core.operation.VehicleLiftResponse;
import org.mtr.core.operation.VehicleUpdate;
import org.mtr.core.serializer.SerializedDataBase;
import org.mtr.core.servlet.OperationProcessor;
import org.mtr.core.simulation.Simulator;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.Long2ObjectAVLTreeMap;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.LongAVLTreeSet;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.Object2ObjectOpenHashMap;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectOpenHashSet;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.Consumer;

/**
 * Optimizes {@link Client#update(Rail, boolean)} and {@link Client#sendUpdates(Simulator)} (~35.1% of MTR Simulator Thread!):
 * <ol>
 *   <li><b>Rust 0.2.0 Visibility-Delta Path</b> ({@link ClientDeltaAccess}): consumes only {@code ADDED / DIRTY / REMOVED}
 *       events from {@code NativeBridge.nativeServerFilterClientsDelta} — zero calls for unchanged visible rails!</li>
 *   <li><b>O(1) Hash + Pointer-Swap Fallback Path</b>: replaces O(log N) {@code ObjectAVLTreeSet<String>} 54-char hex-ID
 *       tree walks with {@link ObjectOpenHashSet} + pointer-swap when delta mode is not active.</li>
 * </ol>
 */
@Mixin(value = Client.class, remap = false)
public abstract class ClientMixin implements ClientDeltaAccess {

	@Unique private static final AtomicLong NEXT_CLIENT_ID = new AtomicLong(1L);

	@Shadow @Final public UUID uuid;
	@Shadow @Final private LongAVLTreeSet existingVehicleIds;
	@Shadow @Final private LongAVLTreeSet keepVehicleIds;
	@Shadow @Final private Long2ObjectAVLTreeMap<VehicleUpdate> vehicleUpdates;
	@Shadow @Final private LongAVLTreeSet existingLiftIds;
	@Shadow @Final private LongAVLTreeSet keepLiftIds;
	@Shadow @Final private Long2ObjectAVLTreeMap<Lift> liftUpdates;

	@Shadow
	private static <T, U extends SerializedDataBase> boolean process(
			Map<T, U> dataUpdates,
			Set<T> existingIds,
			Set<T> keepIds,
			Consumer<U> addDataToUpdate,
			Consumer<T> addDataToKeep
	) {
		throw new AssertionError();
	}

	@Unique private long frankrail$stableClientId = 0L;
	@Unique private boolean frankrail$deltaMode = false;
	@Unique private boolean frankrail$deltaRemovedAny = false;
	@Unique private ObjectOpenHashSet<String> frankrail$existingRails = new ObjectOpenHashSet<>(512);
	@Unique private ObjectOpenHashSet<String> frankrail$keepRails = new ObjectOpenHashSet<>(512);
	@Unique private final Object2ObjectOpenHashMap<String, Rail> frankrail$signalUpdates = new Object2ObjectOpenHashMap<>(64);

	@Override
	public long frankrail$getStableClientId() {
		long id = frankrail$stableClientId;
		if (id == 0L) {
			id = NEXT_CLIENT_ID.getAndIncrement();
			frankrail$stableClientId = id;
		}
		return id;
	}

	@Override
	public void frankrail$beginDeltaTick() {
		frankrail$deltaMode = true;
		frankrail$deltaRemovedAny = false;
	}

	@Override
	public void frankrail$onRailDeltaUpdate(Rail rail) {
		frankrail$signalUpdates.put(rail.getHexId(), rail);
		FrankRailRustBridge.HOOK_CLIENT_RAIL_UPDATES.incrementAndGet();
	}

	@Override
	public void frankrail$onRailDeltaRemoved() {
		frankrail$deltaRemovedAny = true;
		FrankRailRustBridge.HOOK_CLIENT_RAIL_UPDATES.incrementAndGet();
	}

	@Inject(method = "update(Lorg/mtr/core/data/Rail;Z)V", at = @At("HEAD"), cancellable = true)
	private void frankrail$updateRailFast(Rail rail, boolean needsUpdate, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		frankrail$deltaMode = false;
		final String railId = rail.getHexId();
		if (needsUpdate || !frankrail$existingRails.contains(railId)) {
			frankrail$signalUpdates.put(railId, rail);
			frankrail$keepRails.remove(railId);
		} else if (frankrail$signalUpdates.isEmpty() || !frankrail$signalUpdates.containsKey(railId)) {
			frankrail$keepRails.add(railId);
		}
		FrankRailRustBridge.HOOK_CLIENT_RAIL_UPDATES.incrementAndGet();
		ci.cancel();
	}

	@Inject(method = "sendUpdates(Lorg/mtr/core/simulation/Simulator;)V", at = @At("HEAD"), cancellable = true)
	private void frankrail$sendUpdatesFast(Simulator simulator, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}

		final boolean isDelta = frankrail$deltaMode;
		final boolean railUpdatesEmpty = frankrail$signalUpdates.isEmpty();
		final boolean hasUpdate3;
		if (isDelta) {
			hasUpdate3 = !railUpdatesEmpty || frankrail$deltaRemovedAny;
			frankrail$deltaMode = false;
			frankrail$deltaRemovedAny = false;
		} else {
			hasUpdate3 = !railUpdatesEmpty || frankrail$keepRails.size() != frankrail$existingRails.size();
		}

		// Ultra-fast empty-tick skip: if no vehicles/lifts/rails changed or left, avoid allocating VehicleLiftResponse
		if (!hasUpdate3
				&& vehicleUpdates.isEmpty() && existingVehicleIds.isEmpty() && keepVehicleIds.isEmpty()
				&& liftUpdates.isEmpty() && existingLiftIds.isEmpty() && keepLiftIds.isEmpty()) {
			if (!isDelta) {
				final ObjectOpenHashSet<String> oldExisting = frankrail$existingRails;
				frankrail$existingRails = frankrail$keepRails;
				frankrail$keepRails = oldExisting;
				frankrail$keepRails.clear();
			}
			ci.cancel();
			return;
		}

		final VehicleLiftResponse response = new VehicleLiftResponse(uuid, simulator);
		final boolean hasUpdate1 = process(vehicleUpdates, existingVehicleIds, keepVehicleIds, response::addVehicleToUpdate, response::addVehicleToKeep);
		final boolean hasUpdate2 = process(liftUpdates, existingLiftIds, keepLiftIds, response::addLiftToUpdate, response::addLiftToKeep);

		if (isDelta) {
			if (!railUpdatesEmpty) {
				for (final Rail rail : frankrail$signalUpdates.values()) {
					response.addSignalBlockUpdate(rail);
				}
				frankrail$signalUpdates.clear();
			}
		} else {
			final ObjectOpenHashSet<String> oldExisting = frankrail$existingRails;
			frankrail$existingRails = frankrail$keepRails;
			frankrail$keepRails = oldExisting;
			frankrail$keepRails.clear();

			if (!railUpdatesEmpty) {
				for (final Rail rail : frankrail$signalUpdates.values()) {
					response.addSignalBlockUpdate(rail);
				}
				frankrail$existingRails.addAll(frankrail$signalUpdates.keySet());
				frankrail$signalUpdates.clear();
			}
		}

		if (hasUpdate1 || hasUpdate2 || hasUpdate3) {
			simulator.sendMessageS2C(
					OperationProcessor.VEHICLES_LIFTS,
					response,
					playerPresentResponse -> playerPresentResponse.verify(simulator, uuid),
					PlayerPresentResponse.class
			);
		}
		ci.cancel();
	}
}
