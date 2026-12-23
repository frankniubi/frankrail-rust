package ai.frankrail.rustbridge.mixin;

import ai.frankrail.mtrsignage.block.BlockExitBoard;
import ai.frankrail.mtrsignage.client.ExitBoardLayout;
import ai.frankrail.mtrsignage.client.RenderExitBoard;
import ai.frankrail.mtrsignage.data.ExitBoardContent;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import org.mtr.core.data.Station;
import org.mtr.core.data.StationExit;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.mapping.holder.BlockPos;
import org.mtr.mapping.holder.BlockState;
import org.mtr.mapping.holder.Direction;
import org.mtr.mapping.holder.Identifier;
import org.mtr.mapping.holder.World;
import org.mtr.mapping.mapper.GraphicsHolder;
import org.mtr.mod.InitClient;
import org.mtr.mod.block.IBlock;
import org.mtr.mod.client.IDrawing;
import org.mtr.mod.render.MainRenderer;
import org.mtr.mod.render.QueuedRenderLayer;
import org.mtr.mod.render.StoredMatrixTransformations;
import org.mtr.mod.screen.EditStationScreen;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.util.ArrayList;
import java.util.List;
import java.util.WeakHashMap;

/**
 * Optional {@code mtrsignage} optimization for {@link RenderExitBoard} (P8):
 * <ol>
 *   <li>Caches station lookup, exit grouping, and {@link ExitBoardLayout} per {@link BlockExitBoard.BlockEntity}
 *       (refreshed immediately on config change or every 2 s for station exit edits).</li>
 *   <li>Moves chunk-section-interior exit boards out of Sodium's {@code globalBlockEntities} loop.</li>
 * </ol>
 */
@Mixin(value = RenderExitBoard.class, remap = false)
public abstract class MtrSignageExitBoardMixin {

	@Shadow @Final private static Identifier WHITE;
	@Shadow @Final private static Identifier EXIT_ICON;

	@Shadow
	private static void drawImage(StoredMatrixTransformations smt, Identifier id, float x, float y, float w, float h, Direction facing) {
		throw new AssertionError();
	}

	@Shadow
	private static void drawText(StoredMatrixTransformations smt, String text, float x, float y, float maxW, float h, boolean rightAlign, Direction facing) {
		throw new AssertionError();
	}

	@Shadow
	private static void drawExitTile(StoredMatrixTransformations smt, String name, float x, float y, float size, Direction facing) {
		throw new AssertionError();
	}

	@Unique
	private static final WeakHashMap<BlockExitBoard.BlockEntity, CachedBoard> FRANKRAIL_BOARD_CACHE = new WeakHashMap<>();

	@Unique
	private static final class CachedBoard {
		int boardW;
		int boardH;
		boolean allExits;
		boolean showHeader;
		int selectedHash;
		long computedMs;
		Station station;
		List<ExitBoardContent.Group> groups;
		ExitBoardLayout layout;
	}

	@Inject(method = "rendersOutsideBoundingBox2(Lai/frankrail/mtrsignage/block/BlockExitBoard$BlockEntity;)Z", at = @At("HEAD"), cancellable = true, require = 0)
	private void frankrail$exitBoardInteriorNotGlobal(BlockExitBoard.BlockEntity blockEntity, CallbackInfoReturnable<Boolean> cir) {
		if (!FrankRailRustBridge.isBeGlobalOptEnabled() || blockEntity == null) {
			return;
		}
		final int w = Math.max(1, blockEntity.getBoardWidth());
		final int h = Math.max(1, blockEntity.getBoardHeight());
		final net.minecraft.util.math.BlockPos pos = blockEntity.getPos();
		final int lx = pos.getX() & 15;
		final int ly = pos.getY() & 15;
		final int lz = pos.getZ() & 15;
		if (lx >= w && lx + w <= 15 && lz >= w && lz + w <= 15 && ly + h <= 15) {
			cir.setReturnValue(false);
		}
	}

