package ai.frankrail.rustbridge;

import net.minecraft.block.BlockState;
import net.minecraft.block.entity.BlockEntity;
import net.minecraft.block.entity.BlockEntityType;
import net.minecraft.util.math.BlockPos;
import org.mtr.mapping.mapper.BlockEntityExtension;

import java.lang.reflect.Method;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Reflection-probed filter that skips Minecraft's per-tick {@code BlockEntityTicker} registration
 * for MTR/JCM/addon {@link BlockEntityExtension} subclasses whose {@code blockEntityTick()} is a
 * verified no-op on the given side (Server or Client).
 * <p>
 * Verified via {@code javap} across both MTR 4.0.5 route-sign &amp; destination-sign jars and JCM 2.2.3:
 * <ul>
 *   <li>Every {@link BlockEntityExtension} that does NOT override {@code blockEntityTick()} inherits an empty method (no-op on BOTH server &amp; client).</li>
 *   <li>{@code BlockTactileMap$BlockEntity.blockEntityTick()} only runs when {@code world.isClient()} -> no-op on Server, kept on Client.</li>
 *   <li>{@code BlockDestinationSign$BlockEntity.blockEntityTick()} and {@code BlockRouteSignBase$BlockEntityBase.blockEntityTick()} only run when {@code !world.isClient()} -> no-op on Client, kept on Server.</li>
 *   <li>All other overrides (e.g. {@code BlockTrainScheduleSensor}, JCM {@code AutoIronDoorBlockEntity}, {@code SoundLooperBlockEntity}, future addons) are kept active on BOTH sides.</li>
 * </ul>
 */
public final class BlockEntityTickFilter {

	private static final ConcurrentHashMap<BlockEntityType<?>, Boolean> SERVER_CACHE = new ConcurrentHashMap<>();
	private static final ConcurrentHashMap<BlockEntityType<?>, Boolean> CLIENT_CACHE = new ConcurrentHashMap<>();
	private static final AtomicInteger SKIPPED_SERVER_TYPES = new AtomicInteger();
	private static final AtomicInteger SKIPPED_CLIENT_TYPES = new AtomicInteger();
	private static final AtomicInteger KEPT_TYPES = new AtomicInteger();

	private BlockEntityTickFilter() {
	}

	public static boolean needsTick(BlockEntityType<?> type, BlockState state, boolean isClient) {
		final ConcurrentHashMap<BlockEntityType<?>, Boolean> cache = isClient ? CLIENT_CACHE : SERVER_CACHE;
		final Boolean cached = cache.get(type);
		if (cached != null) {
			return cached;
		}
		final boolean result = probe(type, state, isClient);
		final Boolean prev = cache.putIfAbsent(type, result);
		if (prev == null) {
			if (result) {
				KEPT_TYPES.incrementAndGet();
			} else if (isClient) {
				SKIPPED_CLIENT_TYPES.incrementAndGet();
			} else {
				SKIPPED_SERVER_TYPES.incrementAndGet();
			}
		}
		return result;
	}

	private static boolean probe(BlockEntityType<?> type, BlockState state, boolean isClient) {
		try {
			final BlockEntity be = type.instantiate(BlockPos.ORIGIN, state);
			if (be == null || !(be instanceof BlockEntityExtension)) {
				return true;
			}
			final Class<?> cls = be.getClass();
			final Method tickMethod = cls.getMethod("blockEntityTick");
			final Class<?> declaring = tickMethod.getDeclaringClass();
			if (declaring == BlockEntityExtension.class) {
				if (FrankRailRustBridge.DEBUG_LOGGING) {
					FrankRailRustBridge.LOGGER.info("[frankrail-rust-bridge] Skipping no-op {} ticker for {}", isClient ? "client" : "server", cls.getName());
				}
				return false;
			}

			final String declName = declaring.getName();
			if (!isClient && "org.mtr.mod.block.BlockTactileMap$BlockEntity".equals(declName)) {
				if (FrankRailRustBridge.DEBUG_LOGGING) {
					FrankRailRustBridge.LOGGER.info("[frankrail-rust-bridge] Skipping client-only server ticker for {}", cls.getName());
				}
				return false;
			}
			if (isClient && ("org.mtr.mod.block.BlockDestinationSign$BlockEntity".equals(declName)
					|| "org.mtr.mod.block.BlockRouteSignBase$BlockEntityBase".equals(declName))) {
				if (FrankRailRustBridge.DEBUG_LOGGING) {
					FrankRailRustBridge.LOGGER.info("[frankrail-rust-bridge] Skipping server-only client ticker for {}", cls.getName());
				}
				return false;
			}

			if (FrankRailRustBridge.DEBUG_LOGGING) {
				FrankRailRustBridge.LOGGER.info("[frankrail-rust-bridge] Keeping active {} ticker for {} (declared in {})",
						isClient ? "client" : "server", cls.getName(), declName);
			}
			return true;
		} catch (Throwable t) {
			FrankRailRustBridge.LOGGER.warn("[frankrail-rust-bridge] Failed to probe BlockEntityType {}, keeping ticker: {}", type, t.toString());
			return true;
		}
	}

	public static int getSkippedServerTypeCount() {
		return SKIPPED_SERVER_TYPES.get();
	}

	public static int getSkippedClientTypeCount() {
		return SKIPPED_CLIENT_TYPES.get();
	}

	public static int getKeptTypeCount() {
		return KEPT_TYPES.get();
	}
}
