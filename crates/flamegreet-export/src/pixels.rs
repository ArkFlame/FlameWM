//! Header-level checks on untrusted image bytes. Nothing here decodes pixels; decoding and
//! re-encoding happen only in the sandboxed child (`reencode`).

use crate::{ExportError, refuse};

pub const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_SIDE: u32 = 7680;
pub const MAX_PIXELS: u64 = 33_177_600;
/// Greeter output cap (default). The decoder scales the image to fit.
pub const OUT_MAX_W: u32 = 3840;
pub const OUT_MAX_H: u32 = 2160;
/// Upper bound on the child's PNG output: far above 4K RGBA, far below memory limits.
pub const MAX_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;

const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
/// Chunks that carry metadata (EXIF, text, GPS). The re-encoded output must contain none.
const METADATA_CHUNKS: [&[u8]; 4] = [b"eXIf", b"tEXt", b"iTXt", b"zTXt"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
}

/// Identifies the format by magic bytes only. The file name and extension are ignored.
#[must_use]
pub fn sniff(bytes: &[u8]) -> Option<Format> {
    if bytes.starts_with(PNG_SIG) {
        Some(Format::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(Format::Jpeg)
    } else {
        None
    }
}

/// Width and height from the header. For PNG, IHDR must be the first chunk.
fn header_size(bytes: &[u8], format: Format) -> Option<(u32, u32)> {
    match format {
        Format::Png => {
            if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
                return None;
            }
            Some((be32(&bytes[16..20]), be32(&bytes[20..24])))
        }
        Format::Jpeg => jpeg_size(bytes),
    }
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// Walks JPEG marker segments up to the first frame header (SOF). Standalone markers (SOI, `RSTn`,
/// TEM) have no length; fill bytes (0xFF) are skipped. Stops at EOI or SOS, which come too late.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut pos = 2;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            return None;
        }
        let marker = bytes[pos + 1];
        if marker == 0xFF {
            pos += 1;
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        if marker == 0x01 || marker == 0xD8 || (0xD0..=0xD7).contains(&marker) {
            pos += 2;
            continue;
        }
        let len = usize::from(u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]));
        if len < 2 {
            return None;
        }
        let seg = pos + 4;
        // SOF0..SOF15, minus DHT (C4), JPG (C8) and DAC (CC), which are not frame headers.
        let is_sof = (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_sof {
            if bytes.len() < seg + 5 {
                return None;
            }
            // Payload: precision (1 byte), height (2), width (2).
            let height = u16::from_be_bytes([bytes[seg + 1], bytes[seg + 2]]);
            let width = u16::from_be_bytes([bytes[seg + 3], bytes[seg + 4]]);
            return Some((u32::from(width), u32::from(height)));
        }
        pos += 2 + len;
    }
    None
}

pub fn check_size(w: u32, h: u32) -> Result<(), ExportError> {
    let area = u64::from(w) * u64::from(h);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || area > MAX_PIXELS {
        return refuse(format!("image {w}x{h} is over the size limit"));
    }
    Ok(())
}

/// Checks an input before it goes to the decoder: magic bytes, header size, pixel caps. A PNG that
/// declares 20000 x 20000 is refused here, before any allocation.
pub fn check_source(bytes: &[u8]) -> Result<(), ExportError> {
    let format = sniff(bytes).ok_or_else(|| ExportError::Refused("not a PNG or JPEG".into()))?;
    let (w, h) = header_size(bytes, format)
        .ok_or_else(|| ExportError::Refused("unreadable image header".into()))?;
    check_size(w, h)
}

/// Checks the decoder's output: it must be PNG, within the greeter size, and free of metadata chunks.
/// This is checked independently of the child, so a faulty child cannot publish EXIF or text chunks.
pub fn check_output(png: &[u8]) -> Result<(), ExportError> {
    if png.len() as u64 > MAX_OUTPUT_BYTES {
        return refuse("decoder output is too large");
    }
    if sniff(png) != Some(Format::Png) {
        return refuse("decoder output is not PNG");
    }
    let (w, h) = header_size(png, Format::Png)
        .ok_or_else(|| ExportError::Refused("decoder output has no IHDR".into()))?;
    if w == 0 || h == 0 || w > OUT_MAX_W || h > OUT_MAX_H {
        return refuse("decoder output is larger than the greeter size");
    }
    let mut pos = PNG_SIG.len();
    loop {
        if pos + 8 > png.len() {
            return refuse("truncated PNG");
        }
        let len = be32(&png[pos..pos + 4]) as usize;
        let kind = &png[pos + 4..pos + 8];
        if METADATA_CHUNKS.contains(&kind) {
            return refuse("decoder output carries a metadata chunk");
        }
        if kind == b"IEND" {
            return Ok(());
        }
        pos += 12 + len;
    }
}

