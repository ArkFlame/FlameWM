use super::*;

/// A blurred root-sized image stored at the resolution its blur leaves meaningful.
///
/// A radius of at least twice [`BLUR_DOWNSCALE`] blurs a 1/`BLUR_DOWNSCALE` copy and upsamples it
/// (see [`blurred_argb_words`]); that small copy is all this keeps, 1/16 of the full image, and a
/// crop upsamples only the pixels it returns. A crop is pixel-identical to cropping the full
/// upsampled image. Smaller radii keep full-resolution words.
#[derive(Debug)]
pub struct BlurredCanvas {
    width: u32,
    height: u32,
    pixels: CanvasPixels,
}

#[derive(Debug)]
pub(super) enum CanvasPixels {
    Full(Vec<u32>),
    Scaled {
        small: Vec<u8>,
        small_w: u32,
        small_h: u32,
    },
    /// One opaque word standing for every pixel of a solid colour; no root-sized buffer is kept.
    Solid(u32),
}

/// The opaque ARGB32 word (0xFFRRGGBB) of `rgb`.
pub(crate) fn opaque_word(rgb: [u8; 3]) -> u32 {
    0xff00_0000 | u32::from(rgb[0]) << 16 | u32::from(rgb[1]) << 8 | u32::from(rgb[2])
}

/// Reusable buffers for [`BlurredCanvas::crop_into_with`]: the horizontal taps and the two blended
/// source lines of the scaled path. Contents are rewritten per call, so any scratch is valid.
#[derive(Debug, Default)]
pub(crate) struct CropScratch {
    cols: Vec<(usize, usize, u32)>,
    top: Vec<u32>,
    bottom: Vec<u32>,
}

impl BlurredCanvas {
    /// Blurs a `width` x `height` RGBA image per [`blur_radius_px`].
    pub fn new(
        width: u32,
        height: u32,
        mut rgba: Vec<u8>,
        opacity_percent: u8,
        blur_percent: u8,
    ) -> Self {
        let radius = blur_radius_px(opacity_percent, blur_percent);
        let pixels = if radius >= 2.0 * BLUR_DOWNSCALE as f32 {
            let (mut small, small_w, small_h) = box_downscale(&rgba, width, height, BLUR_DOWNSCALE);
            drop(rgba); // Release large input before blur; only the small canvas is retained.
            blur_in_place_slice(&mut small, small_w, small_h, radius / BLUR_DOWNSCALE as f32);
            CanvasPixels::Scaled {
                small,
                small_w,
                small_h,
            }
        } else {
            CanvasPixels::Full(blurred_argb_words(
                width,
                height,
                std::mem::take(&mut rgba),
                opacity_percent,
                blur_percent,
            ))
        };
        Self {
            width,
            height,
            pixels,
        }
    }

    /// An opaque canvas of one colour: the pixels [`Self::new`] gives for that colour unblurred, but
    /// held as a single word, so no `width` x `height` buffer exists.
    pub(crate) fn solid(width: u32, height: u32, rgb: [u8; 3]) -> Self {
        Self {
            width,
            height,
            pixels: CanvasPixels::Solid(opaque_word(rgb)),
        }
    }

    /// A canvas from a small image stored earlier (see [`Self::scaled_bytes`]); `None` when the
    /// bytes do not describe a `width` x `height` canvas.
    pub(crate) fn from_scaled(width: u32, height: u32, small: Vec<u8>) -> Option<Self> {
        let (small_w, small_h) = (
            width.div_ceil(BLUR_DOWNSCALE),
            height.div_ceil(BLUR_DOWNSCALE),
        );
        (width > 0 && height > 0 && small.len() == small_w as usize * small_h as usize * 4)
            .then_some(Self {
                width,
                height,
                pixels: CanvasPixels::Scaled {
                    small,
                    small_w,
                    small_h,
                },
            })
    }

    /// The stored small image, when this canvas keeps one.
    pub(crate) fn scaled_bytes(&self) -> Option<&[u8]> {
        match &self.pixels {
            CanvasPixels::Scaled { small, .. } => Some(small),
            CanvasPixels::Full(_) | CanvasPixels::Solid(_) => None,
        }
    }

    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The `size` region at `origin` as opaque ARGB32 words. Pixels off the canvas replicate its
    /// nearest edge.
    #[must_use]
    pub fn crop(&self, origin: (i32, i32), size: (u32, u32)) -> Vec<u32> {
        let mut out = Vec::new();
        self.crop_into(origin, size, &mut out);
        out
    }

