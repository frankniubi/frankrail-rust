package ai.frankrail.rustbridge;

import com.mojang.blaze3d.systems.RenderSystem;
import net.minecraft.client.MinecraftClient;
import net.minecraft.client.font.TextRenderer;
import net.minecraft.client.render.BufferBuilder;
import net.minecraft.client.render.RenderLayer;
import net.minecraft.client.render.VertexConsumer;
import net.minecraft.client.render.VertexConsumerProvider;
import net.minecraft.text.LiteralTextContent;
import net.minecraft.text.OrderedText;
import net.minecraft.text.Style;
import net.minecraft.text.Text;
import net.minecraft.util.Language;
import org.joml.Matrix4f;

import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Objects;

/**
 * Shared frame-pass multi-layer text batcher &amp; bounded LRU {@link OrderedText} cache for MTR's
 * {@code GraphicsHolder.drawText} (P2).
 * <p>
 * Vanilla {@code GraphicsHolder.drawText} allocates a brand-new {@code VertexConsumerProvider.immediate(Tessellator)}
 * ({@code ~3.29 GB/min} of ImmediatelyFast {@code BatchableBufferSource}s), forces an immediate GPU flush per string
 * ({@code ~1.96 GB/min} {@code VertexBuffer} shader sampler concatenations + hundreds of tiny draw calls), and runs
 * ICU4J {@code Bidi} on every static {@code MutableText} ({@code ~2.35 GB/min}).
 * <p>
 * Uses a multi-layer {@link VertexConsumerProvider.Immediate} subclass ({@code <= 48} reusable per-font-page
 * {@link BufferBuilder}s) so interleaved ASCII, CJK, and custom MTR font atlas pages merge into ONE draw call
 * per font page per stage instead of flushing on every font-page transition!
 * Pure Minecraft {@link BufferBuilder} / {@link VertexConsumerProvider.Immediate} API — zero direct GL calls,
 * compatible with Vanilla, Sodium + ImmediatelyFast, and VulkanMod 0.5.2.
 */
public final class TextBatchBridge {

	private static final int FALLBACK_BUFFER_BYTES = 65536;
	private static final int LAYER_BUFFER_BYTES = 16384;
	private static final int MAX_TEXT_LAYERS = 48;
	private static final int MAX_ORDERED_CACHE = 2048;

	private static final class MultiLayerTextImmediate extends VertexConsumerProvider.Immediate {
		MultiLayerTextImmediate() {
			super(new BufferBuilder(FALLBACK_BUFFER_BYTES), new LinkedHashMap<>(32));
		}

		@Override
		public VertexConsumer getBuffer(RenderLayer renderLayer) {
			if (!this.layerBuffers.containsKey(renderLayer) && this.layerBuffers.size() < MAX_TEXT_LAYERS) {
				this.layerBuffers.put(renderLayer, new BufferBuilder(LAYER_BUFFER_BYTES));
			}
			return super.getBuffer(renderLayer);
		}
	}

	private static MultiLayerTextImmediate sharedImmediate;
	private static int batchDepth = 0;
	private static boolean hasPendingDraws = false;

	private static final class StyledTextKey {
		final String text;
		final Style style;
		final int hash;

		StyledTextKey(String text, Style style) {
			this.text = text;
			this.style = style;
			this.hash = 31 * text.hashCode() + style.hashCode();
		}

		@Override
		public int hashCode() {
			return hash;
		}

		@Override
		public boolean equals(Object obj) {
			if (this == obj) return true;
			if (!(obj instanceof StyledTextKey other)) return false;
			return this.hash == other.hash
					&& this.text.equals(other.text)
					&& Objects.equals(this.style, other.style);
		}
	}

	private static final LinkedHashMap<String, OrderedText> UNSTYLED_ORDERED_CACHE =
			new LinkedHashMap<>(256, 0.75f, true) {
				@Override
				protected boolean removeEldestEntry(Map.Entry<String, OrderedText> eldest) {
					return size() > MAX_ORDERED_CACHE;
				}
			};

	private static final LinkedHashMap<StyledTextKey, OrderedText> STYLED_ORDERED_CACHE =
			new LinkedHashMap<>(256, 0.75f, true) {
				@Override
				protected boolean removeEldestEntry(Map.Entry<StyledTextKey, OrderedText> eldest) {
					return size() > MAX_ORDERED_CACHE;
				}
			};

	private static Language cachedLanguageInstance;

	private TextBatchBridge() {
	}

