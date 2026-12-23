package ai.frankrail.rustbridge.mixin;

import org.mtr.core.data.Rail;
import org.mtr.core.data.RailMath;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Accessor;

@Mixin(value = RailMath.class, remap = false)
public interface RailMathAccessor {
	@Accessor("shape") Rail.Shape frankrail$getShape();
	@Accessor("verticalRadius") double frankrail$getVerticalRadius();
	@Accessor("h1") double frankrail$getH1();
	@Accessor("k1") double frankrail$getK1();
	@Accessor("h2") double frankrail$getH2();
	@Accessor("k2") double frankrail$getK2();
	@Accessor("r1") double frankrail$getR1();
	@Accessor("r2") double frankrail$getR2();
	@Accessor("tStart1") double frankrail$getTStart1();
	@Accessor("tEnd1") double frankrail$getTEnd1();
	@Accessor("tStart2") double frankrail$getTStart2();
	@Accessor("tEnd2") double frankrail$getTEnd2();
	@Accessor("yStart") long frankrail$getYStart();
	@Accessor("yEnd") long frankrail$getYEnd();
	@Accessor("reverseT1") boolean frankrail$getReverseT1();
	@Accessor("reverseT2") boolean frankrail$getReverseT2();
	@Accessor("isStraight1") boolean frankrail$getIsStraight1();
	@Accessor("isStraight2") boolean frankrail$getIsStraight2();
}
