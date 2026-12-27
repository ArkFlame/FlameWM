//! Per-output lock wallpaper: decode, cover-scale, shared-root crop, and the bounded raster cache.
use std::fs;
use std::sync::{Arc, OnceLock};

use flamewm_api::Rect;
use flamewm_image_core::scale::{ScaleFilter, scale_rgba};
use flamewm_image_core::{ImageSourceFormat, RgbaImage, decode_bytes};
use flamewm_ui_document::RuntimeImage;

use super::SharedBackground;
use crate::background;
use crate::settings::{DEFAULT_BACKGROUND, LockBackgroundMode, LockSettings};

/// Lock background used when `lockBackgroundImage` is empty (Unsplash License, see LICENSES/).
const BUILTIN_BACKGROUND: &[u8] =
    include_bytes!("../../../../assets/wallpapers/fitz-roy-laguna.webp");
const BUILTIN_BACKGROUND_SOURCE: &str = "builtin:fitz-roy-laguna.webp";
/// Decodes the built-in wallpaper on demand. Ported from
/// `.vendor/coconut-main/crates/core/src/geo.rs:18-24`: the `include_bytes!` blob stays on the
/// cold path until a default background is first requested. The natural-size raster is owned by
/// the caller and dropped as soon as `cached_cover` has composed the output-sized raster, so no
/// full-resolution copy is retained for the process lifetime.
fn builtin_background_rgba() -> Option<RgbaImage> {
    decode_bytes(BUILTIN_BACKGROUND, ImageSourceFormat::Webp).ok()
}

/// Background for a `width` x `height` output: the cover-scaled background image
/// when one decodes, else the reference navy gradient (default colour) or a flat
/// fill of the configured `lockBackgroundColor`.
#[must_use]
pub fn background_image(settings: &LockSettings, width: u32, height: u32) -> RuntimeImage {
    shared_background_image(settings, width, height).into()
}

/// The lock background as a shared handle. A cached cover is returned by handle, so the cache and
/// the caller hold one allocation.
fn shared_background_image(settings: &LockSettings, width: u32, height: u32) -> SharedBackground {
    if let Some(image) = decoded_background(settings, width, height) {
        return image;
    }
    let pixels = if settings.background_color == DEFAULT_BACKGROUND {
        background::reference_navy(width, height)
    } else {
        background::flat(width, height, settings.background_color)
    };
    let mut image = RuntimeImage {
        source: "lock-background".to_string(),
        width,
        height,
        pixels,
    };
    // Blur and dim once here; a failed blur keeps the sharp picture rather than no background.
    let _ = background::post_process(
        &mut image.pixels,
        width,
        height,
        settings.blur_percent,
        settings.dim_percent,
    );
    SharedBackground::from(image)
}

/// The root-sized lock background that every output crops from when `shareWallpaper` is on.
/// Compute it once per pass and pass it to `background_for_output`; `None` when sharing is off
/// or the root is empty.
#[must_use]
pub fn shared_root_background(settings: &LockSettings, root: Rect) -> Option<SharedBackground> {
    (settings.share_wallpaper && root.is_valid())
        .then(|| shared_background_image(settings, root.width as u32, root.height as u32))
}

/// Background for `output`: the matching crop of the shared `canvas` when one is given,
/// else an independent cover-scaled background for the output.
#[must_use]
pub fn background_for_output(
    settings: &LockSettings,
    root: Rect,
    output: Rect,
    canvas: Option<&SharedBackground>,
) -> SharedBackground {
    let width = output.width.max(1) as u32;
    let height = output.height.max(1) as u32;
    if let Some(canvas) = canvas.filter(|_| output.is_valid())
        && let Some(crop) = crop_runtime_image(
            canvas,
            (output.x - root.x).max(0) as u32,
            (output.y - root.y).max(0) as u32,
            width,
            height,
        )
    {
        return crop;
    }
    shared_background_image(settings, width, height)
}

