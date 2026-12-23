package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.NativeBridge;
import org.mtr.core.data.RailMath;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

import java.nio.ByteBuffer;

/**
 * Offloads dense rail spline tessellation ({@link RailMath#render} when {@code interval <= 0.5}
 * and {@code offsetRadius1 != offsetRadius2}, i.e., rail mesh building & rendering) to Rust's
 * zero-allocation native spline tessellator, avoiding hundreds of {@code org.mtr.core.tool.Vector}
 * allocations per rail.
 */
@Mixin(value = RailMath.class, remap = false)
public abstract class RailMathMixin {

	@Unique
	private static final int INITIAL_SEG_CAP = 2048;

	@Unique
	private static final int MAX_SEG_CAP = 65536;

	@Unique
	private static final ThreadLocal<ByteBuffer> DESC_BUF =
			ThreadLocal.withInitial(() -> NativeBridge.allocDirect(NativeBridge.RAIL_MATH_DESC_BYTES));

	@Unique
	private static final ThreadLocal<ByteBuffer> SEG_BUF =
			ThreadLocal.withInitial(() -> NativeBridge.allocDirect(INITIAL_SEG_CAP * 80));

	@Shadow
	public abstract double getLength();

	@Inject(method = "render(Lorg/mtr/core/data/RailMath$RenderRail;DFF)V", at = @At("HEAD"), cancellable = true)
	private void frankrail$renderNative(RailMath.RenderRail renderRail, double interval, float offsetRadius1, float offsetRadius2, CallbackInfo ci) {
		if (!FrankRailRustBridge.isRustActive() || interval <= 0.0 || interval > 0.51 || offsetRadius1 == offsetRadius2) {
			return;
		}
		final double len = getLength();
		if (len < 4.0) {
			return;
		}
		final int estSegs = (int) Math.ceil(len / interval) + 16;
		ByteBuffer outBuf = SEG_BUF.get();
		final int neededBytes = estSegs * 80;
		if (outBuf.capacity() < neededBytes) {
			final int newCap = Math.min(MAX_SEG_CAP * 80, Math.max(neededBytes, outBuf.capacity() * 2));
			if (newCap < neededBytes) {
				return; // rail exceeds safe buffer cap; fall back to vanilla Java RailMath.render
			}
			outBuf = NativeBridge.allocDirect(newCap);
			SEG_BUF.set(outBuf);
		}

		final ByteBuffer descBuf = DESC_BUF.get();
		NativeBridge.packRailMathDesc(descBuf, 0, (RailMath) (Object) this, 0);
		int segs = NativeBridge.nativeTessellateSingleRail(descBuf, interval, offsetRadius1, offsetRadius2, outBuf);
		if (segs == -1) {
			// Explicit buffer overflow signaled by Rust (-1): grow up to MAX_SEG_CAP and retry once
			final int grownCap = Math.min(MAX_SEG_CAP * 80, outBuf.capacity() * 2);
			if (grownCap > outBuf.capacity()) {
				outBuf = NativeBridge.allocDirect(grownCap);
				SEG_BUF.set(outBuf);
				segs = NativeBridge.nativeTessellateSingleRail(descBuf, interval, offsetRadius1, offsetRadius2, outBuf);
			}
		}
		if (segs < 0) {
			return; // overflow or error: fall back cleanly to vanilla Java (NEVER silently truncate!)
		}

		FrankRailRustBridge.HOOK_RAIL_TESSELLATE.incrementAndGet();
		for (int i = 0; i < segs; i++) {
			final int off = i * 80;
			renderRail.renderRail(
					outBuf.getDouble(off),
					outBuf.getDouble(off + 8),
					outBuf.getDouble(off + 16),
					outBuf.getDouble(off + 24),
					outBuf.getDouble(off + 32),
					outBuf.getDouble(off + 40),
					outBuf.getDouble(off + 48),
					outBuf.getDouble(off + 56),
					outBuf.getDouble(off + 64),
					outBuf.getDouble(off + 72)
			);
		}
		ci.cancel();
	}
}
