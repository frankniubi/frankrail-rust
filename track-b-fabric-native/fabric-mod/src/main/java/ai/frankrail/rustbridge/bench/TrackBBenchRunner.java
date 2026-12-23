package ai.frankrail.rustbridge.bench;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.NativeBridge;
import ai.frankrail.rustbridge.ServerSimBridge;
import jdk.jfr.Configuration;
import jdk.jfr.Recording;
import net.fabricmc.fabric.api.client.event.lifecycle.v1.ClientTickEvents;
import net.fabricmc.fabric.api.client.rendering.v1.WorldRenderEvents;
import net.minecraft.client.MinecraftClient;
import net.minecraft.client.network.ClientPlayerEntity;
import net.minecraft.util.math.Vec3d;

import java.io.IOException;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Scripted Track B A/B benchmark flight through 树园北 + 都会中心 on {@code jcmbench}.
 * Triggered via {@code -Dfrankrail.bench=<label>}.
 * Records:
 * <ul>
 *   <li>Client frame times &amp; FPS across 4 fixed legs (identical coordinates to jcm-accel)</li>
 *   <li>Integrated Minecraft Server tick MSPT (mean / p50 / p95 / p99)</li>
 *   <li>MTR {@code Simulator.tick(long)} duration in microseconds (mean / p50 / p95 / p99)</li>
 *   <li>Exact live Rust hook hit counts &amp; native telemetry counters</li>
 *   <li>Optional Java Flight Recorder ({@code .jfr}) profile</li>
 * </ul>
 */
public final class TrackBBenchRunner {

	private record Leg(String name, Vec3d a, Vec3d b, float yaw, float pitch, double seconds) {
		Vec3d at(double f) {
			return a.lerp(b, Math.min(1.0, Math.max(0.0, f)));
		}
	}

	private static final double SCALE = Double.parseDouble(System.getProperty("frankrail.bench.scale", "1.0"));
	private static final int PASSES = Integer.parseInt(System.getProperty("frankrail.bench.passes", "2"));
	private static final double WARMUP_SECONDS = Double.parseDouble(System.getProperty("frankrail.bench.warmup", "25.0"));

	private static final List<Leg> ROUTE = List.of(
			new Leg("shuyuan_fly", new Vec3d(100.5, 78, -370.5), new Vec3d(245.5, 78, -370.5), -90, 10, 16.0 * SCALE),
			new Leg("duhui_fly", new Vec3d(248.5, 88, -370.5), new Vec3d(298.5, 88, -370.5), -90, 15, 8.0 * SCALE),
			new Leg("shuyuan_hold", new Vec3d(205.5, 77, -372.5), new Vec3d(205.5, 77, -372.5), -90, 8, 8.0 * SCALE),
			new Leg("duhui_hold", new Vec3d(262.5, 88, -372.5), new Vec3d(262.5, 88, -372.5), -90, 15, 8.0 * SCALE)
	);

	private static String label;
	private static int phase; // 0 wait, 1 warmup, 2 preroll, 3 measuring, 4 done
	private static long phaseStart;
	private static int pass;
	private static int legIndex;
	private static long legStart;
	private static long lastFrame;
	private static final List<String> rows = new ArrayList<>();
	private static final Map<String, List<Double>> frameMillis = new LinkedHashMap<>();
	private static Recording recording;

	private TrackBBenchRunner() {
	}

	public static void register(String benchLabel) {
		label = benchLabel;
		ClientTickEvents.END_CLIENT_TICK.register(TrackBBenchRunner::tick);
		WorldRenderEvents.START.register(context -> frame());
	}

	private static void tick(MinecraftClient client) {
		final ClientPlayerEntity player = client.player;
		if (player == null || client.world == null) {
			return;
		}
		final long now = System.nanoTime();
		if (phase == 0) {
			player.networkHandler.sendChatCommand("gamemode spectator");
			player.networkHandler.sendChatCommand("time set 6000");
			player.networkHandler.sendChatCommand("gamerule doDaylightCycle false");
			player.networkHandler.sendChatCommand("weather clear 100000");
			final Leg first = ROUTE.get(0);
			player.networkHandler.sendChatCommand(String.format(Locale.ROOT, "tp @s %.1f %.1f %.1f %.1f %.1f", first.a.x, first.a.y, first.a.z, first.yaw, first.pitch));
			phase = 1;
			phaseStart = now;
			FrankRailRustBridge.LOGGER.info("[trackb-bench] {} rust={} warm-up {}s (passes={})", label, FrankRailRustBridge.isRustActive(), WARMUP_SECONDS, PASSES);
		} else if (phase == 1 && seconds(now - phaseStart) >= WARMUP_SECONDS) {
			phase = 2;
			startLeg(0, now);
			FrankRailRustBridge.LOGGER.info("[trackb-bench] {} pre-roll", label);
		}
	}

