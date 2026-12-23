package ai.frankrail.rustbridge;

import ai.frankrail.rustbridge.bench.TrackBBenchRunner;
import net.fabricmc.api.ClientModInitializer;
import net.fabricmc.fabric.api.client.event.lifecycle.v1.ClientTickEvents;
import net.fabricmc.fabric.api.client.networking.v1.ClientPlayConnectionEvents;
import net.minecraft.client.world.ClientWorld;

/**
 * Client entrypoint for {@code frankrail-rust-bridge} 0.2.1.
 * Handles world/disconnect cache invalidation, periodic telemetry, and Track B A/B benchmark runner.
 */
public final class FrankRailRustBridgeClient implements ClientModInitializer {

	private static ClientWorld lastWorld;
	private static long ticks;

	@Override
	public void onInitializeClient() {
		FrankRailRustBridge.LOGGER.info("[frankrail-rust-bridge] v{} client initialized (enabled={}, rustActive={})",
				NativeBridge.MOD_VERSION, FrankRailRustBridge.isEnabled(), FrankRailRustBridge.isRustActive());

		ClientTickEvents.START_CLIENT_TICK.register(client -> {
			if (client.world != lastWorld) {
				lastWorld = client.world;
				invalidateAllClientNative("world_change");
			}
			if (++ticks % 200 == 0 && (FrankRailRustBridge.DEBUG_LOGGING || System.getProperty("frankrail.bench") != null)) {
				FrankRailRustBridge.LOGGER.info("[frankrail-rust-bridge] [telemetry] {}", FrankRailRustBridge.formatHookSummary());
			}
		});

		ClientPlayConnectionEvents.DISCONNECT.register((handler, client) -> invalidateAllClientNative("disconnect"));

		final String benchLabel = System.getProperty("frankrail.bench");
		if (benchLabel != null && !benchLabel.isEmpty()) {
			TrackBBenchRunner.register(benchLabel);
		}
	}

	public static void invalidateAllClientNative(String reason) {
		ClientPlatformBridge.invalidate(reason);
		ClientDynTexBridge.invalidate(reason);
		ClientRenderFrustum.clearActiveFrustum();
		LiftModelCache.clear();
		TextBatchBridge.clearCaches();
		if ("world_change".equals(reason) || "disconnect".equals(reason)) {
			RailSectionIndex.clear();
		}
	}
}
