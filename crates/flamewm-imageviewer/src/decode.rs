//! Off-thread decode and crop. One worker thread per viewer window blocks on its queue, so an idle
//! viewer does no work. Loads run first, the latest viewport request runs next (older ones are
//! dropped), and neighbour prefetches run last. Decoded images stay in a small cache keyed by
//! path plus the file's mtime and length, so a file replaced on disk is re-decoded. A neighbour
//! prefetch is only a bounded preview (longest edge [`PREFETCH_EDGE`]): it is never served as the
//! active image, which is always decoded at full size when opened, so the background thread never
//! builds a second full-size raster for an image the user may never visit.

use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use flamewm_image_core::scale::{ScaleFilter, scale_rgba};
use flamewm_image_core::{
    ImageSourceFormat, RgbaImage, check_size_limits_within, decode_bytes, decode_bytes_at,
    header_dimensions,
};

/// Refuse source files larger than this before reading them.
pub const MAX_SOURCE_BYTES: u64 = 512 * 1024 * 1024;
/// Refuse decoded images above this pixel count (RGBA is 4 bytes per pixel). Aliased to the
/// image-core facade so the viewer and every decoder enforce one budget.
pub const MAX_PIXELS: u64 = flamewm_image_core::MAX_DECODE_PIXELS;
/// Longest edge of a decoded raster. A 100 MP source would hold ~400 MiB of RGBA; decoding at
/// this cap instead keeps one modest raster, without changing the natural size of small images.
const MAX_DECODE_EDGE: u32 = 4096;
/// Longest edge of a background neighbour preview. The preview only proves the neighbour opens
/// quickly and warms its header/file stamp; at 512x512x4 it is at most ~1 MiB resident, against
/// ~64 MiB for a full 4096-edge decode the user may never ask for.
const PREFETCH_EDGE: u32 = 512;
/// Largest source (in pixels) a background neighbour preview will decode, since the decoders build
/// the full raster before scaling down. Larger neighbours are decoded only when opened.
const PREFETCH_MAX_PIXELS: u64 = 24_000_000;

/// One RGBA pixel is four bytes.
const RGBA_BYTES: usize = 4;

/// Bytes held by one RGBA raster.
const fn raster_bytes(width: u32, height: u32) -> usize {
    width as usize * height as usize * RGBA_BYTES
}

/// Largest full-grade source raster: the active image at [`MAX_DECODE_EDGE`].
const FULL_SOURCE_BYTES: usize = raster_bytes(MAX_DECODE_EDGE, MAX_DECODE_EDGE);
/// Largest neighbour preview at [`PREFETCH_EDGE`].
const PREVIEW_BYTES: usize = raster_bytes(PREFETCH_EDGE, PREFETCH_EDGE);
/// Decoded images kept: the current one and its two neighbours.
const CACHE_SLOTS: usize = 3;

/// Most prefetches waiting at once; older ones are dropped when a new one arrives.
const MAX_QUEUED_PREFETCHES: usize = 8;
/// Decode-cache cap: the active full raster plus its two neighbour previews.
const DECODE_BUDGET_BYTES: usize = FULL_SOURCE_BYTES + 2 * PREVIEW_BYTES;
/// Scaled copies kept for zoom levels below 100%. A wheel step changes the display size by
/// `view::ZOOM_STEP`, so a few slots turn a back-and-forth gesture into crops instead of running
/// the area filter over the full source once per tick. Most recently used last.
const REDUCED_SLOTS: usize = 8;
/// Total byte budget of the scaled copies: 32 MiB. The newest copy is always kept even when it
/// alone exceeds the budget, because it is the frame being shown.
const REDUCED_BUDGET_BYTES: usize = 32 * 1024 * 1024;
/// One reduced copy may be as large as the source (just below 100% zoom).
const REDUCED_MAX_BYTES: usize = FULL_SOURCE_BYTES;
/// Crop run scratch: one `(offset, length)` per viewport column, at [`MAX_DECODE_EDGE`] columns.
const SCRATCH_BUDGET_BYTES: usize =
    MAX_DECODE_EDGE as usize * std::mem::size_of::<(usize, usize)>();
/// Combined raster cap for everything the worker retains: the decode cache plus the largest
/// single reduced copy. At most one full decode (worker thread) and one preview decode (prefetch
/// thread) are in flight, and each is bounded by the same constants, so in-flight rasters are
/// covered by this cap once the caches are trimmed before the next allocation.
const COMBINED_RASTER_BYTES: usize = DECODE_BUDGET_BYTES + REDUCED_MAX_BYTES;
/// Combined cap including the crop run scratch.
const COMBINED_BUDGET_BYTES: usize = COMBINED_RASTER_BYTES + SCRATCH_BUDGET_BYTES;

/// Reduced decode dimensions from header dimensions, or `None` when the source is already within
/// `edge` and must be decoded at natural size so small images stay pixel-identical.
fn decode_target_at(width: u64, height: u64, edge: u32) -> Option<(u32, u32)> {
    let longest = width.max(height).max(1);
    if longest <= u64::from(edge) {
        return None;
    }
    let factor = f64::from(edge) / longest as f64;
    let shrink = |edge: u64| ((edge as f64) * factor).round().max(1.0) as u32;
    Some((shrink(width), shrink(height)))
}

/// [`decode_target_at`] with the active-image cap ([`MAX_DECODE_EDGE`]).
#[cfg(test)]
fn decode_target(width: u64, height: u64) -> Option<(u32, u32)> {
    decode_target_at(width, height, MAX_DECODE_EDGE)
}

/// A visible part of the displayed image: top-left and size, in displayed-image pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Whether `rect` is the whole `display`-sized view: the frame is then the scaled copy itself and
/// needs no crop.
fn covers_display(rect: Rect, display: (u32, u32)) -> bool {
    rect.x == 0 && rect.y == 0 && rect.w == display.0 && rect.h == display.1
}

pub enum Job {
    /// Make `path` the active image, decoding it if needed.
    Load { generation: u64, path: PathBuf },
    /// Decode `path` into the cache when there is room, without displacing the active image.
    Prefetch { path: PathBuf },
    /// Produce the `rect` of the image shown at `display` size. `generation` is the active image
    /// generation at request time, echoed in the reply so a frame for a superseded image is rejected.
    View {
        generation: u64,
        seq: u64,
        path: PathBuf,
        display: (u32, u32),
        rect: Rect,
    },
    /// List the image files of the folder that holds `path`, for the window to adopt.
    Siblings { path: PathBuf },
}

/// Latest-wins slot for full-frame replies between the decode worker and the UI. The worker
/// stores a new frame here instead of queueing it on the unbounded reply channel, so a burst of
/// pan/zoom frames leaves at most one stale frame resident until the UI drains it.
pub type FrameSlot = Arc<Mutex<Option<Reply>>>;

pub enum Reply {
    Loaded {
        generation: u64,
        size: (u32, u32),
    },
    Failed {
        generation: u64,
        message: String,
    },
    ViewFailed {
        generation: u64,
        seq: u64,
        message: String,
    },
    Frame {
        generation: u64,
        seq: u64,
        size: (u32, u32),
        pixels: Vec<u8>,
    },
    Siblings {
        path: PathBuf,
        images: Vec<PathBuf>,
    },
}

/// Whether a size is over the shared decode budget: [`check_size_limits_within`] at [`MAX_PIXELS`].
/// Zero sides are not over budget here; the decoder reports them. A side that does not fit `u32`
/// is never a decodable raster, so it is judged by its pixel product alone.
fn over_pixel_budget(width: u64, height: u64) -> bool {
    match (u32::try_from(width), u32::try_from(height)) {
        (Ok(width_px), Ok(height_px)) => {
            width_px != 0
                && height_px != 0
                && check_size_limits_within(width_px, height_px, MAX_PIXELS).is_err()
        }
        _ => width.saturating_mul(height) > MAX_PIXELS,
    }
}

