//! Percent codec shared by `file://` URI and URI-list parsers.

/// Decodes `%XX` escapes byte by byte.
///
/// Both hex cases are accepted and `+` stays literal. A `%` not followed by two hex digits,
/// including a truncated escape at the end, rejects the whole input with `None`. The result is not
/// validated as UTF-8; callers that need text decode the bytes themselves.
#[must_use]
pub fn percent_decode_bytes(input: &[u8]) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        if input[index] == b'%' {
            let high = hex_value(*input.get(index + 1)?)?;
            let low = hex_value(*input.get(index + 2)?)?;
            decoded.push(high << 4 | low);
            index += 3;
        } else {
            decoded.push(input[index]);
            index += 1;
        }
    }
    Some(decoded)
}

/// Encodes `bytes` as a `file://` URI path.
///
/// ASCII alphanumerics and `/ - _ . ~` stay literal; every other byte becomes `%XX` with uppercase
/// hex. The result is byte-preserving, so non-UTF-8 paths survive the round trip.
#[must_use]
pub fn percent_encode_path(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
