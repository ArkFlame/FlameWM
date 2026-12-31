//! Shared deterministic image decode core (J01).
//!
//! Single owner for PPM/SVG/PNG/WebP/JPEG/GIF decoding into straight (non-premultiplied)
//! RGBA8. PPM and JPEG inputs are always opaque (alpha=255); SVG/PNG/WebP/GIF preserve alpha.
//! Decoded dimensions are bounded by [`MAX_DECODE_PIXELS`] as well as the source
//! format, platform address space, and available memory.

use std::path::Path;

pub mod blur;
pub mod decode_cache;
pub use blur::{
    BlurError, BlurScratch, Rect, frosted_backdrop, gaussian_blur_rgba, gaussian_blur_rgba_with,
};
pub mod gif_frame;
pub mod ico;
pub mod jpeg;
pub mod png;
pub mod ppm;
pub mod scale;
pub mod svg;
pub mod wallpaper;
pub mod webp;
pub mod xpm;

#[cfg(test)]
mod bench_pixels;

/// Semantic Breeze-style color scheme for SVG `ColorScheme-*` classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SvgColorScheme {
    pub text: [u8; 4],
    pub background: [u8; 4],
    pub highlight: [u8; 4],
    pub negative_text: [u8; 4],
}

impl SvgColorScheme {
    /// Flame default: light text, dark surface, red highlight/negative.
    #[must_use]
    pub const fn flame_default() -> Self {
        Self {
            text: [0xf1, 0xf2, 0xf3, 255],
            background: [0x20, 0x23, 0x26, 255],
            highlight: [0xef, 0x40, 0x48, 255],
            negative_text: [0xda, 0x44, 0x53, 255],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageSourceFormat {
    Ppm,
    Svg,
    Png,
    Webp,
    Jpeg,
    Gif,
}

impl ImageSourceFormat {
    /// Identifies a supported raster format from its leading magic bytes.
    #[must_use]
    pub fn from_magic(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }

    #[must_use]
    pub fn from_extension(path: &Path) -> Option<Self> {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        match extension.as_str() {
            "ppm" => Some(Self::Ppm),
            "svg" => Some(Self::Svg),
            "png" => Some(Self::Png),
            "webp" => Some(Self::Webp),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "gif" => Some(Self::Gif),
            _ => None,
        }
    }
}

/// Image formats that are *containers* of other images rather than one bitmap stream.
///
/// `ImageSourceFormat` stays a closed set of single-bitmap decoders (its variants are matched
/// exhaustively by other crates), so the multi-image icon container is probed and decoded through
/// this sibling type and [`decode_icon_container_at`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WrappedImageFormat {
    /// Windows ICO/CUR icon container: an index of PNG or DIB images.
    Ico,
}

impl WrappedImageFormat {
    /// Identifies a container format from its leading magic bytes.
    #[must_use]
    pub fn from_magic(bytes: &[u8]) -> Option<Self> {
        ico::is_icon(bytes).then_some(Self::Ico)
    }

    /// Identifies a container format from the file extension only.
    #[must_use]
    pub fn from_extension(path: &Path) -> Option<Self> {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        matches!(extension.as_str(), "ico" | "cur").then_some(Self::Ico)
    }

    /// Canvas size of the container's largest image, read without decoding pixels.
    #[must_use]
    pub fn dimensions(self, bytes: &[u8]) -> Option<(u32, u32)> {
        match self {
            Self::Ico => ico::dimensions(bytes),
        }
    }
}

/// Decodes a wrapped container image and scales it to an exact target size (SVG-style aspect
/// handling is not applied: the caller already fitted the box).
pub fn decode_icon_container_at(
    bytes: &[u8],
    format: WrappedImageFormat,
    width: u32,
    height: u32,
    filter: scale::ScaleFilter,
) -> Result<RgbaImage, String> {
    check_size_limits(width, height)?;
    match format {
        WrappedImageFormat::Ico => {
            let natural = ico::decode(bytes)?;
            if natural.width == width && natural.height == height {
                return Ok(natural);
            }
            scale::scale_rgba(&natural, width, height, filter)
                .ok_or_else(|| "requested dimensions overflow".to_string())
        }
    }
}

/// Straight (non-premultiplied) RGBA8, row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    /// Builds from packed RGB8, forcing alpha=255 (opaque PPM contract).
    #[must_use]
    pub fn from_rgb8_opaque(width: u32, height: u32, rgb: &[u8]) -> Option<Self> {
        check_size_limits(width, height).ok()?;
        let pixel_count = width as usize * height as usize;
        if rgb.len() != pixel_count * 3 {
            return None;
        }
        let mut pixels = Vec::with_capacity(pixel_count * 4);
        pixels.extend(
            rgb.as_chunks::<3>()
                .0
                .iter()
                .flat_map(|c| [c[0], c[1], c[2], 255]),
        );
        Some(Self {
            width,
            height,
            pixels,
        })
    }

    /// Builds from straight RGBA8 pixels.
    #[must_use]
    pub fn from_rgba8(width: u32, height: u32, pixels: Vec<u8>) -> Option<Self> {
        check_size_limits(width, height).ok()?;
        if pixels.len() != width as usize * height as usize * 4 {
            return None;
        }
        Some(Self {
            width,
            height,
            pixels,
        })
    }

    #[must_use]
    pub fn is_fully_opaque(&self) -> bool {
        rgba8_fully_opaque(&self.pixels)
    }

    #[must_use]
    pub fn alpha_at(&self, x: u32, y: u32) -> Option<u8> {
        rgba8_alpha_at(&self.pixels, self.width, self.height, x, y)
    }
}

/// True when every RGBA8 pixel in `pixels` has alpha 255.
#[must_use]
pub fn rgba8_fully_opaque(pixels: &[u8]) -> bool {
    // 64-byte blocks fold their alphas without branches, so the loop vectorizes and still
    // stops at the first block holding a translucent pixel.
    let (blocks, tail) = pixels.as_chunks::<64>();
    blocks.iter().all(|block| {
        block
            .as_chunks::<4>()
            .0
            .iter()
            .fold(255_u8, |alpha, pixel| alpha & pixel[3])
            == 255
    }) && tail.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255)
}

