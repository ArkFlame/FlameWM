//! SVG decode via resvg/usvg + tiny-skia. Alpha is preserved.

use std::cell::RefCell;
use std::rc::Rc;

use crate::{RgbaImage, SvgColorScheme, check_size_limits, unpremultiply_swapped_in_place};

/// Returns true when the SVG references a themeable color scheme.
#[must_use]
pub fn uses_current_color_scheme(bytes: &[u8]) -> bool {
    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        if needle.is_empty() || haystack.len() < needle.len() {
            return false;
        }
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }
    contains(bytes, b"ColorScheme-")
        || contains(bytes, b"currentColor")
        || contains(bytes, b"current-color-scheme")
}

/// Largest SVG document parsed at all. Parsing builds a full element tree in memory, so a
/// multi-hundred-MiB document is refused before roxmltree/usvg touch it.
pub const MAX_SVG_SOURCE_BYTES: usize = 32 * 1024 * 1024;

fn check_source_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_SVG_SOURCE_BYTES {
        return Err(format!(
            "SVG source is {} bytes, above the {MAX_SVG_SOURCE_BYTES} byte limit",
            bytes.len()
        ));
    }
    Ok(())
}

fn finite_size(tree: &resvg::usvg::Tree) -> Result<(f32, f32), String> {
    let size = tree.size();
    let (width, height) = (size.width(), size.height());
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return Err("SVG dimensions must be finite and non-zero".to_string());
    }
    Ok((width, height))
}

/// Returns natural (intrinsic) SVG dimensions rounded up to whole pixels.
///
/// This only parses the tree; it allocates no raster and applies no pixel
/// budget, so callers must not treat the result as a safe allocation size.
/// [`render`] and [`render_with_color_scheme`] enforce that budget on their
/// explicit target before parsing or allocating.
pub fn natural_size(bytes: &[u8]) -> Result<(u32, u32), String> {
    check_source_bytes(bytes)?;
    let tree = resvg::usvg::Tree::from_data_nested(bytes, &resvg::usvg::Options::default())
        .map_err(|error| error.to_string())?;
    let (width, height) = finite_size(&tree)?;
    Ok((width.ceil() as u32, height.ceil() as u32))
}

/// Renders SVG to an exact target size, preserving alpha.
///
/// The target is gated by `check_size_limits` against
/// `crate::MAX_DECODE_PIXELS` before the tree is parsed or any raster is
/// allocated, so even a caller that passes the natural size of an oversized
/// SVG cannot force an allocation beyond that budget (`width * height * 4`
/// bytes). The intrinsic size itself is never rasterised.
pub fn render(bytes: &[u8], width: u32, height: u32) -> Result<RgbaImage, String> {
    render_inner(bytes, width, height, None)
}

/// Renders SVG with a semantic color scheme overriding `ColorScheme-*`.
///
/// The target budget is the same as [`render`]: `crate::MAX_DECODE_PIXELS`
/// rejected via `check_size_limits` before parsing or allocation.
pub fn render_with_color_scheme(
    bytes: &[u8],
    width: u32,
    height: u32,
    scheme: &SvgColorScheme,
) -> Result<RgbaImage, String> {
    render_inner(bytes, width, height, Some(scheme))
}

/// Renders an SVG *icon*: themeable icons (`currentColor` / `ColorScheme-*`) take the
/// flame default scheme, everything else renders exactly as authored. Documents and
/// photos must use [`render`], which never recolours.
pub fn render_icon(bytes: &[u8], width: u32, height: u32) -> Result<RgbaImage, String> {
    if uses_current_color_scheme(bytes) {
        render_with_color_scheme(bytes, width, height, &SvgColorScheme::flame_default())
    } else {
        render(bytes, width, height)
    }
}

fn rgba_css(color: [u8; 4]) -> String {
    format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])
}

fn sheet_css(scheme: &SvgColorScheme) -> String {
    let text = rgba_css(scheme.text);
    let background = rgba_css(scheme.background);
    let highlight = rgba_css(scheme.highlight);
    let negative = rgba_css(scheme.negative_text);
    let classes = [
        "ColorScheme-Text",
        "ColorScheme-ViewText",
        "ColorScheme-ButtonText",
        "ColorScheme-Background",
        "ColorScheme-ViewBackground",
        "ColorScheme-ButtonBackground",
        "ColorScheme-Highlight",
        "ColorScheme-Accent",
        "ColorScheme-ViewHover",
        "ColorScheme-ViewFocus",
        "ColorScheme-ButtonHover",
        "ColorScheme-ButtonFocus",
        "ColorScheme-NegativeText",
    ];
    let mut css = String::new();
    for class in classes {
        let color = if class.ends_with("Text") {
            if class == "ColorScheme-NegativeText" {
                &negative
            } else {
                &text
            }
        } else if class.contains("Background") {
            &background
        } else {
            &highlight
        };
        css.push_str(&format!(".{class} {{ color: {color} !important; }}\n"));
    }
    css
}

