//! PNG decode via tiny-skia. Alpha is preserved.

use crate::{
    MAX_DECODE_PIXELS, RgbaImage, check_size_limits_within, unpremultiply_swapped_in_place,
};

/// Canvas size from the IHDR chunk alone; `None` when the bytes do not start with a PNG header.
#[must_use]
pub fn header_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24 {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some((width, height));
    }
    None
}

/// Decodes PNG at natural size, preserving alpha, under the shared [`MAX_DECODE_PIXELS`] budget.
pub fn decode(bytes: &[u8]) -> Result<RgbaImage, String> {
    decode_capped(bytes, MAX_DECODE_PIXELS)
}

/// Decodes PNG at natural size, preserving alpha, refusing any IHDR larger than `max_pixels`.
///
/// For callers that feed untrusted or thumbnail-sized input (icons, previews). The budget is
/// clamped to the shared ceiling. tiny-skia allocates from IHDR before returning, so the header
/// is gated before the decoder runs.
pub fn decode_capped(bytes: &[u8], max_pixels: u64) -> Result<RgbaImage, String> {
    if let Some((width, height)) = header_size(bytes) {
        check_size_limits_within(width, height, max_pixels)?;
    }
    let source = resvg::tiny_skia::Pixmap::decode_png(bytes).map_err(|error| error.to_string())?;
    if source.width() == 0 || source.height() == 0 {
        return Err("PNG dimensions must be non-zero".to_string());
    }
    let width = source.width();
    let height = source.height();
    let mut pixels = source.take();
    unpremultiply_swapped_in_place(&mut pixels);
    RgbaImage::from_rgba8(width, height, pixels)
        .ok_or_else(|| "PNG dimensions overflow".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_fixture_with_alpha() {
        let image = decode(&fixture_bytes()).unwrap();
        assert_eq!(
            image.pixels.len(),
            image.width as usize * image.height as usize * 4
        );
        assert!(
            image
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 0 && pixel[..3] != [0, 0, 0])
        );
    }

    #[test]
    fn rejects_invalid_png() {
        assert!(decode(b"not png").is_err());
    }

    /// A PNG signature plus an IHDR declaring `width` x `height`, with no image data.
    fn header_only_png(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[0; 5]);
        png
    }

    fn fixture_bytes() -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/branding/flamewm-wordmark.png");
        std::fs::read(path).expect("PNG fixture")
    }

    #[test]
    fn rejects_header_pixel_bomb_before_tiny_skia_allocates() {
        let png = header_only_png(20_000, 20_000);
        let error = decode(&png).expect_err("oversized PNG is rejected");
        assert!(error.contains("pixel decode budget"), "{error}");
    }

    #[test]
    fn capped_decode_refuses_header_over_caller_budget() {
        let png = header_only_png(1_000, 1_000);
        let error = decode_capped(&png, 999_999).expect_err("over the caller budget");
        assert!(error.contains("pixel decode budget"), "{error}");
    }

    #[test]
    fn capped_decode_budget_is_inclusive_at_the_fixture_size() {
        let bytes = fixture_bytes();
        let (width, height) = header_size(&bytes).expect("PNG header");
        let pixels = u64::from(width) * u64::from(height);
        let at_budget = decode_capped(&bytes, pixels).expect("exact budget decodes");
        assert_eq!((at_budget.width, at_budget.height), (width, height));
        let error = decode_capped(&bytes, pixels - 1).expect_err("one pixel under budget");
        assert!(error.contains("pixel decode budget"), "{error}");
    }

    #[test]
    fn capped_decode_cannot_widen_the_shared_budget() {
        let png = header_only_png(20_000, 20_000);
        let error = decode_capped(&png, u64::MAX).expect_err("clamped to shared budget");
        assert!(error.contains("pixel decode budget"), "{error}");
    }
}
