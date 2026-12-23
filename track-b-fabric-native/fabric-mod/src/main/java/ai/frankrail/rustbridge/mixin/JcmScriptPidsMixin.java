package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import com.lx862.jcm.mod.block.entity.PIDSBlockEntity;
import com.lx862.jcm.mod.data.pids.preset.PIDSPresetBase;
import com.lx862.jcm.mod.data.pids.preset.ScriptPIDSPreset;
import com.lx862.jcm.mod.scripting.JCMScripting;
import com.lx862.jcm.mod.scripting.pids.PIDSScriptInstance;
import com.lx862.mtrscripting.core.primitive.ScriptInstance;
import com.lx862.mtrscripting.core.primitive.UniqueKey;
import org.mtr.core.operation.ArrivalResponse;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.LongImmutableList;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectArrayList;
import org.mtr.mapping.holder.BlockPos;
import org.mtr.mapping.holder.Direction;
import org.mtr.mapping.holder.World;
import org.mtr.mapping.mapper.GraphicsHolder;
import org.mtr.mod.render.StoredMatrixTransformations;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

import java.util.WeakHashMap;

/**
 * Optional JCM mixin throttling redundant Rhino JS re-evaluations in {@link ScriptPIDSPreset#render}
 * ({@code pids_1a.js}, {@code 45.1 MB/s} on {@code pool-5-thread-1}!) to 5 Hz ({@code 200 ms}) when
 * arrivals, custom messages, row-hidden flags, and preset config are unchanged, while replaying the
 * cached {@code ScriptRenderManager} draw calls every frame for 100% identical visuals (P10).
 */
@Mixin(value = ScriptPIDSPreset.class, remap = false)
public abstract class JcmScriptPidsMixin extends PIDSPresetBase {

	@Unique private static final long REEVAL_INTERVAL_MS = 200L;
	@Unique private static final WeakHashMap<PIDSBlockEntity, CachedPidsScript> FRANKRAIL_PIDS_CACHE = new WeakHashMap<>();

	protected JcmScriptPidsMixin(String id, String name, org.mtr.mapping.holder.Identifier thumbnail, java.util.List<String> blacklist, boolean builtin) {
		super(id, name, thumbnail, blacklist, builtin);
	}

	@Unique
	private static final class CachedPidsScript {
		PIDSScriptInstance instance;
		String presetId;
		int width;
		int height;
		long stateHash;
		long lastEvalMs;
		boolean skipTailUpdate;
	}

	@Unique
	private static long computeStateHash(
			PIDSBlockEntity be,
			ObjectArrayList<ArrivalResponse> arrivals,
			boolean[] rowHidden
	) {
		long h = 1469598103934665603L;
		final String[] msgs = be.getCustomMessages();
		if (msgs != null) {
			for (int i = 0; i < msgs.length; i++) {
				final String m = msgs[i];
				h = (h ^ (m != null ? m.hashCode() : 0)) * 1099511628211L;
			}
		}
		if (rowHidden != null) {
			int mask = 0;
			for (int i = 0; i < rowHidden.length && i < 31; i++) {
				if (rowHidden[i]) mask |= (1 << i);
			}
			h = (h ^ mask) * 1099511628211L;
		}
		if (arrivals != null) {
			final int n = arrivals.size();
			h = (h ^ n) * 1099511628211L;
			final int limit = Math.min(n, 4);
			for (int i = 0; i < limit; i++) {
				final ArrivalResponse a = arrivals.get(i);
				if (a != null) {
					h = (h ^ a.getRouteId()) * 1099511628211L;
					h = (h ^ (a.getArrival() / 1000L)) * 1099511628211L;
					h = (h ^ a.getCarCount()) * 1099511628211L;
					final String dst = a.getDestination();
					if (dst != null) {
						h = (h ^ dst.hashCode()) * 1099511628211L;
					}
				}
			}
		}
		return h;
	}

	@Inject(method = "render", at = @At("HEAD"), cancellable = true, require = 0)
	private void frankrail$throttleScriptPidsHead(
			PIDSBlockEntity be,
			GraphicsHolder graphicsHolder,
			StoredMatrixTransformations storedMatrixTransformations,
			World world,
			BlockPos pos,
			Direction facing,
			LongImmutableList platforms,
			ObjectArrayList<ArrivalResponse> arrivals,
			boolean[] rowHidden,
			float tickDelta,
			int x,
			int y,
			int width,
			int height,
			int light,
			CallbackInfo ci
	) {
		if (!FrankRailRustBridge.isJcmOptEnabled() || be == null) {
			return;
		}
		final CachedPidsScript cached = FRANKRAIL_PIDS_CACHE.get(be);
		final String presetId = this.getId();
		final long stateHash = computeStateHash(be, arrivals, rowHidden);
		final long nowMs = System.currentTimeMillis();

		if (cached != null
				&& cached.instance != null
				&& !cached.instance.shouldInvalidate()
				&& presetId.equals(cached.presetId)
				&& cached.width == width
				&& cached.height == height
				&& cached.stateHash == stateHash
				&& (nowMs - cached.lastEvalMs) < REEVAL_INTERVAL_MS) {
			graphicsHolder.translate(0.0, 0.0, -0.005);
			cached.instance.getRenderManager().invoke(world, storedMatrixTransformations, facing, light);
			FrankRailRustBridge.HOOK_JCM_PIDS_THROTTLED.incrementAndGet();
			ci.cancel();
			return;
		}

		if (cached != null) {
			cached.stateHash = stateHash;
			cached.lastEvalMs = nowMs;
			cached.width = width;
			cached.height = height;
			cached.presetId = presetId;
			cached.skipTailUpdate = false;
		}
	}

	@Inject(method = "render", at = @At("TAIL"), require = 0)
	private void frankrail$throttleScriptPidsTail(
			PIDSBlockEntity be,
			GraphicsHolder graphicsHolder,
			StoredMatrixTransformations storedMatrixTransformations,
			World world,
			BlockPos pos,
			Direction facing,
			LongImmutableList platforms,
			ObjectArrayList<ArrivalResponse> arrivals,
			boolean[] rowHidden,
			float tickDelta,
			int x,
			int y,
			int width,
			int height,
			int light,
			CallbackInfo ci
	) {
		if (!FrankRailRustBridge.isJcmOptEnabled() || be == null) {
			return;
		}
		CachedPidsScript cached = FRANKRAIL_PIDS_CACHE.get(be);
		if (cached == null) {
			cached = new CachedPidsScript();
			cached.presetId = this.getId();
			cached.width = width;
			cached.height = height;
			cached.stateHash = computeStateHash(be, arrivals, rowHidden);
			cached.lastEvalMs = System.currentTimeMillis();
			FRANKRAIL_PIDS_CACHE.put(be, cached);
		}
		if (cached.instance == null || cached.instance.shouldInvalidate()) {
			final UniqueKey key = new UniqueKey("pids", this.getId(), pos.getX(), pos.getY(), pos.getZ());
			final ScriptInstance<?> inst = JCMScripting.getScriptManager().getInstanceManager().getInstance(key, () -> null);
			if (inst instanceof PIDSScriptInstance pidsInst) {
				cached.instance = pidsInst;
			}
		}
	}
}
