//! Sandboxed decoder for `flamegreet-export`. Reads untrusted image bytes on stdin and writes a PNG
//! scaled to fit `<max_w> <max_h>` (clamped to the greeter size) on stdout. Only decoded pixels are
//! re-encoded, so EXIF, XMP, text and GPS data never reach the output. Runs only inside the
//! `systemd-run` sandbox with no network, so it never needs privileges.

use std::io::{self, Cursor, Read, Write};
use std::process::ExitCode;

use flamegreet_export::pixels::{self, Format};
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits};

/// Decoder allocation cap, matching the unit's MemoryMax=256M.
const MAX_ALLOC: u64 = 256 * 1024 * 1024;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("flamegreet-decode: {why}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [w, h] = args.as_slice() else {
        return Err("usage: flamegreet-decode <max_w> <max_h>".into());
    };
    let max_w = w
        .parse::<u32>()
        .map_err(|_| "bad width".to_owned())?
        .min(pixels::OUT_MAX_W);
    let max_h = h
        .parse::<u32>()
        .map_err(|_| "bad height".to_owned())?
        .min(pixels::OUT_MAX_H);
    if max_w == 0 || max_h == 0 {
        return Err("zero output size".into());
    }

    // Read one byte past the cap so an oversized input is detected rather than truncated silently.
    let mut source = Vec::new();
    io::stdin()
        .take(pixels::MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut source)
        .map_err(|e| e.to_string())?;
    if source.len() as u64 > pixels::MAX_IMAGE_BYTES {
        return Err("input too large".into());
    }
    // Magic bytes and header size are checked again here, not only by the parent.
    pixels::check_source(&source).map_err(|e| e.to_string())?;
    let format = match pixels::sniff(&source) {
        Some(Format::Png) => ImageFormat::Png,
        Some(Format::Jpeg) => ImageFormat::Jpeg,
        None => return Err("not a PNG or JPEG".into()),
    };

    let mut reader = ImageReader::with_format(Cursor::new(&source), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(pixels::MAX_SIDE);
    limits.max_image_height = Some(pixels::MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|e| e.to_string())?;

    let scaled = if decoded.width() > max_w || decoded.height() > max_h {
        decoded.resize(max_w, max_h, FilterType::Triangle)
    } else {
        decoded
    };
    let mut png = Vec::new();
    scaled
        .into_rgba8()
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    pixels::check_output(&png).map_err(|e| e.to_string())?;

    io::stdout().write_all(&png).map_err(|e| e.to_string())
}
