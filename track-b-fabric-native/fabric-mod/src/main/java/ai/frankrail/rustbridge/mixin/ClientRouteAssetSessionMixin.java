package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.RouteAssetSessionTimeoutAccess;
import org.mtr.mod.client.asset.ClientRouteAssetSession;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Extends MTR's hardcoded 1.5 s server route-texture negotiation deadline to 15 s (configurable via
 * {@code -Dfrankrail.routeAssetHelloTimeoutMs}) so initial VulkanMod / OpenGL world-join chunk setup and
 * relayed connections do not falsely fall back to local rendering before the server responds.
 */
@Mixin(value = ClientRouteAssetSession.class, remap = false)
public abstract class ClientRouteAssetSessionMixin implements RouteAssetSessionTimeoutAccess {

	@Unique
	private static final long FRANKRAIL_HELLO_TIMEOUT_MS = parseHelloTimeoutMs();

	@Unique
	private static long parseHelloTimeoutMs() {
		try {
			final long v = Long.parseLong(System.getProperty("frankrail.routeAssetHelloTimeoutMs", "15000"));
			return Math.max(1_500L, Math.min(120_000L, v));
		} catch (Exception ignored) {
			return 15_000L;
		}
	}

	@Shadow private ClientRouteAssetSession.State state;
	@Shadow private long responseDeadlineMillis;
	@Shadow private boolean responseDeadlineActive;

	@Shadow public abstract boolean isCurrent(long expectedGeneration);

	@Inject(method = "markHelloSent(JJ)Z", at = @At("RETURN"))
	private void frankrail$extendNegotiationDeadline(long expectedGeneration, long nowMillis, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isEnabled() || !Boolean.TRUE.equals(cir.getReturnValue())) {
			return;
		}
		responseDeadlineMillis = nowMillis > Long.MAX_VALUE - FRANKRAIL_HELLO_TIMEOUT_MS
				? Long.MAX_VALUE
				: nowMillis + FRANKRAIL_HELLO_TIMEOUT_MS;
	}

	@Override
	public synchronized boolean frankrail$reopenNegotiationForLateManifest(long expectedGeneration) {
		if (!isCurrent(expectedGeneration) || state != ClientRouteAssetSession.State.LOCAL_FALLBACK) {
			return false;
		}
		state = ClientRouteAssetSession.State.NEGOTIATING;
		responseDeadlineActive = false;
		return true;
	}
}