/// Raster size advertised by a container header, read without decoding pixels. `None` means the
/// header is absent, malformed, or has no fixed binary size; the post-decode cap still applies.
/// This is the only header probe: its dimensions feed both the pixel-bomb guard and the reduced
/// decode target, so a load or prefetch never walks the same header twice.
fn declared_dimensions(bytes: &[u8], format: ImageSourceFormat) -> Option<(u64, u64)> {
    match format {
        ImageSourceFormat::Png => {
            if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.get(12..16)? != &b"IHDR"[..] {
                return None;
            }
            // Signature, IHDR length and tag, then width and height as big-endian u32.
            let ihdr = bytes.get(16..24)?;
            let width = u32::from_be_bytes(ihdr[..4].try_into().ok()?);
            let height = u32::from_be_bytes(ihdr[4..].try_into().ok()?);
            Some((u64::from(width), u64::from(height)))
        }
        ImageSourceFormat::Gif => {
            if !bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a") {
                return None;
            }
            // "GIF87a"/"GIF89a", then the logical screen as two little-endian u16.
            let screen = bytes.get(6..10)?;
            let width = u16::from_le_bytes([screen[0], screen[1]]);
            let height = u16::from_le_bytes([screen[2], screen[3]]);
            Some((u64::from(width), u64::from(height)))
        }
        ImageSourceFormat::Jpeg => {
            if !bytes.starts_with(&[0xff, 0xd8]) {
                return None;
            }
            // Walk segments to the first frame header rather than trusting an earlier marker.
            // `pos` points at the 0xff introducing a marker; fill 0xff bytes may precede its code.
            // After the code is consumed, `pos` points at the two-byte segment length.
            let mut pos = 2usize;
            while bytes.get(pos) == Some(&0xff) {
                while bytes.get(pos) == Some(&0xff) {
                    pos += 1;
                }
                let marker = *bytes.get(pos)?;
                pos += 1;
                match marker {
                    0x01 | 0xd0..=0xd9 => {}
                    0x00 | 0xda => return None,
                    0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                        // SOF: length, precision, height, width; each dimension is big-endian u16.
                        let frame = bytes.get(pos + 3..pos + 7)?;
                        let height = u16::from_be_bytes([frame[0], frame[1]]);
                        let width = u16::from_be_bytes([frame[2], frame[3]]);
                        return Some((u64::from(width), u64::from(height)));
                    }
                    _ => {
                        let length = usize::from(u16::from_be_bytes([
                            *bytes.get(pos)?,
                            *bytes.get(pos + 1)?,
                        ]));
                        if length < 2 {
                            return None;
                        }
                        pos = pos.checked_add(length)?;
                    }
                }
            }
            None
        }
        ImageSourceFormat::Webp => {
            if bytes.len() < 20 || bytes[..4] != b"RIFF"[..] || bytes[8..12] != b"WEBP"[..] {
                return None;
            }
            let mut pos = 12usize;
            while let Some(tag) = bytes.get(pos..pos.checked_add(4)?) {
                let size = usize::try_from(u32::from_le_bytes(
                    bytes.get(pos + 4..pos + 8)?.try_into().ok()?,
                ))
                .ok()?;
                let payload_start = pos.checked_add(8)?;
                let payload_end = payload_start.checked_add(size)?;
                let payload = bytes.get(payload_start..payload_end)?;
                match tag {
                    b"VP8X" => {
                        // Extended format: 24-bit canvas width/height minus one.
                        let canvas = payload.get(4..10)?;
                        let width = u32::from_le_bytes([canvas[0], canvas[1], canvas[2], 0]) + 1;
                        let height = u32::from_le_bytes([canvas[3], canvas[4], canvas[5], 0]) + 1;
                        return Some((u64::from(width), u64::from(height)));
                    }
                    b"VP8 " => {
                        // Lossy frame: 3-byte tag, 3-byte start code, two 14-bit dimensions.
                        let frame = payload.get(0..10)?;
                        if frame.get(3..6)? != &[0x9d, 0x01, 0x2a][..] {
                            return None;
                        }
                        let width = u16::from_le_bytes([frame[6], frame[7]]) & 0x3fff;
                        let height = u16::from_le_bytes([frame[8], frame[9]]) & 0x3fff;
                        return Some((u64::from(width), u64::from(height)));
                    }
                    b"VP8L" => {
                        // Lossless frame: 0x2f, then 14-bit width-1 and height-1 bitfields.
                        if payload.first() != Some(&0x2f) {
                            return None;
                        }
                        let bits = payload.get(1..5)?;
                        let width = 1 + u32::from(bits[0]) + (u32::from(bits[1] & 0x3f) << 8);
                        let height = 1
                            + (u32::from(bits[1] & 0xc0) >> 6)
                            + (u32::from(bits[2]) << 2)
                            + (u32::from(bits[3] & 0x0f) << 10);
                        return Some((u64::from(width), u64::from(height)));
                    }
                    _ => {}
                }
                pos = payload_end;
                if size % 2 == 1 {
                    pos = pos.checked_add(1)?;
                }
            }
            None
        }
        // PPM headers are read by the decoder crate's own parser (no pixels). SVG has no binary
        // header; its intrinsic size comes from the parsed tree, with no raster allocated. Either
        // size feeds the same pixel-bomb and prefetch gates as a raster header, and a reduced target
        // renders directly at that size instead of at the natural one. A tree with no intrinsic size
        // stays `None` and takes the natural path.
        ImageSourceFormat::Ppm | ImageSourceFormat::Svg => {
            header_dimensions(bytes, format)
                .map(|(width, height)| (u64::from(width), u64::from(height)))
        }
    }
}

/// Reads and decodes one image file. Format comes from the magic bytes, then the extension.
#[cfg(test)]
pub fn decode_file(path: &Path) -> Result<RgbaImage, String> {
    decode_file_until(path, &|| false)
}

fn check_not_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        return Err("decode cancelled".into());
    }
    Ok(())
}

/// [`decode_file`] with cancellation checked before the read, after it and before the codec runs.
/// A cancelled decode returns early, so a prefetch of an image the user has left never allocates
/// its full raster.
pub fn decode_file_until(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<RgbaImage, String> {
    Ok(decode_file_bounded(path, cancelled, MAX_DECODE_EDGE)?.0)
}

/// A decode bounded to `edge`, for the prefetch thread. The returned flag is true only when the
/// image was decoded at natural size (nothing was reduced), so only full-grade results may be
/// served as the active image.
pub type PreviewDecode = fn(&Path, &dyn Fn() -> bool) -> Result<(RgbaImage, bool), String>;

fn decode_file_preview_until(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<(RgbaImage, bool), String> {
    decode_file_bounded(path, cancelled, PREFETCH_EDGE)
}

/// [`decode_file_until`] with the longest-edge cap `edge` instead of [`MAX_DECODE_EDGE`].
fn decode_file_bounded(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
    edge: u32,
) -> Result<(RgbaImage, bool), String> {
    check_not_cancelled(cancelled)?;
    // Open first (non-blocking, so a FIFO or device swapped in after a path check cannot hang the
    // window's only decode worker for good), then validate the opened handle: the check and the
    // read see the same file.
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        // Linux O_NONBLOCK; the crate carries no libc dependency.
        const O_NONBLOCK: i32 = 0o4000;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(path)
            .map_err(|error| error.to_string())?
    };
    let meta = file.metadata().map_err(|error| error.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "file is larger than {} MiB",
            MAX_SOURCE_BYTES >> 20
        ));
    }
    // The metadata length can be stale by the time the file is read: bound the read itself so a
    // file that grows after the check cannot exceed the cap. The reservation is capped too, so a
    // doomed 500 MiB source only grows the buffer as bytes actually arrive.
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len().min(8 << 20)).unwrap_or(0));
    std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut file, MAX_SOURCE_BYTES + 1),
        &mut bytes,
    )
    .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err(format!(
            "file is larger than {} MiB",
            MAX_SOURCE_BYTES >> 20
        ));
    }
    check_not_cancelled(cancelled)?;
    let format = ImageSourceFormat::from_magic(&bytes)
        .or_else(|| ImageSourceFormat::from_extension(path))
        .ok_or("unsupported image format")?;
    // One header probe rejects a bomb before any allocation and supplies the reduced decode
    // target. The post-decode guard below still covers headers the probe cannot read.
    let declared = declared_dimensions(&bytes, format);
    if declared.is_some_and(|(width, height)| over_pixel_budget(width, height)) {
        return Err("image has too many pixels to show".into());
    }
    // A neighbour preview of a large image would hold a full decode (about 3 to 4 bytes per source
    // pixel) next to the active image's own; skip it, the image is decoded when it is opened.
    if edge == PREFETCH_EDGE
        && declared
            .is_some_and(|(width, height)| width.saturating_mul(height) > PREFETCH_MAX_PIXELS)
    {
        return Err("neighbour preview skipped: image too large".into());
    }
    let reduced = declared.and_then(|(width, height)| decode_target_at(width, height, edge));
    check_not_cancelled(cancelled)?;
    // Reduce at decode time. The JPEG and PPM paths still build a full RGB raster before the area
    // scale (PNG, WebP and GIF a full RGBA one), so the peak is the source size, not the target.
    let (image, full) = if let Some((width, height)) = reduced {
        (
            decode_bytes_at(&bytes, format, width, height, ScaleFilter::Area)?,
            false,
        )
    } else {
        let natural = decode_bytes(&bytes, format)?;
        if over_pixel_budget(u64::from(natural.width), u64::from(natural.height)) {
            return Err("image has too many pixels to show".into());
        }
        // No header dimensions (SVG, a malformed header): the natural decode is the only
        // size source, so bound a preview by scaling it here rather than caching it whole.
        if edge < MAX_DECODE_EDGE && natural.width.max(natural.height) > edge {
            let (fit_w, fit_h) =
                flamewm_image_core::fit_within(natural.width, natural.height, edge, edge);
            let scaled = scale_rgba(&natural, fit_w, fit_h, ScaleFilter::Area)
                .ok_or("requested size overflows")?;
            (scaled, false)
        } else {
            (natural, true)
        }
    };
    if over_pixel_budget(u64::from(image.width), u64::from(image.height)) {
        return Err("image has too many pixels to show".into());
    }
    Ok((image, full))
}