    /// [`Self::crop`] written into `out`, which is cleared first and keeps its allocation when it
    /// is already large enough. The result is identical to [`Self::crop`].
    pub fn crop_into(&self, origin: (i32, i32), size: (u32, u32), out: &mut Vec<u32>) {
        self.crop_into_with(origin, size, out, &mut CropScratch::default());
    }

    /// [`Self::crop_into`] that also reuses `scratch`'s taps and line buffers, so a caller cropping
    /// on every repaint allocates nothing once they are warm. The result is identical.
    pub(crate) fn crop_into_with(
        &self,
        origin: (i32, i32),
        size: (u32, u32),
        out: &mut Vec<u32>,
        scratch: &mut CropScratch,
    ) {
        out.clear();
        if self.width == 0 || self.height == 0 {
            return;
        }
        let clamp = |start: i32, offset: u32, len: u32| {
            (i64::from(start) + i64::from(offset)).clamp(0, i64::from(len) - 1) as usize
        };
        out.reserve(size.0 as usize * size.1 as usize);
        match &self.pixels {
            CanvasPixels::Solid(word) => out.resize(size.0 as usize * size.1 as usize, *word),
            CanvasPixels::Full(words) => {
                for y in 0..size.1 {
                    let row = &words[clamp(origin.1, y, self.height) * self.width as usize..]
                        [..self.width as usize];
                    out.extend((0..size.0).map(|x| row[clamp(origin.0, x, self.width)]));
                }
            }
            CanvasPixels::Scaled {
                small,
                small_w,
                small_h,
            } => {
                // Separable: each source row is blended horizontally once per crop, and every
                // output row only blends two of those lines. Taps cover the crop, not the root.
                let CropScratch { cols, top, bottom } = scratch;
                cols.clear();
                cols.extend((0..size.0).map(|x| {
                    bilinear_tap(*small_w, self.width, clamp(origin.0, x, self.width) as u32)
                }));
                let stride = *small_w as usize * 4;
                let line_len = size.0 as usize * 3;
                // Rows are tracked locally; the buffers are only read where a row was just filled.
                top.resize(line_len, 0);
                bottom.resize(line_len, 0);
                let (mut top_row, mut bottom_row) = (usize::MAX, usize::MAX);
                for y in 0..size.1 {
                    let (r0, r1, wy) = bilinear_tap(
                        *small_h,
                        self.height,
                        clamp(origin.1, y, self.height) as u32,
                    );
                    if top_row != r0 {
                        if bottom_row == r0 {
                            std::mem::swap(top, bottom);
                            std::mem::swap(&mut top_row, &mut bottom_row);
                        } else {
                            horizontal_line(&small[r0 * stride..], &cols[..], &mut top[..]);
                            top_row = r0;
                        }
                    }
                    if bottom_row != r1 && r1 != r0 {
                        horizontal_line(&small[r1 * stride..], &cols[..], &mut bottom[..]);
                        bottom_row = r1;
                    }
                    let lower: &[u32] = if r1 == r0 { &top[..] } else { &bottom[..] };
                    out.extend(
                        top.as_chunks::<3>()
                            .0
                            .iter()
                            .zip(lower.as_chunks::<3>().0.iter())
                            .map(|(upper, lower)| {
                                let mut word = 0xff00_0000u32;
                                for channel in 0..3usize {
                                    let value = (upper[channel] * (256 - wy)
                                        + lower[channel] * wy
                                        + (1 << 15))
                                        >> 16;
                                    word |= value << (16 - 8 * channel);
                                }
                                word
                            }),
                    );
                }
            }
        }
    }

