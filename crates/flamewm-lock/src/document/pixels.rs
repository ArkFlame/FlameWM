//! Lock icon and avatar pixel composition: SVG rendering, circular crops, and alpha blending.
use std::fs;
use std::path::Path;

use flamewm_image_core::{ImageSourceFormat, RgbaImage, SvgColorScheme, decode_bytes, svg};
use flamewm_ui_document::RuntimeImage;

use crate::settings::LockSettings;

use super::wallpaper::cover_rgba;

const AVATAR_OUTLINE: &[u8] = include_bytes!("../../../../assets/web/lock/avatar-outline.svg");
/// Profile picture diameter as a share of the avatar ring, so the ring stays visible.
const AVATAR_PICTURE_SCALE: f64 = 0.8;

/// Renders an SVG icon to a square `size` x `size` image, resolving
/// `currentColor` the same way the compiled shell assets do.
pub(super) fn svg_image(bytes: &[u8], size: u32) -> Result<RuntimeImage, String> {
    let image = if svg::uses_current_color_scheme(bytes) {
        svg::render_with_color_scheme(bytes, size, size, &SvgColorScheme::flame_default())?
    } else {
        svg::render(bytes, size, size)?
    };
    Ok(RuntimeImage::from_rgba(format!("lock-svg-{size}"), image))
}

/// The avatar ring at `size`, with the profile picture composited inside it when one decodes.
/// Any decode failure falls back to the default ring icon.
pub(super) fn avatar_runtime(settings: &LockSettings, size: u32) -> Result<RuntimeImage, String> {
    let ring = svg_image(AVATAR_OUTLINE, size)?;
    let inner = ((f64::from(size) * AVATAR_PICTURE_SCALE).round() as u32).max(1);
    let picture = settings
        .avatar_image
        .as_deref()
        .and_then(decode_file)
        .and_then(|image| circle_crop(&image, inner));
    let Some(picture) = picture else {
        return Ok(ring);
    };
    // `ring` came from `svg_image`, which already holds a validated straight-RGBA buffer of
    // `width * height * 4` bytes, so the buffer moves into the base instead of being copied.
    let RuntimeImage {
        width,
        height,
        pixels,
        ..
    } = ring;
    let mut base = RgbaImage {
        width,
        height,
        pixels,
    };
    let offset = size.saturating_sub(inner) / 2;
    composite_over(&mut base, &picture, offset, offset);
    Ok(RuntimeImage::from_rgba(
        format!("lock-avatar-picture-{size}"),
        base,
    ))
}

fn decode_file(path: &Path) -> Option<RgbaImage> {
    let format = ImageSourceFormat::from_extension(path)?;
    let bytes = fs::read(path).ok()?;
    decode_bytes(&bytes, format).ok()
}

/// Square `diameter` crop of `image` (cover-scaled, centred) clipped to a circle. The edge
/// is anti-aliased over one pixel; everything outside the circle is transparent.
#[must_use]
pub fn circle_crop(image: &RgbaImage, diameter: u32) -> Option<RgbaImage> {
    let square = cover_rgba(image, diameter, diameter)?;
    let (width, height) = (square.width, square.height);
    let mut pixels = square.pixels;
    let radius = f64::from(diameter) / 2.0;
    for y in 0..height {
        for x in 0..width {
            let dx = f64::from(x) + 0.5 - radius;
            let dy = f64::from(y) + 0.5 - radius;
            let coverage = (radius - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            let alpha = ((y * width + x) * 4 + 3) as usize;
            pixels[alpha] = (f64::from(pixels[alpha]) * coverage).round() as u8;
        }
    }
    RgbaImage::from_rgba8(width, height, pixels)
}

/// Straight-alpha "over" of `top` onto `base` with its top-left corner at (`x0`, `y0`).
fn composite_over(base: &mut RgbaImage, top: &RgbaImage, x0: u32, y0: u32) {
    for ty in 0..top.height {
        for tx in 0..top.width {
            let (bx, by) = (x0 + tx, y0 + ty);
            if bx >= base.width || by >= base.height {
                continue;
            }
            let src = ((ty * top.width + tx) * 4) as usize;
            let dst = ((by * base.width + bx) * 4) as usize;
            let sa = f64::from(top.pixels[src + 3]) / 255.0;
            if sa == 0.0 {
                continue;
            }
            let da = f64::from(base.pixels[dst + 3]) / 255.0;
            let oa = sa + da * (1.0 - sa);
            for channel in 0..3 {
                let sc = f64::from(top.pixels[src + channel]);
                let dc = f64::from(base.pixels[dst + channel]);
                let oc = if oa > 0.0 {
                    (sc * sa + dc * da * (1.0 - sa)) / oa
                } else {
                    0.0
                };
                base.pixels[dst + channel] = oc.round() as u8;
            }
            base.pixels[dst + 3] = (oa * 255.0).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32) -> RgbaImage {
        // Left half red, right half blue, so cropping is observable.
        let mut pixels = Vec::new();
        for _ in 0..height {
            for x in 0..width {
                let color = if x < width / 2 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                pixels.extend_from_slice(&color);
            }
        }
        RgbaImage::from_rgba8(width, height, pixels).expect("valid image")
    }

    #[test]
    fn circle_crop_is_opaque_in_the_centre_and_transparent_in_the_corners() {
        let circle = circle_crop(&solid(40, 20), 20).expect("crop");
        assert_eq!((circle.width, circle.height), (20, 20));
        let alpha = |x: usize, y: usize| circle.pixels[(y * 20 + x) * 4 + 3];
        assert_eq!(alpha(10, 10), 255);
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(19, 19), 0);
        assert!(
            circle.pixels.chunks(4).any(|p| p[3] > 0 && p[3] < 255),
            "edge is anti-aliased"
        );
    }

    #[test]
    fn composite_puts_an_opaque_picture_over_the_ring() {
        let mut base = RgbaImage::from_rgba8(4, 4, [0, 0, 0, 0].repeat(16)).expect("base");
        composite_over(&mut base, &solid(2, 2), 1, 1);
        assert_eq!(
            &base.pixels[(4 + 1) * 4..(4 + 1) * 4 + 4],
            &[255, 0, 0, 255]
        );
        assert_eq!(base.pixels[3], 0, "outside the picture stays transparent");
    }

    #[test]
    fn default_avatar_has_no_picture_when_path_is_unset_or_undecodable() {
        let default = avatar_runtime(&LockSettings::default(), 68).expect("default");
        let broken = LockSettings {
            avatar_image: Some("/nonexistent/flamewm-avatar.png".into()),
            ..LockSettings::default()
        };
        let fallback = avatar_runtime(&broken, 68).expect("fallback");
        assert_eq!(default.pixels, fallback.pixels);
        assert_eq!(default.source, "lock-svg-68");
    }
}
