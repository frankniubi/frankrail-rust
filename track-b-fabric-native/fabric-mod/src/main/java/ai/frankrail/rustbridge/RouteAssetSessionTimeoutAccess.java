package ai.frankrail.rustbridge;

/**
 * Accessor bridge implemented on MTR's {@code ClientRouteAssetSession} to recover gracefully when a valid
 * server {@code PacketRouteAssetManifest} arrives after a client join stall.
 */
public interface RouteAssetSessionTimeoutAccess {
	boolean frankrail$reopenNegotiationForLateManifest(long expectedGeneration);
}