/// Alpha of the pixel at (`x`, `y`) in a `width` x `height` RGBA8 buffer, or `None` when out of bounds.
#[must_use]
pub fn rgba8_alpha_at(pixels: &[u8], width: u32, height: u32, x: u32, y: u32) -> Option<u8> {
    if x >= width || y >= height {
        return None;
    }
    let index = (y as usize * width as usize + x as usize) * 4 + 3;
    pixels.get(index).copied()
}

/// Total RGBA pixels any decoded buffer may hold. A header-only bomb must be refused before a
/// `width * height * 4` allocation. The viewer applies the same budget to its decode target;
/// `.vendor/xfdesktop-master/settings/xfdesktop-background-settings.c` uses
/// `gdk_pixbuf_new_from_file_at_scale` to decode at a bounded target rather than natural size.
pub const MAX_DECODE_PIXELS: u64 = 100_000_000;

pub fn check_size_limits(width: u32, height: u32) -> Result<(), String> {
    check_size_limits_within(width, height, MAX_DECODE_PIXELS)
}

/// [`check_size_limits`] against a caller's own pixel budget. The budget is clamped to
/// [`MAX_DECODE_PIXELS`], so a caller can tighten the shared ceiling but never widen it.
pub fn check_size_limits_within(width: u32, height: u32, max_pixels: u64) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("image dimensions must be non-zero".to_string());
    }
    let budget = max_pixels.min(MAX_DECODE_PIXELS);
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels > budget {
        return Err(format!(
            "image dimensions {width}x{height} exceed the {budget} pixel decode budget"
        ));
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .map(|_| ())
        .ok_or_else(|| format!("image dimensions {width}x{height} overflow addressable memory"))
}

