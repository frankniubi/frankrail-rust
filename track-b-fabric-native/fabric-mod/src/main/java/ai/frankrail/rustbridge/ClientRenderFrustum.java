package ai.frankrail.rustbridge;

import ai.frankrail.rustbridge.mixin.FrustumInvoker;
import net.minecraft.client.render.Frustum;
import org.mtr.mapping.mapper.OptimizedRenderer;

/**
 * Holds the active camera {@link Frustum} and camera world coordinates captured from
 * {@code WorldRenderer.setupFrustum} for the current frame and provides zero-allocation conservative
 * AABB visibility and distance queries.
 * Automatically disables culling during shadow passes or outside world rendering (GUI/items).
 */
public final class ClientRenderFrustum {

	private static Frustum activeFrustum;
	private static volatile double camX;
	private static volatile double camY;
	private static volatile double camZ;
	private static volatile boolean hasCamPos;

	private ClientRenderFrustum() {
	}

	public static void setActiveFrustum(Frustum frustum) {
		activeFrustum = frustum;
	}

	public static void setCameraPos(double x, double y, double z) {
		camX = x;
		camY = y;
		camZ = z;
		hasCamPos = true;
	}

	public static void clearActiveFrustum() {
		activeFrustum = null;
	}

	public static boolean hasCameraPos() {
		return hasCamPos;
	}

	public static double getCameraX() {
		return camX;
	}

	public static double getCameraY() {
		return camY;
	}

	public static double getCameraZ() {
		return camZ;
	}

	public static double distanceSqToCamera(double x, double y, double z) {
		final double dx = x - camX;
		final double dy = y - camY;
		final double dz = z - camZ;
		return dx * dx + dy * dy + dz * dz;
	}

	/**
	 * Returns {@code true} if the given world-space AABB may be visible in the current camera frustum,
	 * or if frustum culling is unavailable / disabled (shadow pass, null frustum, or A/B baseline).
	 */
	public static boolean isBoxVisible(double minX, double minY, double minZ, double maxX, double maxY, double maxZ) {
		final Frustum f = activeFrustum;
		if (f == null || !FrankRailRustBridge.isEnabled() || OptimizedRenderer.renderingShadows()) {
			return true;
		}
		return ((FrustumInvoker) f).frankrail$isVisible(minX, minY, minZ, maxX, maxY, maxZ);
	}
}
