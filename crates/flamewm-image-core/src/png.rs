//! PNG decode via the `png` crate. Alpha is preserved as straight (non-premultiplied) RGBA.

use crate::{MAX_DECODE_PIXELS, RgbaImage, check_size_limits_within};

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
/// clamped to the shared ceiling. The header is gated before the decoder runs.
///
/// Samples are decoded straight into a `w*h*4` RGBA buffer, with no premultiplied intermediate.
/// Narrower source channels are decoded into the front of that buffer and expanded in place, so
/// the peak is one RGBA-sized allocation.
pub fn decode_capped(bytes: &[u8], max_pixels: u64) -> Result<RgbaImage, String> {
    if let Some((width, height)) = header_size(bytes) {
        check_size_limits_within(width, height, max_pixels)?;
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().map_err(|error| error.to_string())?;
    let (width, height) = reader.info().size();
    check_size_limits_within(width, height, max_pixels)?;
    let channels = match reader.output_color_type().0 {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err("PNG palette was not expanded".to_string()),
    };
    let pixel_count = width as usize * height as usize;
    let raw_len = reader
        .output_buffer_size()
        .filter(|&len| len == pixel_count * channels)
        .ok_or_else(|| "PNG decoded buffer does not match its dimensions".to_string())?;
    let mut pixels = vec![0; pixel_count * 4];
    let raw = pixels
        .get_mut(..raw_len)
        .ok_or_else(|| "PNG decoded buffer does not match its dimensions".to_string())?;
    reader.next_frame(raw).map_err(|error| error.to_string())?;
    expand_to_rgba_in_place(&mut pixels, channels);
    RgbaImage::from_rgba8(width, height, pixels)
        .ok_or_else(|| "PNG dimensions overflow".to_string())
}

/// Expands `channels`-wide pixels packed at the front of `pixels` to RGBA8 in place.
///
/// Walks the pixels from the back. Pixel `i` reads bytes `[i*c, (i+1)*c)` and writes
/// `[4i, 4i+4)`. Every write lands at or past the end of the source bytes still unread, because
/// `c <= 4`, so no source byte is overwritten before it is read.
fn expand_to_rgba_in_place(pixels: &mut [u8], channels: usize) {
    if channels == 4 {
        return;
    }
    let pixel_count = pixels.len() / 4;
    for index in (0..pixel_count).rev() {
        let src = index * channels;
        let rgba = match channels {
            1 => [pixels[src], pixels[src], pixels[src], 255],
            2 => [pixels[src], pixels[src], pixels[src], pixels[src + 1]],
            _ => [pixels[src], pixels[src + 1], pixels[src + 2], 255],
        };
        pixels[index * 4..index * 4 + 4].copy_from_slice(&rgba);
    }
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
    fn rejects_header_pixel_bomb_before_decoder_allocates() {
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

    /// A complete PNG of 8-bit `color` samples, `width` x `height`.
    fn encode_png(width: u32, height: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, width, height);
            encoder.set_color(color);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("PNG header");
            writer.write_image_data(data).expect("PNG data");
        }
        bytes
    }

    #[test]
    fn semi_transparent_pixel_keeps_its_straight_colour() {
        // Premultiplying 200 at alpha 128 and reversing it can shift the colour. The straight
        // contract must return the source values exactly.
        let png = encode_png(2, 1, png::ColorType::Rgba, &[200, 100, 50, 128, 0, 0, 0, 0]);
        let image = decode(&png).expect("RGBA PNG");
        assert_eq!(image.pixels, [200, 100, 50, 128, 0, 0, 0, 0]);
    }

    #[test]
    fn rgb_png_expands_to_opaque_rgba_with_exact_channels() {
        let png = encode_png(
            2,
            2,
            png::ColorType::Rgb,
            &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
        );
        let image = decode(&png).expect("RGB PNG");
        assert_eq!(image.pixels.len(), 2 * 2 * 4);
        assert_eq!(
            image.pixels,
            [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
        );
    }

    #[test]
    fn grayscale_png_expands_to_gray_rgb_with_full_alpha() {
        let png = encode_png(2, 1, png::ColorType::Grayscale, &[7, 200]);
        let image = decode(&png).expect("grayscale PNG");
        assert_eq!(image.pixels, [7, 7, 7, 255, 200, 200, 200, 255]);
    }
}
