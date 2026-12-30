package ai.frankrail.rustbridge;

/**
 * Pure door-leaf pairing helper shared by {@code DoorBlockEntityMixin} and {@code RenderPSDAPGDoorMixin}.
 * Resolves swapped {@code side=left}/{@code side=right} two-leaf PSD/APG door pairs so both leaves
 * synchronize {@code doorValue} and slide outward instead of crossing through each other.
 */
public final class DoorPairingResolver {

	private DoorPairingResolver() {
	}

	public static boolean resolveSideRight(
			boolean declaredRight,
			boolean expectedPartnerMatches,
			boolean oppositePartnerMatchesOppositeSide,
			boolean isTripleHorizontal
	) {
		if (isTripleHorizontal) {
			return declaredRight;
		}
		if (!expectedPartnerMatches && oppositePartnerMatchesOppositeSide) {
			return !declaredRight;
		}
		return declaredRight;
	}
}