/// Copies `rect` of a `display`-sized view of `base`, nearest-neighbour. `base` may be the source
/// itself (zoom above 100%) or a copy already scaled to `display` (zoom below 100%).
///
/// Convenience wrapper for one-off callers, which allocate their own run scratch. The decode
/// worker uses [`crop_with_runs`] with a reused buffer so repeated View jobs do not reallocate.
#[cfg(test)]
#[must_use]
pub fn crop(base: &RgbaImage, display: (u32, u32), rect: Rect) -> Vec<u8> {
    let mut runs = Vec::new();
    crop_with_runs(base, display, rect, &mut runs)
}

/// Same crop as [`crop`], but reuses the caller's `runs` scratch instead of allocating one per
/// call. Each entry is (source byte offset, byte length); there is at most one per output column,
/// so the buffer stays bounded by the viewport width. `clear` keeps the allocation across jobs,
/// removing the per-View-job run allocation from pan/zoom/resize. The output pixel Vec is still
/// allocated per frame because it is handed to the UI as an owned reply.
fn crop_with_runs(
    base: &RgbaImage,
    display: (u32, u32),
    rect: Rect,
    runs: &mut Vec<(usize, usize)>,
) -> Vec<u8> {
    let bw = u64::from(base.width);
    let bh = u64::from(base.height);
    let dw = u64::from(display.0.max(1));
    let dh = u64::from(display.1.max(1));
    let row_len = rect.w as usize * 4;
    if rect.w == 0 || rect.h == 0 || base.width == 0 || base.height == 0 {
        runs.clear();
        return Vec::new();
    }
    // Column mapping is the same for every row: walk it once and keep runs of adjacent source
    // columns. Identity and zoom-out crops become one run per row (a plain row copy), and a
    // nearest-neighbour upscale becomes one run per source column instead of one copy per pixel.
    runs.clear();
    let mut last_end = usize::MAX;
    for ox in 0..rect.w {
        let start = ((u64::from(rect.x.saturating_add(ox)) * bw / dw).min(bw - 1) as usize) * 4;
        if start == last_end {
            if let Some((_, len)) = runs.last_mut() {
                *len += 4;
            }
        } else {
            runs.push((start, 4));
        }
        last_end = start + 4;
    }
    let mut out = vec![0u8; row_len * rect.h as usize];
    let mut cursor = 0;
    for oy in 0..rect.h {
        let sy = (u64::from(rect.y.saturating_add(oy)) * bh / dh).min(bh - 1) as usize;
        let row = &base.pixels[sy * base.width as usize * 4..];
        for &(start, len) in runs.iter() {
            out[cursor..cursor + len].copy_from_slice(&row[start..start + len]);
            cursor += len;
        }
    }
    out
}

/// Decodes one file, polling `cancelled` at each stage. Injected so tests can hold a decode open.
pub type Decode = fn(&Path, &dyn Fn() -> bool) -> Result<RgbaImage, String>;

/// Identity of a file version: modification time and length. A cache entry whose stamp no
/// longer matches the file on disk is stale and must be re-decoded.
type FileStamp = (SystemTime, u64);

type ReducedEntry = (PathBuf, Option<FileStamp>, (u32, u32), Arc<RgbaImage>);

/// Display-sized copies of the source, keyed by path, file stamp and display size, bounded by
/// [`REDUCED_SLOTS`], [`REDUCED_BUDGET_BYTES`] and the combined cap the worker passes in. Every
/// copy is produced by the same area filter from the source, so a hit returns exactly the pixels a
/// fresh scale would.
#[derive(Default)]
struct Reduced {
    /// Least recently used first.
    entries: Vec<ReducedEntry>,
    /// Sum of the entry byte counts, for the budget.
    bytes: usize,
}

impl Reduced {
    /// Most recent matching copy, promoted to most recently used.
    fn get(
        &mut self,
        path: &Path,
        stamp: Option<FileStamp>,
        display: (u32, u32),
    ) -> Option<Arc<RgbaImage>> {
        let index = self
            .entries
            .iter()
            .position(|(p, s, size, _)| p == path && *s == stamp && *size == display)?;
        let entry = self.entries.remove(index);
        let image = Arc::clone(&entry.3);
        self.entries.push(entry);
        Some(image)
    }

    fn insert(
        &mut self,
        path: &Path,
        stamp: Option<FileStamp>,
        display: (u32, u32),
        image: Arc<RgbaImage>,
        cap: usize,
    ) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(p, s, size, _)| p == path && *s == stamp && *size == display)
        {
            let (_, _, _, old) = self.entries.remove(index);
            self.bytes -= raster_bytes(old.width, old.height);
        }
        let added = raster_bytes(image.width, image.height);
        self.make_room(added, cap);
        self.bytes += added;
        self.entries
            .push((path.to_path_buf(), stamp, display, image));
    }

    /// Evicts least-recently-used copies until `incoming` fits beside them under both the slot
    /// limit and `cap`. The incoming copy is always admitted: it is the frame being shown, so when
    /// it alone exceeds `cap` the cache is emptied first and the over-budget copy is kept. Called
    /// twice: first as a reservation before the scale, so the old and the new copy never coexist,
    /// then again under the shared lock just before admission when the combined cap is rechecked.
    fn make_room(&mut self, incoming: usize, cap: usize) {
        while !self.entries.is_empty()
            && (self.entries.len() >= REDUCED_SLOTS || self.bytes + incoming > cap)
        {
            let (_, _, _, evicted) = self.entries.remove(0);
            self.bytes -= raster_bytes(evicted.width, evicted.height);
        }
    }
}

/// Stamp of `path` as it is now, or `None` when the file cannot be stat'ed (tests inject
/// decoders for paths that do not exist; such entries simply cannot be revalidated).
fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Decoded images and the prefetch queue, shared by the view worker and its prefetch thread.
#[derive(Default)]
struct Shared {
    /// Most recently used last.
    cache: Vec<(PathBuf, Arc<RgbaImage>)>,
    /// Stamp of each cached path at decode time, longest-lived last with `cache`. Bounded
    /// together with `cache`: every eviction or retention below removes stamps in step.
    stamps: Vec<(PathBuf, FileStamp)>,
    /// Cached paths holding only a bounded neighbour preview, not a full decode. Bounded
    /// together with `cache`; a preview is discarded, never served, when its image is opened.
    previews: Vec<PathBuf>,
    active: Option<PathBuf>,
    /// Bumped whenever the active image changes; an in-flight prefetch started under an older
    /// epoch is cancelled unless it now belongs to the active image.
    epoch: u64,
    /// Neighbour prefetches not started yet. A `Load` drops them: they belong to the old image.
    queued: VecDeque<PathBuf>,
    /// The prefetch decode in progress, if any.
    decoding: Option<PathBuf>,
    /// Whether `decoding` is a neighbour preview (a bounded thumbnail from the preview decoder)
    /// rather than a full decode. Only a full decode is worth waiting for.
    decoding_preview: bool,
    /// Set when the worker drops, so the prefetch thread exits.
    closed: bool,
}

type SharedState = Arc<(Mutex<Shared>, Condvar)>;

