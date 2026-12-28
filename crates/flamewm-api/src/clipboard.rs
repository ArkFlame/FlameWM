//! Clipboard history as the shell sees it: ids and truncated previews, never full text.

/// Preview length in characters for one history entry.
pub const PREVIEW_CHARS: usize = 120;

/// Single-line preview of a text entry: the first non-empty line, trimmed, at most `PREVIEW_CHARS`
/// characters (ellipsis when cut). Shared by the Wayland and X11 histories so both list alike.
pub fn preview(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    // Count only past the cap: a long single-line selection is not scanned to its end.
    if line.chars().take(PREVIEW_CHARS + 1).count() <= PREVIEW_CHARS {
        return line.to_owned();
    }
    crate::format::truncate_chars(line, PREVIEW_CHARS - 1)
}

/// One history entry. `preview` is a single line of at most 120 characters; `len` is the entry's
/// byte length. The full text is never sent over the control surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardHistoryEntry {
    pub id: u64,
    pub preview: String,
    pub len: usize,
}

/// A request the compositor applies after the current control turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardRequest {
    Select(u64),
    Remove(u64),
    Clear,
}

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Pixel size from a PNG's IHDR chunk (the first 24 bytes). None when the bytes do not start with a
/// PNG signature followed by an IHDR chunk. Reads the header only; the image is never decoded.
#[must_use]
pub fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..8)? != PNG_SIGNATURE || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    Some((width, height))
}

/// Single-line preview of a PNG history entry: its pixel size when the header reads, then its size
/// in whole kilobytes (at least 1). Both histories list images with this one function.
#[must_use]
pub fn image_preview(bytes: &[u8]) -> String {
    let kib = (bytes.len() / 1024).max(1);
    match png_size(bytes) {
        Some((width, height)) => format!("Image (PNG, {width}x{height}, {kib} KB)"),
        None => format!("Image (PNG, {kib} KB)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Signature, IHDR length, IHDR tag, width, height, then the rest of IHDR (depth, colour, ...).
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = PNG_SIGNATURE.to_vec();
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes
    }

    #[test]
    fn png_size_reads_width_and_height_from_ihdr() {
        assert_eq!(png_size(&png_header(640, 480)), Some((640, 480)));
        assert_eq!(png_size(&png_header(1, 65_535)), Some((1, 65_535)));
    }

    #[test]
    fn png_size_refuses_short_or_non_png_bytes() {
        assert_eq!(png_size(b"\x89PNG"), None);
        assert_eq!(png_size(b"GIF89a\x10\x00\x10\x00"), None);
        let mut no_ihdr = png_header(4, 4);
        no_ihdr[12..16].copy_from_slice(b"IDAT");
        assert_eq!(png_size(&no_ihdr), None);
    }

    #[test]
    fn image_preview_names_the_size_and_kilobytes() {
        let mut bytes = png_header(640, 480);
        bytes.resize(2048, 0);
        assert_eq!(image_preview(&bytes), "Image (PNG, 640x480, 2 KB)");
    }

    #[test]
    fn image_preview_falls_back_to_kilobytes_without_a_header() {
        assert_eq!(image_preview(b"not a png"), "Image (PNG, 1 KB)");
    }
}
