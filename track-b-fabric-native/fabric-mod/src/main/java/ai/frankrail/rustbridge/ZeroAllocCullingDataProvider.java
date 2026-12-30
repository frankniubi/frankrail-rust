package ai.frankrail.rustbridge;

import net.minecraft.block.Block;
import net.minecraft.block.BlockState;
import net.minecraft.client.MinecraftClient;
import net.minecraft.client.world.ClientWorld;
import net.minecraft.util.math.BlockPos;
import net.minecraft.world.EmptyBlockView;
import net.minecraft.world.chunk.ChunkSection;
import net.minecraft.world.chunk.ChunkStatus;
import net.minecraft.world.chunk.WorldChunk;
import org.mtr.libraries.com.logisticscraft.occlusionculling.DataProvider;

import java.util.Arrays;
import java.util.function.BooleanSupplier;

/**
 * Pure-Java zero-allocation {@link DataProvider} for MTR's {@code WorkerThread} ({@code Thread-5}) (P3).
 * <p>
 * Eliminates ALL four bottlenecks of vanilla {@code WorkerThread$CullingDataProvider} and Mixin-intercepted wrappers:
 * <ol>
 *   <li>Zero {@code new BlockPos} / {@code new BlockView} / {@code getWorldMapped()} heap allocations
 *       (previously {@code 3.33 GB/min}) via direct cached {@link ChunkSection} array indexing.</li>
 *   <li>Zero Mixin {@code CallbackInfoReturnable} boxing per voxel (installed directly onto {@code OcclusionCullingInstance}
 *       once on render-distance change).</li>
 *   <li>Zero ModernFix lazy {@code ShapeCache} regeneration ({@code mfix$generateCache}) and exact vanilla
 *       {@code isOpaqueFullCube} parity via a per-{@code BlockState} raw-ID O(1) cache table. Previously using
 *       {@code state.isOpaque() && !state.hasSidedTransparency()} falsely treated non-full-cube opaque blocks
 *       (MTR railway/route/destination signs, PIDS/station poles, ticket barriers, lift panels, vanilla fences,
 *       stone-brick walls, carpets, signs, buttons, pressure plates, and JCM circle walls) as solid 1x1x1 walls,
 *       causing {@code OcclusionCullingInstance} to falsely hide train carriages behind platform fixtures.</li>
 *   <li>Preserves exact vanilla {@code prepareChunk} return semantics ({@code world != null}, NEVER returning
 *       {@code false} on an unloaded chunk, which would falsely mark lifts/vehicles/rails as occluded!).</li>
 * </ol>
 */
public final class ZeroAllocCullingDataProvider implements DataProvider {

	private static final byte STATE_UNKNOWN = 0;
	private static final byte STATE_NOT_FULL_OPAQUE = 1;
	private static final byte STATE_FULL_OPAQUE = 2;

	private static final Object CACHE_LOCK = new Object();
	private static volatile byte[] OPAQUE_FULL_CUBE_CACHE = new byte[4096];

	private ClientWorld world;
	private int bottomSectionCoord;
	private ChunkSection[] sections;
	private int chunkX = Integer.MIN_VALUE;
	private int chunkZ = Integer.MIN_VALUE;
	private int localChunkSwitches = 0;

	@Override
	public boolean prepareChunk(int cx, int cz) {
		ClientWorld w = this.world;
		if (w == null) {
			w = MinecraftClient.getInstance().world;
			this.world = w;
			if (w == null) {
				this.sections = null;
				this.chunkX = Integer.MIN_VALUE;
				this.chunkZ = Integer.MIN_VALUE;
				return false;
			}
			this.bottomSectionCoord = w.getBottomSectionCoord();
		}
		if (cx != this.chunkX || cz != this.chunkZ) {
			this.chunkX = cx;
			this.chunkZ = cz;
			try {
				final WorldChunk c = w.getChunkManager().getChunk(cx, cz, ChunkStatus.FULL, false);
				this.sections = c != null ? c.getSectionArray() : null;
			} catch (Throwable ignored) {
				this.sections = null;
			}
			this.localChunkSwitches++;
		}
		// Match vanilla WorkerThread$CullingDataProvider: return true whenever world != null
		// so unloaded chunks along a ray are treated as transparent rather than opaque walls.
		return true;
	}