/// Parsed trees are immutable while rasterising; at most this many distinct
/// byte/scheme pairs are kept per thread, oldest first, so the cache is bounded.
const TREE_CACHE_CAP: usize = 8;

/// Sources larger than this are parsed but never retained: a few huge SVGs must
/// not pin their bytes for the process lifetime.
const MAX_CACHED_SOURCE_BYTES: usize = 512 * 1024;

/// Total retained source bytes across all cached entries; oldest entries are
/// evicted first while this is exceeded.
const TREE_CACHE_BYTES: usize = 4 * 1024 * 1024;

type TreeCache = Vec<(Rc<[u8]>, Option<SvgColorScheme>, Rc<resvg::usvg::Tree>)>;

thread_local! {
    static TREES: RefCell<TreeCache> = const { RefCell::new(Vec::new()) };
}

/// Parses `bytes` once per exact byte/scheme pair. Rasterisation only borrows the
/// tree, so later renders at other sizes reuse the same parse without changing pixels.
fn cached_tree(
    bytes: &[u8],
    scheme: Option<&SvgColorScheme>,
) -> Result<Rc<resvg::usvg::Tree>, String> {
    let key_scheme = scheme.copied();
    let hit = TREES.with(|cache| {
        let mut cache = cache.borrow_mut();
        let index = cache.iter().position(|(cached, cached_scheme, _)| {
            *cached_scheme == key_scheme && cached.as_ref() == bytes
        })?;
        let entry = cache.remove(index);
        let tree = Rc::clone(&entry.2);
        cache.push(entry); // Most recently used last.
        Some(tree)
    });
    if let Some(tree) = hit {
        return Ok(tree);
    }
    let mut options = resvg::usvg::Options::default();
    // `from_data` keeps the default resolver, which reads any `<image href>` path from disk (a
    // local file read for user-installable theme SVGs). `from_data_nested` already refuses them;
    // make the themed path match.
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    if let Some(scheme) = scheme {
        options.style_sheet = Some(sheet_css(scheme));
    }
    let tree = if scheme.is_some() {
        // `from_data_nested` rebuilds `Options` internally and drops
        // `style_sheet`; themed renders must use `from_data`.
        resvg::usvg::Tree::from_data(bytes, &options).map_err(|error| error.to_string())?
    } else {
        resvg::usvg::Tree::from_data_nested(bytes, &options).map_err(|error| error.to_string())?
    };
    let tree = Rc::new(tree);
    if bytes.len() <= MAX_CACHED_SOURCE_BYTES {
        TREES.with(|cache| {
            let mut cache = cache.borrow_mut();
            if cache.len() >= TREE_CACHE_CAP {
                cache.remove(0);
            }
            cache.push((Rc::from(bytes), key_scheme, Rc::clone(&tree)));
            let mut total = cache
                .iter()
                .map(|(cached, _, _)| cached.len())
                .sum::<usize>();
            while total > TREE_CACHE_BYTES && !cache.is_empty() {
                let evicted = cache.remove(0);
                total -= evicted.0.len();
            }
        });
    }
    Ok(tree)
}

