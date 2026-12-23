package ai.frankrail.rustbridge.mixin;

import ai.frankrail.rustbridge.ClientDynTexBridge;
import ai.frankrail.rustbridge.FrankRailRustBridgeClient;
import org.mtr.mod.client.DynamicTextureCache;
import org.mtr.mod.data.IGui;
import org.mtr.mod.route.RouteMapPurpose;
import org.mtr.mod.route.RouteSignStyleMode;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.util.Set;

/**
 * Routes {@link DynamicTextureCache} per-frame hot lookups through Rust's native 128-bit TTL slot table,
 * eliminating per-frame {@code String.format}, canonical regex validation, and key allocations across
 * direction arrows, route signs, route maps, color strips, single-row &amp; tall station names, sign text,
 * route squares, and exit letters.
 */
@Mixin(value = DynamicTextureCache.class, remap = false)
public abstract class DynamicTextureCacheMixin {

	@Unique private static final long TAG_DIR_ARROW = 0x1111_0000_0000_0001L;
	@Unique private static final long TAG_ROUTE_SIGN = 0x2222_0000_0000_0002L;
	@Unique private static final long TAG_ROUTE_MAP = 0x3333_0000_0000_0003L;
	@Unique private static final long TAG_COLOR_STRIP = 0x4444_0000_0000_0004L;
	@Unique private static final long TAG_SINGLE_ROW_NAME = 0x5555_0000_0000_0005L;
	@Unique private static final long TAG_TALL_STATION_NAME = 0x6666_0000_0000_0006L;
	@Unique private static final long TAG_STATION_NAME = 0x7777_0000_0000_0007L;
	@Unique private static final long TAG_SIGN_TEXT = 0x8888_0000_0000_0008L;
	@Unique private static final long TAG_ROUTE_SQUARE = 0x9999_0000_0000_0009L;
	@Unique private static final long TAG_EXIT_SIGN = 0xAAAA_0000_0000_000AL;

