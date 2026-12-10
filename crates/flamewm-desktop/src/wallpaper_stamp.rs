use std::sync::{Arc, Mutex, Weak};

use crate::entry::wallpaper_loader::WallpaperRaster;

/// Non-owning identity of the wallpaper last written to the document. Keeping the
/// allocation identity (not the pixel address) avoids false hits after buffer reuse.
pub(crate) struct WallpaperStamp {
    source: String,
    width: u32,
    height: u32,
    pixels: Weak<Vec<u8>>,
}

/// Last image projected by [`project_background`]. Cleared when the wallpaper is
/// not an image so a later image re-sends.
pub(crate) static WALLPAPER_STAMP: Mutex<Option<WallpaperStamp>> = Mutex::new(None);

pub(crate) fn wallpaper_stamp(raster: &WallpaperRaster) -> WallpaperStamp {
    WallpaperStamp {
        source: raster.source.clone(),
        width: raster.width,
        height: raster.height,
        pixels: Arc::downgrade(&raster.pixels),
    }
}

/// Compares a cached stamp against `raster` without allocating.
pub(crate) fn wallpaper_matches(stamp: &WallpaperStamp, raster: &WallpaperRaster) -> bool {
    stamp.source == raster.source
        && stamp.width == raster.width
        && stamp.height == raster.height
        && stamp.pixels.as_ptr() == Arc::as_ptr(&raster.pixels)
}