fn render_inner(
    bytes: &[u8],
    width: u32,
    height: u32,
    scheme: Option<&SvgColorScheme>,
) -> Result<RgbaImage, String> {
    check_size_limits(width, height)?;
    check_source_bytes(bytes)?;
    let tree = cached_tree(bytes, scheme)?;
    let (svg_width, svg_height) = finite_size(&tree)?;
    // Supersample small taskbar/menu SVGs to preserve subpixel edges.
    // Larger images retain the original single-pass raster path.
    let factor = if width <= 48 && height <= 48 { 2 } else { 1 };
    let render_width = width
        .checked_mul(factor)
        .ok_or("SVG raster width overflow")?;
    let render_height = height
        .checked_mul(factor)
        .ok_or("SVG raster height overflow")?;
    check_size_limits(render_width, render_height)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(render_width, render_height)
        .ok_or("requested dimensions overflow")?;
    let transform = resvg::tiny_skia::Transform::from_scale(
        render_width as f32 / svg_width,
        render_height as f32 / svg_height,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let raw = pixmap.take();
    let mut pixels = if factor == 2 {
        let dst_stride = width as usize * 4;
        let src_stride = render_width as usize * 4;
        let mut out = vec![0u8; dst_stride * height as usize];
        for y in 0..height as usize {
            // Walk both rows with fixed steps: the 2x mapping never changes inside a row.
            let mut dst = y * dst_stride;
            let mut top = 2 * y * src_stride;
            for _ in 0..width as usize {
                for channel in 0..4 {
                    let sum = u32::from(raw[top + channel])
                        + u32::from(raw[top + 4 + channel])
                        + u32::from(raw[top + src_stride + channel])
                        + u32::from(raw[top + src_stride + 4 + channel]);
                    out[dst + channel] = ((sum + 2) / 4) as u8;
                }
                dst += 4;
                top += 8;
            }
        }
        out
    } else {
        raw
    };
    // Average in premultiplied space before converting to straight RGBA.
    unpremultiply_swapped_in_place(&mut pixels);
    RgbaImage::from_rgba8(width, height, pixels)
        .ok_or_else(|| "requested dimensions overflow".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "../../assets/web/flamewm-icon.svg";
    const WIRELESS: &str = "../../assets/web/breeze/network-wireless.svg";
    const FOLDER: &str = "../../assets/web/breeze/folder.svg";
    const GAMES: &str = "../../assets/web/breeze/applications-games.svg";

    fn fixture(path: &str) -> Vec<u8> {
        let full = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
        std::fs::read(full).expect("SVG fixture")
    }

    fn clear_tree_cache() {
        TREES.with(|cache| cache.borrow_mut().clear());
    }

    fn alpha_coverage(image: &RgbaImage) -> u32 {
        image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] > 8)
            .count() as u32
    }

    fn mean_rgb(image: &RgbaImage) -> (f32, f32, f32, u32) {
        let mut sum = [0u64; 4];
        let mut count = 0u32;
        for pixel in image.pixels.as_chunks::<4>().0 {
            if pixel[3] > 8 {
                sum[0] += u64::from(pixel[0]);
                sum[1] += u64::from(pixel[1]);
                sum[2] += u64::from(pixel[2]);
                sum[3] += u64::from(pixel[3]);
                count += 1;
            }
        }
        assert!(count > 0, "expected visible pixels");
        (
            sum[0] as f32 / count as f32,
            sum[1] as f32 / count as f32,
            sum[2] as f32 / count as f32,
            count,
        )
    }

    #[test]
    fn rejects_oversized_source_before_parsing() {
        let oversized = vec![b' '; MAX_SVG_SOURCE_BYTES + 1];
        let error = natural_size(&oversized).expect_err("oversized SVG source is refused");
        assert!(error.contains("byte limit"), "{error}");
        let error = render(&oversized, 8, 8).expect_err("oversized SVG source is refused");
        assert!(error.contains("byte limit"), "{error}");
    }

    #[test]
    fn renders_fixture_with_alpha() {
        let bytes = fixture(FIXTURE);
        let image = render(&bytes, 8, 8).unwrap();
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(image.pixels.len(), 8 * 8 * 4);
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
    fn rejects_invalid_svg() {
        assert!(render(b"not svg", 8, 8).is_err());
    }

    #[test]
    fn wireless_semantic_text_maps_to_flame_default() {
        let bytes = fixture(WIRELESS);
        assert!(uses_current_color_scheme(&bytes));
        let scheme = SvgColorScheme::flame_default();
        let image = render_with_color_scheme(&bytes, 22, 22, &scheme).unwrap();
        let (r, g, b, _) = mean_rgb(&image);
        assert!(
            (r - 0xf1 as f32).abs() < 20.0
                && (g - 0xf2 as f32).abs() < 20.0
                && (b - 0xf3 as f32).abs() < 20.0,
            "mean=({r},{g},{b}) expected near #f1f2f3"
        );
    }

    #[test]
    fn folder_accent_maps_to_highlight_preserving_alpha() {
        let bytes = fixture(FOLDER);
        assert!(uses_current_color_scheme(&bytes));
        let scheme = SvgColorScheme::flame_default();
        let plain = render(&bytes, 48, 48).unwrap();
        let themed = render_with_color_scheme(&bytes, 48, 48, &scheme).unwrap();
        let themed_alpha = alpha_coverage(&themed);
        let plain_alpha = alpha_coverage(&plain);
        assert!(themed_alpha > 0);
        // Alpha coverage (shape area) must be preserved by recoloring.
        assert!(
            (i64::from(themed_alpha) - i64::from(plain_alpha)).abs()
                <= (i64::from(plain_alpha) / 10 + 8),
            "alpha coverage changed: plain={plain_alpha} themed={themed_alpha}"
        );
        let (r, g, b, _) = mean_rgb(&themed);
        // White/translucent overlay paths shift the global mean, so assert the
        // accent body directly: center pixel near #ef4048 and a large accent
        // population, mirrored by #3daee9 in the unthemed render.
        let center = |image: &RgbaImage| {
            let i = (30usize * 48 + 24) * 4;
            [image.pixels[i], image.pixels[i + 1], image.pixels[i + 2]]
        };
        let near = |pixel: [u8; 3], target: [u8; 3], tol: i16| {
            (i16::from(pixel[0]) - i16::from(target[0])).abs() <= tol
                && (i16::from(pixel[1]) - i16::from(target[1])).abs() <= tol
                && (i16::from(pixel[2]) - i16::from(target[2])).abs() <= tol
        };
        let count_near = |image: &RgbaImage, target: [u8; 3], tol: i16| {
            image
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[3] > 8 && near([pixel[0], pixel[1], pixel[2]], target, tol))
                .count()
        };
        assert!(
            near(center(&themed), [0xef, 0x40, 0x48], 24),
            "center={:?} expected near #ef4048 (mean=({r},{g},{b}))",
            center(&themed)
        );
        assert!(count_near(&themed, [0xef, 0x40, 0x48], 32) > 200);
        assert!(count_near(&plain, [0x3d, 0xae, 0xe9], 32) > 200);
    }

    #[test]
    fn icon_entry_point_recolours_only_themeable_svg() {
        let themeable = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8" viewBox="0 0 8 8"><rect class="ColorScheme-Text" width="8" height="8" fill="currentColor"/></svg>"#;
        let centre = (4 * 8 + 4) * 4;
        let icon = render_icon(themeable, 8, 8).unwrap();
        assert_eq!(&icon.pixels[centre..centre + 4], [0xf1, 0xf2, 0xf3, 0xff]);
        let document = render(themeable, 8, 8).unwrap();
        assert_ne!(
            &document.pixels[centre..centre + 4],
            [0xf1, 0xf2, 0xf3, 0xff]
        );
    }

    #[test]
    fn tree_cache_reuses_exact_bytes_and_scheme_and_stays_bounded() {
        clear_tree_cache();
        let bytes = fixture(FIXTURE);
        let scheme = SvgColorScheme::flame_default();
        let first = render_with_color_scheme(&bytes, 16, 16, &scheme).unwrap();
        assert_eq!(TREES.with(|cache| cache.borrow().len()), 1);
        let again = render_with_color_scheme(&bytes, 24, 24, &scheme).unwrap();
        assert_eq!(
            TREES.with(|cache| cache.borrow().len()),
            1,
            "same bytes and scheme must reuse the parsed tree"
        );
        assert_eq!((again.width, again.height), (24, 24));
        assert_eq!(
            render_with_color_scheme(&bytes, 16, 16, &scheme)
                .unwrap()
                .pixels,
            first.pixels,
            "cache hits must not change pixels"
        );
        let mut other = scheme;
        other.highlight = [1, 2, 3, 255];
        render_with_color_scheme(&bytes, 16, 16, &other).unwrap();
        assert_eq!(TREES.with(|cache| cache.borrow().len()), 2);
        for i in 0..TREE_CACHE_CAP + 3 {
            let mut varied = scheme;
            varied.text = [i as u8, 0, 0, 255];
            render_with_color_scheme(&bytes, 8, 8, &varied).unwrap();
        }
        assert!(TREES.with(|cache| cache.borrow().len()) <= TREE_CACHE_CAP);
    }

    #[test]
    fn full_color_icon_unaffected_by_scheme_signal() {
        let bytes = fixture(GAMES);
        assert!(!uses_current_color_scheme(&bytes));
        let plain = render(&bytes, 32, 32).unwrap();
        let themed =
            render_with_color_scheme(&bytes, 32, 32, &SvgColorScheme::flame_default()).unwrap();
        // No ColorScheme classes: injected class rules must not move pixels.
        assert_eq!(plain.pixels, themed.pixels);
    }
}
