package ai.frankrail.rustbridge.mixin;

import org.mtr.core.data.Position;
import org.mtr.core.generated.data.RailSchema;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.LongArrayList;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Accessor;

@Mixin(value = RailSchema.class, remap = false)
public interface RailSchemaAccessor {
	@Accessor("position1") Position frankrail$getPosition1();
	@Accessor("position2") Position frankrail$getPosition2();
	@Accessor("signalColors") LongArrayList frankrail$getSignalColors();
}
