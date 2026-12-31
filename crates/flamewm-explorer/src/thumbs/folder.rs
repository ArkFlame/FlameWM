//! Folder thumbnails: the current icon theme's folder, tinted with the accent, with up to four
//! child images on its front face, as Plasma's `directorythumbnail` does.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use flamewm_image_core::scale::{ScaleFilter, scale_rgba};
use flamewm_image_core::{RgbaImage, SvgColorScheme, svg};
use flamewm_integrations_linux::icons::IconResolver;

use super::{GRID_THUMB_SIZE, ImageRender, fit_canvas_at, render_image_while};

const TILES: usize = 2;
const CHILD_LIMIT: usize = TILES * TILES;
const SCAN_LIMIT: usize = 32;

/// What the folder art is drawn from, and the one raster drawn from it.
struct Style {
    theme: Option<String>,
    accent: u32,
    generation: u64,
    art: Option<(u32, Arc<Vec<u8>>)>,
}

static STYLE: Mutex<Style> = Mutex::new(Style {
    theme: None,
    accent: flamewm_api::settings::DEFAULT_ACCENT_RGB,
    generation: 0,
    art: None,
});

fn style() -> MutexGuard<'static, Style> {
    STYLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sets the icon theme and `0xRRGGBB` accent of folder art. `true` when either changed, so the
/// caller drops the thumbnails composed from the old art.
pub fn set_style(theme: Option<&str>, accent: u32) -> bool {
    let mut style = style();
    if style.theme.as_deref() == theme && style.accent == accent {
        return false;
    }
    style.theme = theme.map(str::to_owned);
    style.accent = accent;
    style.generation = style.generation.wrapping_add(1);
    style.art = None;
    true
}

/// The plain grid-size folder, only if the worker already drew it: never renders, never waits.
/// The id is distinct per style and counts down, clear of the thumbnail cache's ids.
#[must_use]
pub fn cached_art() -> Option<(u64, Arc<Vec<u8>>)> {
    let style = STYLE.try_lock().ok()?;
    let (edge, art) = style.art.as_ref()?;
    (*edge == GRID_THUMB_SIZE).then(|| (u64::MAX - style.generation, Arc::clone(art)))
}

/// The plain folder at `edge`, drawn once per (theme, accent, size). Worker thread only.
fn art(edge: u32) -> Option<Arc<Vec<u8>>> {
    let (theme, accent, generation) = {
        let style = style();
        if let Some((_, art)) = style.art.as_ref().filter(|(cached, _)| *cached == edge) {
            return Some(Arc::clone(art));
        }
        (style.theme.clone(), style.accent, style.generation)
    };
    // The theme index scan and the raster run unlocked: the UI thread reads this style.
    let art = Arc::new(render_art(theme.as_deref(), accent, edge)?);
    let mut style = style();
    if style.generation == generation {
        style.art = Some((edge, Arc::clone(&art)));
    }
    Some(art)
}

fn render_art(theme: Option<&str>, accent: u32, edge: u32) -> Option<Vec<u8>> {
    let root = flamewm_api::paths::workspace_packaged_root();
    let path: PathBuf = IconResolver::from_environment_with_theme(&root, 0, theme)
        .theme_icon_path("folder", edge)
        .unwrap_or_else(|| root.join("assets/web/breeze/folder.svg"));
    if path.extension().is_some_and(|extension| extension == "svg") {
        // The taskbar's icon recolouring, with the live accent as the highlight.
        let [_, r, g, b] = accent.to_be_bytes();
        let scheme = SvgColorScheme {
            highlight: [r, g, b, 255],
            ..SvgColorScheme::flame_default()
        };
        let bytes = fs::read(&path).ok()?;
        let image = if svg::uses_current_color_scheme(&bytes) {
            svg::render_with_color_scheme(&bytes, edge, edge, &scheme)
        } else {
            svg::render(&bytes, edge, edge)
        };
        return image.ok().map(|image| image.pixels);
    }
    match render_image_while(&path, edge, &mut || true) {
        ImageRender::Ready(image) => Some(fit_canvas_at(&image, edge)),
        _ => None,
    }
}

