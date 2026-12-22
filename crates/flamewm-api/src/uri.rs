//! Percent codec shared by `file://` URI and URI-list parsers.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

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

/// The local path named by an empty-host `file://` URI, with every `%XX` escape decoded.
///
/// `None` for any other URI (including a non-empty host), a malformed escape, or a path with a
/// NUL byte. The decoded bytes are kept exactly, so a non-UTF-8 path is returned unchanged.
#[must_use]
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let encoded = uri.strip_prefix("file://")?;
    if !encoded.starts_with('/') {
        return None;
    }
    let bytes = percent_decode_bytes(encoded.as_bytes())?;
    if bytes.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(bytes)))
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uri_decodes_to_its_local_path() {
        assert_eq!(
            file_uri_to_path("file:///tmp/a%20b"),
            Some(PathBuf::from("/tmp/a b"))
        );
        assert_eq!(
            file_uri_to_path("file:///tmp/%e2%9c%93"),
            Some(PathBuf::from("/tmp/\u{2713}"))
        );
        assert!(file_uri_to_path("file:///tmp/%ff").is_some_and(|path| path.to_str().is_none()));
    }

    #[test]
    fn file_uri_rejects_non_local_and_malformed_forms() {
        assert_eq!(file_uri_to_path("file://host/tmp/a"), None);
        assert_eq!(file_uri_to_path("file://"), None);
        assert_eq!(file_uri_to_path("https://example.org/a"), None);
        assert_eq!(file_uri_to_path("/tmp/a b"), None);
        assert_eq!(file_uri_to_path("file:///tmp/a%2"), None);
        assert_eq!(file_uri_to_path("file:///tmp/a%00"), None);
    }
}
