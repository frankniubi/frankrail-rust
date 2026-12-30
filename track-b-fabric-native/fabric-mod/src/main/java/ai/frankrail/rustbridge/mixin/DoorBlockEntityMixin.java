package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.DoorBlockEntityFastAccess;
import ai.frankrail.rustbridge.DoorPairingResolver;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import net.minecraft.block.Block;
import net.minecraft.block.BlockState;
import net.minecraft.block.entity.BlockEntity;
import net.minecraft.state.property.Property;
import net.minecraft.util.math.BlockPos;
import net.minecraft.util.math.Direction;
import net.minecraft.world.World;
import org.mtr.mod.block.BlockAPGGlass;
import org.mtr.mod.block.BlockPSDAPGDoorBase;
import org.mtr.mod.block.BlockPSDAPGGlassEndBase;
import org.mtr.mod.block.BlockPSDGlassEnd;
import org.mtr.mod.block.IBlock;
import org.mtr.mod.block.TripleHorizontalBlock;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/**
 * Optimizes {@link BlockPSDAPGDoorBase.BlockEntityBase#tick(float)} and {@link BlockPSDAPGDoorBase.BlockEntityBase#getDoorValue()}:
 * <ul>
 *   <li>Caches redstone power once per Minecraft game tick ({@code world.getTime()}) using zero-alloc {@link BlockPos.Mutable}
 *       (100% exact latency since redstone only updates at 20 Hz, eliminating 6x redundant checks at 120 FPS).</li>
 *   <li>Caches bottom self &amp; paired neighbor door {@code BlockEntityBase} references (plus swapped-leaf effective side resolution)
 *       for 20 game ticks (~1 s), eliminating per-frame chunk block-state/block-entity lookups and {@code BlockPos} allocations.</li>
 *   <li>Caches Type-2 APG light neighbor glass presence for 20 game ticks (~1 s).</li>
 * </ul>
 */
@Mixin(value = BlockPSDAPGDoorBase.BlockEntityBase.class, remap = false)
public abstract class DoorBlockEntityMixin implements DoorBlockEntityFastAccess {

	@Shadow private double doorValue;
	@Shadow private double doorOverrideValue;
	@Shadow private int doorTarget;

	@Unique private static final ThreadLocal<BlockPos.Mutable> MUTABLE_POS = ThreadLocal.withInitial(BlockPos.Mutable::new);

	@Unique private long frankrail$lastRedstoneTick = Long.MIN_VALUE;
	@Unique private boolean frankrail$lastRedstonePowered = false;

	@Unique private BlockState frankrail$cachedDoorState = null;
	@Unique private long frankrail$neighborCacheTick = Long.MIN_VALUE;
	@Unique private BlockPSDAPGDoorBase.BlockEntityBase frankrail$selfBottom = null;
	@Unique private BlockPSDAPGDoorBase.BlockEntityBase frankrail$neighborBottom = null;
	@Unique private boolean frankrail$effectiveSideRight = false;
	@Unique private Direction frankrail$partnerDir = Direction.EAST;

	@Unique private long frankrail$apgLightTick = Long.MIN_VALUE;
	@Unique private boolean frankrail$apgLightPresent = false;
	@Unique private Direction frankrail$apgLightFacing = null;
	@Unique private boolean frankrail$apgLightSide = false;

	@Override
	public double frankrail$getRawDoorValue() {
		return doorValue;
	}

	@Override
	public int frankrail$getDoorTarget() {
		return doorTarget;
	}

