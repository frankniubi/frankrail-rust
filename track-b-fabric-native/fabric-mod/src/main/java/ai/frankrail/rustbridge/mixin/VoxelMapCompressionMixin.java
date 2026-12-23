package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.FrankRailRustBridge;
import ai.frankrail.rustbridge.VoxelMapCompressionHelper;
import com.mamiyaotaru.voxelmap.util.CompressionUtils;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.io.IOException;
import java.util.zip.DataFormatException;

/**
 * Optional VoxelMap mixin eliminating {@code ByteArrayOutputStream} {@code >= 2 MB} G1 Humongous
 * Allocations inside {@link CompressionUtils#decompress(byte[])} &amp; {@link CompressionUtils#compress(byte[])} (P4).
 */
@Mixin(value = CompressionUtils.class, remap = false)
public abstract class VoxelMapCompressionMixin {

	@Inject(method = "compress", at = @At("HEAD"), cancellable = true, require = 0)
	private static void frankrail$compressPooled(byte[] dataToCompress, CallbackInfoReturnable<byte[]> cir) throws IOException {
		if (!FrankRailRustBridge.isVoxelMapPoolEnabled() || dataToCompress == null) {
			return;
		}
		cir.setReturnValue(VoxelMapCompressionHelper.compress(dataToCompress));
	}

	@Inject(method = "decompress", at = @At("HEAD"), cancellable = true, require = 0)
	private static void frankrail$decompressPooled(byte[] dataToDecompress, CallbackInfoReturnable<byte[]> cir) throws IOException, DataFormatException {
		if (!FrankRailRustBridge.isVoxelMapPoolEnabled() || dataToDecompress == null) {
			return;
		}
		cir.setReturnValue(VoxelMapCompressionHelper.decompress(dataToDecompress));
	}
}