/// Source canvas size read without decoding any pixels, where the format carries
/// one in its header. `None` when the header does not parse (the decoder then
/// reports its own error) or, for SVG, when the tree has no intrinsic size.
/// JPEG/WebP/PNG/GIF/PPM probes stop at header/frame metadata; the SVG probe
/// parses the tree but allocates no raster.
#[must_use]
pub fn header_dimensions(bytes: &[u8], format: ImageSourceFormat) -> Option<(u32, u32)> {
    match format {
        ImageSourceFormat::Ppm => ppm::header_size(bytes),
        ImageSourceFormat::Svg => svg::natural_size(bytes).ok(),
        ImageSourceFormat::Png => png::header_size(bytes),
        ImageSourceFormat::Webp => webp::header_size(bytes),
        ImageSourceFormat::Jpeg => jpeg::header_size(bytes).ok(),
        ImageSourceFormat::Gif => gif_frame::header_size(bytes),
    }
}

/// Decodes at natural size. SVG without intrinsic dimensions is rejected.
pub fn decode_bytes(bytes: &[u8], format: ImageSourceFormat) -> Result<RgbaImage, String> {
    match format {
        ImageSourceFormat::Ppm => ppm::decode(bytes),
        ImageSourceFormat::Svg => {
            let (width, height) = svg::natural_size(bytes)?;
            svg::render(bytes, width, height)
        }
        ImageSourceFormat::Png => png::decode(bytes),
        ImageSourceFormat::Webp => webp::decode(bytes),
        ImageSourceFormat::Jpeg => jpeg::decode(bytes),
        ImageSourceFormat::Gif => gif_frame::decode(bytes),
    }
}

/// Decodes and scales to an exact target size with the given filter.
///
/// The target is gated first, then — for raster formats — the source header is
/// gated against [`MAX_DECODE_PIXELS`] before any pixel buffer is allocated.
/// The pinned decoders have no scaled-decode API (png, image-webp and
/// gif always produce the natural raster; zune-jpeg has no downscale-by-factor
/// decode), so PNG/WebP/GIF still decode at natural size internally; the gate
/// keeps that transient inside the shared pixel budget instead of whatever the
/// header claims. JPEG and PPM with [`scale::ScaleFilter::Area`] skip the
/// natural-size RGBA entirely: the packed RGB is box-scaled straight into the
/// target (byte-identical for opaque sources), and PPM scales from the input
/// slice itself. SVG renders directly at the target size and its intrinsic
/// size is never gated here, since no natural raster is allocated for it.
pub fn decode_bytes_at(
    bytes: &[u8],
    format: ImageSourceFormat,
    width: u32,
    height: u32,
    filter: scale::ScaleFilter,
) -> Result<RgbaImage, String> {
    check_size_limits(width, height)?;
    if !matches!(format, ImageSourceFormat::Svg)
        && let Some((source_width, source_height)) = header_dimensions(bytes, format)
    {
        check_size_limits(source_width, source_height)?;
    }
    match format {
        ImageSourceFormat::Ppm if filter == scale::ScaleFilter::Area => {
            let (source_width, source_height, rgb) = ppm::decode_rgb(bytes)?;
            if (source_width, source_height) == (width, height) {
                return RgbaImage::from_rgb8_opaque(source_width, source_height, rgb)
                    .ok_or_else(|| "PPM dimensions overflow".to_string());
            }
            scale::scale_rgb_to_rgba_area(rgb, source_width, source_height, width, height)
                .ok_or_else(|| "requested dimensions overflow".to_string())
        }
        ImageSourceFormat::Jpeg if filter == scale::ScaleFilter::Area => {
            let (source_width, source_height, rgb) = jpeg::decode_rgb(bytes)?;
            if (source_width, source_height) == (width, height) {
                return RgbaImage::from_rgb8_opaque(source_width, source_height, &rgb)
                    .ok_or_else(|| "JPEG pixel buffer does not match its dimensions".to_string());
            }
            scale::scale_rgb_to_rgba_area(&rgb, source_width, source_height, width, height)
                .ok_or_else(|| "requested dimensions overflow".to_string())
        }
        ImageSourceFormat::Ppm => {
            let natural = ppm::decode(bytes)?;
            scale::scale_rgba(&natural, width, height, filter)
                .ok_or_else(|| "requested dimensions overflow".to_string())
        }
        ImageSourceFormat::Svg => svg::render(bytes, width, height),
        ImageSourceFormat::Png
        | ImageSourceFormat::Webp
        | ImageSourceFormat::Jpeg
        | ImageSourceFormat::Gif => {
            let natural = decode_bytes(bytes, format)?;
            if natural.width == width && natural.height == height {
                return Ok(natural);
            }
            scale::scale_rgba(&natural, width, height, filter)
                .ok_or_else(|| "requested dimensions overflow".to_string())
        }
    }
}