fn lock(state: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn stored_stamp(&self, path: &Path) -> Option<FileStamp> {
        self.stamps
            .iter()
            .find(|(stamped, _)| stamped == path)
            .map(|(_, stamp)| *stamp)
    }

    /// Whether a cached entry for `path` may be served: always when either stamp is unknown,
    /// otherwise only when the file has not changed since the decode.
    fn fresh(&self, path: &Path, stamp: Option<FileStamp>) -> bool {
        match (self.stored_stamp(path), stamp) {
            (Some(stored), Some(now)) => stored == now,
            _ => true,
        }
    }

    fn remove(&mut self, path: &Path) {
        self.cache.retain(|(cached, _)| cached != path);
        self.stamps.retain(|(stamped, _)| stamped != path);
        self.previews.retain(|preview| preview != path);
    }

    /// Bytes held by the decode cache (full rasters plus neighbour previews), the one owner of
    /// that arithmetic for both the worker and the prefetch thread.
    fn cache_bytes(&self) -> usize {
        self.cache
            .iter()
            .map(|(_, image)| raster_bytes(image.width, image.height))
            .sum()
    }

    /// Evicts least-recently-used non-active entries until the decode cache is within
    /// [`CACHE_SLOTS`] and [`DECODE_BUDGET_BYTES`]. `keep` is the entry just inserted or upgraded
    /// and is never evicted; the active image is never evicted either. If only those remain, the
    /// cap yields to quality and the loop stops.
    fn trim_decode_cache(&mut self, keep: &Path) {
        loop {
            if self.cache.len() <= CACHE_SLOTS && self.cache_bytes() <= DECODE_BUDGET_BYTES {
                return;
            }
            let victim = self.cache.iter().position(|(cached, _)| {
                cached.as_path() != keep && self.active.as_deref() != Some(cached.as_path())
            });
            match victim {
                Some(index) => {
                    let (evicted, _) = self.cache.remove(index);
                    self.stamps.retain(|(stamped, _)| *stamped != evicted);
                    self.previews.retain(|held| *held != evicted);
                }
                None => return,
            }
        }
    }

    fn touch(&mut self, path: &Path, stamp: Option<FileStamp>) -> Option<Arc<RgbaImage>> {
        // A preview is a thumbnail, not the image: drop it so the caller decodes at full size
        // instead of showing a 512-edge raster at 100% zoom.
        if self.previews.iter().any(|preview| preview == path) {
            self.remove(path);
            return None;
        }
        if !self.fresh(path, stamp) {
            self.remove(path);
            return None;
        }
        let index = self.cache.iter().position(|(cached, _)| cached == path)?;
        let entry = self.cache.remove(index);
        let image = Arc::clone(&entry.1);
        self.cache.push(entry);
        Some(image)
    }

    fn insert(&mut self, path: &Path, stamp: Option<FileStamp>, image: Arc<RgbaImage>) {
        self.insert_graded(path, stamp, image, false);
    }

    /// Insert a neighbour preview. A full entry for the same path is never downgraded.
    fn insert_preview(&mut self, path: &Path, stamp: Option<FileStamp>, image: Arc<RgbaImage>) {
        self.insert_graded(path, stamp, image, true);
    }

    fn insert_graded(
        &mut self,
        path: &Path,
        stamp: Option<FileStamp>,
        image: Arc<RgbaImage>,
        preview: bool,
    ) {
        let existing = self.cache.iter().position(|(cached, _)| cached == path);
        if let Some(index) = existing {
            let held_is_preview = self.previews.iter().any(|held| held == path);
            // A preview never replaces a full decode, and then the held stamp must stay: it describes
            // the pixels still held, not the preview's. Keeping the new stamp beside the old pixels
            // would let a stale full decode pass the freshness check.
            if preview && !held_is_preview {
                return;
            }
            // Otherwise the incoming pixels are the newest reading of the file: take them with their
            // stamp, so the stamp never describes pixels other than the ones held.
            self.cache[index].1 = image;
            if !preview {
                self.previews.retain(|held| held != path);
            }
            self.trim_decode_cache(path);
            self.stamps.retain(|(stamped, _)| stamped != path);
            if let Some(stamp) = stamp {
                self.stamps.push((path.to_path_buf(), stamp));
            }
            return;
        }
        self.cache.push((path.to_path_buf(), image));
        if preview {
            self.previews.push(path.to_path_buf());
        }
        if let Some(stamp) = stamp {
            self.stamps.push((path.to_path_buf(), stamp));
        }
        self.trim_decode_cache(path);
    }
}

pub struct Worker {
    shared: SharedState,
    decode: Decode,
    /// The source scaled to zoom levels below 100%, bounded and keyed by path, file stamp and
    /// display size. `None` until a zoomed-out view is served, and again after the active image
    /// changes or a view at/above 100% releases it.
    reduced: Option<Reduced>,
    /// Reused crop run scratch: bounded by viewport width, cleared per View job so pan/zoom/resize
    /// frames do not reallocate the column-run list.
    runs: Vec<(usize, usize)>,
}

impl Worker {
    /// Starts the prefetch thread. It blocks on the queue while idle, so an idle viewer does no work.
    #[cfg(test)]
    #[must_use]
    pub fn new(decode: Decode) -> Self {
        Self::with_preview(decode, None)
    }

    /// [`Self::new`] with a bounded preview decoder for neighbour prefetches. `None` keeps the
    /// legacy full-decode prefetch (tests inject gated decoders through it).
    #[must_use]
    pub fn with_preview(decode: Decode, preview: Option<PreviewDecode>) -> Self {
        let shared: SharedState = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let prefetch_state = Arc::clone(&shared);
        // Without the thread, prefetch is skipped: a neighbour is then decoded when it is opened.
        let _ = std::thread::Builder::new()
            .name("flamewm-imageviewer-prefetch".into())
            .spawn(move || {
                flamewm_integrations_linux::background::lower_current_thread();
                prefetch_loop(&prefetch_state, decode, preview);
            });
        Self {
            shared,
            decode,
            reduced: None,
            runs: Vec::new(),
        }
    }

    /// Makes `path` the active image, frees the pixels of the one navigated away from and drops
    /// the prefetches queued for it.
    fn activate(&mut self, path: &Path) {
        let (state, _) = &*self.shared;
        let mut state = lock(state);
        if state.active.as_deref() != Some(path) {
            // A large decoded image must not stay resident after the user navigates on.
            state.cache.retain(|(cached, _)| cached == path);
            state.stamps.retain(|(stamped, _)| stamped == path);
            state.previews.retain(|preview| preview == path);
            state.epoch += 1;
            self.reduced = None;
        }
        state.active = Some(path.to_path_buf());
        state.queued.clear();
    }

    fn prefetch(&mut self, path: PathBuf) {
        let (state, ready) = &*self.shared;
        let mut state = lock(state);
        if !state.queued.contains(&path) {
            // Bounded: a fast run through a large folder must not queue every image it passed.
            // The oldest queued prefetch is the least likely to still be wanted.
            if state.queued.len() >= MAX_QUEUED_PREFETCHES {
                state.queued.pop_front();
            }
            state.queued.push_back(path);
            ready.notify_all();
        }
    }

    fn image(&mut self, path: &Path) -> Result<Arc<RgbaImage>, String> {
        self.image_until(path, &|| false)
    }