	@Override
	public boolean frankrail$isActivelyAnimating() {
		// Upper halves return immediately in tick(float) and inherit doorValue from their lower half;
		// they never transition state off-screen and are always safe to frustum-cull.
		final BlockState state = ((BlockEntity) (Object) this).getCachedState();
		if (frankrail$safeGet(state, BlockPSDAPGDoorBase.HALF.data, IBlock.DoubleBlockHalf.LOWER) == IBlock.DoubleBlockHalf.UPPER) {
			return false;
		}
		// Fresh closed lower doors default to doorTarget == 0, doorValue == 0.0 (idle);
		// only open/opening/closing lower doors (doorValue > 0, doorTarget > 0, or doorOverrideValue > 0) need off-screen ticking.
		return doorValue > 0.0 || doorTarget > 0 || doorOverrideValue > 0.0;
	}

	@Override
	public boolean frankrail$hasApgLightCached(World world, BlockPos pos, Direction facing, boolean sideRight) {
		final long nowTick = world.getTime();
		if (nowTick - frankrail$apgLightTick >= 20L
				|| nowTick < frankrail$apgLightTick
				|| frankrail$apgLightFacing != facing
				|| frankrail$apgLightSide != sideRight) {
			final Direction offsetDir = sideRight ? facing.rotateYClockwise() : facing.rotateYCounterclockwise();
			final BlockPos.Mutable m = MUTABLE_POS.get();
			m.set(pos.getX() + offsetDir.getOffsetX(), pos.getY(), pos.getZ() + offsetDir.getOffsetZ());
			final Block block = world.getBlockState(m).getBlock();
			frankrail$apgLightPresent = (block instanceof BlockAPGGlass
					|| (block instanceof BlockPSDAPGGlassEndBase && !(block instanceof BlockPSDGlassEnd)));
			frankrail$apgLightFacing = facing;
			frankrail$apgLightSide = sideRight;
			frankrail$apgLightTick = nowTick;
		}
		return frankrail$apgLightPresent;
	}

	@Override
	public boolean frankrail$getEffectiveSideRight() {
		final BlockEntity self = (BlockEntity) (Object) this;
		final World world = self.getWorld();
		final BlockState state = self.getCachedState();
		if (world == null) {
			return frankrail$safeGet(state, BlockPSDAPGDoorBase.SIDE.data, IBlock.EnumSide.LEFT) == IBlock.EnumSide.RIGHT;
		}
		frankrail$ensureNeighborCache(world, self.getPos(), state, world.getTime());
		return frankrail$effectiveSideRight;
	}

	@Inject(method = "tick(F)V", at = @At("HEAD"), cancellable = true)
	private void frankrail$tickFast(float tickDelta, CallbackInfo ci) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		final BlockEntity self = (BlockEntity) (Object) this;
		final World world = self.getWorld();
		if (world == null) {
			ci.cancel();
			return;
		}
		final BlockState state = self.getCachedState();
		if (frankrail$safeGet(state, BlockPSDAPGDoorBase.HALF.data, IBlock.DoubleBlockHalf.LOWER) == IBlock.DoubleBlockHalf.UPPER) {
			ci.cancel();
			return;
		}

		final long wt = world.getTime();
		if (wt != frankrail$lastRedstoneTick) {
			frankrail$lastRedstoneTick = wt;
			frankrail$ensureNeighborCache(world, self.getPos(), state, wt);
			frankrail$lastRedstonePowered = frankrail$checkRedstoneFast(world, self.getPos(), state, frankrail$partnerDir);
		}
		if (frankrail$lastRedstonePowered) {
			doorTarget = 2;
		}