/// Size of a `width` x `height` image fitted inside a `max_width` x `max_height` box: aspect ratio
/// kept, never upscaled, each side at least 1. For a square box this is the explorer thumbnail rule
/// (ties go to the width side).
#[must_use]
pub fn fit_within(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    if width == 0 || height == 0 || (width <= max_width && height <= max_height) {
        return (width, height);
    }
    let (box_w, box_h) = (max_width.max(1), max_height.max(1));
    let (w, h) = (u64::from(width), u64::from(height));
    let (bw, bh) = (u64::from(box_w), u64::from(box_h));
    if bw * h <= bh * w {
        // Width is the binding side.
        (box_w, ((h * bw) / w).max(1) as u32)
    } else {
        (((w * bh) / h).max(1) as u32, box_h)
    }
}

/// Refuses a source whose header declares more pixels than `max_source_pixels`.
fn check_source_pixels(width: u32, height: u32, max_source_pixels: u64) -> Result<(), String> {
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels > max_source_pixels {
        return Err(format!(
            "source {width}x{height} exceeds the {max_source_pixels} pixel fit limit"
        ));
    }
    Ok(())
}

/// Decodes and fits the image inside `max_width` x `max_height` (aspect kept, never upscaled).
///
/// The source is gated on its header before any pixel buffer exists, against `max_source_pixels`
/// and [`MAX_DECODE_PIXELS`]. A JPEG is decoded to RGB and box-scaled straight into the fitted RGBA,
/// so its natural-size RGBA is never built. PNG, WebP, PPM and GIF are gated on their headers, and
/// their natural decode is then fitted with the same `Area` filter the thumbnail path always used. For
/// raster formats the output is the same as `decode_bytes` followed by `scale_rgba(.., ScaleFilter::Area)`;
/// SVG is rendered directly at the fitted size instead of being rasterised at natural size first.
///
/// Limits of this path: the zune-jpeg, tiny-skia, image-webp and gif decoders used here have no
/// scaled or row-streaming API, so their natural decode still runs in full; the header gate bounds
/// that transient to `max_source_pixels` (and [`MAX_DECODE_PIXELS`]) instead of trusting it.
///
/// Error precedence vs. the natural decoders: corrupt *headers* still surface the decoder's own
/// error before the fit limit (JPEG propagates `jpeg::header_size` errors; the `None` probes fall
/// through to `decode_bytes`; PPM validates `max`/terminator/payload length — O(1) checks the
/// parser already performed — via `ppm::validated_header_size`). A header-plausible but
/// payload-corrupt oversized PNG/WebP/JPEG/GIF instead reports the fit limit: those payloads can
/// only be validated by decoding, which is exactly the allocation the gate exists to refuse, and
/// the declared dimensions alone already justify refusing the file.
pub fn decode_rgba_fit(
    bytes: &[u8],
    format: ImageSourceFormat,
    max_width: u32,
    max_height: u32,
    max_source_pixels: u64,
) -> Result<RgbaImage, String> {
    if max_width == 0 || max_height == 0 {
        return Err("fit box must be non-zero".to_string());
    }
    match format {
        ImageSourceFormat::Svg => {
            let (width, height) = svg::natural_size(bytes)?;
            check_source_pixels(width, height, max_source_pixels)?;
            let (fit_w, fit_h) = fit_within(width, height, max_width, max_height);
            svg::render(bytes, fit_w, fit_h)
        }
        ImageSourceFormat::Jpeg => {
            let (width, height) = jpeg::header_size(bytes)?;
            check_source_pixels(width, height, max_source_pixels)?;
            let (width, height, rgb) = jpeg::decode_rgb(bytes)?;
            let (fit_w, fit_h) = fit_within(width, height, max_width, max_height);
            if (fit_w, fit_h) == (width, height) {
                return RgbaImage::from_rgb8_opaque(width, height, &rgb)
                    .ok_or_else(|| "JPEG pixel buffer does not match its dimensions".to_string());
            }
            scale::scale_rgb_to_rgba_area(&rgb, width, height, fit_w, fit_h)
                .ok_or_else(|| "requested dimensions overflow".to_string())
        }
        _ => {
            let header = match format {
                ImageSourceFormat::Png => png::header_size(bytes),
                ImageSourceFormat::Webp => webp::header_size(bytes),
                // Cheap header fields first: a corrupt PPM reports its own error,
                // not the fit limit (see the precedence note above).
                ImageSourceFormat::Ppm => Some(ppm::validated_header_size(bytes)?),
                ImageSourceFormat::Gif => gif_frame::header_size(bytes),
                _ => None,
            };
            if let Some((width, height)) = header {
                check_source_pixels(width, height, max_source_pixels)?;
            }
            let natural = decode_bytes(bytes, format)?;
            let (fit_w, fit_h) = fit_within(natural.width, natural.height, max_width, max_height);
            if (fit_w, fit_h) == (natural.width, natural.height) {
                return Ok(natural);
            }
            scale::scale_rgba(&natural, fit_w, fit_h, scale::ScaleFilter::Area)
                .ok_or_else(|| "requested dimensions overflow".to_string())
        }
    }
}