    /// [`Self::image`] with a cooperative cancel poll. A superseded load stops at the next check
    /// (before the read, after it or before the codec) instead of decoding to completion; the
    /// reply gate on the UI side drops the resulting `Failed` for the old generation.
    fn image_until(
        &mut self,
        path: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Arc<RgbaImage>, String> {
        if cancelled() {
            return Err("decode cancelled".into());
        }
        // Captured before any decode: a file replaced while decoding gets the old stamp, so
        // the next lookup sees the mismatch and re-decodes instead of serving stale pixels.
        self.image_stamped(path, file_stamp(path), cancelled)
    }

    /// [`Self::image_until`] with the file stamp already read by the caller, so a view that needs the
    /// same stamp for its scaled-copy key does not stat the file a second time per frame.
    fn image_stamped(
        &mut self,
        path: &Path,
        stamp: Option<FileStamp>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Arc<RgbaImage>, String> {
        let (state, ready) = &*self.shared;
        let mut state = lock(state);
        // The prefetch thread is decoding this image at full size: wait for it instead of decoding it
        // twice. A neighbour preview is a bounded thumbnail that `touch` never serves, so waiting for
        // it only delays the full decode; that decode starts now. `insert_graded` never lets a preview
        // replace a full decode, so the two decodes cannot leave a thumbnail where the full raster was.
        while state.decoding.as_deref() == Some(path) && !state.decoding_preview {
            state = ready.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        if let Some(image) = state.touch(path, stamp) {
            return Ok(image);
        }
        drop(state);
        let image = Arc::new((self.decode)(path, cancelled)?);
        // The codec itself cannot be interrupted: this check keeps a decode that finished after
        // the user moved on out of the cache and turns it into the same `Failed` reply a cancelled
        // decode produces, which the UI generation gate drops.
        if cancelled() {
            return Err("decode cancelled".into());
        }
        lock(&self.shared.0).insert(path, stamp, Arc::clone(&image));
        Ok(image)
    }

    fn view(&mut self, path: &Path, display: (u32, u32), rect: Rect) -> Result<Vec<u8>, String> {
        let stamp = file_stamp(path);
        let source = self.image_stamped(path, stamp, &|| false)?;
        if display.0 >= source.width && display.1 >= source.height {
            // At or above 100% the crop reads the source directly, so the scaled copies are no
            // longer used: release them on this scale change instead of keeping them resident.
            self.reduced = None;
            return Ok(crop_with_runs(&source, display, rect, &mut self.runs));
        }
        // Zoomed out: serve the cached copy for this display size, or scale once and keep it.
        // A fit-size view is kept too: a resize that moves the placed box without changing the
        // display size, or a repeat of the same view, copies the cached raster instead of running
        // the area filter over the source again. The copy is display-sized, at most the stage on a
        // fit view and at most the source just below 100%.
        if let Some(reduced) = self
            .reduced
            .as_mut()
            .and_then(|cache| cache.get(path, stamp, display))
        {
            return Ok(if covers_display(rect, display) {
                reduced.pixels.clone()
            } else {
                crop_with_runs(&reduced, display, rect, &mut self.runs)
            });
        }
        // Combined cap: the decode cache and the crop scratch are already committed, so the
        // reduced cache may use only what is left. Evict before scaling so the old and the new
        // scaled copy never coexist.
        let display_bytes = raster_bytes(display.0, display.1);
        {
            // First phase (reservation): hold the shared lock while reserving, so the prefetch
            // thread cannot grow the decode cache between the byte count and the eviction.
            let state = lock(&self.shared.0);
            let committed =
                state.cache_bytes() + self.runs.capacity() * std::mem::size_of::<(usize, usize)>();
            let reduced_cap =
                REDUCED_BUDGET_BYTES.min(COMBINED_BUDGET_BYTES.saturating_sub(committed));
            if let Some(cache) = self.reduced.as_mut() {
                cache.make_room(display_bytes, reduced_cap);
            }
        }
        let scaled = Arc::new(
            scale_rgba(&source, display.0, display.1, ScaleFilter::Area)
                .ok_or("requested size overflows")?,
        );
        let pixels = if covers_display(rect, display) {
            scaled.pixels.clone()
        } else {
            crop_with_runs(&scaled, display, rect, &mut self.runs)
        };
        // Second phase (recheck): the scale ran without the lock, so a prefetch decode may have
        // landed since the reservation. Recount the combined usage with the new copy and evict
        // again before admitting. The lock covers only the recount, eviction and insert, never
        // the scale, so prefetch is never blocked while scaling; holding it here keeps the count
        // exact up to the insert. `make_room` keeps the admission rule: a copy that alone
        // exceeds the cap is still kept after emptying the cache, since it is the frame shown.
        {
            let state = lock(&self.shared.0);
            let committed =
                state.cache_bytes() + self.runs.capacity() * std::mem::size_of::<(usize, usize)>();
            let reduced_cap =
                REDUCED_BUDGET_BYTES.min(COMBINED_BUDGET_BYTES.saturating_sub(committed));
            self.reduced.get_or_insert_with(Reduced::default).insert(
                path,
                stamp,
                display,
                scaled,
                reduced_cap,
            );
        }
        Ok(pixels)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let (state, ready) = &*self.shared;
        {
            let mut shared = lock(state);
            shared.closed = true;
            // The prefetch thread holds another handle to this state, so dropping the worker
            // alone would leave the decoded rasters resident until that thread's in-flight
            // decode finishes. Release them now; the thread only reads the cache under this
            // lock and exits as soon as it observes `closed`.
            shared.cache.clear();
            shared.stamps.clear();
            shared.previews.clear();
            shared.queued.clear();
        }
        ready.notify_all();
    }
}

/// Whether an in-flight prefetch of `path`, started at `epoch`, should stop. It stops once the
/// active image has changed and `path` is not the new active image: its pixels would be freed
/// unused. A prefetch of the new active image keeps going, because `Worker::image` waits on it.
/// A closed worker stops every prefetch: no window remains to show the result.
fn prefetch_cancelled(state: &Mutex<Shared>, path: &Path, epoch: u64) -> bool {
    let state = lock(state);
    state.closed || (state.epoch != epoch && state.active.as_deref() != Some(path))
}

/// Prefetch thread body. A decode runs to completion once started, so a `Load` never waits for a
/// queued prefetch; it waits only for the decode of the very image it asks for. Cancellation is
/// cooperative: a prefetch of an image the user has navigated away from stops at its next stage.
fn prefetch_loop(shared: &SharedState, decode: Decode, preview: Option<PreviewDecode>) {
    let (state, ready) = &**shared;
    loop {
        let mut guard = lock(state);
        let path = loop {
            if guard.closed {
                return;
            }
            if let Some(path) = guard.queued.pop_front() {
                break path;
            }
            guard = ready.wait(guard).unwrap_or_else(PoisonError::into_inner);
        };
        // Stamp before decoding, as in `Worker::image`, so a mid-decode replace stays stale.
        let stamp = file_stamp(&path);
        if guard.cache.iter().any(|(cached, _)| *cached == path) && guard.fresh(&path, stamp) {
            continue;
        }
        guard.remove(&path);
        guard.decoding = Some(path.clone());
        guard.decoding_preview = preview.is_some();
        let epoch = guard.epoch;
        drop(guard);
        // A prefetch that fails or is cancelled is silent: the image is decoded again when opened.
        // With a preview decoder the background thread only builds a bounded thumbnail; a result
        // decoded at natural size is full-grade and may be served directly.
        let decoded = match preview {
            Some(decode_preview) => {
                decode_preview(&path, &|| prefetch_cancelled(state, &path, epoch))
            }
            None => decode(&path, &|| prefetch_cancelled(state, &path, epoch))
                .map(|image| (image, true)),
        };
        let mut guard = lock(state);
        guard.decoding = None;
        guard.decoding_preview = false;
        // A decode that finished after the active image moved on is dropped here, not only at its
        // next cooperative check: the epoch no longer matches and it is not the new active image,
        // so a late neighbour preview must not take a cache slot from the image the user now sees.
        let superseded = guard.epoch != epoch && guard.active.as_deref() != Some(path.as_path());
        if let Ok((image, full)) = decoded {
            // A worker closed while this decode ran has no window left to show it, and its
            // caches were already released; do not repopulate them.
            if !superseded && !guard.closed {
                if full {
                    guard.insert(&path, stamp, Arc::new(image));
                } else {
                    guard.insert_preview(&path, stamp, Arc::new(image));
                }
            }
        }
        ready.notify_all();
    }
}

/// Worker loop. Returns when the UI side drops its sender.
#[cfg(test)]
pub fn run(jobs: &Receiver<Job>, replies: &Sender<Reply>, wake: &mut UnixStream) {
    run_until(jobs, replies, wake, None, None);
}

/// [`run`] with the UI-owned generation counter. A `Load` for an older generation stops at its
/// next cooperative check, so rapid browsing does not decode every superseded selection.
pub fn run_with_generation(
    jobs: &Receiver<Job>,
    replies: &Sender<Reply>,
    wake: &mut UnixStream,
    generation: Arc<AtomicU64>,
    frames: FrameSlot,
) {
    run_until(jobs, replies, wake, Some(generation), Some(frames));
}

fn run_until(
    jobs: &Receiver<Job>,
    replies: &Sender<Reply>,
    wake: &mut UnixStream,
    generation: Option<Arc<AtomicU64>>,
    frames: Option<FrameSlot>,
) {
    let mut worker = Worker::with_preview(decode_file_until, Some(decode_file_preview_until));
    let mut load: Option<Job> = None;
    let mut view: Option<Job> = None;
    let mut listing: Option<PathBuf> = None;
    loop {
        let nothing_queued = load.is_none() && view.is_none() && listing.is_none();
        let mut next = if nothing_queued {
            match jobs.recv() {
                Ok(job) => Some(job),
                Err(_) => return,
            }
        } else {
            None
        };
        loop {
            let job = match next.take() {
                Some(job) => job,
                None => match jobs.try_recv() {
                    Ok(job) => job,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                },
            };
            if let Job::Load { path, .. } = &job {
                worker.activate(path);
            }
            match job {
                Job::Load { .. } => {
                    // A new active image makes any queued viewport request for the old one stale.
                    view = None;
                    // Only the newest selection can be displayed. Avoid decoding every image
                    // passed while the user rapidly browses a folder.
                    load = Some(job);
                }
                Job::View { .. } => view = Some(job),
                Job::Siblings { path } => listing = Some(path),
                Job::Prefetch { path } => worker.prefetch(path),
            }
        }
        if let Some(Job::Load {
            generation: load_generation,
            path,
        }) = load.take()
        {
            let decode = match &generation {
                Some(generation) => worker.image_until(&path, &|| {
                    generation.load(Ordering::Acquire) != load_generation
                }),
                None => worker.image(&path),
            };
            let reply = match decode {
                Ok(image) => Reply::Loaded {
                    generation: load_generation,
                    size: (image.width, image.height),
                },
                Err(message) => Reply::Failed {
                    generation: load_generation,
                    message,
                },
            };
            send(replies, wake, frames.as_ref(), reply);
        } else if let Some(Job::View {
            generation,
            seq,
            path,
            display,
            rect,
        }) = view.take()
        {
            let reply = match worker.view(&path, display, rect) {
                Ok(pixels) => Reply::Frame {
                    generation,
                    seq,
                    size: (rect.w, rect.h),
                    pixels,
                },
                Err(message) => Reply::ViewFailed {
                    generation,
                    seq,
                    message,
                },
            };
            send(replies, wake, frames.as_ref(), reply);
        } else if let Some(path) = listing.take() {
            let images = super::siblings(&path);
            send(
                replies,
                wake,
                frames.as_ref(),
                Reply::Siblings { path, images },
            );
        }
    }
}

fn send(replies: &Sender<Reply>, wake: &mut UnixStream, frames: Option<&FrameSlot>, reply: Reply) {
    // Frames are the only large replies and are superseded by a newer view, so the UI coalesces
    // them through a latest-wins slot. Errors, loads and listings keep the ordered channel.
    if let Reply::Frame { .. } = &reply
        && let Some(frames) = frames
    {
        *frames.lock().unwrap_or_else(PoisonError::into_inner) = Some(reply);
        let _ = wake.write(&[1]);
        return;
    }
    if replies.send(reply).is_ok() {
        // A full wake pipe already holds unread bytes, so the UI wakes either way.
        let _ = wake.write(&[1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../flamewm-image-core/tests/fixtures")
            .join(name)
    }

    #[test]
    fn decodes_a_jpeg_fixture_by_magic() {
        let image = decode_file(&fixture("baseline-16x16.jpg")).expect("jpeg decodes");
        assert_eq!((image.width, image.height), (16, 16));
    }

    #[test]
    fn large_header_selects_a_reduced_decode_target() {
        // 10 000 x 10 000 is 100 MP: the header probe must choose a bounded decode edge.
        let Some((width, height)) = decode_target(10_000, 10_000) else {
            panic!("a 100 MP header must select a reduced target");
        };
        assert!(width.max(height) <= MAX_DECODE_EDGE);
        assert!(width > 0 && height > 0);
        // Small images decode at natural size so their pixels stay identical.
        assert_eq!(decode_target(16, 16), None);
    }

    #[test]
    fn activate_frees_cached_images_except_the_new_active_one() {
        let dir = std::env::temp_dir().join(format!("imgv-free-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let first = write_ppm(&dir, "first.ppm");
        let second = write_ppm(&dir, "second.ppm");
        let mut worker = Worker::new(decode_file_until);
        worker.activate(&first);
        worker.image(&first).expect("first ppm decodes");
        worker.activate(&second);
        let state = lock(&worker.shared.0);
        assert!(state.cache.iter().all(|(cached, _)| cached == &second));
        assert!(worker.reduced.is_none());
        drop(state);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_decode_stops_before_reading_pixels() {
        let dir = std::env::temp_dir().join(format!("imgv-cancel-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = write_ppm(&dir, "cancel.ppm");
        let error = decode_file_until(&path, &|| true).expect_err("cancelled decode fails");
        assert!(error.contains("cancelled"), "{error}");
        assert!(decode_file_until(&path, &|| false).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefetch_is_cancelled_only_after_the_active_image_moved_away() {
        let state = Mutex::new(Shared::default());
        let (a, b, c) = (Path::new("a.jpg"), Path::new("b.jpg"), Path::new("c.jpg"));
        {
            let mut guard = lock(&state);
            guard.active = Some(a.to_path_buf());
            guard.epoch = 1;
        }
        // Started under the current epoch: keep going.
        assert!(!prefetch_cancelled(&state, b, 1));
        // The user moved to C: the neighbour B is stale and stops.
        lock(&state).active = Some(c.to_path_buf());
        lock(&state).epoch = 2;
        assert!(prefetch_cancelled(&state, b, 1));
        // The prefetch of the image that became active is kept: Worker::image waits for it.
        lock(&state).active = Some(b.to_path_buf());
        assert!(!prefetch_cancelled(&state, b, 1));
    }

    #[test]
    fn rejects_huge_declared_dimensions_before_decoding() {
        let dir = std::env::temp_dir().join(format!("imgv-huge-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        png.extend_from_slice(&20_000u32.to_be_bytes());
        png.extend_from_slice(&20_000u32.to_be_bytes());
        // IHDR payload is 13 bytes: width, height, then five descriptor bytes.
        png.extend_from_slice(&[0; 5]);
        let png_path = dir.join("huge.png");
        fs::write(&png_path, &png).unwrap();
        let error = decode_file(&png_path).expect_err("huge png is rejected");
        assert!(error.contains("too many pixels"), "{error}");

        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&u16::MAX.to_le_bytes());
        gif.extend_from_slice(&u16::MAX.to_le_bytes());
        let gif_path = dir.join("huge.gif");
        fs::write(&gif_path, &gif).unwrap();
        let error = decode_file(&gif_path).expect_err("huge gif is rejected");
        assert!(error.contains("too many pixels"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ppm_bomb_is_rejected_by_the_shared_decode_budget() {
        // The PPM header probe rejects the bomb before decode; the facade's check_size_limits is
        // the backstop if a header is ever missed.
        assert_eq!(MAX_PIXELS, flamewm_image_core::MAX_DECODE_PIXELS);
        let dir = std::env::temp_dir().join(format!("imgv-ppm-bomb-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("huge.ppm");
        fs::write(&path, b"P6\n20000 20000\n255\n").unwrap();
        let error = decode_file(&path).expect_err("huge ppm is rejected");
        assert!(error.contains("pixel"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[0; 5]);
        bytes
    }

    fn gif_header(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = b"GIF89a".to_vec();
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes
    }

    fn jpeg_frame(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xc0, 0x00, 0x11, 0x08];
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes
    }

    fn webp_canvas(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
        bytes.extend_from_slice(&[0; 4]); // flags and reserved
        bytes.extend_from_slice(&width.saturating_sub(1).to_le_bytes()[..3]);
        bytes.extend_from_slice(&height.saturating_sub(1).to_le_bytes()[..3]);
        bytes
    }

    #[test]
    fn one_header_probe_reads_dimensions_for_every_supported_binary_format() {
        assert_eq!(
            declared_dimensions(&png_header(16, 24), ImageSourceFormat::Png),
            Some((16, 24))
        );
        assert_eq!(
            declared_dimensions(&gif_header(4, 7), ImageSourceFormat::Gif),
            Some((4, 7))
        );
        assert_eq!(
            declared_dimensions(&jpeg_frame(16, 12), ImageSourceFormat::Jpeg),
            Some((16, 12))
        );
        // Fill 0xff bytes before the marker, and an APP segment ahead of SOF, must still parse.
        let mut filled = vec![0xff, 0xd8, 0xff, 0xff, 0xc0, 0x00, 0x11, 0x08];
        filled.extend_from_slice(&12u16.to_be_bytes());
        filled.extend_from_slice(&16u16.to_be_bytes());
        assert_eq!(
            declared_dimensions(&filled, ImageSourceFormat::Jpeg),
            Some((16, 12))
        );
        let mut segmented = vec![
            0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0, 0, 0xff, 0xc0, 0x00, 0x11, 0x08,
        ];
        segmented.extend_from_slice(&12u16.to_be_bytes());
        segmented.extend_from_slice(&16u16.to_be_bytes());
        assert_eq!(
            declared_dimensions(&segmented, ImageSourceFormat::Jpeg),
            Some((16, 12))
        );
        assert_eq!(
            declared_dimensions(&webp_canvas(3840, 2160), ImageSourceFormat::Webp),
            Some((3840, 2160))
        );
        assert_eq!(
            declared_dimensions(b"P6\n12 7\n255\n", ImageSourceFormat::Ppm),
            Some((12, 7))
        );
        // VP8 and VP8L frames are read too, without an extended-format header.
        let mut lossy = b"RIFF\0\0\0\0WEBPVP8 \x0a\0\0\0".to_vec();
        lossy.extend_from_slice(&[0, 0, 0, 0x9d, 0x01, 0x2a, 16, 0, 9, 0]);
        assert_eq!(
            declared_dimensions(&lossy, ImageSourceFormat::Webp),
            Some((16, 9))
        );
        let mut lossless = b"RIFF\0\0\0\0WEBPVP8L\x05\0\0\0".to_vec();
        lossless.extend_from_slice(&[0x2f, 15, 0, 2, 0]);
        assert_eq!(
            declared_dimensions(&lossless, ImageSourceFormat::Webp),
            Some((16, 9))
        );
        // SVG has no binary header; its intrinsic size comes from the parsed tree, so a declared
        // width and height feed the same gates as a raster header.
        assert_eq!(
            declared_dimensions(
                b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"9\"/>",
                ImageSourceFormat::Svg
            ),
            Some((16, 9))
        );
        // Bytes that are not an SVG tree have no intrinsic size.
        assert_eq!(
            declared_dimensions(b"not an svg", ImageSourceFormat::Svg),
            None
        );
        // An extension fallback must not turn unrelated bytes into a header.
        assert_eq!(
            declared_dimensions(b"not a png at all", ImageSourceFormat::Png),
            None
        );
    }

    #[test]
    fn header_probe_feeds_the_reduced_decode_target() {
        let path = fixture("wide-16385x1.jpg");
        let bytes = fs::read(&path).unwrap();
        let (width, height) = declared_dimensions(&bytes, ImageSourceFormat::Jpeg).unwrap();
        assert_eq!((width, height), (16385, 1));
        let target = decode_target(width, height).expect("a 16k edge selects a reduced target");
        assert_eq!(target, (4096, 1));
        let image = decode_file(&path).expect("wide jpeg decodes");
        assert_eq!((image.width, image.height), target);
    }

    #[test]
    fn oversized_webp_jpeg_and_ppm_headers_are_rejected() {
        let dir = std::env::temp_dir().join(format!("imgv-bombs-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let bombs = [
            (
                "huge.webp",
                webp_canvas(16_384, 16_384),
                ImageSourceFormat::Webp,
            ),
            (
                "huge.jpg",
                jpeg_frame(40_000, 40_000),
                ImageSourceFormat::Jpeg,
            ),
            (
                "huge.ppm",
                b"P6\n20000 20000\n255\n".to_vec(),
                ImageSourceFormat::Ppm,
            ),
        ];
        for (name, bytes, format) in bombs {
            assert!(
                declared_dimensions(&bytes, format)
                    .is_some_and(|(w, h)| w.saturating_mul(h) > MAX_PIXELS)
            );
            let path = dir.join(name);
            fs::write(&path, &bytes).unwrap();
            let error = decode_file(&path).expect_err("pixel bomb is rejected");
            assert!(error.contains("too many pixels"), "{error}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_file_keeps_the_same_rgba_output_as_the_direct_facade() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cases = [
            (fixture("baseline-16x16.jpg"), ImageSourceFormat::Jpeg),
            (fixture("first-frame-4x4.gif"), ImageSourceFormat::Gif),
            (
                root.join("../../assets/branding/flamewm-wordmark.png"),
                ImageSourceFormat::Png,
            ),
            (
                root.join("../../assets/branding/flamewm-wallpaper.webp"),
                ImageSourceFormat::Webp,
            ),
        ];
        for (path, format) in cases {
            let bytes = fs::read(&path).unwrap();
            let expected = decode_bytes(&bytes, format).unwrap();
            assert_eq!(decode_file(&path).unwrap(), expected, "{}", path.display());
        }
        let dir = std::env::temp_dir().join(format!("imgv-output-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let ppm = write_ppm(&dir, "sample.ppm");
        let bytes = fs::read(&ppm).unwrap();
        assert_eq!(
            decode_file(&ppm).unwrap(),
            decode_bytes(&bytes, ImageSourceFormat::Ppm).unwrap()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_returns_an_error() {
        let missing = fixture("this-image-does-not-exist.png");
        let error = decode_file(&missing).expect_err("missing file is rejected");
        assert_ne!(error, "");
    }

    #[test]
    fn queued_loads_decode_only_the_latest_selection() {
        let (jobs, receiver) = mpsc::channel();
        let (replies, received) = mpsc::channel();
        let (_reader, mut writer) = UnixStream::pair().unwrap();
        for generation in 1..=3 {
            jobs.send(Job::Load {
                generation,
                path: fixture("baseline-16x16.jpg"),
            })
            .unwrap();
        }
        let thread = std::thread::spawn(move || run(&receiver, &replies, &mut writer));
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(10)),
            Ok(Reply::Loaded { generation: 3, .. })
        ));
        drop(jobs);
        thread.join().unwrap();
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn folder_listing_runs_on_the_worker_and_replies_sorted() {
        let dir = std::env::temp_dir().join(format!("imgv-listing-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in ["b.jpg", "a.jpg"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let (jobs, receiver) = mpsc::channel();
        let (replies, received) = mpsc::channel();
        let (_reader, mut writer) = UnixStream::pair().unwrap();
        jobs.send(Job::Siblings {
            path: dir.join("a.jpg"),
        })
        .unwrap();
        let thread = std::thread::spawn(move || run(&receiver, &replies, &mut writer));
        let Ok(Reply::Siblings { path, images }) = received.recv_timeout(Duration::from_secs(10))
        else {
            panic!("worker did not reply with the folder listing");
        };
        assert_eq!(path, dir.join("a.jpg"));
        assert_eq!(images, [dir.join("a.jpg"), dir.join("b.jpg")]);
        drop(jobs);
        thread.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_a_gif_fixture() {
        let image = decode_file(&fixture("first-frame-4x4.gif")).expect("gif decodes");
        assert_eq!((image.width, image.height), (4, 4));
    }

    #[test]
    fn rejects_directories_and_non_images() {
        assert!(decode_file(&fixture("")).is_err());
        let text = std::env::temp_dir().join(format!("imgv-text-{}.txt", std::process::id()));
        fs::write(&text, b"not an image").unwrap();
        assert!(decode_file(&text).is_err());
        let _ = fs::remove_file(&text);
    }

    #[test]
    fn crop_at_identity_copies_pixels_and_rect_offsets_select_them() {
        let pixels: Vec<u8> = (0..4 * 2 * 2).map(|v| v as u8).collect();
        let image = RgbaImage::from_rgba8(2, 2, pixels.clone()).unwrap();
        assert_eq!(
            crop(
                &image,
                (2, 2),
                Rect {
                    x: 0,
                    y: 0,
                    w: 2,
                    h: 2
                }
            ),
            pixels
        );
        // The bottom-right pixel is the last four bytes.
        assert_eq!(
            crop(
                &image,
                (2, 2),
                Rect {
                    x: 1,
                    y: 1,
                    w: 1,
                    h: 1
                }
            ),
            pixels[12..16]
        );
    }

    #[test]
    fn crop_upscales_nearest_when_zoomed_in() {
        let image = RgbaImage::from_rgba8(1, 1, vec![9, 8, 7, 255]).unwrap();
        let out = crop(
            &image,
            (3, 3),
            Rect {
                x: 0,
                y: 0,
                w: 3,
                h: 3,
            },
        );
        assert_eq!(out.len(), 3 * 3 * 4);
        assert!(
            out.as_chunks::<4>()
                .0
                .iter()
                .all(|px| *px == [9, 8, 7, 255])
        );
    }

    #[test]
    fn crop_with_runs_reuses_capacity_and_keeps_identical_pixels() {
        let width = 16usize;
        let height = 4usize;
        let pixels: Vec<u8> = (0..width * height * 4)
            .map(|v| (v as u32 * 37 + 11) as u8)
            .collect();
        let image = RgbaImage::from_rgba8(width as u32, height as u32, pixels).unwrap();
        // Zoom-in: each source column maps to two output columns, so the run list holds one entry
        // per source column (many runs) instead of collapsing to a single row copy.
        let display = ((width * 2) as u32, height as u32);
        let full = Rect {
            x: 0,
            y: 0,
            w: display.0,
            h: display.1,
        };
        let mut scratch: Vec<(usize, usize)> = Vec::new();
        let first = crop_with_runs(&image, display, full, &mut scratch);
        assert_eq!(
            first,
            crop(&image, display, full),
            "matches the public crop"
        );
        let capacity = scratch.capacity();
        assert!(
            scratch.len() >= width && capacity >= scratch.len(),
            "run list was recorded and allocated once"
        );
        // Repeated pan/zoom crops clear and refill the same allocation; pixels never change.
        for step in 1..=3u32 {
            let rect = Rect {
                x: step,
                y: step,
                w: display.0 - step,
                h: display.1 - step,
            };
            let got = crop_with_runs(&image, display, rect, &mut scratch);
            assert_eq!(got, crop(&image, display, rect), "crop {step} is identical");
            assert_eq!(
                scratch.capacity(),
                capacity,
                "scratch capacity is reused, not reallocated"
            );
        }
        // Alpha and colour survive a zoom-in crop through the reused buffer.
        let solid = RgbaImage::from_rgba8(1, 1, vec![9, 8, 7, 255]).unwrap();
        let mut scratch = Vec::new();
        let up = crop_with_runs(
            &solid,
            (3, 3),
            Rect {
                x: 0,
                y: 0,
                w: 3,
                h: 3,
            },
            &mut scratch,
        );
        assert!(up.as_chunks::<4>().0.iter().all(|px| *px == [9, 8, 7, 255]));
    }

    #[test]
    fn worker_view_reuses_crop_scratch_across_frames() {
        let mut worker = Worker::new(decode_file_until);
        let path = fixture("baseline-16x16.jpg");
        let rect = Rect {
            x: 0,
            y: 0,
            w: 32,
            h: 32,
        };
        let first = worker.view(&path, (32, 32), rect).expect("zoom-in view");
        let capacity = worker.runs.capacity();
        assert!(capacity > 0, "View populated the worker crop scratch");
        let second = worker
            .view(&path, (32, 32), rect)
            .expect("zoom-in view again");
        assert_eq!(first, second, "repeated frames are pixel-identical");
        assert_eq!(
            worker.runs.capacity(),
            capacity,
            "worker reuses scratch across View jobs"
        );
    }

    #[test]
    fn zoomed_out_view_reduces_then_crops_exact_size() {
        let mut worker = Worker::new(decode_file_until);
        let path = fixture("baseline-16x16.jpg");
        let out = worker
            .view(
                &path,
                (8, 8),
                Rect {
                    x: 0,
                    y: 0,
                    w: 8,
                    h: 4,
                },
            )
            .expect("view renders");
        assert_eq!(out.len(), 8 * 4 * 4);
        assert!(worker.reduced.is_some());
    }

    #[test]
    fn cache_keeps_the_active_image_when_prefetching_past_capacity() {
        let mut worker = Worker::new(decode_file_until);
        // CMYK and progressive JPEGs are unsupported, so use four generated 1x1 PPM files.
        let dir = std::env::temp_dir().join(format!("imgv-cache-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let paths: Vec<PathBuf> = (0..4)
            .map(|i| {
                let path = dir.join(format!("cache-{i}.ppm"));
                fs::write(
                    &path,
                    [b"P6\n1 1\n255\n".as_slice(), &[i as u8, 0, 0]].concat(),
                )
                .unwrap();
                path
            })
            .collect();
        worker.activate(&paths[0]);
        for path in &paths {
            worker.image(path).expect("generated ppm decodes");
        }
        let state = lock(&worker.shared.0);
        assert!(state.cache.len() <= CACHE_SLOTS);
        assert!(state.cache.iter().any(|(p, _)| *p == paths[0]));
        let _ = fs::remove_dir_all(&dir);
    }

    static GATE_ENTERED: AtomicBool = AtomicBool::new(false);
    static GATE_OPEN: AtomicBool = AtomicBool::new(false);
    static HELD_ENTERED: AtomicBool = AtomicBool::new(false);
    static HELD_OPEN: AtomicBool = AtomicBool::new(false);
    static HELD_DECODES: AtomicUsize = AtomicUsize::new(0);
    static STALE_DECODES: AtomicUsize = AtomicUsize::new(0);

    /// Decodes normally, but `gate.ppm` and `held.ppm` stay in progress until their gate opens.
    fn gated_decode(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<RgbaImage, String> {
        match path.file_name().and_then(|name| name.to_str()) {
            Some("gate.ppm") => {
                GATE_ENTERED.store(true, Ordering::SeqCst);
                wait_for(&GATE_OPEN);
            }
            Some("held.ppm") => {
                HELD_ENTERED.store(true, Ordering::SeqCst);
                wait_for(&HELD_OPEN);
                HELD_DECODES.fetch_add(1, Ordering::SeqCst);
            }
            Some("stale.ppm") => {
                STALE_DECODES.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        }
        // Cancellation is forwarded, so a gated prefetch still observes its cancel flag.
        decode_file_until(path, cancelled)
    }

    fn wait_for(flag: &AtomicBool) {
        let start = Instant::now();
        while !flag.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn write_ppm(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"P6\n1 1\n255\n\x01\x02\x03").unwrap();
        path
    }

    fn wait_until_idle(shared: &SharedState) {
        let start = Instant::now();
        while lock(&shared.0).decoding.is_some() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn load_does_not_wait_for_an_in_flight_neighbour_preview() {
        let dir = std::env::temp_dir().join(format!("imgv-preview-skip-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = write_ppm(&dir, "neighbour.ppm");
        let worker = Worker::new(decode_file_until);
        {
            // A preview prefetch of this path is in flight. `touch` would discard its thumbnail, so
            // the load must decode at once rather than wait for it.
            let mut state = lock(&worker.shared.0);
            state.decoding = Some(path.clone());
            state.decoding_preview = true;
        }
        let (tx, rx) = mpsc::channel();
        let loader = std::thread::spawn(move || {
            let mut worker = worker;
            let ok = worker.image(&path).is_ok();
            let _ = tx.send(ok);
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)),
            Ok(true),
            "the load decodes instead of waiting behind a preview"
        );
        let _ = loader.join();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_still_waits_for_an_in_flight_full_prefetch() {
        let dir = std::env::temp_dir().join(format!("imgv-full-wait-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = write_ppm(&dir, "full.ppm");
        let worker = Worker::new(decode_file_until);
        let shared = Arc::clone(&worker.shared);
        lock(&shared.0).decoding = Some(path.clone());
        let (tx, rx) = mpsc::channel();
        let loader = std::thread::spawn(move || {
            let mut worker = worker;
            let ok = worker.image(&path).is_ok();
            let _ = tx.send(ok);
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "the load waits while a full prefetch decodes"
        );
        {
            let (state, ready) = &*shared;
            lock(state).decoding = None;
            ready.notify_all();
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(true));
        let _ = loader.join();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_does_not_wait_behind_a_stale_prefetch_and_queued_stale_prefetches_are_dropped() {
        let dir = std::env::temp_dir().join(format!("imgv-stale-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (gate, stale, fast) = (
            write_ppm(&dir, "gate.ppm"),
            write_ppm(&dir, "stale.ppm"),
            write_ppm(&dir, "fast.ppm"),
        );
        let mut worker = Worker::new(gated_decode);
        let shared = Arc::clone(&worker.shared);
        worker.activate(&gate);
        worker.prefetch(gate.clone());
        wait_for(&GATE_ENTERED);
        assert!(GATE_ENTERED.load(Ordering::SeqCst), "gate prefetch started");
        // Queued behind the held decode, so the next Load must drop it before it starts.
        worker.prefetch(stale.clone());
        worker.activate(&fast);
        // The Load returns while the stale decode is still held open.
        let (tx, rx) = mpsc::channel();
        let loader = std::thread::spawn(move || {
            let ok = worker.image(&fast).is_ok();
            let _ = tx.send(ok);
        });
        let loaded = rx.recv_timeout(Duration::from_secs(5));
        assert_eq!(
            loaded,
            Ok(true),
            "Load finished without waiting for the stale decode"
        );
        assert!(!GATE_OPEN.load(Ordering::SeqCst));
        GATE_OPEN.store(true, Ordering::SeqCst);
        loader.join().unwrap();
        wait_until_idle(&shared);
        assert_eq!(
            STALE_DECODES.load(Ordering::SeqCst),
            0,
            "stale prefetch was dropped"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_of_the_image_being_prefetched_waits_and_decodes_it_once() {
        let dir = std::env::temp_dir().join(format!("imgv-held-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let held = write_ppm(&dir, "held.ppm");
        let mut worker = Worker::new(gated_decode);
        let shared = Arc::clone(&worker.shared);
        worker.activate(&held);
        worker.prefetch(held.clone());
        wait_for(&HELD_ENTERED);
        let loader_path = held.clone();
        let (tx, rx) = mpsc::channel();
        let loader = std::thread::spawn(move || {
            let ok = worker.image(&loader_path).is_ok();
            let _ = tx.send(ok);
        });
        // Still waiting on the in-flight prefetch: nothing is sent yet.
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
        HELD_OPEN.store(true, Ordering::SeqCst);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true));
        loader.join().unwrap();
        wait_until_idle(&shared);
        assert_eq!(
            HELD_DECODES.load(Ordering::SeqCst),
            1,
            "decoded exactly once"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn raster(width: u32, height: u32, fill: u8) -> Arc<RgbaImage> {
        Arc::new(RgbaImage {
            width,
            height,
            pixels: vec![fill; raster_bytes(width, height)],
        })
    }

    #[test]
    fn stale_preview_does_not_pair_its_stamp_with_a_held_full_decode() {
        let path = Path::new("/images/a.png");
        let old = Some((SystemTime::UNIX_EPOCH, 1));
        let new = Some((SystemTime::UNIX_EPOCH, 2));
        let mut shared = Shared::default();
        shared.insert(path, new, raster(4, 4, 9));
        // A preview decoded from the older file version arrives late: it must not change the held
        // full decode or move its stamp.
        shared.insert_preview(path, old, raster(2, 2, 1));
        assert_eq!(shared.stored_stamp(path), new);
        assert!(shared.fresh(path, new));
        assert!(!shared.fresh(path, old));
        let held = shared.touch(path, new).expect("full decode is served");
        assert_eq!((held.width, held.height), (4, 4));
        assert_eq!(held.pixels[0], 9);
    }

    #[test]
    fn full_decode_replaces_a_held_preview_with_its_own_stamp() {
        let path = Path::new("/images/b.png");
        let old = Some((SystemTime::UNIX_EPOCH, 1));
        let new = Some((SystemTime::UNIX_EPOCH, 2));
        let mut shared = Shared::default();
        shared.insert_preview(path, old, raster(2, 2, 1));
        shared.insert(path, new, raster(4, 4, 9));
        assert_eq!(shared.previews, [] as [std::path::PathBuf; 0]);
        assert_eq!(shared.stored_stamp(path), new);
        let held = shared.touch(path, new).expect("full decode is served");
        assert_eq!((held.width, held.height), (4, 4));
    }
}
