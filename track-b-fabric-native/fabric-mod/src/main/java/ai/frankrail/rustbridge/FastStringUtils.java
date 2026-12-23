package ai.frankrail.rustbridge;

/**
 * Zero-allocation / zero-exception fast string &amp; formatting helpers for MTR &amp; JCM hot loops (P5).
 * Every method maintains 100% behavioral parity with its vanilla Java/MTR/JCM counterpart.
 */
public final class FastStringUtils {

	private static final char[] UPPER_HEX = "0123456789ABCDEF".toCharArray();
	private static final String[] TWO_DIGITS = new String[60];

	static {
		for (int i = 0; i < 60; i++) {
			TWO_DIGITS[i] = new String(new char[]{(char) ('0' + (i / 10)), (char) ('0' + (i % 10))});
		}
	}

	private FastStringUtils() {
	}

	/**
	 * Zero-exception fast equivalent of {@code try { Double.parseDouble(s); return true; } catch (Exception e) { return false; }}.
	 * Matches Java's {@code FloatingDecimal.readJavaFormatString} rules including ASCII whitespace trimming,
	 * optional sign, decimals, exponents, trailing {@code f/F/d/D}, {@code NaN}, {@code Infinity}, and hex floats.
	 */
	public static boolean isJavaDouble(String s) {
		if (s == null) {
			return false;
		}
		int len = s.length();
		int i = 0;
		while (i < len && s.charAt(i) <= ' ') {
			i++;
		}
		while (len > i && s.charAt(len - 1) <= ' ') {
			len--;
		}
		if (i >= len) {
			return false;
		}

		char c = s.charAt(i);
		if (c == '+' || c == '-') {
			i++;
			if (i >= len) {
				return false;
			}
			c = s.charAt(i);
		}

		// Rare special literals & hex floats
		if (c == 'N') {
			return (len - i == 3) && s.charAt(i + 1) == 'a' && s.charAt(i + 2) == 'N';
		}
		if (c == 'I') {
			return (len - i == 8) && s.regionMatches(i, "Infinity", 0, 8);
		}
		if (c == '0' && i + 1 < len) {
			final char c1 = s.charAt(i + 1);
			if (c1 == 'x' || c1 == 'X') {
				return isJavaHexFloat(s, i + 2, len);
			}
		}

		boolean hasDigit = false;
		while (i < len) {
			c = s.charAt(i);
			if (c >= '0' && c <= '9') {
				hasDigit = true;
				i++;
			} else {
				break;
			}
		}

		if (i < len && s.charAt(i) == '.') {
			i++;
			while (i < len) {
				c = s.charAt(i);
				if (c >= '0' && c <= '9') {
					hasDigit = true;
					i++;
				} else {
					break;
				}
			}
		}

		if (!hasDigit) {
			return false;
		}

		if (i < len) {
			c = s.charAt(i);
			if (c == 'e' || c == 'E') {
				i++;
				if (i >= len) {
					return false;
				}
				c = s.charAt(i);
				if (c == '+' || c == '-') {
					i++;
					if (i >= len) {
						return false;
					}
				}
				boolean hasExpDigit = false;
				while (i < len) {
					c = s.charAt(i);
					if (c >= '0' && c <= '9') {
						hasExpDigit = true;
						i++;
					} else {
						break;
					}
				}
				if (!hasExpDigit) {
					return false;
				}
			}
		}

		if (i < len) {
			c = s.charAt(i);
			if (c == 'f' || c == 'F' || c == 'd' || c == 'D') {
				i++;
			}
		}

		return i == len;
	}

	private static boolean isJavaHexFloat(String s, int i, int len) {
		boolean hasHexDigit = false;
		while (i < len && isHexDigit(s.charAt(i))) {
			hasHexDigit = true;
			i++;
		}
		if (i < len && s.charAt(i) == '.') {
			i++;
			while (i < len && isHexDigit(s.charAt(i))) {
				hasHexDigit = true;
				i++;
			}
		}
		if (!hasHexDigit || i >= len) {
			return false;
		}
		char c = s.charAt(i);
		if (c != 'p' && c != 'P') {
			return false;
		}
		i++;
		if (i >= len) {
			return false;
		}
		c = s.charAt(i);
		if (c == '+' || c == '-') {
			i++;
			if (i >= len) {
				return false;
			}
		}
		boolean hasExpDigit = false;
		while (i < len) {
			c = s.charAt(i);
			if (c >= '0' && c <= '9') {
				hasExpDigit = true;
				i++;
			} else {
				break;
			}
		}
		if (!hasExpDigit) {
			return false;
		}
		if (i < len) {
			c = s.charAt(i);
			if (c == 'f' || c == 'F' || c == 'd' || c == 'D') {
				i++;
			}
		}
		return i == len;
	}

	private static boolean isHexDigit(char c) {
		return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
	}

	/**
	 * Exact zero-Formatter equivalent of:
	 * {@code String.format("%" + length + "s", Long.toHexString(value)).replace(' ', '0').toUpperCase(Locale.ENGLISH)}.
	 * Valid for {@code length > 0 && length <= 64}.
	 */
	public static String numberToPaddedHexString(long value, int length) {
		final int hexLen = value == 0L ? 1 : ((64 - Long.numberOfLeadingZeros(value)) + 3) >>> 2;
		final int outLen = Math.max(length, hexLen);
		final char[] buf = new char[outLen];
		final int padLen = outLen - hexLen;
		for (int i = 0; i < padLen; i++) {
			buf[i] = '0';
		}
		long v = value;
		for (int i = outLen - 1; i >= padLen; i--) {
			buf[i] = UPPER_HEX[(int) (v & 0xFL)];
			v >>>= 4;
		}
		return new String(buf);
	}

	/** Zero-alloc equivalent of {@code String.format("%02d", value)} for {@code 0 <= value < 60}. */
	public static String formatTwoDigits(long value) {
		if (value >= 0L && value < 60L) {
			return TWO_DIGITS[(int) value];
		}
		return value >= 0L && value < 10L ? ("0" + value) : Long.toString(value);
	}

	/**
	 * Exact regex-free equivalent of {@code str.split("\\|", -1)} with zero {@code Pattern} / {@code ArrayList} churn
	 * for the common 1-segment and 2-segment bilingual cases.
	 */
	public static String[] splitByPipe(String str) {
		if (str == null) {
			return new String[]{""};
		}
		final int first = str.indexOf('|');
		if (first < 0) {
			return new String[]{str};
		}
		final int second = str.indexOf('|', first + 1);
		if (second < 0) {
			return new String[]{str.substring(0, first), str.substring(first + 1)};
		}
		// Count total segments for >= 3 parts
		int count = 3;
		int pos = second + 1;
		while ((pos = str.indexOf('|', pos)) >= 0) {
			count++;
			pos++;
		}
		final String[] out = new String[count];
		int idx = 0;
		int start = 0;
		int next;
		while ((next = str.indexOf('|', start)) >= 0) {
			out[idx++] = str.substring(start, next);
			start = next + 1;
		}
		out[idx] = str.substring(start);
		return out;
	}
}
