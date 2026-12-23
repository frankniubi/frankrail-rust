package ai.frankrail.rustbridge;

import net.minecraft.block.BlockState;
import net.minecraft.client.MinecraftClient;
import net.minecraft.client.world.ClientWorld;
import net.minecraft.world.chunk.ChunkSection;
import net.minecraft.world.chunk.ChunkStatus;
import net.minecraft.world.chunk.WorldChunk;
import org.mtr.libraries.com.logisticscraft.occlusionculling.DataProvider;

/**
 * Pure-Java zero-allocation {@link DataProvider} for MTR's {@code WorkerThread} ({@code Thread-5}) (P3).
 * <p>
 * Eliminates ALL four bottlenecks of vanilla {@code WorkerThread$CullingDataProvider} and Mixin-intercepted wrappers:
 * <ol>
 *   <li>Zero {@code new BlockPos} / {@code new BlockView} / {@code getWorldMapped()} heap allocations
 *       (previously {@code 3.33 GB/min}) via direct cached {@link ChunkSection} array indexing.</li>
 *   <li>Zero Mixin {@code CallbackInfoReturnable} boxing per voxel (installed directly onto {@code OcclusionCullingInstance}
 *       once on render-distance change).</li>
 *   <li>Zero ModernFix lazy {@code ShapeCache} regeneration ({@code mfix$generateCache}) by reading
 *       {@code state.isOpaque() && !state.hasSidedTransparency()} directly from {@code AbstractBlockState}'s
 *       primitive boolean fields, plus O(1) {@code ChunkSection.isEmpty()} fast-skip for air sections.</li>
 *   <li>Preserves exact vanilla {@code prepareChunk} return semantics ({@code world != null}, NEVER returning
 *       {@code false} on an unloaded chunk, which would falsely mark lifts/vehicles/rails as occluded!).</li>
 * </ol>
 */
public final class ZeroAllocCullingDataProvider implements DataProvider {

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
			// Direct AbstractBlockState boolean field loads: avoids ModernFix ShapeCache rebuilds!
			return state.isOpaque() && !state.hasSidedTransparency();
		} catch (Throwable ignored) {
			return false;
		}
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