/// Converts tiny-skia premultiplied pixel bytes to straight RGBA8 in place.
///
/// tiny-skia pixmaps are RGBA-ordered (data[0]->R, data[1]->G, data[2]->B)
/// with premultiplied color channels. Fully transparent pixels stay
/// (0,0,0,0); no color-key substitution. Working in place avoids a second
/// full-size buffer for every decoded PNG and SVG raster.
pub fn unpremultiply_swapped_in_place(pixels: &mut [u8]) {
    for rgba in pixels.as_chunks_mut::<4>().0 {
        let a = rgba[3];
        if a == 255 {
            // At full alpha premultiplied bytes are already straight.
            continue;
        }
        // Row 0 of the table is all zeros, which clears fully transparent pixels.
        let row = &UNPREMULTIPLY[usize::from(a)];
        rgba[0] = row[usize::from(rgba[0])];
        rgba[1] = row[usize::from(rgba[1])];
        rgba[2] = row[usize::from(rgba[2])];
    }
}

/// `UNPREMULTIPLY[a][c]` is `c * 255 / a`, rounded and clamped; a lookup replaces three divisions.
static UNPREMULTIPLY: [[u8; 256]; 256] = unpremultiply_table();

#[allow(clippy::large_stack_arrays)] // evaluated at compile time into a static
const fn unpremultiply_table() -> [[u8; 256]; 256] {
    let mut table = [[0u8; 256]; 256];
    let mut a = 1;
    while a < 256 {
        let mut c = 0;
        while c < 256 {
            let straight = (c * 255 + a / 2) / a;
            table[a][c] = if straight > 255 { 255 } else { straight as u8 };
            c += 1;
        }
        a += 1;
    }
    table
}

