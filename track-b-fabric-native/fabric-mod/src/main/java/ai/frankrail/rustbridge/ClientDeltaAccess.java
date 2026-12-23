package ai.frankrail.rustbridge;

import org.mtr.core.data.Rail;

/**
 * Implemented by {@code ClientMixin} on {@code org.mtr.core.data.Client} to consume
 * Rust's O(1) visibility-delta events ({@code ADDED / DIRTY / REMOVED}) from
 * {@code NativeBridge.nativeServerFilterClientsDelta}, eliminating 99%+ of per-tick
 * unchanged-rail calls into {@code Client.update(Rail, boolean)}.
 */
public interface ClientDeltaAccess {

	long frankrail$getStableClientId();

	void frankrail$beginDeltaTick();

	void frankrail$onRailDeltaUpdate(Rail rail);

	void frankrail$onRailDeltaRemoved();
}
