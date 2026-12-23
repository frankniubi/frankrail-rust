package ai.frankrail.rustbridge.mixin;

import org.mtr.core.data.Rail;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.Long2LongAVLTreeMap;
import org.mtr.libraries.it.unimi.dsi.fastutil.longs.LongArrayList;
import org.mtr.libraries.it.unimi.dsi.fastutil.objects.ObjectOpenHashSet;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.gen.Accessor;

@Mixin(value = Rail.class, remap = false)
public interface RailAccessor {
	@Accessor("manualBlockCooldown") long frankrail$getManualBlockCooldown();
	@Accessor("connectedRails1") ObjectOpenHashSet<Rail> frankrail$getConnectedRails1();
	@Accessor("connectedRails2") ObjectOpenHashSet<Rail> frankrail$getConnectedRails2();
	@Accessor("preBlockedVehicleIds") Long2LongAVLTreeMap frankrail$getPreBlockedVehicleIds();
	@Accessor("currentlyBlockedVehicleIds") Long2LongAVLTreeMap frankrail$getCurrentlyBlockedVehicleIds();
	@Accessor("preBlockedVehicleIdsOld") Long2LongAVLTreeMap frankrail$getPreBlockedVehicleIdsOld();
	@Accessor("currentlyBlockedVehicleIdsOld") Long2LongAVLTreeMap frankrail$getCurrentlyBlockedVehicleIdsOld();
	@Accessor("manualBlockColors") LongArrayList frankrail$getManualBlockColors();
}
