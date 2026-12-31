//! Icon decode and rasterisation: a path plus a requested size becomes alpha-bearing RGBA8.
//!
//! The `icons` facade re-exports the public entry point while keeping this module private,
//! mirroring `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs` (`mod grab; pub use grab::*;`).

use std::fs;
use std::path::Path;

use super::{IconOrigin, IconSize, RasterError, Rgb8Raster, Rgba8Raster};

/// Direct adapter entry point for consumers that already selected a path.
/// Returns straight-alpha RGBA8; see [`Rgba8Raster`].
pub fn rasterize_path(path: &Path, size: IconSize) -> Result<Rgba8Raster, RasterError> {
    rasterize_path_with_origin(path, size, IconOrigin::ExplicitPath)
}

pub(crate) fn rasterize_path_with_origin(
    path: &Path,
    size: IconSize,
    origin: IconOrigin,
) -> Result<Rgb8Raster, RasterError> {
    if size.physical == 0 {
        return Err(RasterError::InvalidSize {
            logical: size.logical,
            physical: size.physical,
        });
    }

    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let decode: fn(&Path, &[u8], IconSize, IconOrigin) -> Result<Rgb8Raster, RasterError> =
        match extension.as_str() {
            "ppm" => decode_ppm,
            "xpm" => |path, bytes, size, origin| {
                decode_natural(
                    path,
                    "XPM",
                    flamewm_image_core::xpm::decode(bytes),
                    size,
                    origin,
                )
            },
            "svg" => decode_svg,
            "ico" => |path, bytes, size, origin| {
                decode_natural(
                    path,
                    "ICO",
                    flamewm_image_core::ico::decode(bytes),
                    size,
                    origin,
                )
            },
            "png" => |path, bytes, size, origin| {
                decode_natural(path, "PNG", decode_png_icon(bytes), size, origin)
            },
            "webp" => decode_webp,
            _ => {
                return Err(RasterError::UnsupportedFormat {
                    path: path.to_path_buf(),
                    extension,
                });
            }
        };
    let bytes = read_raster_bytes(path)?;
    decode(path, &bytes, size, origin)
}

/// Largest icon file read for decoding. Theme icons are KB to a few MB; a larger file is refused
/// before it is read whole, ahead of the decoders' own pixel budgets.
const MAX_ICON_FILE_BYTES: u64 = 32 << 20;

/// Largest natural PNG an icon decodes (16.7 Mpx, 64 MiB of RGBA). Icons are drawn at a few
/// hundred pixels per edge, so the shared 100 Mpx decode budget would let one hostile header
/// allocate about 400 MB in an icon worker. The header is checked before any pixel buffer exists.
const MAX_ICON_NATURAL_PIXELS: u64 = 4096 * 4096;

fn decode_png_icon(bytes: &[u8]) -> Result<flamewm_image_core::RgbaImage, String> {
    flamewm_image_core::png::decode_capped(bytes, MAX_ICON_NATURAL_PIXELS)
}

fn read_raster_bytes(path: &Path) -> Result<Vec<u8>, RasterError> {
    use std::io::Read;
    let io_error = |message: String| RasterError::Io {
        path: path.to_path_buf(),
        message,
    };
    let file = fs::File::open(path).map_err(|error| io_error(error.to_string()))?;
    // Multi-MB icons are read whole: reserve the known size (capped) once instead of letting
    // `read_to_end` grow and copy the buffer repeatedly.
    let hint = file
        .metadata()
        .map_or(0, |meta| meta.len())
        .min(MAX_ICON_FILE_BYTES);
    let mut bytes = Vec::with_capacity(usize::try_from(hint).unwrap_or(0));
    file.take(MAX_ICON_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io_error(error.to_string()))?;
    if bytes.len() as u64 > MAX_ICON_FILE_BYTES {
        return Err(io_error("icon file too large".to_owned()));
    }
    Ok(bytes)
}

fn decode_webp(
    path: &Path,
    bytes: &[u8],
    size: IconSize,
    origin: IconOrigin,
) -> Result<Rgb8Raster, RasterError> {
    let natural = flamewm_image_core::webp::decode(bytes)
        .map_err(|message| invalid_raster_error(path, "WebP", &message))?;
    let image = scale_to_physical(path, "WebP", natural, size)?;
    Ok(raster_from_image(path, image, origin))
}

/// Last-resort glyph built in code: a neutral grey rounded square, `side` pixels wide.
pub(crate) fn builtin_glyph(side: u32) -> Rgba8Raster {
    let radius = (side / 5).max(1);
    let mut pixels = Vec::with_capacity((side as usize) * (side as usize) * 4);
    for y in 0..side {
        for x in 0..side {
            // Distance outside the rounded corner arcs; inside the body the pixel is opaque.
            let dx = radius
                .saturating_sub(x)
                .max(x.saturating_sub(side - 1 - radius));
            let dy = radius
                .saturating_sub(y)
                .max(y.saturating_sub(side - 1 - radius));
            let inside = dx * dx + dy * dy <= radius * radius;
            pixels.extend_from_slice(if inside {
                &[128, 132, 140, 255]
            } else {
                &[0, 0, 0, 0]
            });
        }
    }
    Rgba8Raster {
        source: std::sync::Arc::from("builtin-glyph"),
        width: side,
        height: side,
        pixels: pixels.into(),
        origin: IconOrigin::PackagedFallback,
        fallback_reason: None,
    }
}

