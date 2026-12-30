package ai.frankrail.rustbridge;

import org.junit.jupiter.api.Assertions;
import org.junit.jupiter.api.Test;

import java.util.concurrent.atomic.AtomicInteger;

public final class ZeroAllocCullingDataProviderTest {

	@Test
	public void opaqueFullCubeCacheMemoizesAndDoesNotFalselyOccludeNonFullCubes() {
		final AtomicInteger evals = new AtomicInteger();

		// Non-opaque block (e.g. air, glass, APG/PSD) fast-rejects without calling evaluator
		Assertions.assertFalse(ZeroAllocCullingDataProvider.isOpaqueFullCubeCached(10, false, false, () -> {
			evals.incrementAndGet();
			return true;
		}));
		Assertions.assertEquals(0, evals.get());

		// Dynamic-bounds block (e.g. shulker box) fails open without caching
		Assertions.assertFalse(ZeroAllocCullingDataProvider.isOpaqueFullCubeCached(11, true, true, () -> {
			evals.incrementAndGet();
			return true;
		}));
		Assertions.assertEquals(0, evals.get());

		// Non-full-cube opaque block (e.g. MTR railway_sign / route_sign / pids_pole / fence / wall)
		// MUST return false and memoize so the shape evaluator runs only once.
		Assertions.assertFalse(ZeroAllocCullingDataProvider.isOpaqueFullCubeCached(100, true, false, () -> {
			evals.incrementAndGet();
			return false;
		}));
		Assertions.assertFalse(ZeroAllocCullingDataProvider.isOpaqueFullCubeCached(100, true, false, () -> {
			evals.incrementAndGet();
			return true; // cached false must win
		}));
		Assertions.assertEquals(1, evals.get());

		// True opaque full cube (e.g. stone, calcite) returns true and memoizes.
		Assertions.assertTrue(ZeroAllocCullingDataProvider.isOpaqueFullCubeCached(101, true, false, () -> {
			evals.incrementAndGet();
			return true;
		}));
		Assertions.assertTrue(ZeroAllocCullingDataProvider.isOpaqueFullCubeCached(101, true, false, () -> {
			evals.incrementAndGet();
			return false; // cached true must win
		}));
		Assertions.assertEquals(2, evals.get());

		// Raw ID beyond initial 4096 capacity grows table cleanly.
		Assertions.assertTrue(ZeroAllocCullingDataProvider.isOpaqueFullCubeCached(12000, true, false, () -> {
			evals.incrementAndGet();
			return true;
		}));
		Assertions.assertTrue(ZeroAllocCullingDataProvider.isOpaqueFullCubeCached(12000, true, false, () -> {
			evals.incrementAndGet();
			return false;
		}));
		Assertions.assertEquals(3, evals.get());

		// Evaluator exception fails open (false) and never throws to WorkerThread.
		Assertions.assertFalse(ZeroAllocCullingDataProvider.isOpaqueFullCubeCached(102, true, false, () -> {
			evals.incrementAndGet();
			throw new IllegalStateException("requires live world");
		}));
		Assertions.assertEquals(4, evals.get());
	}
}
