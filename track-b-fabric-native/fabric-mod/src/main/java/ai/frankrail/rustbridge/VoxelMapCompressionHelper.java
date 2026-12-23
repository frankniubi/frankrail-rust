package ai.frankrail.rustbridge;

import java.io.IOException;
import java.util.ArrayList;
import java.util.zip.DataFormatException;
import java.util.zip.Deflater;
import java.util.zip.Inflater;

/**
 * Chunked zero-humongous-allocation zlib compress/decompress helper for VoxelMap (P4).
 * <p>
 * VoxelMap's {@code CompressionUtils.decompress()} allocates a fresh {@code Inflater} +
 * {@code ByteArrayOutputStream(data.length)} which doubles past {@code 2,048 KB} when expanding
 * {@code 1,152 KB} region arrays, triggering {@code 200-350 ms} G1Old Humongous GC pauses!
 * <p>
 * Using thread-local reset {@link Inflater}/{@link Deflater} instances + pooled {@code 64 KB} chunks
 * guarantees ZERO G1 humongous intermediate buffers while returning a bit-for-bit identical {@code byte[]}.
 */
public final class VoxelMapCompressionHelper {

	private static final int CHUNK_SIZE = 65536; // 64 KB — never humongous under any G1 region size
	private static final int MAX_POOLED_CHUNKS = 32; // up to 2 MB reusable scratch per thread

	private static final class Scratch {
		final Inflater inflater = new Inflater();
		final Deflater deflater = new Deflater(Deflater.BEST_SPEED); // level 1, exact match to VoxelMap
		final ArrayList<byte[]> pool = new ArrayList<>(16);
		final ArrayList<byte[]> active = new ArrayList<>(16);

		byte[] borrowChunk() {
			final int n = pool.size();
			return n > 0 ? pool.remove(n - 1) : new byte[CHUNK_SIZE];
		}

		void releaseActive() {
			for (int i = active.size() - 1; i >= 0; i--) {
				final byte[] chunk = active.remove(i);
				if (pool.size() < MAX_POOLED_CHUNKS) {
					pool.add(chunk);
				}
			}
		}
	}

	private static final ThreadLocal<Scratch> SCRATCH = ThreadLocal.withInitial(Scratch::new);

	private VoxelMapCompressionHelper() {
	}

	public static byte[] compress(byte[] dataToCompress) throws IOException {
		final Scratch s = SCRATCH.get();
		final Deflater def = s.deflater;
		def.reset();
		def.setLevel(Deflater.BEST_SPEED);
		def.setInput(dataToCompress);
		def.finish();

		int total = 0;
		int lastLen = 0;
		try {
			while (!def.finished()) {
				final byte[] chunk = s.borrowChunk();
				int filled = 0;
				while (filled < CHUNK_SIZE && !def.finished()) {
					final int n = def.deflate(chunk, filled, CHUNK_SIZE - filled);
					if (n == 0) {
						break;
					}
					filled += n;
				}
				if (filled > 0) {
					s.active.add(chunk);
					total += filled;
					lastLen = filled;
				} else {
					if (s.pool.size() < MAX_POOLED_CHUNKS) {
						s.pool.add(chunk);
					}
					break;
				}
			}
			return assemble(s.active, total, lastLen);
		} finally {
			def.reset();
			s.releaseActive();
		}
	}

	public static byte[] decompress(byte[] dataToDecompress) throws IOException, DataFormatException {
		final Scratch s = SCRATCH.get();
		final Inflater inf = s.inflater;
		inf.reset();
		inf.setInput(dataToDecompress);

		int total = 0;
		int lastLen = 0;
		try {
			while (!inf.finished()) {
				final byte[] chunk = s.borrowChunk();
				int filled = 0;
				while (filled < CHUNK_SIZE && !inf.finished()) {
					final int n = inf.inflate(chunk, filled, CHUNK_SIZE - filled);
					if (n == 0) {
						if (inf.needsInput() || inf.needsDictionary()) {
							break;
						}
					}
					filled += n;
				}
				if (filled > 0) {
					s.active.add(chunk);
					total += filled;
					lastLen = filled;
				} else {
					if (s.pool.size() < MAX_POOLED_CHUNKS) {
						s.pool.add(chunk);
					}
					break;
				}
				if (inf.needsInput() || inf.needsDictionary()) {
					break;
				}
			}
			FrankRailRustBridge.HOOK_VOXELMAP_DECOMPRESS.incrementAndGet();
			return assemble(s.active, total, lastLen);
		} finally {
			inf.reset();
			s.releaseActive();
		}
	}

	private static byte[] assemble(ArrayList<byte[]> chunks, int total, int lastLen) {
		final byte[] out = new byte[total];
		final int count = chunks.size();
		if (count == 0) {
			return out;
		}
		int offset = 0;
		for (int i = 0; i < count - 1; i++) {
			System.arraycopy(chunks.get(i), 0, out, offset, CHUNK_SIZE);
			offset += CHUNK_SIZE;
		}
		System.arraycopy(chunks.get(count - 1), 0, out, offset, lastLen);
		return out;
	}
}