fn raster_from_image(
    path: &Path,
    image: flamewm_image_core::RgbaImage,
    origin: IconOrigin,
) -> Rgb8Raster {
    Rgba8Raster {
        source: path.to_string_lossy().into_owned().into(),
        width: image.width,
        height: image.height,
        pixels: image.pixels.into(),
        origin,
        fallback_reason: None,
    }
}

/// Scales `natural` to the physical icon size through image-core; a matching size passes through.
fn scale_to_physical(
    path: &Path,
    format: &'static str,
    natural: flamewm_image_core::RgbaImage,
    size: IconSize,
) -> Result<flamewm_image_core::RgbaImage, RasterError> {
    if natural.width == size.physical && natural.height == size.physical {
        return Ok(natural);
    }
    flamewm_image_core::scale::scale_rgba(
        &natural,
        size.physical,
        size.physical,
        flamewm_image_core::scale::ScaleFilter::Area,
    )
    .ok_or_else(|| invalid_raster_error(path, format, "requested dimensions overflow"))
}

/// True when at least one pixel carries nonzero alpha.
pub(crate) fn raster_has_visible_pixels(raster: &Rgba8Raster) -> bool {
    raster
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] != 0)
}

fn decode_svg(
    path: &Path,
    bytes: &[u8],
    size: IconSize,
    origin: IconOrigin,
) -> Result<Rgb8Raster, RasterError> {
    // SVG renders directly at the requested size; alpha preserved by image-core.
    // Themeable SVGs (currentColor / ColorScheme-*) need the flame scheme, as every other
    // SVG-to-RGBA caller does, or they rasterise as a flat default fill.
    let image = flamewm_image_core::svg::render_icon(bytes, size.physical, size.physical)
        .map_err(|message| invalid_raster_error(path, "SVG", &message))?;
    Ok(raster_from_image(path, image, origin))
}

fn decode_natural(
    path: &Path,
    format: &'static str,
    natural: Result<flamewm_image_core::RgbaImage, String>,
    size: IconSize,
    origin: IconOrigin,
) -> Result<Rgb8Raster, RasterError> {
    let natural = natural.map_err(|message| invalid_raster_error(path, format, &message))?;
    if natural.width == 0 || natural.height == 0 {
        return Err(invalid_raster_error(
            path,
            format,
            "dimensions must be non-zero",
        ));
    }
    let image = scale_to_physical(path, format, natural, size)?;
    Ok(raster_from_image(path, image, origin))
}

fn invalid_raster_error(path: &Path, format: &'static str, message: &str) -> RasterError {
    RasterError::InvalidRaster {
        path: path.to_path_buf(),
        format,
        message: message.to_owned(),
    }
}

pub(crate) fn decode_ppm(
    path: &Path,
    bytes: &[u8],
    size: IconSize,
    origin: IconOrigin,
) -> Result<Rgb8Raster, RasterError> {
    // PPM is opaque (alpha=255); decode + deterministic nearest scale via image-core.
    let image = flamewm_image_core::decode_bytes_at(
        bytes,
        flamewm_image_core::ImageSourceFormat::Ppm,
        size.physical,
        size.physical,
        flamewm_image_core::scale::ScaleFilter::Nearest,
    )
    .map_err(|message| map_ppm_error(path, &message))?;
    Ok(raster_from_image(path, image, origin))
}

fn map_ppm_error(path: &Path, message: &str) -> RasterError {
    // Preserve the historical "only binary PPM (P6) is supported" surface for
    // non-P6 inputs so fallback_reason assertions stay stable.
    if message.contains("P6") {
        return RasterError::InvalidPpm {
            path: path.to_path_buf(),
            message: "only binary PPM (P6) is supported".to_owned(),
        };
    }
    RasterError::InvalidPpm {
        path: path.to_path_buf(),
        message: message.to_owned(),
    }
}

pub(crate) fn valid_icon_name(name: &str) -> bool {
    !name.is_empty() && !name.bytes().any(|byte| matches!(byte, b'/' | b'\\' | 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_color_svg_rasterises_in_flame_text_colour() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8" viewBox="0 0 8 8"><rect class="ColorScheme-Text" width="8" height="8" fill="currentColor"/></svg>"#;
        let size = IconSize {
            logical: 8,
            physical: 8,
        };
        let raster = decode_svg(
            Path::new("current-color.svg"),
            svg,
            size,
            IconOrigin::ExplicitPath,
        )
        .expect("currentColor svg decodes");
        let centre = (4 * 8 + 4) * 4;
        let pixel = &raster.pixels[centre..centre + 4];
        // flame_default text is #f1f2f3; a flat black fallback would fail this.
        assert_eq!(pixel, [0xf1, 0xf2, 0xf3, 0xff]);
    }

    #[test]
    fn oversized_png_header_is_refused_before_pixels_are_allocated() {
        // Signature, IHDR length and type, then 20000 x 20000 (400 Mpx): only the header exists.
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(&[0, 0, 0, 13]);
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&20_000_u32.to_be_bytes());
        bytes.extend_from_slice(&20_000_u32.to_be_bytes());
        let error = decode_png_icon(&bytes).expect_err("oversized icon PNG refused");
        assert!(error.contains("pixel decode budget"), "{error}");
    }
}
