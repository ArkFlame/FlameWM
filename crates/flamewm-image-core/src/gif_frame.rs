//! Bounded GIF decode of the first frame into the shared straight-alpha RGBA8
//! image contract. The frame is placed on a transparent logical-screen canvas.

use std::num::NonZeroU64;

use crate::{MAX_DECODE_PIXELS, RgbaImage, check_size_limits};

/// Logical-screen size from the GIF header alone; `None` when the bytes are not a GIF header.
#[must_use]
pub fn header_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return None;
    }
    let screen = bytes.get(6..10)?;
    Some((
        u32::from(u16::from_le_bytes([screen[0], screen[1]])),
        u32::from(u16::from_le_bytes([screen[2], screen[3]])),
    ))
}

/// Decodes the first GIF frame at logical-screen size, preserving alpha.
pub fn decode(bytes: &[u8]) -> Result<RgbaImage, String> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    // The crate's 50 MB per-frame default refuses frames the shared pixel budget allows. The
    // limit is checked before the frame buffer is allocated. Options are consumed by `read_info`,
    // so it is set here. The fallback is a 1-byte limit, which fails closed.
    options.set_memory_limit(gif::MemoryLimit::Bytes(
        NonZeroU64::new(MAX_DECODE_PIXELS * 4).unwrap_or(NonZeroU64::MIN),
    ));
    let mut decoder = options
        .read_info(bytes)
        .map_err(|error| error.to_string())?;
    let (screen_width, screen_height) =
        (usize::from(decoder.width()), usize::from(decoder.height()));
    check_size_limits(screen_width as u32, screen_height as u32)?;
    let frame = decoder
        .read_next_frame()
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "GIF has no frames".to_string())?;
    let (left, top) = (usize::from(frame.left), usize::from(frame.top));
    let frame_width = usize::from(frame.width);
    let columns = frame_width.min(screen_width.saturating_sub(left));
    // A frame placed fully right of the canvas has no visible columns; counting its rows would
    // start the copy past the buffer end and panic (abort in release).
    let rows = if columns == 0 {
        0
    } else {
        usize::from(frame.height).min(screen_height.saturating_sub(top))
    };
    let mut pixels = vec![0; screen_width * screen_height * 4];
    let row_bytes = columns * 4;
    let source_stride = frame_width * 4;
    let target_stride = screen_width * 4;
    let mut source_start = 0;
    let mut target_start = (top * screen_width + left) * 4;
    for _ in 0..rows {
        let source = frame
            .buffer
            .get(source_start..source_start + row_bytes)
            .ok_or_else(|| "GIF frame buffer is shorter than its dimensions".to_string())?;
        pixels[target_start..target_start + row_bytes].copy_from_slice(source);
        source_start += source_stride;
        target_start += target_stride;
    }
    RgbaImage::from_rgba8(screen_width as u32, screen_height as u32, pixels)
        .ok_or_else(|| "GIF dimensions overflow".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_first_frame_fixture_with_colour() {
        let image =
            decode(include_bytes!("../tests/fixtures/first-frame-4x4.gif")).expect("GIF fixture");
        assert_eq!((image.width, image.height), (4, 4));
        assert_eq!(&image.pixels[..4], &[255, 0, 0, 255]);
        assert!(image.is_fully_opaque());
    }

    #[test]
    fn rejects_invalid_and_truncated_gif() {
        assert!(decode(b"not gif").is_err());
        assert!(decode(&include_bytes!("../tests/fixtures/first-frame-4x4.gif")[..20]).is_err());
    }

    /// Single-frame GIF, solid index 0 (red), with the frame the same size as the screen.
    fn solid_gif(width: u16, height: u16) -> Vec<u8> {
        let indices = vec![0_u8; usize::from(width) * usize::from(height)];
        let palette: [u8; 6] = [255, 0, 0, 0, 0, 255];
        let mut bytes = Vec::new();
        {
            let mut encoder =
                gif::Encoder::new(&mut bytes, width, height, &palette).expect("GIF encoder");
            let frame = gif::Frame {
                width,
                height,
                buffer: std::borrow::Cow::Borrowed(indices.as_slice()),
                ..gif::Frame::default()
            };
            encoder.write_frame(&frame).expect("GIF frame");
        }
        bytes
    }

    #[test]
    fn decodes_frame_above_the_crate_default_memory_limit() {
        // 4000x4000 RGBA is 64 MB: above gif's 50 MB default, inside the 100 MP shared budget.
        let bytes = solid_gif(4000, 4000);
        let image = decode(&bytes).expect("4000x4000 frame within the shared budget");
        assert_eq!((image.width, image.height), (4000, 4000));
        assert_eq!(&image.pixels[..4], &[255, 0, 0, 255]);
        assert_eq!(&image.pixels[image.pixels.len() - 4..], &[255, 0, 0, 255]);
    }

    #[test]
    fn refuses_frame_over_the_byte_budget_before_allocating() {
        // A 1x1 screen with a 65535x65535 frame and no pixel data. The limit check runs before the
        // frame buffer exists, so this is refused without allocating about 17 GB.
        let mut bytes = b"GIF89a".to_vec();
        bytes.extend_from_slice(&[1, 0, 1, 0, 0x80, 0, 0]); // 1x1 screen, 2-colour global table
        bytes.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
        bytes.push(0x2c); // image descriptor
        bytes.extend_from_slice(&[0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0]);
        bytes.extend_from_slice(&[2, 0, 0x3b]); // LZW min code size, empty data, trailer
        assert!(decode(&bytes).is_err());
    }
}