	private static void frame() {
		final MinecraftClient client = MinecraftClient.getInstance();
		final ClientPlayerEntity player = client.player;
		if (player == null || phase < 2 || phase > 3) {
			return;
		}
		final long now = System.nanoTime();
		Leg leg = ROUTE.get(legIndex);
		double t = seconds(now - legStart);
		if (t >= leg.seconds) {
			if (legIndex + 1 < ROUTE.size()) {
				startLeg(legIndex + 1, now);
			} else if (phase == 2) {
				phase = 3;
				pass = 0;
				FrankRailRustBridge.resetServerTickSamples();
				startRecording();
				startLeg(0, now);
			} else if (++pass < PASSES) {
				startLeg(0, now);
			} else {
				finish(client);
				return;
			}
			leg = ROUTE.get(legIndex);
			t = 0.0;
		}
		final Vec3d pos = leg.at(t / leg.seconds);
		player.setVelocity(Vec3d.ZERO);
		player.refreshPositionAndAngles(pos.x, pos.y, pos.z, leg.yaw, leg.pitch);
		player.setHeadYaw(leg.yaw);

		if (phase == 3 && lastFrame != 0L && t > 0.25) {
			final double millis = (now - lastFrame) / 1e6;
			frameMillis.computeIfAbsent(leg.name, k -> new ArrayList<>()).add(millis);
			rows.add(String.format(Locale.ROOT, "%d,%s,%.4f,%.3f,%.2f,%.2f,%.2f", pass, leg.name, t, millis, pos.x, pos.y, pos.z));
		}
		lastFrame = now;
	}

	private static void startLeg(int index, long now) {
		legIndex = index;
		legStart = now;
		lastFrame = 0L;
	}

	private static void startRecording() {
		try {
			recording = new Recording(Configuration.getConfiguration("profile"));
			recording.setName("trackb-" + label);
			recording.start();
		} catch (Exception e) {
			FrankRailRustBridge.LOGGER.warn("[trackb-bench] JFR start failed: {}", e.getMessage());
		}
		FrankRailRustBridge.LOGGER.info("[trackb-bench] {} measuring {} passes (hooks so far: {})", label, PASSES, FrankRailRustBridge.formatHookSummary());
	}