/// Builds a folder thumbnail. Scanning is non-recursive and stops once the bounded candidate list
/// has been collected. `None` only when there is neither folder art nor a child image.
#[must_use]
#[allow(dead_code)] // wrapper used by tests
pub fn render(path: &Path) -> Option<Vec<u8>> {
    render_at(path, super::THUMB_SIZE)
}

pub fn render_at(path: &Path, edge: u32) -> Option<Vec<u8>> {
    let art = art(edge);
    let side = edge as usize;
    // KDE's insets (top 30 %, bottom 1/6, sides 1/13), the top lowered to clear Breeze's flap.
    let (left, top) = (side / 13, side * 32 / 100);
    let (width, height) = (side - 2 * left, side - top - side / 6);
    let gap = (side / 48).max(1);
    let images = child_images(path);
    // A lone picture takes the whole front face, as in Plasma.
    let tiles = if images.len() == 1 { 1 } else { TILES };
    let tile_w = (width - gap * (tiles - 1)) / tiles;
    let tile_h = (height - gap * (tiles - 1)) / tiles;
    let has_art = art.is_some();
    let mut canvas = art.map_or_else(|| vec![0; side * side * 4], |art| art.to_vec());
    let mut drawn = 0;
    for child in &images {
        let Some(image) = tile_image(child, tile_w as u32, tile_h as u32) else {
            continue;
        };
        let x = left + drawn % tiles * (tile_w + gap) + (tile_w - image.width as usize) / 2;
        let y = top + drawn / tiles * (tile_h + gap) + (tile_h - image.height as usize) / 2;
        overlay(&mut canvas, side, &image, x, y);
        drawn += 1;
    }
    (has_art || drawn > 0).then_some(canvas)
}

fn child_images(path: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(path) else {
        return Vec::new();
    };
    let mut images = entries
        .filter_map(Result::ok)
        .take(SCAN_LIMIT)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| crate::thumbs::thumb_format(path).is_some_and(super::ThumbFormat::is_image))
        .take(CHILD_LIMIT)
        .collect::<Vec<_>>();
    images.sort();
    images
}

/// `path` decoded and fitted inside a `width` x `height` tile, aspect kept.
fn tile_image(path: &Path, width: u32, height: u32) -> Option<RgbaImage> {
    let ImageRender::Ready(image) = render_image_while(path, width.max(height), &mut || true)
    else {
        return None;
    };
    if image.width <= width && image.height <= height {
        return Some(image);
    }
    let scale = (width as f32 / image.width as f32).min(height as f32 / image.height as f32);
    let fit = |side: u32, limit: u32| ((side as f32 * scale) as u32).clamp(1, limit);
    scale_rgba(
        &image,
        fit(image.width, width),
        fit(image.height, height),
        ScaleFilter::Area,
    )
}

/// Source-over of straight RGBA `image` at (`left`, `top`); `image` must lie inside the canvas.
fn overlay(canvas: &mut [u8], side: usize, image: &RgbaImage, left: usize, top: usize) {
    let rows = image.pixels.chunks_exact(image.width as usize * 4);
    for (y, row) in rows.enumerate() {
        let start = ((top + y) * side + left) * 4;
        let target = &mut canvas[start..start + row.len()];
        for (dst, src) in target
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(row.as_chunks::<4>().0)
        {
            let alpha = u32::from(src[3]);
            let under = u32::from(dst[3]) * (255 - alpha) / 255;
            let out = alpha + under;
            if out == 0 {
                continue;
            }
            for (value, &over) in dst.iter_mut().zip(src).take(3) {
                let mixed = u32::from(over) * alpha + u32::from(*value) * under;
                *value = (mixed / out) as u8;
            }
            dst[3] = out as u8;
        }
    }
}
