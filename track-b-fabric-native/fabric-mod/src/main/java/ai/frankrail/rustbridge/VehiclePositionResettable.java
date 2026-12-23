package ai.frankrail.rustbridge;

import org.mtr.core.data.Position;

/**
 * Implemented by {@code VehiclePositionMixin} to allow zero-allocation pooling, recycling,
 * and one-time startup migration into {@link FastVehiclePosTable} across {@code Simulator.tick} cycles.
 */
public interface VehiclePositionResettable {
	void frankrail$reset();
	void frankrail$copyTo(FastVehiclePosTable table, Position p1, Position p2);
}