	private static void finish(MinecraftClient client) {
		phase = 4;
		final Path dir = client.runDirectory.toPath().resolve("bench");
		try {
			Files.createDirectories(dir);
			if (recording != null) {
				recording.stop();
				recording.dump(dir.resolve(label + ".jfr"));
				recording.close();
			}
			try (Writer writer = Files.newBufferedWriter(dir.resolve(label + ".csv"), StandardCharsets.UTF_8)) {
				writer.write("pass,leg,t,frame_ms,x,y,z\n");
				for (final String row : rows) {
					writer.write(row);
					writer.write('\n');
				}
			}

			final double[] srvMs = FrankRailRustBridge.snapshotServerTickMs();
			Arrays.sort(srvMs);
			final double[] simUs = ServerSimBridge.snapshotSimTickMicros();
			Arrays.sort(simUs);
			final long[] nativeStats = FrankRailRustBridge.snapshotNativeStats();

			final StringBuilder json = new StringBuilder();
			json.append("{\n");
			json.append("  \"label\": \"").append(label).append("\",\n");
			json.append("  \"rust_active\": ").append(FrankRailRustBridge.isRustActive()).append(",\n");
			json.append("  \"legs\": {");
			boolean firstLeg = true;
			double allFramesSum = 0.0;
			int allFramesCount = 0;
			for (final Map.Entry<String, List<Double>> entry : frameMillis.entrySet()) {
				final double[] vals = entry.getValue().stream().mapToDouble(Double::doubleValue).sorted().toArray();
				final double total = Arrays.stream(vals).sum();
				allFramesSum += total;
				allFramesCount += vals.length;
				json.append(firstLeg ? "\n" : ",\n").append(String.format(Locale.ROOT,
						"    \"%s\": {\"frames\": %d, \"mean_fps\": %.2f, \"mean_ms\": %.2f, \"p50_ms\": %.2f, \"p95_ms\": %.2f, \"p99_ms\": %.2f}",
						entry.getKey(), vals.length, total > 0 ? vals.length * 1000.0 / total : 0.0,
						vals.length > 0 ? total / vals.length : 0.0,
						percentile(vals, 0.50), percentile(vals, 0.95), percentile(vals, 0.99)));
				firstLeg = false;
			}
			json.append("\n  },\n");
			json.append(String.format(Locale.ROOT,
					"  \"overall_client\": {\"frames\": %d, \"mean_fps\": %.2f, \"mean_ms\": %.2f},\n",
					allFramesCount, allFramesSum > 0 ? allFramesCount * 1000.0 / allFramesSum : 0.0,
					allFramesCount > 0 ? allFramesSum / allFramesCount : 0.0));
			json.append(String.format(Locale.ROOT,
					"  \"server_mspt\": {\"samples\": %d, \"mean_ms\": %.3f, \"p50_ms\": %.3f, \"p95_ms\": %.3f, \"p99_ms\": %.3f},\n",
					srvMs.length, mean(srvMs), percentile(srvMs, 0.50), percentile(srvMs, 0.95), percentile(srvMs, 0.99)));
			json.append(String.format(Locale.ROOT,
					"  \"mtr_simulator_tick_us\": {\"samples\": %d, \"mean_us\": %.2f, \"p50_us\": %.2f, \"p95_us\": %.2f, \"p99_us\": %.2f},\n",
					simUs.length, mean(simUs), percentile(simUs, 0.50), percentile(simUs, 0.95), percentile(simUs, 0.99)));
			json.append("  \"hooks\": {\n");
			json.append("    \"platform_lookups\": ").append(FrankRailRustBridge.HOOK_PLATFORM_LOOKUPS.get()).append(",\n");
			json.append("    \"dyn_tex_hits\": ").append(FrankRailRustBridge.HOOK_DYN_TEX_HITS.get()).append(",\n");
			json.append("    \"dyn_tex_misses\": ").append(FrankRailRustBridge.HOOK_DYN_TEX_MISSES.get()).append(",\n");
			json.append("    \"color_strip_raster\": ").append(FrankRailRustBridge.HOOK_COLOR_STRIP_RASTER.get()).append(",\n");
			json.append("    \"rail_tessellate\": ").append(FrankRailRustBridge.HOOK_RAIL_TESSELLATE.get()).append(",\n");
			json.append("    \"server_sim_ticks\": ").append(FrankRailRustBridge.HOOK_SERVER_SIM_TICKS.get()).append(",\n");
			json.append("    \"vehicle_pos_ops\": ").append(FrankRailRustBridge.HOOK_VEHICLE_POS_OPS.get()).append(",\n");
			json.append("    \"be_tickers_skipped_server\": ").append(FrankRailRustBridge.HOOK_BE_TICKERS_SKIPPED_SERVER.get()).append(",\n");
			json.append("    \"be_tickers_skipped_client\": ").append(FrankRailRustBridge.HOOK_BE_TICKERS_SKIPPED_CLIENT.get()).append(",\n");
			json.append("    \"vehicle_sim_fast\": ").append(FrankRailRustBridge.HOOK_VEHICLE_SIM_FAST.get()).append(",\n");
			json.append("    \"client_rail_updates\": ").append(FrankRailRustBridge.HOOK_CLIENT_RAIL_UPDATES.get()).append(",\n");
			json.append("    \"door_fast_renders\": ").append(FrankRailRustBridge.HOOK_DOOR_FAST_RENDERS.get()).append(",\n");
			json.append("    \"be_frustum_culled\": ").append(FrankRailRustBridge.HOOK_BE_FRUSTUM_CULLED.get()).append(",\n");
			json.append("    \"quad_fast_draws\": ").append(FrankRailRustBridge.HOOK_QUAD_FAST_DRAWS.get()).append(",\n");
			json.append("    \"rail_light_invalidations\": ").append(FrankRailRustBridge.HOOK_RAIL_LIGHT_INVALIDATIONS.get()).append(",\n");
			json.append("    \"rail_light_skipped\": ").append(FrankRailRustBridge.HOOK_RAIL_LIGHT_SKIPPED.get()).append(",\n");
			json.append("    \"rail_fast_hits\": ").append(FrankRailRustBridge.HOOK_RAIL_FAST_HITS.get()).append(",\n");
			json.append("    \"vehicle_budget_builds\": ").append(FrankRailRustBridge.HOOK_VEHICLE_BUDGET_BUILDS.get()).append(",\n");
			json.append("    \"lift_model_cache_hits\": ").append(FrankRailRustBridge.HOOK_LIFT_MODEL_CACHE_HITS.get()).append(",\n");
			json.append("    \"lift_frustum_culled\": ").append(FrankRailRustBridge.HOOK_LIFT_FRUSTUM_CULLED.get()).append(",\n");
			json.append("    \"text_batch_draws\": ").append(FrankRailRustBridge.HOOK_TEXT_BATCH_DRAWS.get()).append(",\n");
			json.append("    \"text_order_cache_hits\": ").append(FrankRailRustBridge.HOOK_TEXT_ORDER_CACHE_HITS.get()).append(",\n");
			json.append("    \"worker_cull_steps\": ").append(FrankRailRustBridge.HOOK_WORKER_CULL_STEPS.get()).append(",\n");
			json.append("    \"voxelmap_decompress\": ").append(FrankRailRustBridge.HOOK_VOXELMAP_DECOMPRESS.get()).append(",\n");
			json.append("    \"is_number_fast\": ").append(FrankRailRustBridge.HOOK_IS_NUMBER_FAST.get()).append(",\n");
			json.append("    \"hex_fast\": ").append(FrankRailRustBridge.HOOK_HEX_FAST.get()).append(",\n");
			json.append("    \"name_combine_hits\": ").append(FrankRailRustBridge.HOOK_NAME_COMBINE_HITS.get()).append(",\n");
			json.append("    \"particle_collision_fast\": ").append(FrankRailRustBridge.HOOK_PARTICLE_COLLISION_FAST.get()).append(",\n");
			json.append("    \"particle_culled\": ").append(FrankRailRustBridge.HOOK_PARTICLE_CULLED.get()).append(",\n");
			json.append("    \"data_spatial_sync\": ").append(FrankRailRustBridge.HOOK_DATA_SPATIAL_SYNC.get()).append(",\n");
			json.append("    \"exit_board_cache_hits\": ").append(FrankRailRustBridge.HOOK_EXIT_BOARD_CACHE_HITS.get()).append(",\n");
			json.append("    \"jcm_pids_throttled\": ").append(FrankRailRustBridge.HOOK_JCM_PIDS_THROTTLED.get()).append(",\n");
			json.append("    \"sim_fast_pos_ops\": ").append(FrankRailRustBridge.HOOK_SIM_FAST_POS_OPS.get()).append(",\n");
			json.append("    \"has_riding_fast\": ").append(FrankRailRustBridge.HOOK_HAS_RIDING_FAST.get()).append(",\n");
			json.append("    \"pathfinder_rust_hits\": ").append(FrankRailRustBridge.HOOK_PATHFINDER_RUST_HITS.get()).append(",\n");
			json.append("    \"native_stats\": ").append(Arrays.toString(nativeStats)).append("\n");
			json.append("  }\n");
			json.append("}\n");

			Files.writeString(dir.resolve(label + ".json"), json.toString(), StandardCharsets.UTF_8);
			FrankRailRustBridge.LOGGER.info("[trackb-bench] {} DONE\n{}", label, json);
		} catch (IOException e) {
			FrankRailRustBridge.LOGGER.error("[trackb-bench] failed writing results", e);
		}
		client.scheduleStop();
	}

	private static double mean(double[] arr) {
		if (arr.length == 0) return 0.0;
		double s = 0.0;
		for (double v : arr) s += v;
		return s / arr.length;
	}

	private static double percentile(double[] sorted, double p) {
		return sorted.length == 0 ? 0.0 : sorted[Math.min(sorted.length - 1, (int) Math.floor(p * sorted.length))];
	}

	private static double seconds(long nanos) {
		return nanos / 1e9;
	}
}