	// ---- getDirectionArrow ----
	@Inject(method = "getDirectionArrow", at = @At("HEAD"), cancellable = true)
	private void frankrail$dirArrowHead(long platformId, boolean hasLeft, boolean hasRight, IGui.HorizontalAlignment align, boolean showToString, float paddingScale, float aspectRatio, int bgColor, int textColor, int transparentColor, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable()) return;
		final long lo = frankrail$dirArrowLo(platformId, hasLeft, hasRight, align, showToString, paddingScale);
		final long hi = frankrail$dirArrowHi(aspectRatio, bgColor, textColor, transparentColor);
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, null);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getDirectionArrow", at = @At("RETURN"))
	private void frankrail$dirArrowReturn(long platformId, boolean hasLeft, boolean hasRight, IGui.HorizontalAlignment align, boolean showToString, float paddingScale, float aspectRatio, int bgColor, int textColor, int transparentColor, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || cir.getReturnValue() == null) return;
		final long lo = frankrail$dirArrowLo(platformId, hasLeft, hasRight, align, showToString, paddingScale);
		final long hi = frankrail$dirArrowHi(aspectRatio, bgColor, textColor, transparentColor);
		ClientDynTexBridge.store(lo, hi, null, cir.getReturnValue());
	}

	// ---- getRouteSignMap(Set, RouteSignStyleMode, String, float) ----
	@Inject(method = "getRouteSignMap(Ljava/util/Set;Lorg/mtr/mod/route/RouteSignStyleMode;Ljava/lang/String;F)Lorg/mtr/mod/client/DynamicTextureCache$DynamicResource;", at = @At("HEAD"), cancellable = true)
	private void frankrail$routeSignHead(Set<Long> platformIds, RouteSignStyleMode styleMode, String customPlatformHeader, float aspectRatio, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || platformIds == null) return;
		final long lo = frankrail$routeSignLo(platformIds, styleMode);
		final long hi = frankrail$routeSignHi(platformIds, customPlatformHeader, aspectRatio);
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, customPlatformHeader);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getRouteSignMap(Ljava/util/Set;Lorg/mtr/mod/route/RouteSignStyleMode;Ljava/lang/String;F)Lorg/mtr/mod/client/DynamicTextureCache$DynamicResource;", at = @At("RETURN"))
	private void frankrail$routeSignReturn(Set<Long> platformIds, RouteSignStyleMode styleMode, String customPlatformHeader, float aspectRatio, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || platformIds == null || cir.getReturnValue() == null) return;
		final long lo = frankrail$routeSignLo(platformIds, styleMode);
		final long hi = frankrail$routeSignHi(platformIds, customPlatformHeader, aspectRatio);
		ClientDynTexBridge.store(lo, hi, customPlatformHeader, cir.getReturnValue());
	}

	// ---- getRouteMap(long, RouteMapPurpose, boolean, boolean, float, boolean) ----
	@Inject(method = "getRouteMap(JLorg/mtr/mod/route/RouteMapPurpose;ZZFZ)Lorg/mtr/mod/client/DynamicTextureCache$DynamicResource;", at = @At("HEAD"), cancellable = true)
	private void frankrail$routeMapHead(long platformId, RouteMapPurpose purpose, boolean vertical, boolean flip, float aspectRatio, boolean transparentWhite, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable()) return;
		final long lo = ClientDynTexBridge.mix64(platformId ^ TAG_ROUTE_MAP);
		final long hi = frankrail$routeMapHi(purpose, vertical, flip, aspectRatio, transparentWhite);
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, null);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getRouteMap(JLorg/mtr/mod/route/RouteMapPurpose;ZZFZ)Lorg/mtr/mod/client/DynamicTextureCache$DynamicResource;", at = @At("RETURN"))
	private void frankrail$routeMapReturn(long platformId, RouteMapPurpose purpose, boolean vertical, boolean flip, float aspectRatio, boolean transparentWhite, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || cir.getReturnValue() == null) return;
		final long lo = ClientDynTexBridge.mix64(platformId ^ TAG_ROUTE_MAP);
		final long hi = frankrail$routeMapHi(purpose, vertical, flip, aspectRatio, transparentWhite);
		ClientDynTexBridge.store(lo, hi, null, cir.getReturnValue());
	}

	// ---- getColorStrip(long) ----
	@Inject(method = "getColorStrip", at = @At("HEAD"), cancellable = true)
	private void frankrail$colorStripHead(long platformId, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable()) return;
		final long lo = ClientDynTexBridge.mix64(platformId ^ TAG_COLOR_STRIP);
		final long hi = TAG_COLOR_STRIP ^ platformId;
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, null);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getColorStrip", at = @At("RETURN"))
	private void frankrail$colorStripReturn(long platformId, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || cir.getReturnValue() == null) return;
		final long lo = ClientDynTexBridge.mix64(platformId ^ TAG_COLOR_STRIP);
		final long hi = TAG_COLOR_STRIP ^ platformId;
		ClientDynTexBridge.store(lo, hi, null, cir.getReturnValue());
	}

	// ---- getSingleRowStationName(long, float) ----
	@Inject(method = "getSingleRowStationName", at = @At("HEAD"), cancellable = true)
	private void frankrail$singleRowNameHead(long platformId, float aspectRatio, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable()) return;
		final long lo = ClientDynTexBridge.mix64(platformId ^ TAG_SINGLE_ROW_NAME);
		final long hi = ClientDynTexBridge.mix64(TAG_SINGLE_ROW_NAME ^ ((long) Float.floatToRawIntBits(aspectRatio) << 32) ^ platformId);
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, null);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getSingleRowStationName", at = @At("RETURN"))
	private void frankrail$singleRowNameReturn(long platformId, float aspectRatio, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || cir.getReturnValue() == null) return;
		final long lo = ClientDynTexBridge.mix64(platformId ^ TAG_SINGLE_ROW_NAME);
		final long hi = ClientDynTexBridge.mix64(TAG_SINGLE_ROW_NAME ^ ((long) Float.floatToRawIntBits(aspectRatio) << 32) ^ platformId);
		ClientDynTexBridge.store(lo, hi, null, cir.getReturnValue());
	}

	// ---- getTallStationName(int, String, int, float) ----
	@Inject(method = "getTallStationName", at = @At("HEAD"), cancellable = true)
	private void frankrail$tallStationNameHead(int textColor, String stationName, int stationColor, float aspectRatio, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || stationName == null) return;
		final long lo = ClientDynTexBridge.mix64(TAG_TALL_STATION_NAME ^ (((long) textColor << 32) | (stationColor & 0xFFFF_FFFFL)));
		final long hi = ClientDynTexBridge.mix64((((long) stationName.hashCode()) << 32) | (Float.floatToRawIntBits(aspectRatio) & 0xFFFF_FFFFL));
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, stationName);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getTallStationName", at = @At("RETURN"))
	private void frankrail$tallStationNameReturn(int textColor, String stationName, int stationColor, float aspectRatio, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || stationName == null || cir.getReturnValue() == null) return;
		final long lo = ClientDynTexBridge.mix64(TAG_TALL_STATION_NAME ^ (((long) textColor << 32) | (stationColor & 0xFFFF_FFFFL)));
		final long hi = ClientDynTexBridge.mix64((((long) stationName.hashCode()) << 32) | (Float.floatToRawIntBits(aspectRatio) & 0xFFFF_FFFFL));
		ClientDynTexBridge.store(lo, hi, stationName, cir.getReturnValue());
	}

	// ---- getStationName(String, float) ----
	@Inject(method = "getStationName", at = @At("HEAD"), cancellable = true)
	private void frankrail$stationNameHead(String stationName, float aspectRatio, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || stationName == null) return;
		final long lo = ClientDynTexBridge.mix64(TAG_STATION_NAME ^ stationName.hashCode());
		final long hi = ClientDynTexBridge.mix64(TAG_STATION_NAME ^ (((long) stationName.length() << 32) | (Float.floatToRawIntBits(aspectRatio) & 0xFFFF_FFFFL)));
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, stationName);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getStationName", at = @At("RETURN"))
	private void frankrail$stationNameReturn(String stationName, float aspectRatio, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || stationName == null || cir.getReturnValue() == null) return;
		final long lo = ClientDynTexBridge.mix64(TAG_STATION_NAME ^ stationName.hashCode());
		final long hi = ClientDynTexBridge.mix64(TAG_STATION_NAME ^ (((long) stationName.length() << 32) | (Float.floatToRawIntBits(aspectRatio) & 0xFFFF_FFFFL)));
		ClientDynTexBridge.store(lo, hi, stationName, cir.getReturnValue());
	}

	// ---- getSignText(String, HorizontalAlignment, float, int, int) ----
	@Inject(method = "getSignText", at = @At("HEAD"), cancellable = true)
	private void frankrail$signTextHead(String text, IGui.HorizontalAlignment align, float paddingScale, int bgColor, int textColor, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || text == null) return;
		final long lo = frankrail$signTextLo(text, align, paddingScale);
		final long hi = ClientDynTexBridge.mix64(((long) bgColor << 32) | (textColor & 0xFFFF_FFFFL));
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, text);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getSignText", at = @At("RETURN"))
	private void frankrail$signTextReturn(String text, IGui.HorizontalAlignment align, float paddingScale, int bgColor, int textColor, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || text == null || cir.getReturnValue() == null) return;
		final long lo = frankrail$signTextLo(text, align, paddingScale);
		final long hi = ClientDynTexBridge.mix64(((long) bgColor << 32) | (textColor & 0xFFFF_FFFFL));
		ClientDynTexBridge.store(lo, hi, text, cir.getReturnValue());
	}

	// ---- getRouteSquare(long, int, String, HorizontalAlignment) ----
	@Inject(method = "getRouteSquare", at = @At("HEAD"), cancellable = true)
	private void frankrail$routeSquareHead(long routeId, int color, String routeName, IGui.HorizontalAlignment align, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || routeName == null) return;
		final long lo = ClientDynTexBridge.mix64(routeId ^ TAG_ROUTE_SQUARE) ^ ClientDynTexBridge.mix64(color);
		final long hi = ClientDynTexBridge.mix64(((long) routeName.hashCode() << 32) | ((align != null ? align.ordinal() : 7) & 0xFFFF_FFFFL));
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, routeName);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getRouteSquare", at = @At("RETURN"))
	private void frankrail$routeSquareReturn(long routeId, int color, String routeName, IGui.HorizontalAlignment align, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || routeName == null || cir.getReturnValue() == null) return;
		final long lo = ClientDynTexBridge.mix64(routeId ^ TAG_ROUTE_SQUARE) ^ ClientDynTexBridge.mix64(color);
		final long hi = ClientDynTexBridge.mix64(((long) routeName.hashCode() << 32) | ((align != null ? align.ordinal() : 7) & 0xFFFF_FFFFL));
		ClientDynTexBridge.store(lo, hi, routeName, cir.getReturnValue());
	}

	// ---- getExitSignLetter(String, String, int) ----
	@Inject(method = "getExitSignLetter", at = @At("HEAD"), cancellable = true)
	private void frankrail$exitSignHead(String exitLetter, String exitNumber, int bgColor, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || exitLetter == null || exitNumber == null || exitLetter.length() > 2 || exitNumber.length() > 2) return;
		final long lo = frankrail$exitSignLo(exitLetter, bgColor);
		final long hi = frankrail$exitSignHi(exitLetter, exitNumber);
		final DynamicTextureCache.DynamicResource res = ClientDynTexBridge.lookup(lo, hi, null);
		if (res != null) cir.setReturnValue(res);
	}

	@Inject(method = "getExitSignLetter", at = @At("RETURN"))
	private void frankrail$exitSignReturn(String exitLetter, String exitNumber, int bgColor, CallbackInfoReturnable<DynamicTextureCache.DynamicResource> cir) {
		if (!ClientDynTexBridge.usable() || exitLetter == null || exitNumber == null || exitLetter.length() > 2 || exitNumber.length() > 2 || cir.getReturnValue() == null) return;
		final long lo = frankrail$exitSignLo(exitLetter, bgColor);
		final long hi = frankrail$exitSignHi(exitLetter, exitNumber);
		ClientDynTexBridge.store(lo, hi, null, cir.getReturnValue());
	}

	// ---- Invalidation hooks ----
	@Inject(method = "reload", at = @At("HEAD"))
	private void frankrail$reload(CallbackInfo ci) { FrankRailRustBridgeClient.invalidateAllClientNative("reload"); }

	@Inject(method = "onWorldReset", at = @At("HEAD"))
	private void frankrail$worldReset(CallbackInfo ci) { FrankRailRustBridgeClient.invalidateAllClientNative("onWorldReset"); }

	@Inject(method = "onRouteDataChanged", at = @At("HEAD"))
	private void frankrail$routeDataChanged(CallbackInfo ci) { FrankRailRustBridgeClient.invalidateAllClientNative("onRouteDataChanged"); }

	@Inject(method = "onRouteVariantChanged", at = @At("HEAD"))
	private void frankrail$routeVariantChanged(CallbackInfo ci) { FrankRailRustBridgeClient.invalidateAllClientNative("onRouteVariantChanged"); }

	@Inject(method = "refresh", at = @At("HEAD"))
	private void frankrail$refresh(CallbackInfo ci) { FrankRailRustBridgeClient.invalidateAllClientNative("refresh"); }

	@Inject(method = "destroyRouteAssetTexture", at = @At("HEAD"))
	private void frankrail$destroyRouteAssetTexture(CallbackInfo ci) { FrankRailRustBridgeClient.invalidateAllClientNative("destroyRouteAssetTexture"); }

	// ---- Zero-allocation 128-bit key encoders ----
	@Unique
	private static long frankrail$dirArrowLo(long platformId, boolean hasLeft, boolean hasRight, IGui.HorizontalAlignment align, boolean showToString, float paddingScale) {
		long flags = (hasLeft ? 1L : 0L) | (hasRight ? 2L : 0L) | (showToString ? 4L : 0L) | ((long) (align != null ? align.ordinal() : 7) << 4);
		flags |= ((long) Float.floatToRawIntBits(paddingScale)) << 16;
		return ClientDynTexBridge.mix64(platformId ^ TAG_DIR_ARROW) ^ ClientDynTexBridge.mix64(flags);
	}

	@Unique
	private static long frankrail$dirArrowHi(float aspectRatio, int bgColor, int textColor, int transparentColor) {
		final long a = ((long) Float.floatToRawIntBits(aspectRatio) << 32) | (bgColor & 0xFFFF_FFFFL);
		final long b = ((long) textColor << 32) | (transparentColor & 0xFFFF_FFFFL);
		return ClientDynTexBridge.mix64(a) ^ Long.rotateLeft(ClientDynTexBridge.mix64(b), 19);
	}

	@Unique
	private static long frankrail$routeSignLo(Set<Long> platformIds, RouteSignStyleMode styleMode) {
		long sum = 0L;
		long xor = TAG_ROUTE_SIGN ^ ((long) platformIds.size() << 48) ^ (styleMode != null ? styleMode.ordinal() : 15);
		for (final Long pid : platformIds) {
			if (pid != null) {
				final long m = ClientDynTexBridge.mix64(pid);
				sum += m;
				xor ^= Long.rotateLeft(m, 13);
			}
		}
		return sum ^ xor;
	}

	@Unique
	private static long frankrail$routeSignHi(Set<Long> platformIds, String header, float aspectRatio) {
		long prod = 0x9e3779b97f4a7c15L;
		for (final Long pid : platformIds) {
			if (pid != null) {
				prod ^= ClientDynTexBridge.mix64(pid ^ 0x517cc1b727220a95L);
			}
		}
		final long h = ((long) (header != null ? header.hashCode() : 0) << 32) | (Float.floatToRawIntBits(aspectRatio) & 0xFFFF_FFFFL);
		return prod ^ ClientDynTexBridge.mix64(h);
	}

	@Unique
	private static long frankrail$routeMapHi(RouteMapPurpose purpose, boolean vertical, boolean flip, float aspectRatio, boolean transparentWhite) {
		final long flags = (vertical ? 1L : 0L) | (flip ? 2L : 0L) | (transparentWhite ? 4L : 0L) | ((long) (purpose != null ? purpose.ordinal() : 7) << 4);
		return ClientDynTexBridge.mix64((flags << 32) | (Float.floatToRawIntBits(aspectRatio) & 0xFFFF_FFFFL));
	}

	@Unique
	private static long frankrail$signTextLo(String text, IGui.HorizontalAlignment align, float paddingScale) {
		final long a = ((long) text.hashCode() << 32) | (Float.floatToRawIntBits(paddingScale) & 0xFFFF_FFFFL);
		return ClientDynTexBridge.mix64(a ^ TAG_SIGN_TEXT) ^ ((long) (align != null ? align.ordinal() : 7) << 56);
	}

	@Unique
	private static long frankrail$exitSignLo(String exitLetter, int bgColor) {
		final long c0 = exitLetter.length() > 0 ? exitLetter.charAt(0) : 0L;
		final long c1 = exitLetter.length() > 1 ? exitLetter.charAt(1) : 0L;
		return TAG_EXIT_SIGN ^ ((long) bgColor << 32) ^ (c0 | (c1 << 16));
	}

	@Unique
	private static long frankrail$exitSignHi(String exitLetter, String exitNumber) {
		final long n0 = exitNumber.length() > 0 ? exitNumber.charAt(0) : 0L;
		final long n1 = exitNumber.length() > 1 ? exitNumber.charAt(1) : 0L;
		return (n0 | (n1 << 16)) | ((long) exitLetter.length() << 48) | ((long) exitNumber.length() << 56);
	}
}
