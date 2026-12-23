package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientRenderFrustum;
import ai.frankrail.rustbridge.FrankRailRustBridge;
import net.minecraft.block.BlockState;
import net.minecraft.client.particle.CampfireSmokeParticle;
import net.minecraft.client.particle.Particle;
import net.minecraft.client.world.ClientWorld;
import net.minecraft.util.math.BlockPos;
import net.minecraft.util.math.MathHelper;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Eliminates expensive {@code BlockCollisionSpliterator} voxel collision checks on distant
 * {@link CampfireSmokeParticle} instances ({@code 9.0%} of Render thread!) while preserving
 * 100% vanilla collision within {@code -Dfrankrail.smokeCollisionDist} blocks (default 20)
 * and lightweight roof/ceiling blocking beyond near range (P6).
 */
@Mixin(Particle.class)
public abstract class ParticleOptMixin {

	@Unique private static final BlockPos.Mutable FRANKRAIL_SMOKE_POS = new BlockPos.Mutable();

	@Shadow @Final protected ClientWorld world;
	@Shadow protected double x;
	@Shadow protected double y;
	@Shadow protected double z;
	@Shadow protected int age;
	@Shadow protected boolean collidesWithWorld;
	@Shadow private boolean stopped;

	@Shadow
	public abstract void setPos(double x, double y, double z);

	@Unique private boolean frankrail$skippedCollision = false;
	@Unique private boolean frankrail$cachedBlockedAbove = false;

	@Inject(method = "move(DDD)V", at = @At("HEAD"), cancellable = true)
	private void frankrail$fastDistantCampfireSmokeMove(double dx, double dy, double dz, CallbackInfo ci) {
		if (!FrankRailRustBridge.isParticleOptEnabled()
				|| !((Object) this instanceof CampfireSmokeParticle)
				|| this.stopped
				|| !this.collidesWithWorld) {
			return;
		}
		if (ClientRenderFrustum.hasCameraPos()
				&& ClientRenderFrustum.distanceSqToCamera(this.x, this.y, this.z) > FrankRailRustBridge.SMOKE_COLLISION_DIST_SQ) {
			final double nx = this.x + dx;
			final double ny = this.y + dy;
			final double nz = this.z + dz;
			// Lightweight roof/ceiling check throttled to every 4th tick (campfire smoke rises ~0.005 blk/tick)
			if ((this.age & 3) == 0 || !this.frankrail$skippedCollision) {
				final BlockState nextState = this.world.getBlockState(
						FRANKRAIL_SMOKE_POS.set(MathHelper.floor(nx), MathHelper.floor(ny), MathHelper.floor(nz))
				);
				this.frankrail$cachedBlockedAbove = !nextState.isAir();
			}
			this.x = nx;
			if (!this.frankrail$cachedBlockedAbove) {
				this.y = ny;
			}
			this.z = nz;
			this.frankrail$skippedCollision = true;
			FrankRailRustBridge.HOOK_PARTICLE_COLLISION_FAST.increment();
			ci.cancel();
			return;
		}
		if (this.frankrail$skippedCollision) {
			// Particle entered near range: resync bounding box before vanilla collision runs
			this.setPos(this.x, this.y, this.z);
			this.frankrail$skippedCollision = false;
		}
	}
}
