package ai.frankrail.rustbridge.mixin;

import net.minecraft.client.render.Frustum;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Invoker;

@Mixin(Frustum.class)
public interface FrustumInvoker {
	@Invoker("isVisible")
	boolean frankrail$isVisible(double minX, double minY, double minZ, double maxX, double maxY, double maxZ);
}
