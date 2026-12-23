package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.VehicleModelBuildBudget;
import org.mtr.core.serializer.JsonReader;
import org.mtr.core.serializer.ReaderBase;
import org.mtr.mod.render.DynamicVehicleModel;
import org.mtr.mod.resource.CachedResource;
import org.mtr.mod.resource.ResourceProvider;
import org.mtr.mod.resource.VehicleModel;
import org.spongepowered.asm.mixin.Final;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/** Marks MTR's per-vehicle-model {@link CachedResource} instances for the bounded cold-build budget. */
@Mixin(value = VehicleModel.class, remap = false)
public abstract class VehicleModelCacheMarkerMixin {

	@Shadow
	@Final
	CachedResource<DynamicVehicleModel> cachedModel;

	@Inject(method = "<init>(Lorg/mtr/core/serializer/ReaderBase;Lorg/mtr/mod/resource/ResourceProvider;)V", at = @At("TAIL"))
	private void frankrail$registerModelCache(ReaderBase readerBase, ResourceProvider resourceProvider, CallbackInfo ci) {
		if (VehicleModelBuildBudget.isActive()) {
			VehicleModelBuildBudget.register(cachedModel);
		}
	}

	@Inject(method = "<init>(Lorg/mtr/core/serializer/ReaderBase;Lorg/mtr/core/serializer/JsonReader;Lorg/mtr/core/serializer/JsonReader;Ljava/lang/String;Lorg/mtr/mod/resource/ResourceProvider;)V", at = @At("TAIL"))
	private void frankrail$registerModelCache2(ReaderBase readerBase, JsonReader modelPropertiesJsonReader, JsonReader positionDefinitionsJsonReader, String id, ResourceProvider resourceProvider, CallbackInfo ci) {
		if (VehicleModelBuildBudget.isActive()) {
			VehicleModelBuildBudget.register(cachedModel);
		}
	}

	@Inject(method = "<init>(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZLorg/mtr/mod/resource/ResourceProvider;)V", at = @At("TAIL"))
	private void frankrail$registerLegacyModelCache(String modelResource, String textureResource, String modelPropertiesResource, String positionDefinitionsResource, boolean flipTextureV, ResourceProvider resourceProvider, CallbackInfo ci) {
		if (VehicleModelBuildBudget.isActive()) {
			VehicleModelBuildBudget.register(cachedModel);
		}
	}
}