		final double ticks = tickDelta * 20.0F;
		if (doorTarget == 2) {
			doorValue = Math.min(1.0, doorValue + ticks / 3200.0 * 2.0);
		}
		if (doorTarget >= 0) {
			doorTarget--;
		} else {
			doorValue = Math.max(doorOverrideValue, doorValue - ticks / 3200.0 * 2.0);
		}
		doorOverrideValue = 0.0;
		ci.cancel();
	}

	@Inject(method = "getDoorValue()D", at = @At("HEAD"), cancellable = true)
	private void frankrail$getDoorValueFast(CallbackInfoReturnable<Double> cir) {
		if (!FrankRailRustBridge.isEnabled()) {
			return;
		}
		final BlockEntity self = (BlockEntity) (Object) this;
		final World world = self.getWorld();
		if (world == null) {
			cir.setReturnValue(0.0);
			return;
		}
		final BlockState state = self.getCachedState();
		frankrail$ensureNeighborCache(world, self.getPos(), state, world.getTime());

		final BlockPSDAPGDoorBase.BlockEntityBase bottomSelf = frankrail$selfBottom;
		final BlockPSDAPGDoorBase.BlockEntityBase bottomNeighbor = frankrail$neighborBottom;
		final double v1 = bottomSelf == null ? 0.0 : ((DoorBlockEntityFastAccess) (Object) bottomSelf).frankrail$getRawDoorValue();
		final double v2 = bottomNeighbor == null ? 0.0 : ((DoorBlockEntityFastAccess) (Object) bottomNeighbor).frankrail$getRawDoorValue();
		cir.setReturnValue(Math.max(v1, v2));
	}

	@Unique
	private void frankrail$ensureNeighborCache(World world, BlockPos pos, BlockState state, long wt) {
		BlockPSDAPGDoorBase.BlockEntityBase bottomSelf = frankrail$selfBottom;
		BlockPSDAPGDoorBase.BlockEntityBase bottomNeighbor = frankrail$neighborBottom;

		final boolean needsRefresh = state != frankrail$cachedDoorState
				|| wt - frankrail$neighborCacheTick >= 20L
				|| wt < frankrail$neighborCacheTick
				|| bottomSelf == null
				|| ((BlockEntity) (Object) bottomSelf).isRemoved()
				|| (bottomNeighbor != null && ((BlockEntity) (Object) bottomNeighbor).isRemoved());

		if (!needsRefresh) {
			return;
		}

		final boolean isUpper = frankrail$safeGet(state, BlockPSDAPGDoorBase.HALF.data, IBlock.DoubleBlockHalf.LOWER) == IBlock.DoubleBlockHalf.UPPER;
		final Direction facing = frankrail$safeGet(state, BlockPSDAPGDoorBase.FACING.data, Direction.NORTH);
		final boolean declaredRight = frankrail$safeGet(state, BlockPSDAPGDoorBase.SIDE.data, IBlock.EnumSide.LEFT) == IBlock.EnumSide.RIGHT;
		final Block selfBlock = state.getBlock();
		final boolean isTriple = selfBlock instanceof TripleHorizontalBlock;
		final Direction expectedDir = declaredRight ? facing.rotateYCounterclockwise() : facing.rotateYClockwise();

		final BlockPos.Mutable m = MUTABLE_POS.get();
		boolean expectedMatches = false;
		boolean oppositeMatches = false;
		if (!isTriple) {
			m.set(pos.getX() + expectedDir.getOffsetX(), pos.getY(), pos.getZ() + expectedDir.getOffsetZ());
			expectedMatches = frankrail$isMatchingDoorLeaf(selfBlock, facing, isUpper, declaredRight, world.getBlockState(m), false);
			if (!expectedMatches) {
				final Direction oppDir = expectedDir.getOpposite();
				m.set(pos.getX() + oppDir.getOffsetX(), pos.getY(), pos.getZ() + oppDir.getOffsetZ());
				oppositeMatches = frankrail$isMatchingDoorLeaf(selfBlock, facing, isUpper, declaredRight, world.getBlockState(m), true);
			}
		}

		final boolean effectiveRight = DoorPairingResolver.resolveSideRight(declaredRight, expectedMatches, oppositeMatches, isTriple);
		final Direction sideDir = effectiveRight ? facing.rotateYCounterclockwise() : facing.rotateYClockwise();

		if (!isUpper) {
			bottomSelf = (BlockPSDAPGDoorBase.BlockEntityBase) (Object) this;
		} else {
			m.set(pos.getX(), pos.getY() - 1, pos.getZ());
			final BlockEntity be = world.getBlockEntity(m);
			bottomSelf = be instanceof BlockPSDAPGDoorBase.BlockEntityBase ? (BlockPSDAPGDoorBase.BlockEntityBase) be : null;
		}

		final int nx = pos.getX() + sideDir.getOffsetX();
		final int ny = pos.getY();
		final int nz = pos.getZ() + sideDir.getOffsetZ();
		m.set(nx, ny, nz);
		final BlockState neighborState = world.getBlockState(m);
		final boolean neighborUpper = frankrail$safeGet(neighborState, BlockPSDAPGDoorBase.HALF.data, IBlock.DoubleBlockHalf.LOWER) == IBlock.DoubleBlockHalf.UPPER;
		if (neighborUpper) {
			m.set(nx, ny - 1, nz);
		}
		final BlockEntity nbe = world.getBlockEntity(m);
		bottomNeighbor = nbe instanceof BlockPSDAPGDoorBase.BlockEntityBase ? (BlockPSDAPGDoorBase.BlockEntityBase) nbe : null;

		frankrail$cachedDoorState = state;
		frankrail$neighborCacheTick = wt;
		frankrail$selfBottom = bottomSelf;
		frankrail$neighborBottom = bottomNeighbor;
		frankrail$effectiveSideRight = effectiveRight;
		frankrail$partnerDir = sideDir;
	}

	@Unique
	private static boolean frankrail$isMatchingDoorLeaf(
			Block selfBlock,
			Direction selfFacing,
			boolean selfUpper,
			boolean selfRight,
			BlockState candidateState,
			boolean requireOppositeSide
	) {
		if (candidateState == null || !candidateState.isOf(selfBlock) || candidateState.getBlock() instanceof TripleHorizontalBlock) {
			return false;
		}
		if (frankrail$safeGet(candidateState, BlockPSDAPGDoorBase.FACING.data, Direction.NORTH) != selfFacing) {
			return false;
		}
		final boolean candidateUpper = frankrail$safeGet(candidateState, BlockPSDAPGDoorBase.HALF.data, IBlock.DoubleBlockHalf.LOWER) == IBlock.DoubleBlockHalf.UPPER;
		if (candidateUpper != selfUpper) {
			return false;
		}
		if (requireOppositeSide) {
			final boolean candidateRight = frankrail$safeGet(candidateState, BlockPSDAPGDoorBase.SIDE.data, IBlock.EnumSide.LEFT) == IBlock.EnumSide.RIGHT;
			return candidateRight != selfRight;
		}
		return true;
	}

	@Unique
	private static boolean frankrail$checkRedstoneFast(World world, BlockPos pos, BlockState state, Direction sideDir) {
		if (!frankrail$safeGet(state, BlockPSDAPGDoorBase.UNLOCKED.data, Boolean.FALSE)) {
			return false;
		}
		final int px = pos.getX();
		final int py = pos.getY();
		final int pz = pos.getZ();
		final int sx = sideDir.getOffsetX();
		final int sz = sideDir.getOffsetZ();
		final BlockPos.Mutable m = MUTABLE_POS.get();
		for (int depth = 2; depth <= 3; depth++) {
			final int cy = py - depth;
			m.set(px, cy, pz);
			if (world.isEmittingRedstonePower(m, Direction.UP)) {
				return true;
			}
			m.set(px + sx, cy, pz + sz);
			if (world.isEmittingRedstonePower(m, Direction.UP)) {
				return true;
			}
		}
		return false;
	}

	@Unique
	@SuppressWarnings("unchecked")
	private static <V extends Comparable<V>> V frankrail$safeGet(BlockState state, Property<?> prop, V fallback) {
		if (state == null || prop == null || !state.contains(prop)) {
			return fallback;
		}
		final Object v = state.get(prop);
		return v != null ? (V) v : fallback;
	}
}