    /// [`Self::crop`] at `origin`, reusing `previous`, the same-sized crop at `previous_origin`:
    /// the overlap is copied and only the newly exposed strips are computed.
    #[cfg(test)]
    #[must_use]
    pub fn recrop(
        &self,
        previous: &[u32],
        previous_origin: (i32, i32),
        origin: (i32, i32),
        size: (u32, u32),
    ) -> Vec<u32> {
        let (width, height) = (size.0 as usize, size.1 as usize);
        let dx = i64::from(origin.0) - i64::from(previous_origin.0);
        let dy = i64::from(origin.1) - i64::from(previous_origin.1);
        if previous.len() != width * height
            || dx.unsigned_abs() >= width as u64
            || dy.unsigned_abs() >= height as u64
        {
            return self.crop(origin, size);
        }
        let (dx, dy) = (dx as isize, dy as isize);
        let (w, h) = (width as isize, height as isize);
        // New columns x0..x1 and rows y0..y1 were inside the previous crop.
        let (x0, x1) = ((-dx).max(0) as usize, (w - dx).min(w) as usize);
        let (y0, y1) = ((-dy).max(0) as usize, (h - dy).min(h) as usize);
        let mut out = vec![0u32; width * height];
        for y in y0..y1 {
            let source = (y as isize + dy) as usize * width + (x0 as isize + dx) as usize;
            out[y * width + x0..y * width + x1]
                .copy_from_slice(&previous[source..source + (x1 - x0)]);
        }
        let mut fill = |left: usize, top: usize, columns: usize, rows: usize| {
            if columns == 0 || rows == 0 {
                return;
            }
            let block = self.crop(
                (origin.0 + left as i32, origin.1 + top as i32),
                (columns as u32, rows as u32),
            );
            for (row, words) in block.chunks_exact(columns).enumerate() {
                let start = (top + row) * width + left;
                out[start..start + columns].copy_from_slice(words);
            }
        };
        fill(0, 0, width, y0);
        fill(0, y1, width, height - y1);
        fill(0, y0, x0, y1 - y0);
        fill(x1, y0, width - x1, y1 - y0);
        out
    }
}

/// Magic and format version of a cached wallpaper canvas file.
pub(super) const CANVAS_CACHE_MAGIC: &[u8; 8] = b"FWBCNV01";

/// Cached canvases kept; older ones are removed when a new one is written.
pub(super) const CANVAS_CACHE_FILES: usize = 6;

/// The desktop layer every translucent surface blends over: the wallpaper under the whole
/// `root`, laid out per output like the desktop draws it (`outputs` in root coordinates; empty is
/// one wallpaper over the root), blurred once per [`BlurredCanvas::new`].
///
/// The first FlameWM process to need it decodes, composes and blurs the wallpaper and stores the
/// small canvas (about half a megabyte at 1080p) under `$XDG_CACHE_HOME/flamewm/backdrops`; every
/// later surface, process and session loads that file instead of decoding the wallpaper again.
/// The key covers the wallpaper file (path, size, modification time, device, inode and change
/// time), the fit, the output layout, the root size and the blur, so a changed wallpaper or setting
/// never reads a stale canvas, even when the edit restored the file's mtime. The decoded wallpaper
/// is dropped as soon as the canvas exists.
pub fn desktop_canvas(
    wallpaper: &std::path::Path,
    fit: flamewm_image_core::wallpaper::WallpaperFit,
    outputs: &[(i32, i32, u32, u32)],
    root: (u32, u32),
    blur_percent: u8,
) -> Result<BlurredCanvas, String> {
    let outputs = if outputs == [(0, 0, root.0, root.1)] {
        &[][..]
    } else {
        outputs
    };
    let cache = canvas_cache_path(wallpaper, fit, outputs, root, blur_percent);
    let load_span = flamewm_profiler::start("render.backdrop.cache_load");
    let loaded = cache.as_deref().and_then(|file| load_canvas(file, root));
    drop(load_span);
    if let Some(canvas) = loaded {
        return Ok(canvas);
    }
    // Cache miss: decode, compose, blur and store. Spans the whole rebuild, first map included.
    let _build_span = flamewm_profiler::start("render.backdrop.canvas_build");
    let natural = flamewm_image_core::wallpaper::decode_file(wallpaper)?;
    let composed = flamewm_image_core::wallpaper::compose_outputs_region(
        &natural,
        root,
        outputs,
        fit,
        (0, 0, root.0, root.1),
    )
    .ok_or("desktop canvas: wallpaper region unavailable")?;
    drop(natural);
    let canvas = BlurredCanvas::new(root.0, root.1, composed.pixels, 0, blur_percent);
    if let (Some(file), Some(small)) = (cache.as_deref(), canvas.scaled_bytes()) {
        store_canvas(file, root, small);
    }
    Ok(canvas)
}

/// Cache file for a desktop canvas; `None` without a cache directory or a readable wallpaper.
pub(super) fn canvas_cache_path(
    wallpaper: &std::path::Path,
    fit: flamewm_image_core::wallpaper::WallpaperFit,
    outputs: &[(i32, i32, u32, u32)],
    root: (u32, u32),
    blur_percent: u8,
) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    let metadata = std::fs::metadata(wallpaper).ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (
        wallpaper,
        metadata.len(),
        modified.as_nanos(),
        source_identity(&metadata),
        format!("{fit:?}"),
        outputs,
        root,
        blur_percent,
        BLUR_DOWNSCALE,
    )
        .hash(&mut hasher);
    // Absolute `XDG_CACHE_HOME` or `$HOME/.cache` only, so a relative value never writes into the cwd.
    let dirs = flamewm_api::paths::XdgDirs::from_env();
    let base = dirs.cache_dir()?;
    Some(
        base.join("flamewm/backdrops")
            .join(format!("{:016x}.canvas", hasher.finish())),
    )
}

