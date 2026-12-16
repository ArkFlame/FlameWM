//! Percent-decoding shared by `file://` URI and URI-list parsers.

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

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