	private static VertexConsumerProvider.Immediate getSharedImmediate() {
		if (sharedImmediate == null) {
			sharedImmediate = new MultiLayerTextImmediate();
		}
		return sharedImmediate;
	}

	public static void beginBatch() {
		if (!FrankRailRustBridge.isTextBatchEnabled() || !RenderSystem.isOnRenderThread()) {
			return;
		}
		batchDepth++;
	}

	public static void flushCurrentStage() {
		if (hasPendingDraws && sharedImmediate != null && RenderSystem.isOnRenderThread()) {
			hasPendingDraws = false;
			sharedImmediate.draw();
		}
	}

	public static void endBatch() {
		if (!RenderSystem.isOnRenderThread()) {
			return;
		}
		if (batchDepth > 0) {
			batchDepth--;
			if (batchDepth == 0) {
				flushCurrentStage();
			}
		} else if (hasPendingDraws) {
			flushCurrentStage();
		}
	}

	public static void clearCaches() {
		if (RenderSystem.isOnRenderThread()) {
			flushCurrentStage();
			batchDepth = 0;
		}
		UNSTYLED_ORDERED_CACHE.clear();
		STYLED_ORDERED_CACHE.clear();
		cachedLanguageInstance = null;
	}

	/**
	 * Resolves a simple literal {@link Text} to a cached {@link OrderedText}, skipping repeated ICU4J {@code Bidi}
	 * shaping on static/repeating PIDS &amp; sign strings while guaranteeing 100% bit-exact output (including RTL,
	 * CJK, formatting codes, and custom fonts in {@link Style}).
	 */
	public static OrderedText getCachedOrderedText(Text text) {
		if (text == null) {
			return OrderedText.EMPTY;
		}
		if (!text.getSiblings().isEmpty() || !(text.getContent() instanceof LiteralTextContent lit)) {
			return text.asOrderedText();
		}
		final String raw = lit.string();
		if (raw.isEmpty()) {
			return OrderedText.EMPTY;
		}
		if (raw.length() > 256) {
			return text.asOrderedText();
		}

		final Language lang = Language.getInstance();
		if (lang != cachedLanguageInstance) {
			UNSTYLED_ORDERED_CACHE.clear();
			STYLED_ORDERED_CACHE.clear();
			cachedLanguageInstance = lang;
		}

		final Style style = text.getStyle();
		if (style == null || style.isEmpty()) {
			OrderedText cached = UNSTYLED_ORDERED_CACHE.get(raw);
			if (cached != null) {
				FrankRailRustBridge.HOOK_TEXT_ORDER_CACHE_HITS.increment();
				return cached;
			}
			cached = lang.reorder(text);
			UNSTYLED_ORDERED_CACHE.put(raw, cached);
			return cached;
		}

		final StyledTextKey key = new StyledTextKey(raw, style);
		OrderedText cached = STYLED_ORDERED_CACHE.get(key);
		if (cached != null) {
			FrankRailRustBridge.HOOK_TEXT_ORDER_CACHE_HITS.increment();
			return cached;
		}
		cached = lang.reorder(text);
		STYLED_ORDERED_CACHE.put(key, cached);
		return cached;
	}

	public static void drawTextOrdered(OrderedText orderedText, int x, int y, int color, boolean shadow, int light, Matrix4f matrix) {
		final TextRenderer tr = MinecraftClient.getInstance().textRenderer;
		final VertexConsumerProvider.Immediate imm = getSharedImmediate();
		tr.draw(orderedText, (float) x, (float) y, color, shadow, matrix, imm, TextRenderer.TextLayerType.NORMAL, 0, light);
		finishDraw(imm);
	}

	public static void drawTextString(String text, int x, int y, int color, boolean shadow, int light, Matrix4f matrix) {
		final TextRenderer tr = MinecraftClient.getInstance().textRenderer;
		final VertexConsumerProvider.Immediate imm = getSharedImmediate();
		tr.draw(text, (float) x, (float) y, color, shadow, matrix, imm, TextRenderer.TextLayerType.NORMAL, 0, light);
		finishDraw(imm);
	}

	private static void finishDraw(VertexConsumerProvider.Immediate imm) {
		FrankRailRustBridge.HOOK_TEXT_BATCH_DRAWS.increment();
		if (batchDepth > 0 && RenderSystem.isOnRenderThread()) {
			hasPendingDraws = true;
		} else {
			hasPendingDraws = false;
			imm.draw();
		}
	}
}