/// Expands `count` packed RGB pixels at the front of `pixels` to RGBA with alpha 255.
/// Walks backwards: each destination pixel starts at or after its source, and later
/// destinations never overwrite source bytes that are still unread.
pub(crate) fn expand_rgb_to_rgba_in_place(pixels: &mut [u8], count: usize) {
    for index in (0..count).rev() {
        let (src, dst) = (index * 3, index * 4);
        let rgb = [pixels[src], pixels[src + 1], pixels[src + 2]];
        pixels[dst..dst + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_rgb_in_place_with_opaque_alpha() {
        let mut pixels = vec![0u8; 4 * 3];
        pixels[..9].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9]);
        expand_rgb_to_rgba_in_place(&mut pixels, 3);
        assert_eq!(pixels, [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255]);
    }

    #[test]
    fn dimensions_have_no_arbitrary_cap_but_reject_zero_and_overflow() {
        assert!(check_size_limits(0, 8).is_err());
        assert!(check_size_limits(4097, 8).is_ok());
        assert!(check_size_limits(4096, 4096).is_ok());
        assert!(check_size_limits(8192, 8192).is_ok());
        assert!(check_size_limits(u32::MAX, u32::MAX).is_err());
        assert!(check_size_limits(64, 64).is_ok());
    }

    #[test]
    fn pixel_budget_refuses_a_header_bomb() {
        // 20 000 x 20 000 is 400 MP: refuse before any `width * height * 4` allocation.
        let error = check_size_limits(20_000, 20_000).expect_err("400 MP is over budget");
        assert!(error.contains("pixel decode budget"), "{error}");
        // Modest images keep their natural size and pixels.
        assert!(check_size_limits(10_000, 10_000).is_ok());
        assert!(check_size_limits(8192, 8192).is_ok());
    }

    #[test]
    fn opaque_constructor_forces_full_alpha() {
        let image = RgbaImage::from_rgb8_opaque(1, 1, &[0x11, 0x22, 0x33]).unwrap();
        assert_eq!(image.pixels, vec![0x11, 0x22, 0x33, 255]);
        assert!(image.is_fully_opaque());
    }

    #[test]
    fn unknown_extension_resolves_to_none() {
        for (name, expected) in [
            ("icon.bmp", None),
            ("icon.JPG", Some(ImageSourceFormat::Jpeg)),
            ("anim.gif", Some(ImageSourceFormat::Gif)),
            ("icon.SVG", Some(ImageSourceFormat::Svg)),
            ("wallpaper.WEBP", Some(ImageSourceFormat::Webp)),
        ] {
            assert_eq!(ImageSourceFormat::from_extension(Path::new(name)), expected);
        }
    }

    #[test]
    fn magic_bytes_select_format_regardless_of_extension() {
        assert_eq!(
            ImageSourceFormat::from_magic(&[0xff, 0xd8, 0xff, 0xe0]),
            Some(ImageSourceFormat::Jpeg)
        );
        assert_eq!(
            ImageSourceFormat::from_magic(b"GIF89a\0\0"),
            Some(ImageSourceFormat::Gif)
        );
        assert_eq!(ImageSourceFormat::from_magic(b"BM\0\0"), None);
        assert_eq!(ImageSourceFormat::from_magic(b"\xff\xd8"), None);
    }

    #[test]
    fn icon_container_probe_covers_magic_and_extension() {
        // ICONDIR with one 16x16 entry, no pixels: enough for the header probe.
        let header = [
            0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0, 1, 0, 0, 0, 22, 0, 0, 0, 0,
        ];
        assert_eq!(
            WrappedImageFormat::from_magic(&header),
            Some(WrappedImageFormat::Ico)
        );
        assert_eq!(
            WrappedImageFormat::from_extension(Path::new("app.ICO")),
            Some(WrappedImageFormat::Ico)
        );
        assert_eq!(
            WrappedImageFormat::from_extension(Path::new("app.png")),
            None
        );
        assert_eq!(WrappedImageFormat::from_magic(b"PNG\r\n"), None);
        assert_eq!(WrappedImageFormat::Ico.dimensions(&header), Some((16, 16)));
        // A container with no readable entry still has a header but no dimensions.
        assert_eq!(
            WrappedImageFormat::Ico.dimensions(&[0, 0, 1, 0, 0, 0]),
            None
        );
    }

    #[test]
    fn unpremultiply_handles_transparent_and_opaque() {
        let mut transparent = [10, 20, 30, 0];
        unpremultiply_swapped_in_place(&mut transparent);
        assert_eq!(transparent, [0, 0, 0, 0]);
        let mut opaque = [10, 20, 30, 255];
        unpremultiply_swapped_in_place(&mut opaque);
        assert_eq!(opaque, [10, 20, 30, 255]);
    }

    #[test]
    fn unpremultiply_recovers_straight_color_at_partial_alpha() {
        // Straight (128, 0, 0) at alpha 128 is stored premultiplied as (64, 0, 0, 128).
        let mut half = [64, 0, 0, 128, 0, 0, 0, 1];
        unpremultiply_swapped_in_place(&mut half);
        assert_eq!(&half[..4], &[128, 0, 0, 128]);
        // Nearly transparent pixels keep their rounded color and never exceed 255.
        assert_eq!(&half[4..], &[0, 0, 0, 1]);
    }

    #[test]
    fn fit_within_keeps_aspect_never_upscales_and_matches_thumbnail_rule() {
        assert_eq!(fit_within(4000, 3000, 18, 18), (18, 13));
        assert_eq!(fit_within(3000, 4000, 18, 18), (13, 18));
        assert_eq!(fit_within(1, 1000, 18, 18), (1, 18));
        assert_eq!(fit_within(1000, 1, 18, 18), (18, 1));
        assert_eq!(fit_within(10, 5, 18, 18), (10, 5));
        assert_eq!(fit_within(18, 18, 18, 18), (18, 18));
        // A zero box side is clamped to 1 instead of dividing by zero.
        assert_eq!(fit_within(100, 100, 0, 0), (1, 1));
    }

    const FIT_BASELINE: &[u8] = include_bytes!("../tests/fixtures/baseline-16x16.jpg");

    #[test]
    fn fit_decode_matches_full_decode_then_area_scale_for_jpeg() {
        let natural = decode_bytes(FIT_BASELINE, ImageSourceFormat::Jpeg).unwrap();
        let expected = scale::scale_rgba(&natural, 4, 4, scale::ScaleFilter::Area).unwrap();
        let fitted = decode_rgba_fit(
            FIT_BASELINE,
            ImageSourceFormat::Jpeg,
            4,
            4,
            MAX_DECODE_PIXELS,
        )
        .unwrap();
        assert_eq!(fitted, expected);
        // An image that already fits comes back at natural size and pixels.
        let whole = decode_rgba_fit(
            FIT_BASELINE,
            ImageSourceFormat::Jpeg,
            64,
            64,
            MAX_DECODE_PIXELS,
        )
        .unwrap();
        assert_eq!(whole, natural);
    }

    #[test]
    fn fit_decode_matches_full_decode_then_area_scale_for_gif() {
        let gif = include_bytes!("../tests/fixtures/first-frame-4x4.gif");
        let natural = decode_bytes(gif, ImageSourceFormat::Gif).unwrap();
        let expected = scale::scale_rgba(&natural, 2, 2, scale::ScaleFilter::Area).unwrap();
        let fitted = decode_rgba_fit(gif, ImageSourceFormat::Gif, 2, 2, MAX_DECODE_PIXELS).unwrap();
        assert_eq!(fitted, expected);
    }

    #[test]
    fn fit_decode_refuses_oversized_and_zero_boxes_before_decoding() {
        // 16x16 is 256 source pixels: a 255 pixel limit refuses it from the header.
        let error = decode_rgba_fit(FIT_BASELINE, ImageSourceFormat::Jpeg, 4, 4, 255)
            .expect_err("over the source pixel limit");
        assert!(error.contains("fit limit"), "{error}");
        assert!(
            decode_rgba_fit(
                FIT_BASELINE,
                ImageSourceFormat::Jpeg,
                0,
                4,
                MAX_DECODE_PIXELS
            )
            .is_err()
        );
        assert!(
            decode_rgba_fit(
                b"not jpeg",
                ImageSourceFormat::Jpeg,
                4,
                4,
                MAX_DECODE_PIXELS
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod unpremultiply_table_tests {
    use super::unpremultiply_swapped_in_place;

    #[test]
    fn table_matches_the_division_for_every_colour_and_alpha() {
        for a in 0..=255u16 {
            for c in 0..=255u16 {
                let mut pixel = [c as u8, c as u8, c as u8, a as u8];
                unpremultiply_swapped_in_place(&mut pixel);
                let expected = match a {
                    0 => 0,
                    255 => c,
                    _ => ((c * 255 + a / 2) / a).min(255),
                } as u8;
                assert_eq!(
                    pixel,
                    [expected, expected, expected, a as u8],
                    "c {c} a {a}"
                );
            }
        }
    }
}
