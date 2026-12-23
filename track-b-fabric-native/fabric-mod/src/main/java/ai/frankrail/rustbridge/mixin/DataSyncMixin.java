package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.DataSpatialIndex;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.ServerSimBridge;
import org.mtr.core.data.AreaBase;
import org.mtr.core.data.Data;
import org.mtr.core.data.SavedRailBase;
import org.mtr.core.data.Station;
import org.mtr.core.simulation.Simulator;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArraySet;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Hooks {@link Data#sync()} to:
 * <ol>
 *   <li>Replace O(N^2) {@code mapAreasAndSavedRails} and O(N^2) {@code stations × stations} intersection
 *       discovery with exact-parity 2D XZ spatial grids (P7, eliminates cold-teleport sync stalls).</li>
 *   <li>Mark the server native SoA rail snapshot dirty whenever {@link Simulator#sync()} runs (0.2.0).</li>
 * </ol>
 */
@Mixin(value = Data.class, remap = false)
public abstract class DataSyncMixin {

	@Shadow @Final public ObjectArraySet<Station> stations;

	@Unique private DataSpatialIndex.StationGrid frankrail$syncStationGrid;

	@Inject(method = "mapAreasAndSavedRails", at = @At("HEAD"), cancellable = true)
	private static <U extends SavedRailBase<U, V>, V extends AreaBase<V, U>> void frankrail$mapAreasAndSavedRailsSpatial(
			ObjectArraySet<U> savedRails,
			ObjectArraySet<V> areas,
			CallbackInfo ci
	) {
		if (!FrankRailRustBridge.isDataSpatialSyncEnabled() || areas.size() < 8) {
			return;
		}
		DataSpatialIndex.mapAreasAndSavedRailsFast(savedRails, areas);
		ci.cancel();
	}

	@Inject(method = "sync", at = @At("HEAD"))
	private void frankrail$onDataSyncHead(CallbackInfo ci) {
		if (FrankRailRustBridge.isDataSpatialSyncEnabled() && this.stations != null && this.stations.size() >= 16) {
			this.frankrail$syncStationGrid = new DataSpatialIndex.StationGrid(this.stations);
		} else {
			this.frankrail$syncStationGrid = null;
		}
	}

	@Inject(method = "lambda$sync$11", at = @At("HEAD"), cancellable = true, require = 0)
	private void frankrail$populateConnectedStationsSpatial(Station station, CallbackInfo ci) {
		final DataSpatialIndex.StationGrid grid = this.frankrail$syncStationGrid;
		if (grid != null) {
			grid.populateConnectedStations(station);
			ci.cancel();
		}
	}

	@Inject(method = "sync", at = @At("TAIL"))
	private void frankrail$onDataSync(CallbackInfo ci) {
		this.frankrail$syncStationGrid = null;
		if ((Object) this instanceof Simulator sim) {
			ServerSimBridge.markRailsDirty(sim);
		}
	}
}