/// Device, inode and change time of the wallpaper file, keyed like `flamewm_image_core`'s decode
/// cache. `ctime` moves on every write and cannot be set from user space, so a same-size rewrite
/// whose mtime was restored (`cp -p`, `touch -r`) still changes the key.
#[cfg(unix)]
pub(super) fn source_identity(metadata: &std::fs::Metadata) -> (u64, u64, i128) {
    use std::os::unix::fs::MetadataExt;
    let ctime = i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec());
    (metadata.dev(), metadata.ino(), ctime)
}

#[cfg(not(unix))]
pub(super) fn source_identity(_metadata: &std::fs::Metadata) -> (u64, u64, i128) {
    (0, 0, 0)
}

pub(super) fn load_canvas(file: &std::path::Path, root: (u32, u32)) -> Option<BlurredCanvas> {
    let header = CANVAS_CACHE_MAGIC.len() + 8;
    // The cached canvas is a downscale of the root, so a valid file never exceeds the root's RGBA
    // size plus the header. Reading one byte past that rejects a bloated cache file unread.
    let limit = u64::from(root.0) * u64::from(root.1) * 4 + header as u64;
    let mut bytes = Vec::new();
    let mut reader = std::io::Read::take(std::fs::File::open(file).ok()?, limit + 1);
    std::io::Read::read_to_end(&mut reader, &mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    if bytes.len() < header || &bytes[..CANVAS_CACHE_MAGIC.len()] != CANVAS_CACHE_MAGIC {
        return None;
    }
    let word = |at: usize| -> Option<u32> {
        bytes
            .get(at..at + 4)
            .and_then(|slice| slice.try_into().ok())
            .map(u32::from_le_bytes)
    };
    let size = (
        word(CANVAS_CACHE_MAGIC.len())?,
        word(CANVAS_CACHE_MAGIC.len() + 4)?,
    );
    if size != root {
        return None;
    }
    BlurredCanvas::from_scaled(root.0, root.1, bytes[header..].to_vec())
}

/// Writes the canvas atomically (temporary file, then rename) and keeps only the newest
/// [`CANVAS_CACHE_FILES`] canvases. Any failure only costs the next window a decode.
pub(super) fn store_canvas(file: &std::path::Path, root: (u32, u32), small: &[u8]) {
    let Some(dir) = file.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let mut bytes = Vec::with_capacity(CANVAS_CACHE_MAGIC.len() + 8 + small.len());
    bytes.extend_from_slice(CANVAS_CACHE_MAGIC);
    bytes.extend_from_slice(&root.0.to_le_bytes());
    bytes.extend_from_slice(&root.1.to_le_bytes());
    bytes.extend_from_slice(small);
    let temporary = file.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&temporary, &bytes).is_err() || std::fs::rename(&temporary, file).is_err() {
        let _ = std::fs::remove_file(&temporary);
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut canvases: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "canvas"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    canvases.sort_by_key(|c| std::cmp::Reverse(c.0));
    for (_, stale) in canvases.into_iter().skip(CANVAS_CACHE_FILES) {
        let _ = std::fs::remove_file(stale);
    }
}

#[cfg(test)]
mod crop_into_tests {
    use super::*;

    /// One scratch reused across many differently sized and placed crops (including the taps from
    /// earlier calls) must still equal a fresh `crop`.
    #[test]
    fn crop_into_with_reused_scratch_matches_crop() {
        let (w, h) = (41u32, 27u32);
        let small_w = w.div_ceil(BLUR_DOWNSCALE) as usize;
        let small_h = h.div_ceil(BLUR_DOWNSCALE) as usize;
        let small: Vec<u8> = (0..small_w * small_h * 4)
            .map(|i| (i * 53 % 249) as u8)
            .collect();
        let scaled = BlurredCanvas::from_scaled(w, h, small).expect("sized bytes");
        let mut scratch = CropScratch::default();
        let mut out = Vec::new();
        for origin in [(0, 0), (-7, 5), (12, -3), (30, 20), (3, 4), (-1, -1)] {
            for size in [(17, 23), (1, 1), (9, 4), (w, h), (0, 5)] {
                scaled.crop_into_with(origin, size, &mut out, &mut scratch);
                assert_eq!(
                    out,
                    scaled.crop(origin, size),
                    "origin {origin:?} size {size:?}"
                );
            }
        }
    }

    /// A solid canvas crops to the words of the blurred full canvas of its colour at every origin
    /// and size, keeps no pixel buffer, and a smaller crop reuses the larger one's allocation.
    #[test]
    fn solid_canvas_crops_match_the_blurred_full_canvas() {
        let (w, h) = (4u32, 3u32);
        let rgb = [9u8, 8, 7];
        let solid = BlurredCanvas::solid(w, h, rgb);
        let full = BlurredCanvas::new(w, h, [rgb[0], rgb[1], rgb[2], 0xff].repeat(12), 100, 0);
        assert_eq!(solid.size(), (w, h));
        assert!(solid.scaled_bytes().is_none());
        let mut buffer = Vec::new();
        for origin in [(0, 0), (-7, 5), (12, -3), (-100, 200), (2, 1)] {
            for size in [(0, 0), (1, 1), (9, 4), (w, h), (17, 23)] {
                solid.crop_into(origin, size, &mut buffer);
                assert_eq!(
                    buffer,
                    full.crop(origin, size),
                    "origin {origin:?} size {size:?}"
                );
            }
        }
        solid.crop_into((0, 0), (17, 23), &mut buffer);
        let ptr = buffer.as_ptr();
        solid.crop_into((1, 0), (9, 4), &mut buffer);
        assert_eq!(buffer.as_ptr(), ptr);
    }

    /// `crop_into` must equal `crop` for every origin (including off-canvas) and reuse a buffer
    /// that still holds an earlier, differently sized result.
    #[test]
    fn crop_into_matches_crop_for_both_pixel_kinds() {
        let (w, h) = (41u32, 27u32);
        let small_w = w.div_ceil(BLUR_DOWNSCALE) as usize;
        let small_h = h.div_ceil(BLUR_DOWNSCALE) as usize;
        let small: Vec<u8> = (0..small_w * small_h * 4)
            .map(|i| (i * 37 % 251) as u8)
            .collect();
        let scaled = BlurredCanvas::from_scaled(w, h, small).expect("sized bytes");
        let full_rgba: Vec<u8> = (0..4 * 3 * 4).map(|i| (i * 13 % 256) as u8).collect();
        let full = BlurredCanvas::new(4, 3, full_rgba, 0, 0);

        let origins = [(0, 0), (-7, 5), (12, -3), (30, 20), (-100, 200), (3, 4)];
        let sizes = [(0, 0), (1, 1), (9, 4), (w, h), (17, 23)];
        let mut buffer = vec![0xdead_beefu32; 3];
        for canvas in [&scaled, &full] {
            for &origin in &origins {
                for &size in &sizes {
                    canvas.crop_into(origin, size, &mut buffer);
                    assert_eq!(
                        buffer,
                        canvas.crop(origin, size),
                        "origin {origin:?} size {size:?}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod source_key_tests {
    use super::*;
    use flamewm_image_core::wallpaper::WallpaperFit;

    /// Rewriting the wallpaper with the same length and then restoring its mtime, as `cp -p` or
    /// `touch -r` do, must change the canvas key: the decode cache already treats this as a change.
    #[test]
    fn same_size_rewrite_with_restored_mtime_changes_the_canvas_key() {
        let dir = std::env::temp_dir().join(format!("fw-canvas-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let wallpaper = dir.join("wall.ppm");
        std::fs::write(&wallpaper, b"P6 1 1 255 AAA").expect("first write");
        let original = std::fs::metadata(&wallpaper)
            .and_then(|meta| meta.modified())
            .expect("original mtime");
        let before = canvas_cache_path(&wallpaper, WallpaperFit::Fill, &[], (64, 48), 0);
        // Change time has coarse granularity on some kernels; keep the rewrite distinguishable.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&wallpaper, b"P6 1 1 255 BBB").expect("same-size rewrite");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&wallpaper)
            .and_then(|file| file.set_modified(original))
            .expect("restore mtime");
        assert_eq!(
            std::fs::metadata(&wallpaper)
                .and_then(|meta| meta.modified())
                .ok(),
            Some(original),
            "the rewrite must keep the original mtime",
        );
        let after = canvas_cache_path(&wallpaper, WallpaperFit::Fill, &[], (64, 48), 0);
        assert!(before.is_some(), "cache dir available for the test");
        assert_ne!(
            before, after,
            "restored mtime must not reuse the old canvas"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
