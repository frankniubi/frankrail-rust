package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.RouteAssetSessionTimeoutAccess;
import org.mtr.mod.client.asset.ClientRouteAssetManager;
import org.mtr.mod.client.asset.ClientRouteAssetSession;
import org.mtr.mod.packet.PacketRouteAssetManifest;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

import java.util.function.LongSupplier;

/**
 * Retries {@code PacketRouteAssetHello} cleanly (at +4 s and +8 s) while still negotiating, and recovers
 * automatically if a valid matching {@code PacketRouteAssetManifest} arrives after a client join stall.
 */
@Mixin(value = ClientRouteAssetManager.class, remap = false)
public abstract class ClientRouteAssetManagerMixin {

	@Unique private static final long RETRY_INTERVAL_MS = 4_000L;
	@Unique private static final int MAX_HELLO_RETRIES = 2;

	@Shadow @Final private boolean available;
	@Shadow @Final private ClientRouteAssetSession session;
	@Shadow @Final private LongSupplier clock;
	@Shadow private ClientRouteAssetManager.Settings settings;
	@Shadow private String syncFailure;

	@Shadow private void sendHello(long generation, ClientRouteAssetManager.Settings settingsSnapshot, String cachedRevision) { }

	@Unique private long frankrail$lastHelloGeneration = 0L;
	@Unique private ClientRouteAssetManager.Settings frankrail$lastHelloSettings = null;
	@Unique private String frankrail$lastHelloCachedRevision = "";
	@Unique private long frankrail$lastHelloSentMillis = 0L;
	@Unique private int frankrail$helloRetryCount = 0;
	@Unique private boolean frankrail$retryingHello = false;

	@Inject(method = "sendHello(JLorg/mtr/mod/client/asset/ClientRouteAssetManager$Settings;Ljava/lang/String;)V", at = @At("TAIL"))
	private void frankrail$recordHelloSent(long generation, ClientRouteAssetManager.Settings settingsSnapshot, String cachedRevision, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		if (frankrail$retryingHello) {
			return;
		}
		if (session.isCurrent(generation) && session.getState() == ClientRouteAssetSession.State.NEGOTIATING) {
			frankrail$lastHelloGeneration = generation;
			frankrail$lastHelloSettings = settingsSnapshot;
			frankrail$lastHelloCachedRevision = cachedRevision == null ? "" : cachedRevision;
			frankrail$lastHelloSentMillis = clock.getAsLong();
			frankrail$helloRetryCount = 0;
		}
	}

	@Inject(method = "tick(J)V", at = @At("HEAD"))
	private void frankrail$maybeRetryHello(long nowMillis, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled() || !available) {
			return;
		}
		final long generation = session.getGeneration();
		if (generation == 0L || generation != frankrail$lastHelloGeneration) {
			return;
		}
		if (session.getState() != ClientRouteAssetSession.State.NEGOTIATING) {
			return;
		}
		if (frankrail$helloRetryCount >= MAX_HELLO_RETRIES || frankrail$lastHelloSettings == null || frankrail$lastHelloSettings != settings) {
			return;
		}
		if (nowMillis - frankrail$lastHelloSentMillis < RETRY_INTERVAL_MS) {
			return;
		}
		frankrail$helloRetryCount++;
		frankrail$lastHelloSentMillis = nowMillis;
		frankrail$retryingHello = true;
		try {
			sendHello(generation, frankrail$lastHelloSettings, frankrail$lastHelloCachedRevision);
		} finally {
			frankrail$retryingHello = false;
		}
	}

	@Inject(method = "handleManifest(Lorg/mtr/mod/packet/PacketRouteAssetManifest$ManifestPayload;)V", at = @At("HEAD"))
	private void frankrail$acceptLateManifest(PacketRouteAssetManifest.ManifestPayload payload, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled() || !available || payload == null) {
			return;
		}
		final long generation = session.getGeneration();
		if (payload.getRequestNonce() != generation) {
			return;
		}
		if (session.isCurrent(generation)
				&& session.getState() == ClientRouteAssetSession.State.LOCAL_FALLBACK
				&& "no route texture response from the server".equals(syncFailure)
				&& (Object) session instanceof RouteAssetSessionTimeoutAccess access) {
			if (access.frankrail$reopenNegotiationForLateManifest(generation)) {
				syncFailure = "";
			}
		}
	}
}