	@Inject(
			method = "render(Lai/frankrail/mtrsignage/block/BlockExitBoard$BlockEntity;FLorg/mtr/mapping/mapper/GraphicsHolder;II)V",
			at = @At("HEAD"),
			cancellable = true,
			require = 0
	)
	private void frankrail$renderExitBoardCached(
			BlockExitBoard.BlockEntity blockEntity,
			float tickDelta,
			GraphicsHolder graphicsHolder,
			int light,
			int overlay,
			CallbackInfo ci
	) {
		if (!FrankRailRustBridge.isBeGlobalOptEnabled()) {
			return;
		}
		final World world = blockEntity.getWorld2();
		if (world == null) {
			ci.cancel();
			return;
		}
		final BlockPos pos = blockEntity.getPos2();
		final BlockState state = world.getBlockState(pos);
		if (!(state.getBlock().data instanceof BlockExitBoard)) {
			ci.cancel();
			return;
		}

		final Direction facing = IBlock.getStatePropertySafe(state, BlockExitBoard.FACING);
		final int boardW = blockEntity.getBoardWidth();
		final int boardH = blockEntity.getBoardHeight();

		final StoredMatrixTransformations smt = new StoredMatrixTransformations(
				0.5 + pos.getX(),
				1 + pos.getY(),
				0.5 + pos.getZ()
		);
		smt.add(gh -> {
			gh.rotateYDegrees(-facing.asRotation());
			gh.rotateZDegrees(180.0F);
			gh.translate(-0.5, -(boardH - 1), 0.43124999990686774);
		});

		MainRenderer.scheduleRender(WHITE, false, QueuedRenderLayer.LIGHT, (gh, offset) -> {
			smt.transform(gh, offset);
			final int dl = GraphicsHolder.getDefaultLight();
			IDrawing.drawTexture(gh, 0, 0, 0.003125F, boardW, boardH, 0.003125F, facing, 0xFF000000, dl);
			IDrawing.drawTexture(gh, boardW, 0, 0.071875F, 0, boardH, 0.071875F, facing.getOpposite(), 0xFFC0C0C0, dl);
			final float z = -0.003125F;
			final float b = 0.025F;
			IDrawing.drawTexture(gh, 0, 0, z, boardW, b, z, facing, 0xFFC0C0C0, dl);
			IDrawing.drawTexture(gh, 0, boardH - b, z, boardW, boardH, z, facing, 0xFFC0C0C0, dl);
			IDrawing.drawTexture(gh, 0, b, z, b, boardH - b, z, facing, 0xFFC0C0C0, dl);
			IDrawing.drawTexture(gh, boardW - b, b, z, boardW, boardH - b, z, facing, 0xFFC0C0C0, dl);
			gh.pop();
		});

		final float contentW = boardW - 0.1F;
		final float contentH = boardH - 0.1F;
		final StoredMatrixTransformations contentSmt = smt.copy();
		contentSmt.add(gh -> gh.translate(0.05000000074505806, 0.05000000074505806, 0.0));

		final boolean allExits = blockEntity.getAllExits();
		final boolean showHeader = blockEntity.getShowHeader();
		final List<String> selected = blockEntity.getSelectedExits();
		final int selHash = selected != null ? selected.hashCode() : 0;
		final long nowMs = System.currentTimeMillis();

		CachedBoard cached = FRANKRAIL_BOARD_CACHE.get(blockEntity);
		if (cached != null
				&& cached.boardW == boardW
				&& cached.boardH == boardH
				&& cached.allExits == allExits
				&& cached.showHeader == showHeader
				&& cached.selectedHash == selHash
				&& (nowMs - cached.computedMs) < 2000L) {
			FrankRailRustBridge.HOOK_EXIT_BOARD_CACHE_HITS.incrementAndGet();
		} else {
			final Station station = InitClient.findStation(pos);
			final List<ExitBoardContent.Exit> rawExits = new ArrayList<>();
			if (station != null) {
				final ObjectArrayList<StationExit> stationExits = EditStationScreen.getStationExits(station, false);
				for (int i = 0, n = stationExits.size(); i < n; i++) {
					final StationExit se = stationExits.get(i);
					rawExits.add(new ExitBoardContent.Exit(se.getName(), se.getDestinations()));
				}
			}
			final List<ExitBoardContent.Group> groups = ExitBoardContent.select(rawExits, allExits, selected);
			final int[] groupSizes = new int[groups.size()];
			for (int i = 0; i < groupSizes.length; i++) {
				groupSizes[i] = groups.get(i).rows() - 1;
			}
			final ExitBoardLayout layout = new ExitBoardLayout(contentW, contentH, showHeader, groupSizes);

			if (cached == null) {
				cached = new CachedBoard();
				FRANKRAIL_BOARD_CACHE.put(blockEntity, cached);
			}
			cached.boardW = boardW;
			cached.boardH = boardH;
			cached.allExits = allExits;
			cached.showHeader = showHeader;
			cached.selectedHash = selHash;
			cached.computedMs = nowMs;
			cached.station = station;
			cached.groups = groups;
			cached.layout = layout;
		}

		final Station station = cached.station;
		final List<ExitBoardContent.Group> groups = cached.groups;
		final ExitBoardLayout layout = cached.layout;
		final float headerH = layout.headerHeight;

		if (showHeader) {
			final float pad = (headerH * 0.25F) / 2.0F;
			drawImage(contentSmt, EXIT_ICON, pad, pad, headerH - pad * 2.0F, headerH - pad * 2.0F, facing);
			final float titleMaxW = station == null
					? (contentW - headerH - pad * 2.0F)
					: ((contentW - headerH) * 0.55F - pad * 2.0F);
			drawText(contentSmt, blockEntity.getHeaderText(), headerH + pad, 0.0F, titleMaxW, headerH, false, facing);
			if (station != null) {
				drawText(contentSmt, station.getName(), contentW - pad, 0.0F, (contentW - headerH) * 0.45F - pad * 2.0F, headerH, true, facing);
			}
		}

		final float colW = layout.columnWidth;
		final float rowH = layout.rowHeight;
		final float pad = (rowH * 0.25F) / 2.0F;
		final float tileSize = rowH - pad * 2.0F;

		for (int gIdx = 0, gCount = groups.size(); gIdx < gCount; gIdx++) {
			final ExitBoardContent.Group group = groups.get(gIdx);
			final float colX = layout.columnOf[gIdx] * colW;
			float curY = headerH + layout.rowOf[gIdx] * rowH;
			final boolean hasHeading = !group.heading.isEmpty();
			if (hasHeading) {
				drawExitTile(contentSmt, group.heading, colX + pad, curY + pad, tileSize, facing);
				curY += rowH;
			}
			final float indent = hasHeading ? rowH * 0.25F : 0.0F;
			final List<ExitBoardContent.Exit> exits = group.exits;
			for (int eIdx = 0, eCount = exits.size(); eIdx < eCount; eIdx++) {
				final ExitBoardContent.Exit exit = exits.get(eIdx);
				drawExitTile(contentSmt, exit.name, colX + indent + pad, curY + pad, tileSize, facing);
				final List<String> dests = exit.destinations;
				final int dCount = dests.size();
				for (int d = 0; d < dCount; d++) {
					drawText(
							contentSmt,
							dests.get(d),
							colX + indent + rowH + pad,
							curY + d * rowH,
							colW - indent - rowH - pad * 3.0F,
							rowH,
							false,
							facing
					);
				}
				curY += Math.max(1, dCount) * rowH;
			}
		}

		ci.cancel();
	}
}
