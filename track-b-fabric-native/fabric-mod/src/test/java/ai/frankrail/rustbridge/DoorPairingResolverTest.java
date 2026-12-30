package ai.frankrail.rustbridge;

import org.junit.jupiter.api.Assertions;
import org.junit.jupiter.api.Test;

import java.nio.file.Files;
import java.nio.file.Path;

public final class DoorPairingResolverTest {

	@Test
	public void resolvesNormalSwappedAdjacentIsolatedAndTripleDoors() {
		// Normal pair
		Assertions.assertFalse(DoorPairingResolver.resolveSideRight(false, true, false, false));
		Assertions.assertTrue(DoorPairingResolver.resolveSideRight(true, true, false, false));

		// Swapped pair: flips so both leaves slide outward into glass pockets
		Assertions.assertTrue(DoorPairingResolver.resolveSideRight(false, false, true, false));
		Assertions.assertFalse(DoorPairingResolver.resolveSideRight(true, false, true, false));

		// Adjacent normal pairs [L, R, L, R]: expected partner already matches
		Assertions.assertFalse(DoorPairingResolver.resolveSideRight(false, true, true, false));
		Assertions.assertTrue(DoorPairingResolver.resolveSideRight(true, true, true, false));

		// Single-block or orphan leaf
		Assertions.assertFalse(DoorPairingResolver.resolveSideRight(false, false, false, false));
		Assertions.assertTrue(DoorPairingResolver.resolveSideRight(true, false, false, false));

		// TripleHorizontalBlock (3-wide odd lift door) never flips
		Assertions.assertFalse(DoorPairingResolver.resolveSideRight(false, false, true, true));
		Assertions.assertTrue(DoorPairingResolver.resolveSideRight(true, false, true, true));
	}

	@Test
	public void mixinsWireEffectiveSideResolution() throws Exception {
		final Path mixinRoot = Path.of("src", "main", "java", "ai", "frankrail", "rustbridge", "mixin");
		final String beMixin = Files.readString(mixinRoot.resolve("DoorBlockEntityMixin.java"));
		final String renderMixin = Files.readString(mixinRoot.resolve("RenderPSDAPGDoorMixin.java"));
		Assertions.assertTrue(beMixin.contains("DoorPairingResolver.resolveSideRight("));
		Assertions.assertTrue(beMixin.contains("frankrail$getEffectiveSideRight()"));
		Assertions.assertTrue(renderMixin.contains("frankrail$getEffectiveSideRight()"));
	}
}
