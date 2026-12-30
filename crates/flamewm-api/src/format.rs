//! Shared human-readable labels for product surfaces.

/// Byte count as a short label with binary units (B, KiB, MiB, GiB, TiB).
#[must_use]
pub fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut n = bytes as f64 / 1024.0;
    let mut unit = "KiB";
    for candidate in ["MiB", "GiB", "TiB"] {
        // Promote once one-decimal rounding would print "1024.0" in the current unit.
        if n < 1023.95 {
            break;
        }
        n /= 1024.0;
        unit = candidate;
    }
    format!("{n:.1} {unit}")
}

/// Full English month names, January through December.
pub const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Full English weekday names, Sunday through Saturday.
pub const WEEKDAY_NAMES: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// Full English name for a 1-based month, `"Unknown"` outside `1..=12`.
#[must_use]
pub fn month_name(month: u8) -> &'static str {
    MONTH_NAMES
        .get(usize::from(month.saturating_sub(1)))
        .copied()
        .unwrap_or("Unknown")
}

/// Full English name for a weekday index, where 0 is Sunday and 7 wraps to Sunday.
#[must_use]
pub fn weekday_name(weekday: u8) -> &'static str {
    WEEKDAY_NAMES[usize::from(weekday % 7)]
}

/// Longest prefix of `text` holding at most `max_chars` characters, cut on a char boundary.
#[must_use]
pub fn char_prefix(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => &text[..cut],
        None => text,
    }
}

/// First `keep` characters of `text`, plus `…` when anything was cut.
///
/// The byte-length guard means text that cannot exceed the character budget is copied once and
/// never walked char by char.
#[must_use]
pub fn truncate_chars(text: &str, keep: usize) -> String {
    if text.len() <= keep {
        return text.to_owned();
    }
    let prefix = char_prefix(text, keep);
    if prefix.len() == text.len() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(prefix.len() + '…'.len_utf8());
    out.push_str(prefix);
    out.push('…');
    out
}

/// Lowercase hex encoding of a byte sequence.
#[must_use]
pub fn hex<T: AsRef<[u8]>>(bytes: T) -> String {
    let mut out = String::new();
    push_hex(&mut out, bytes.as_ref());
    out
}

/// Appends the lowercase hex encoding of `bytes` to `out`.
pub fn push_hex(out: &mut String, bytes: &[u8]) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    out.reserve(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
}

/// Decodes hex bytes, or `None` for odd length or a non-hex digit.
#[must_use]
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Some((nibble(pair[0])? << 4) | nibble(pair[1])?))
        .collect()
}

fn nibble(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_size_uses_binary_units() {
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KiB");
        assert_eq!(human_size(2048), "2.0 KiB");
    }

    #[test]
    fn human_size_promotes_units_before_rounding_reaches_1024() {
        assert_eq!(human_size(1023 * 1024), "1023.0 KiB");
        // 1023.999 KiB would print as "1024.0 KiB"; it must read as one MiB.
        assert_eq!(human_size(1_048_575), "1.0 MiB");
        assert_eq!(human_size(1_048_535), "1.0 MiB");
        assert_eq!(human_size(1024 * 1024 * 1024 - 1), "1.0 GiB");
    }

    #[test]
    fn truncate_chars_keeps_short_text_and_truncates_the_rest() {
        assert_eq!(truncate_chars("abc", 8), "abc");
        assert_eq!(truncate_chars("abcdefghij", 3), "abc…");
        assert_eq!(truncate_chars("éééé", 2), "éé…");
        assert_eq!(char_prefix("éééé", 2), "éé");
    }

    #[test]
    fn hex_and_unhex_round_trip_bytes_and_text() {
        let bytes = [0x61_u8, 0x2f, 0xff];
        assert_eq!(hex(bytes.as_slice()), "612fff");
        assert_eq!(hex("ab"), "6162");
        assert_eq!(unhex("612fff"), Some(bytes.to_vec()));
        assert_eq!(unhex("A2"), Some(vec![0xa2]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn month_and_weekday_names_index_from_one_and_zero() {
        assert_eq!(month_name(1), "January");
        assert_eq!(month_name(13), "Unknown");
        assert_eq!(weekday_name(0), "Sunday");
        assert_eq!(weekday_name(7), "Sunday");
    }
}