	@Override
	public boolean isOpaqueFullCube(int x, int y, int z) {
		final ChunkSection[] secs = this.sections;
		if (secs == null) {
			return false;
		}
		final int sIdx = (y >> 4) - this.bottomSectionCoord;
		if (sIdx < 0 || sIdx >= secs.length) {
			return false;
		}
		final ChunkSection section = secs[sIdx];
		if (section == null || section.isEmpty()) {
			return false;
		}
		try {
			final BlockState state = section.getBlockState(x & 15, y & 15, z & 15);
			// Fast-reject non-opaque blocks (air, glass, APG/PSD, water, leaves, etc.) in 1 field load.
			if (!state.isOpaque()) {
				return false;
			}
			// Dynamic-bounds blocks (e.g. shulker boxes, moving pistons) fail open so we never falsely occlude.
			if (state.getBlock().hasDynamicBounds()) {
				return false;
			}
			final int rawId = Block.getRawIdFromState(state);
			if (rawId < 0) {
				return false;
			}
			final byte[] cache = OPAQUE_FULL_CUBE_CACHE;
			if (rawId < cache.length) {
				final byte cached = cache[rawId];
				if (cached != STATE_UNKNOWN) {
					return cached == STATE_FULL_OPAQUE;
				}
			}
			return computeAndCacheFullOpaque(rawId, () -> Block.isShapeFullCube(state.getCullingShape(EmptyBlockView.INSTANCE, BlockPos.ORIGIN)));
		} catch (Throwable ignored) {
			return false;
		}
	}

	static boolean isOpaqueFullCubeCached(int rawId, boolean opaque, boolean dynamicBounds, BooleanSupplier fullCubeEvaluator) {
		if (!opaque || dynamicBounds || rawId < 0) {
			return false;
		}
		final byte[] cache = OPAQUE_FULL_CUBE_CACHE;
		if (rawId < cache.length) {
			final byte cached = cache[rawId];
			if (cached != STATE_UNKNOWN) {
				return cached == STATE_FULL_OPAQUE;
			}
		}
		return computeAndCacheFullOpaque(rawId, fullCubeEvaluator);
	}

	private static boolean computeAndCacheFullOpaque(int rawId, BooleanSupplier fullCubeEvaluator) {
		boolean fullCube;
		try {
			fullCube = fullCubeEvaluator.getAsBoolean();
		} catch (Throwable ignored) {
			// Fail open on modded blocks whose culling shape requires a live world/BlockEntity.
			fullCube = false;
		}
		final byte encoded = fullCube ? STATE_FULL_OPAQUE : STATE_NOT_FULL_OPAQUE;
		synchronized (CACHE_LOCK) {
			byte[] cache = OPAQUE_FULL_CUBE_CACHE;
			if (rawId >= cache.length) {
				int newLen = cache.length;
				while (newLen <= rawId) {
					newLen <<= 1;
				}
				cache = Arrays.copyOf(cache, newLen);
				OPAQUE_FULL_CUBE_CACHE = cache;
			}
			cache[rawId] = encoded;
		}
		return fullCube;
	}

	@Override
	public void cleanup() {
		if (this.localChunkSwitches > 0) {
			FrankRailRustBridge.HOOK_WORKER_CULL_STEPS.add(this.localChunkSwitches);
			this.localChunkSwitches = 0;
		}
		this.world = null;
		this.sections = null;
		this.chunkX = Integer.MIN_VALUE;
		this.chunkZ = Integer.MIN_VALUE;
	}
}