/// A PNG of the given size with optional extra chunks (type only, empty data). CRCs are zero: the
/// checks above read only lengths and types.
#[cfg(test)]
pub(crate) fn minimal_png(w: u32, h: u32, extra: &[&[u8; 4]]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(data);
        out.extend([0u8; 4]);
    }
    let mut out = PNG_SIG.to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    chunk(&mut out, *b"IHDR", &ihdr);
    for kind in extra {
        chunk(&mut out, **kind, &[]);
    }
    chunk(&mut out, *b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_accepts_png_and_jpeg_magic_only() {
        assert_eq!(sniff(&minimal_png(1, 1, &[])), Some(Format::Png));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(Format::Jpeg));
        assert_eq!(sniff(b"GIF89a"), None);
        assert_eq!(sniff(b"#!/bin/sh\necho hi\n"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn png_size_comes_from_ihdr_and_needs_ihdr_first() {
        let png = minimal_png(640, 480, &[]);
        assert_eq!(header_size(&png, Format::Png), Some((640, 480)));
        let mut bad = png.clone();
        bad[12..16].copy_from_slice(b"XXXX");
        assert_eq!(header_size(&bad, Format::Png), None);
    }

    #[test]
    fn jpeg_size_skips_app_segments_before_the_frame_header() {
        let mut jpeg = vec![0xFF, 0xD8];
        // APP1 (EXIF) segment: length 8 = 2 + 6 payload bytes.
        jpeg.extend([0xFF, 0xE1, 0x00, 0x08, b'E', b'x', b'i', b'f', 0, 0]);
        // SOF0: length 17 = 2 + precision(1) + height(2) + width(2) + ncomp(1) + 3 * 3 component bytes.
        jpeg.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x20, 0x03]);
        jpeg.extend([0x01, 0x22, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00]);
        assert_eq!(header_size(&jpeg, Format::Jpeg), Some((32, 16)));
    }

    #[test]
    fn jpeg_without_a_frame_header_is_unreadable() {
        // SOS before any SOF: refused rather than guessed.
        let jpeg = [0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02];
        assert_eq!(header_size(&jpeg, Format::Jpeg), None);
    }

    #[test]
    fn size_caps_are_enforced() {
        assert!(check_size(7680, 4320).is_ok());
        assert!(check_size(20000, 20000).is_err());
        assert!(check_size(7681, 1).is_err());
        assert!(check_size(7680, 7680).is_err(), "over 8K pixel area");
        assert!(check_size(0, 10).is_err());
    }

    #[test]
    fn source_check_refuses_non_images_and_oversized_headers_before_decoding() {
        assert!(check_source(b"#!/bin/sh\n").is_err());
        assert!(check_source(&minimal_png(20000, 20000, &[])).is_err());
        assert!(check_source(&minimal_png(640, 480, &[])).is_ok());
    }

    #[test]
    fn output_check_refuses_metadata_chunks_and_non_png() {
        assert!(check_output(&minimal_png(100, 100, &[])).is_ok());
        assert!(check_output(&minimal_png(100, 100, &[b"eXIf"])).is_err());
        assert!(check_output(&minimal_png(100, 100, &[b"tEXt"])).is_err());
        assert!(check_output(&minimal_png(100, 100, &[b"iTXt"])).is_err());
        assert!(check_output(&minimal_png(100, 100, &[b"zTXt"])).is_err());
        assert!(
            check_output(&minimal_png(4000, 100, &[])).is_err(),
            "wider than greeter output"
        );
        assert!(check_output(&[0xFF, 0xD8, 0xFF]).is_err());
    }
}