fn crop_runtime_image(
    image: &SharedBackground,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Option<SharedBackground> {
    if width == 0
        || height == 0
        || x.checked_add(width)? > image.width
        || y.checked_add(height)? > image.height
    {
        return None;
    }
    let stride = usize::try_from(image.width).ok()?.checked_mul(4)?;
    let row_bytes = usize::try_from(width).ok()?.checked_mul(4)?;
    let capacity = row_bytes.checked_mul(usize::try_from(height).ok()?)?;
    if image.pixels.len() != stride.checked_mul(usize::try_from(image.height).ok()?)? {
        return None;
    }
    let left = usize::try_from(x).ok()?.checked_mul(4)?;
    let top = usize::try_from(y).ok()?;
    let mut pixels = Vec::with_capacity(capacity);
    for row in top..top + usize::try_from(height).ok()? {
        let start = row.checked_mul(stride)?.checked_add(left)?;
        pixels.extend_from_slice(image.pixels.get(start..start.checked_add(row_bytes)?)?);
    }
    Some(SharedBackground {
        source: image.source.clone(),
        width,
        height,
        pixels: Arc::new(pixels),
    })
}

/// Identity of one cached cover-scaled wallpaper raster. Output size is part of the key: a fresh
/// output geometry must not reuse pixels composed for a different geometry. Byte length and mtime
/// match the on-disk decode cache, so an edited file cannot serve stale pixels.
#[derive(Clone, PartialEq, Eq)]
struct OutputRasterKey {
    source: String,
    len: u64,
    mtime_ns: u128,
    width: u32,
    height: u32,
    blur_percent: u8,
    dim_percent: u8,
}

/// Count bound on retained wallpaper rasters. One entry per source and output size; the least
/// recently used entry is evicted, so a changing monitor layout cannot grow the cache without
/// limit. The byte budget below is the tighter bound for large outputs.
const MAX_OUTPUT_RASTERS: usize = 8;

/// Byte budget for retained wallpaper rasters, measured as the sum of each entry's
/// `pixels.len()`. A 3840x2160 output is `3840 * 2160 * 4` = 31.6 MiB, so 128 MiB keeps the common
/// single-output raster plus a few smaller ones, while the count cap alone could retain
/// 8 * 31.6 MiB = 253 MiB of 4K rasters. Whichever bound is reached first evicts.
const MAX_OUTPUT_RASTER_BYTES: usize = 128 * 1024 * 1024;

/// Resident bytes of a cache slice: the exact raster allocations retained, excluding the key.
fn retained_bytes(cache: &[(OutputRasterKey, SharedBackground)]) -> usize {
    cache.iter().map(|(_, image)| image.pixels.len()).sum()
}

static OUTPUT_RASTERS: OnceLock<std::sync::Mutex<Vec<(OutputRasterKey, SharedBackground)>>> =
    OnceLock::new();

fn output_rasters() -> &'static std::sync::Mutex<Vec<(OutputRasterKey, SharedBackground)>> {
    OUTPUT_RASTERS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Returns the cached raster for `key`, decoding only on a miss. The full-resolution image is
/// owned by the decode closure and dropped as soon as `cover_rgba` returns, so no second,
/// source-sized copy stays resident beside the output-sized one. The cache and the returned
/// handle share one output-sized allocation.
fn cached_cover(
    key: OutputRasterKey,
    decode: impl FnOnce() -> Option<RgbaImage>,
    width: u32,
    height: u32,
) -> Option<SharedBackground> {
    {
        let mut cache = output_rasters()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(index) = cache.iter().position(|(cached, _)| *cached == key) {
            return Some(promote_cached(&mut cache, index, key));
        }
    }
    let natural = decode()?;
    let mut image =
        RuntimeImage::from_rgba(key.source.clone(), cover_rgba(&natural, width, height)?);
    if background::post_process(
        &mut image.pixels,
        width,
        height,
        key.blur_percent,
        key.dim_percent,
    )
    .is_err()
    {
        return Some(SharedBackground::from(image));
    }
    // `natural` ends here; only the output-sized raster is retained below.
    let image = SharedBackground::from(image);
    let mut cache = output_rasters()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // LRU admission: the vector is ordered oldest -> newest, and a hit is reinserted at the end.
    // Drop the oldest entry until both the count cap and the byte budget admit the new raster.
    // The newest raster is always admitted: when it alone exceeds the budget it evicts everything
    // else and stays cached, so the common single-output case never pays a second decode.
    let incoming = image.pixels.len();
    while !cache.is_empty()
        && (cache.len() >= MAX_OUTPUT_RASTERS
            || retained_bytes(&cache).saturating_add(incoming) > MAX_OUTPUT_RASTER_BYTES)
    {
        cache.remove(0);
    }
    cache.push((key, image.clone()));
    Some(image)
}

/// Moves a cache hit out and reinserts one clone as the newest entry. For a `SharedBackground`
/// the clone is a handle copy, so the cache and the caller keep one raster allocation.
fn promote_cached<T: Clone>(
    cache: &mut Vec<(OutputRasterKey, T)>,
    index: usize,
    key: OutputRasterKey,
) -> T {
    let (_, image) = cache.remove(index);
    cache.push((key, image.clone()));
    image
}

/// Drops the cached output-sized rasters after unlock. A later lock show decodes the same bytes
/// and composes them with the same cover, so every presented pixel is unchanged.
pub fn release_wallpaper_caches() {
    if let Some(cache) = OUTPUT_RASTERS.get() {
        let mut guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clear();
    }
    flamewm_image_core::decode_cache::release_shared_raster();
}

/// Reads and cover-scales the configured background image to the screen, or the
/// built-in lock background when none is configured. Any failure returns `None`,
/// so the caller falls back to a colour.
fn decoded_background(
    settings: &LockSettings,
    width: u32,
    height: u32,
) -> Option<SharedBackground> {
    match (
        settings.background_mode,
        settings.background_image.as_deref(),
    ) {
        (LockBackgroundMode::Custom, Some(path)) => {
            let identity = fs::metadata(path).ok().and_then(|meta| {
                Some((
                    meta.len(),
                    meta.modified()
                        .ok()?
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()?
                        .as_nanos(),
                ))
            });
            let (len, mtime_ns) = identity.unwrap_or((0, 0));
            cached_cover(
                OutputRasterKey {
                    source: path.display().to_string(),
                    len,
                    mtime_ns,
                    width,
                    height,
                    blur_percent: settings.blur_percent,
                    dim_percent: settings.dim_percent,
                },
                || flamewm_image_core::wallpaper::decode_file(path).ok(),
                width,
                height,
            )
        }
        (LockBackgroundMode::Default, _) => cached_cover(
            OutputRasterKey {
                source: BUILTIN_BACKGROUND_SOURCE.to_string(),
                len: 0,
                mtime_ns: 0,
                width,
                height,
                blur_percent: settings.blur_percent,
                dim_percent: settings.dim_percent,
            },
            builtin_background_rgba,
            width,
            height,
        ),
        // Solid colour, or a custom mode without a saved path: the caller paints the colour.
        _ => None,
    }
}

/// Scales `image` to fully cover `width` x `height` and crops the centre.
#[must_use]
pub fn cover_rgba(image: &RgbaImage, width: u32, height: u32) -> Option<RgbaImage> {
    if image.width == 0 || image.height == 0 || width == 0 || height == 0 {
        return None;
    }
    let scale_x = f64::from(width) / f64::from(image.width);
    let scale_y = f64::from(height) / f64::from(image.height);
    let scale = scale_x.max(scale_y);
    let scaled_w = ((f64::from(image.width) * scale).ceil() as u32).max(width);
    let scaled_h = ((f64::from(image.height) * scale).ceil() as u32).max(height);
    let scaled = scale_rgba(image, scaled_w, scaled_h, ScaleFilter::Bilinear)?;
    let left = (scaled_w - width) / 2;
    let top = (scaled_h - height) / 2;
    let row_bytes = width as usize * 4;
    let mut pixels = Vec::with_capacity(row_bytes * height as usize);
    for row in 0..height {
        let start = ((top + row) as usize * scaled_w as usize + left as usize) * 4;
        pixels.extend_from_slice(&scaled.pixels[start..start + row_bytes]);
    }
    RgbaImage::from_rgba8(width, height, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_raster_cache_reuses_pixels_and_stays_bounded() {
        release_wallpaper_caches();
        for size in 1..=(MAX_OUTPUT_RASTERS + 2) as u8 {
            let key = OutputRasterKey {
                source: format!("cache-test-{size}"),
                len: 0,
                mtime_ns: 0,
                width: 2,
                height: 2,
                blur_percent: 0,
                dim_percent: 0,
            };
            let first = cached_cover(
                key.clone(),
                || {
                    Some(RgbaImage {
                        width: 2,
                        height: 2,
                        pixels: vec![size; 16],
                    })
                },
                2,
                2,
            )
            .expect("first cover");
            let second = cached_cover(key, || panic!("a cache hit must not decode"), 2, 2)
                .expect("cached cover");
            assert_eq!(
                first.pixels, second.pixels,
                "cache hit must be pixel-identical"
            );
            assert!(
                Arc::ptr_eq(&first.pixels, &second.pixels),
                "cache hit must share the cached allocation"
            );
        }
        let held = output_rasters()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert!(held <= MAX_OUTPUT_RASTERS, "cache grew to {held} rasters");
        release_wallpaper_caches();
    }

    #[test]
    fn cached_cover_distinguishes_post_processing_settings() {
        let key = OutputRasterKey {
            source: "post-process-test".to_string(),
            len: 0,
            mtime_ns: 0,
            width: 2,
            height: 2,
            blur_percent: 0,
            dim_percent: 0,
        };
        let decode = || RgbaImage::from_rgba8(2, 2, vec![200; 16]);
        let original = cached_cover(key.clone(), decode, 2, 2).expect("original");
        let mut dimmed_key = key;
        dimmed_key.dim_percent = 50;
        let dimmed = cached_cover(dimmed_key.clone(), decode, 2, 2).expect("dimmed");
        let cached = cached_cover(dimmed_key, || panic!("must use cached raster"), 2, 2)
            .expect("cached dimmed");
        assert_ne!(original.pixels, dimmed.pixels);
        assert_eq!(dimmed.pixels, cached.pixels);
    }

    #[test]
    fn empty_image_uses_builtin_background_and_undecodable_falls_back_to_colour() {
        let builtin = background_image(&LockSettings::default(), 64, 36);
        assert_eq!(builtin.source, BUILTIN_BACKGROUND_SOURCE);
        assert_eq!((builtin.width, builtin.height), (64, 36));
        assert_ne!(builtin.pixels, background::reference_navy(64, 36));

        let missing = unreadable(LockBackgroundMode::Custom);
        let navy = background_image(&missing, 64, 36);
        assert_eq!(navy.pixels, background::reference_navy(64, 36));

        let custom = LockSettings {
            background_color: [1, 2, 3],
            ..unreadable(LockBackgroundMode::Custom)
        };
        let flat = background_image(&custom, 4, 4);
        assert_eq!(&flat.pixels[..4], &[1, 2, 3, 255]);
    }

    #[test]
    fn builtin_background_decode_is_pixel_identical_without_retention() {
        let decoded = super::builtin_background_rgba().expect("builtin wallpaper decodes");
        let direct = decode_bytes(BUILTIN_BACKGROUND, ImageSourceFormat::Webp)
            .expect("direct wallpaper decode");
        assert_eq!(decoded.width, direct.width);
        assert_eq!(decoded.height, direct.height);
        assert_eq!(decoded.pixels, direct.pixels);
    }

    #[test]
    fn solid_mode_paints_the_colour_and_default_mode_keeps_the_builtin_picture() {
        let builtin = background_image(&LockSettings::default(), 64, 36);
        let solid = unreadable(LockBackgroundMode::Solid);
        let cleared = background_image(&solid, 64, 36);
        assert_eq!(cleared.pixels, background::reference_navy(64, 36));
        assert_ne!(
            builtin.pixels, cleared.pixels,
            "Clear must not look like Default"
        );
    }

    /// Settings whose picture path does not exist, with blur and dim off.
    fn unreadable(mode: LockBackgroundMode) -> LockSettings {
        LockSettings {
            background_image: Some("/nonexistent/flamewm-lock-background.png".into()),
            background_mode: mode,
            blur_percent: 0,
            dim_percent: 0,
            ..LockSettings::default()
        }
    }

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
    fn cover_scales_and_crops_to_exact_size() {
        let source = solid(4, 2);
        let cover = cover_rgba(&source, 3, 3).expect("cover");
        assert_eq!((cover.width, cover.height), (3, 3));
        assert_eq!(cover.pixels.len(), 3 * 3 * 4);
        assert!(cover.is_fully_opaque());
    }

    #[test]
    fn cover_keeps_aspect_by_cropping_not_stretching() {
        // A 2x1 image onto a 1x1 target: the wide image crops its sides.
        let source = solid(2, 1);
        let cover = cover_rgba(&source, 1, 1).expect("cover");
        assert_eq!(cover.pixels.len(), 4);
    }

    #[test]
    fn cover_rejects_empty_dimensions() {
        let source = solid(2, 2);
        assert!(cover_rgba(&source, 0, 4).is_none());
    }

    #[test]
    fn shared_wallpaper_crop_uses_each_output_region() {
        let image = SharedBackground::from(RuntimeImage {
            source: "test".to_string(),
            width: 2,
            height: 2,
            pixels: vec![1, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255, 4, 0, 0, 255],
        });
        let crop = crop_runtime_image(&image, 1, 0, 1, 2).expect("valid crop");
        assert_eq!((crop.width, crop.height), (1, 2));
        assert_eq!(*crop.pixels, vec![2, 0, 0, 255, 4, 0, 0, 255]);
        assert!(crop_runtime_image(&image, 2, 0, 1, 1).is_none());
    }

    /// Runtime path for an undecodable wallpaper: a file no decoder accepts and a missing file
    /// both fall back to the navy gradient. The cover must stay full size and fully opaque.
    #[test]
    fn undecodable_wallpaper_still_yields_an_opaque_full_size_cover() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-lock-wallpaper-fallback-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let garbage = dir.join("not-an-image.png");
        std::fs::write(&garbage, b"this is not an image").expect("write garbage");
        let missing = dir.join("missing.png");
        for path in [garbage, missing] {
            let settings = crate::settings::LockSettings {
                background_mode: crate::settings::LockBackgroundMode::Custom,
                background_image: Some(path.clone()),
                ..crate::settings::LockSettings::default()
            };
            let image = background_image(&settings, 64, 48);
            assert_eq!((image.width, image.height), (64, 48), "{}", path.display());
            assert_eq!(image.pixels.len(), 64 * 48 * 4, "{}", path.display());
            assert!(
                image
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|px| px[3] == 255),
                "cover not opaque for {}",
                path.display()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cache hit used to deep-clone the full output raster twice: once for the caller and again
    /// for the reinserted cache entry. A tracked clone proves the hit costs exactly one copy.
    #[test]
    fn a_cache_hit_clones_the_raster_only_once() {
        use std::cell::Cell;
        use std::rc::Rc;

        #[derive(PartialEq)]
        struct Tracked {
            id: u32,
            clones: Rc<Cell<usize>>,
        }

        impl Clone for Tracked {
            fn clone(&self) -> Self {
                self.clones.set(self.clones.get() + 1);
                Self {
                    id: self.id,
                    clones: self.clones.clone(),
                }
            }
        }

        let key = OutputRasterKey {
            source: "tracked".to_string(),
            len: 12,
            mtime_ns: 34,
            width: 64,
            height: 36,
            blur_percent: 0,
            dim_percent: 0,
        };
        let clones = Rc::new(Cell::new(0));
        let mut cache = vec![(
            key.clone(),
            Tracked {
                id: 7,
                clones: clones.clone(),
            },
        )];
        let hit = super::promote_cached(&mut cache, 0, key.clone());
        assert_eq!(hit.id, 7);
        assert_eq!(clones.get(), 1, "a hit must clone once, not twice");
        assert_eq!(cache.len(), 1);
        assert!(cache[0].0 == key, "the hit is reinserted as newest");
        assert_eq!(cache[0].1.id, 7);
    }
}
