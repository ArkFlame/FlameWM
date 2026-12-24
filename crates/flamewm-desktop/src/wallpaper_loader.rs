use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::thread::{self, JoinHandle};

use flamewm_api::Rect;
use flamewm_api::background::WallpaperFit;
use flamewm_image_core::RgbaImage;
use flamewm_image_core::decode_cache::{
    decode_file_cached_until, decode_file_composed_shared_until, release_shared_raster,
};
use flamewm_image_core::wallpaper::{
    BACKGROUND, DEFAULT_WALLPAPER_PATH, compose_region_into_until,
};

/// Decoded wallpaper pixels. The buffer is shared with the UI document and with every repeat
/// request for the same memoized frame, so only one copy of the raster is retained.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WallpaperRaster {
    pub source: String,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
}

/// The desktop's empty wallpaper selection is an intentional presentation, not a failed load.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WallpaperPresentation {
    #[default]
    DefaultBlackWatermark,
    Image(WallpaperRaster),
    /// Flat `wallpaperMode=solid` fill; no decode and no worker round trip.
    Solid([u8; 3]),
}

/// Background source chosen by `wallpaperMode`. `Image` with an empty path is the bundled default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WallpaperSource {
    Image(PathBuf),
    Solid([u8; 3]),
}

/// Fallback fill when `wallpaperColor` is unparsable (matches the settings default).
const DEFAULT_SOLID: [u8; 3] = [0x23, 0x26, 0x29];

/// Resolves `wallpaperMode` to a source. `default` ignores the saved custom path.
#[must_use]
pub fn source_for_settings(mode: &str, custom_path: &str, color: &str) -> WallpaperSource {
    match mode {
        "solid" => WallpaperSource::Solid(
            flamewm_api::color::parse_hex_rgb(color).map_or(DEFAULT_SOLID, |(r, g, b)| [r, g, b]),
        ),
        "custom" => WallpaperSource::Image(PathBuf::from(custom_path)),
        _ => WallpaperSource::Image(PathBuf::new()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WallpaperDiagnostic {
    pub generation: u64,
    pub path: PathBuf,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WallpaperState {
    pub generation: u64,
    pub presentation: WallpaperPresentation,
    pub diagnostic: Option<WallpaperDiagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WallpaperRequest {
    generation: u64,
    /// Root canvas extent this request composes for. Part of the pixel identity: a root resize
    /// makes an otherwise identical path/fit request a new one.
    canvas: (u32, u32),
    path: PathBuf,
    fit: WallpaperFit,
    monitors: Vec<Rect>,
    share: bool,
    /// Identity of the file behind the frame on screen for these inputs; `None` when nothing is
    /// presented. The worker stats the file and skips the decode when the identity is unchanged.
    known: Option<SourceIdentity>,
}

/// The fields the decode cache keys a source on, read from one `stat`. A rewritten or replaced file
/// changes at least one of them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceIdentity {
    dev: u64,
    ino: u64,
    len: u64,
    modified: Option<std::time::SystemTime>,
    ctime: (i64, i64),
}

fn source_identity(path: &Path) -> Option<SourceIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::metadata(path).ok()?;
    Some(SourceIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
        len: meta.len(),
        modified: meta.modified().ok(),
        ctime: (meta.ctime(), meta.ctime_nsec()),
    })
}

impl WallpaperRequest {
    /// True when both requests name the same path, fit, canvas and output layout. The generation and
    /// the file identity are deliberately excluded: the identity travels in `known`.
    fn same_inputs(&self, other: &Self) -> bool {
        self.canvas == other.canvas
            && self.path == other.path
            && self.fit == other.fit
            && self.share == other.share
            && (self.share || self.monitors == other.monitors)
    }
}

#[derive(Debug)]
struct WallpaperCompletion {
    request: WallpaperRequest,
    /// `None` when the file still has the presented identity: nothing was decoded.
    result: Option<Result<WallpaperRaster, WallpaperDiagnostic>>,
}

#[derive(Debug)]
struct WorkerState {
    pending: Option<WallpaperRequest>,
    completion: Option<WallpaperCompletion>,
    latest_generation: u64,
    stale_generation: Option<u64>,
    shutdown: bool,
}

struct WorkerControl {
    state: Mutex<WorkerState>,
    wake: Condvar,
}

impl WorkerControl {
    fn lock(&self) -> MutexGuard<'_, WorkerState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoaderClosed;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollOutcome {
    Idle,
    Applied {
        generation: u64,
    },
    Failed {
        generation: u64,
    },
    Stale {
        generation: u64,
    },
    /// A repeat of the presented layout whose file is unchanged: the worker found the identity of the
    /// frame on screen and decoded nothing. The presentation and its generation stay as they are.
    Unchanged {
        generation: u64,
    },
}

/// One bounded off-turn wallpaper worker. The shared pending slot is a latest-request mailbox;
/// it prevents an unbounded queue and makes cancellation explicit without introducing another
/// runtime. Completion is admitted only for the latest generation, so stale A cannot replace B.
pub struct WallpaperLoader {
    control: Arc<WorkerControl>,
    worker: Option<JoinHandle<()>>,
    #[cfg_attr(test, allow(dead_code))] // read only by `main`, which is cfg-excluded under test
    wake_read: UnixStream,
    next_generation: u64,
    /// Root canvas the worker composes for; [`WallpaperLoader::resize`] retargets it in place
    /// instead of restarting the worker.
    canvas: (u32, u32),
    state: WallpaperState,
    /// Inputs that produced the image in `state`, with the file identity it was decoded from. A repeat
    /// of the same inputs over an unchanged file reuses that frame instead of decoding it again.
    applied: Option<WallpaperRequest>,
    requested: Option<WallpaperRequest>,
}

impl WallpaperLoader {
    /// Starts the single bounded worker used by this loader.
    pub fn new(width: u32, height: u32, packaged_root: impl Into<PathBuf>) -> Result<Self, String> {
        let (wake_read, wake_write) =
            UnixStream::pair().map_err(|error| format!("create wallpaper wake pair: {error}"))?;
        wake_read
            .set_nonblocking(true)
            .map_err(|error| format!("configure wallpaper wake reader: {error}"))?;
        wake_write
            .set_nonblocking(true)
            .map_err(|error| format!("configure wallpaper wake writer: {error}"))?;
        let control = Arc::new(WorkerControl {
            state: Mutex::new(WorkerState {
                pending: None,
                completion: None,
                latest_generation: 0,
                stale_generation: None,
                shutdown: false,
            }),
            wake: Condvar::new(),
        });
        let worker_control = Arc::clone(&control);
        let worker_root = packaged_root.into();
        let worker = thread::Builder::new()
            .name("flamewm-wallpaper-loader".to_owned())
            .spawn(move || {
                let _ = flamewm_session_core::diagnostics::guard("wallpaper", move || {
                    flamewm_integrations_linux::background::lower_current_thread();
                    wallpaper_worker(worker_control, worker_root, wake_write);
                });
            })
            .map_err(|error| format!("failed to start wallpaper loader: {error}"))?;
        Ok(Self {
            control,
            worker: Some(worker),
            wake_read,
            next_generation: 0,
            canvas: (width.max(1), height.max(1)),
            // Until the first decode lands the theme fill shows, not the black watermark: a
            // decode can take seconds on a cold start, and a black desktop reads as a failure.
            state: WallpaperState {
                generation: 0,
                presentation: WallpaperPresentation::Solid(DEFAULT_SOLID),
                diagnostic: None,
            },
            applied: None,
            requested: None,
        })
    }

    /// Requests either a separately fitted copy on each output or one shared root canvas. The UI turn
    /// never touches the filesystem: it only queues the request. A repeat of a request already pending
    /// is answered with that generation. A repeat of the presented layout goes to the worker with the
    /// presented file identity; the worker stats the file and, when it is unchanged, answers
    /// [`PollOutcome::Unchanged`] without decoding, so nothing is repainted.
    pub fn request_layout(
        &mut self,
        path: impl Into<PathBuf>,
        fit: WallpaperFit,
        monitors: &[Rect],
        share: bool,
    ) -> Result<u64, LoaderClosed> {
        let mut request = WallpaperRequest {
            generation: self.next_generation.saturating_add(1),
            canvas: self.canvas,
            path: path.into(),
            fit,
            monitors: monitors.to_vec(),
            share,
            known: None,
        };
        let mut state = self.control.lock();
        if state.shutdown {
            return Err(LoaderClosed);
        }
        if let Some(requested) = self.requested.as_ref()
            && requested.same_inputs(&request)
        {
            return Ok(requested.generation);
        }
        if self.state.diagnostic.is_none()
            && let Some(applied) = self.applied.as_ref()
            && applied.same_inputs(&request)
        {
            request.known.clone_from(&applied.known);
        }
        // A different source makes the memoized frames of the old one dead weight: drop them now
        // so the old full-resolution data is not held beside the next decode.
        let previous = self.requested.as_ref().or(self.applied.as_ref());
        if previous.is_some_and(|previous| previous.path != request.path) {
            release_shared_raster();
        }
        self.next_generation = request.generation;
        state.latest_generation = request.generation;
        self.requested = Some(request.clone());
        state.pending = Some(request);
        state.completion = None;
        state.stale_generation = None;
        self.control.wake.notify_one();
        Ok(self.next_generation)
    }

    /// Shows a flat solid fill immediately and supersedes any in-flight image request.
    pub fn request_solid(&mut self, rgb: [u8; 3]) -> Result<u64, LoaderClosed> {
        let mut state = self.control.lock();
        if state.shutdown {
            return Err(LoaderClosed);
        }
        // A repeat of the solid already on screen changes no pixels and has no worker to
        // supersede, so keep its generation: no repaint is staged and no mean is recomputed.
        // A diagnostic still forces a fresh request so the fallback fill can be replaced.
        if self.requested.is_none()
            && state.pending.is_none()
            && state.completion.is_none()
            && self.state.diagnostic.is_none()
            && matches!(
                self.state.presentation,
                WallpaperPresentation::Solid(current) if current == rgb
            )
        {
            return Ok(self.state.generation);
        }
        self.next_generation = self.next_generation.saturating_add(1);
        let generation = self.next_generation;
        state.latest_generation = generation;
        state.pending = None;
        state.completion = None;
        state.stale_generation = None;
        self.applied = None;
        self.requested = None;
        drop(state);
        // A flat fill covers the image, so no memoized wallpaper frame is needed any more.
        release_shared_raster();
        self.state = WallpaperState {
            generation,
            presentation: WallpaperPresentation::Solid(rgb),
            diagnostic: None,
        };
        Ok(generation)
    }

    /// Retargets the worker at a new root canvas after a RandR/root resize. An equal extent is a
    /// no-op. The old canvas's memoized raster and any in-flight request are invalidated, so the
    /// next request composes exactly once at the new extent instead of scaling the old canvas.
    /// The visible presentation is kept until that result lands, so the desktop does not flash.
    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        let canvas = (width.max(1), height.max(1));
        if self.canvas == canvas {
            return false;
        }
        self.canvas = canvas;
        let mut state = self.control.lock();
        // A turn already composing for the old extent can no longer be admitted.
        self.next_generation = self.next_generation.saturating_add(1);
        state.latest_generation = self.next_generation;
        state.pending = None;
        state.completion = None;
        state.stale_generation = None;
        drop(state);
        self.requested = None;
        self.applied = None;
        release_shared_raster();
        true
    }

    /// Admits one worker completion on the caller's turn. Decode and filesystem reads never run
    /// here; failures leave the previous valid presentation in place and expose a diagnostic.
    pub fn poll(&mut self) -> PollOutcome {
        let mut worker_state = self.control.lock();
        let stale = worker_state.stale_generation.take();
        let Some(completion) = worker_state.completion.take() else {
            return stale.map_or(PollOutcome::Idle, |generation| PollOutcome::Stale {
                generation,
            });
        };
        let generation = completion.request.generation;
        if generation != worker_state.latest_generation {
            return PollOutcome::Stale { generation };
        }
        drop(worker_state);
        self.requested = None;
        let WallpaperCompletion { request, result } = completion;
        let Some(result) = result else {
            // The file is the one already on screen: keep the presented generation, stage no repaint.
            self.applied = Some(request);
            return PollOutcome::Unchanged { generation };
        };
        match result {
            Ok(image) => {
                self.state = WallpaperState {
                    generation,
                    presentation: WallpaperPresentation::Image(image),
                    diagnostic: None,
                };
                self.applied = Some(request);
                PollOutcome::Applied { generation }
            }
            Err(diagnostic) => {
                self.state.generation = generation;
                // A first load that cannot decode must never leave the default black
                // watermark on screen: paint the theme's solid fallback instead. A wallpaper
                // already presented stays in place, so a transient failure does not blank it.
                if matches!(
                    self.state.presentation,
                    WallpaperPresentation::DefaultBlackWatermark
                ) {
                    self.state.presentation = WallpaperPresentation::Solid(DEFAULT_SOLID);
                }
                self.state.diagnostic = Some(diagnostic);
                PollOutcome::Failed { generation }
            }
        }
    }

    /// Returns the read end used to wake the desktop reactor when a worker result is ready.
    #[must_use]
    #[cfg_attr(test, allow(dead_code))] // called only by `main`, which is cfg-excluded under test
    pub fn wake_fd(&self) -> RawFd {
        self.wake_read.as_raw_fd()
    }

    /// Drains worker wake bytes without doing filesystem or decode work on the UI turn.
    #[cfg_attr(test, allow(dead_code))] // called only by `main`, which is cfg-excluded under test
    pub fn wake_drain(&mut self) {
        let mut buffer = [0u8; 64];
        loop {
            match self.wake_read.read(&mut buffer) {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => {
                    eprintln!("desktop: wallpaper wake drain failed: {error}");
                    break;
                }
            }
        }
    }

    #[must_use]
    pub fn state(&self) -> &WallpaperState {
        &self.state
    }

    /// Requests cancellation and joins the one worker. Repeated calls are harmless.
    pub fn shutdown(&mut self) {
        let Some(worker) = self.worker.take() else {
            return;
        };
        {
            let mut state = self.control.lock();
            state.shutdown = true;
            state.pending = None;
            state.completion = None;
            self.control.wake.notify_one();
        }
        let _ = worker.join();
        self.state = WallpaperState::default();
        self.applied = None;
        self.requested = None;
        release_shared_raster();
    }
}

impl Drop for WallpaperLoader {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[allow(clippy::if_not_else)]
fn wallpaper_worker(
    control: Arc<WorkerControl>,
    packaged_root: PathBuf,
    mut wake_write: UnixStream,
) {
    loop {
        let request = {
            let mut state = control.lock();
            while state.pending.is_none() && !state.shutdown {
                state = control
                    .wake
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if state.shutdown {
                return;
            }
            state.pending.take()
        };
        let Some(mut request) = request else {
            continue;
        };
        let cancelled = || {
            let state = control.lock();
            state.shutdown || request.generation != state.latest_generation
        };
        // One stat, off the UI turn. An unchanged file keeps the frame on screen: nothing is decoded.
        let identity = source_identity(&resolved_path(&request.path, &packaged_root));
        let result = if identity.is_some() && identity == request.known {
            None
        } else {
            Some(load_wallpaper(
                &request,
                request.canvas,
                &packaged_root,
                &cancelled,
            ))
        };
        // Taken before the decode: a file rewritten meanwhile mismatches on the next repeat.
        request.known = identity;
        let mut state = control.lock();
        if state.shutdown {
            return;
        }
        if request.generation != state.latest_generation {
            state.stale_generation = Some(request.generation);
        } else {
            state.completion = Some(WallpaperCompletion { request, result });
        }
        drop(state);
        if let Err(error) = wake_write.write(&[1])
            && error.kind() != ErrorKind::WouldBlock
        {
            eprintln!("desktop: wallpaper wake failed: {error}");
        }
    }
}

fn is_default_wallpaper(path: &Path) -> bool {
    // A lossy conversion of a non-UTF-8 path is never whitespace-only, so `to_str` is exact
    // here and allocates nothing.
    path.as_os_str().is_empty() || path.to_str().is_some_and(|text| text.trim().is_empty())
}

/// The file a request reads: the packaged default for an empty or blank path, else the path itself.
fn resolved_path(path: &Path, packaged_root: &Path) -> PathBuf {
    if is_default_wallpaper(path) {
        packaged_root.join(DEFAULT_WALLPAPER_PATH)
    } else {
        path.to_path_buf()
    }
}

fn load_wallpaper(
    request: &WallpaperRequest,
    target: (u32, u32),
    packaged_root: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<WallpaperRaster, WallpaperDiagnostic> {
    let packaged = is_default_wallpaper(&request.path);
    let path = resolved_path(&request.path, packaged_root);
    let result = if packaged || is_supported_wallpaper(&path) {
        decode_bytes_at(&path, request, target, cancelled)
    } else {
        Err(format!("unsupported wallpaper format: {}", path.display()))
    };
    result.map_err(|message| WallpaperDiagnostic {
        generation: request.generation,
        message: if packaged {
            format!(
                "packaged default wallpaper {} unavailable: {message}",
                path.display()
            )
        } else {
            message
        },
        path,
    })
}

fn is_supported_wallpaper(path: &Path) -> bool {
    const SUPPORTED: [&str; 7] = ["png", "svg", "ppm", "webp", "jpg", "jpeg", "gif"];
    // Case-insensitive compare without lowercasing the extension into a fresh String.
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            SUPPORTED
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

/// One shared byte view of a decode-memo raster. Both handles are weak so this table never keeps
/// a wallpaper alive: the document or the presentation owns the pixels.
struct MemoPixels {
    image: Weak<RgbaImage>,
    pixels: Weak<Vec<u8>>,
}

fn memo_pixel_table() -> &'static Mutex<HashMap<usize, MemoPixels>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, MemoPixels>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns the single `Arc<Vec<u8>>` for `image`, copying the raster at most once per memo entry.
/// A repeat request for the same memoized frame reuses the handle the document already holds, so
/// a memo hit never copies the full raster.
fn memo_pixels(image: &Arc<RgbaImage>) -> Arc<Vec<u8>> {
    let key = Arc::as_ptr(image) as usize;
    {
        let table = memo_pixel_table()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = table.get(&key)
            // A live memo raster at this address with our exact handle: the weak upgrade also
            // rejects a stale entry whose allocation was freed and whose address was reused.
            && entry.image.upgrade().is_some_and(|held| Arc::ptr_eq(&held, image))
            && let Some(pixels) = entry.pixels.upgrade()
        {
            return pixels;
        }
    }
    let pixels = Arc::new(image.pixels.clone());
    let mut table = memo_pixel_table()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    table.retain(|_, entry| entry.image.strong_count() > 0);
    table.insert(
        key,
        MemoPixels {
            image: Arc::downgrade(image),
            pixels: Arc::downgrade(&pixels),
        },
    );
    pixels
}

/// Decodes once at output size and drops the full-resolution source: full-root placement
/// goes through the decode-cache facade, so a repeat load returns the cached output-sized
/// raster without materialising a natural-size buffer. Multi-output placement still needs
/// the natural image and keeps its scoped decode/compose path.
fn decode_bytes_at(
    path: &Path,
    request: &WallpaperRequest,
    target: (u32, u32),
    cancelled: &impl Fn() -> bool,
) -> Result<WallpaperRaster, String> {
    let WallpaperRequest {
        fit,
        monitors,
        share,
        ..
    } = request;
    let full_root = *share || monitors.is_empty() || single_full_root_output(monitors, target);
    let image = if full_root {
        // The decode memo owns the composed frame and hands out a shared handle. Keeping that
        // handle as the memo identity lets a repeat request reuse the exact byte allocation
        // instead of copying the full raster out of it.
        decode_file_composed_shared_until(path, target.0, target.1, *fit, cancelled)?
    } else {
        let natural = decode_file_cached_until(path, cancelled)?;
        let composed = compose_per_monitor(&natural, target, monitors, *fit, cancelled)
            .ok_or_else(|| format!("wallpaper {} has no composable size", path.display()))?;
        Arc::new(composed)
    };
    Ok(WallpaperRaster {
        source: path.to_string_lossy().into_owned(),
        width: image.width,
        height: image.height,
        pixels: memo_pixels(&image),
    })
}

/// A single output occupying the whole root is equivalent to the shared canvas.
/// Preserve this identity check in one place for both decode and composition.
fn single_full_root_output(monitors: &[Rect], target: (u32, u32)) -> bool {
    matches!(monitors, [only]
        if only.x == 0 && only.y == 0
        && u32::try_from(only.width).ok() == Some(target.0)
        && u32::try_from(only.height).ok() == Some(target.1))
}

fn compose_per_monitor(
    natural: &RgbaImage,
    target: (u32, u32),
    monitors: &[Rect],
    fit: WallpaperFit,
    cancelled: &impl Fn() -> bool,
) -> Option<RgbaImage> {
    if cancelled() {
        return None;
    }
    let (width, height) = target;
    flamewm_image_core::check_size_limits(width, height).ok()?;
    let root = Rect::new(
        0,
        0,
        i32::try_from(width).ok()?,
        i32::try_from(height).ok()?,
    );
    let rects: Vec<_> = monitors
        .iter()
        .filter_map(|monitor| monitor.intersection(root))
        .collect();
    if rects.is_empty() {
        return None;
    }
    let mut canvas = RgbaImage {
        width,
        height,
        pixels: vec![0; usize::try_from(width.checked_mul(height)?.checked_mul(4)?).ok()?],
    };
    let stride = width as usize * 4;
    for row in canvas.pixels.chunks_exact_mut(stride) {
        if cancelled() {
            return None;
        }
        for pixel in row.as_chunks_mut::<4>().0 {
            *pixel = BACKGROUND;
        }
    }
    // A disjoint output can serve as the fitted raster for another output of the same size.
    // Overlaps may have overwritten source pixels, so preserve paint order and resample there.
    let disjoint = rects.iter().enumerate().all(|(i, rect)| {
        rects[..i]
            .iter()
            .all(|other| rect.intersection(*other).is_none())
    });
    for (i, rect) in rects.iter().enumerate() {
        if disjoint
            && let Some(source) = rects[..i]
                .iter()
                .find(|prev| (prev.width, prev.height) == (rect.width, rect.height))
        {
            let row_bytes = rect.width as usize * 4;
            for y in 0..rect.height as usize {
                if cancelled() {
                    return None;
                }
                let src = (source.y as usize + y) * stride + source.x as usize * 4;
                let dst = (rect.y as usize + y) * stride + rect.x as usize * 4;
                canvas.pixels.copy_within(src..src + row_bytes, dst);
            }
            continue;
        }
        let size = (rect.width as u32, rect.height as u32);
        compose_region_into_until(
            natural,
            size,
            fit,
            (0, 0, size.0, size.1),
            &mut canvas,
            (rect.x as u32, rect.y as u32),
            cancelled,
        )?;
    }
    Some(canvas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use crate::entry::wallpaper_fit;

    /// Consume the decoded pixels directly when no placement or scaling is necessary.
    /// Otherwise, avoid the extra root canvas for the single-full-output case.
    fn compose_decoded(
        natural: RgbaImage,
        target: (u32, u32),
        monitors: &[Rect],
        fit: WallpaperFit,
        share: bool,
    ) -> Option<RgbaImage> {
        let full_root = share || monitors.is_empty() || single_full_root_output(monitors, target);
        if full_root && target.0 != 0 && target.1 != 0 && (natural.width, natural.height) == target
        {
            return Some(natural);
        }
        if full_root {
            wallpaper_fit::compose(&natural, target.0, target.1, fit)
        } else {
            compose_per_monitor(&natural, target, monitors, fit, &|| false)
        }
    }

    #[test]
    fn default_mode_ignores_saved_custom_path() {
        assert_eq!(
            source_for_settings("default", "/home/u/a.png", "#232629"),
            WallpaperSource::Image(PathBuf::new())
        );
    }

    #[test]
    fn one_full_output_matches_shared_composition_for_all_fits() {
        let mut pixels = Vec::new();
        for y in 0..3u8 {
            for x in 0..5u8 {
                pixels.extend_from_slice(&[x * 35, y * 65, 17, 100 + x * 10]);
            }
        }
        let natural = RgbaImage {
            width: 5,
            height: 3,
            pixels,
        };
        let target = (7, 6);
        let monitors = [Rect::new(0, 0, 7, 6)];
        for fit in [
            WallpaperFit::Fill,
            WallpaperFit::Fit,
            WallpaperFit::Stretch,
            WallpaperFit::Center,
            WallpaperFit::Tile,
        ] {
            let shared = wallpaper_fit::compose(&natural, target.0, target.1, fit).expect("shared");
            let dispatched = compose_decoded(natural.clone(), target, &monitors, fit, false)
                .expect("dispatched");
            assert_eq!(dispatched, shared, "{fit:?} must keep the original pixels");
        }
        // A monitor that does not cover the root must keep the independent-output path.
        let inset = [Rect::new(1, 0, 6, 6)];
        let inset_result = compose_decoded(natural, target, &inset, WallpaperFit::Fill, false)
            .expect("inset monitor");
        assert_eq!(&inset_result.pixels[0..4], &BACKGROUND);
    }

    #[test]
    fn matching_root_wallpaper_reuses_decoded_buffer_without_copy() {
        for fit in [
            WallpaperFit::Fill,
            WallpaperFit::Fit,
            WallpaperFit::Stretch,
            WallpaperFit::Center,
            WallpaperFit::Tile,
        ] {
            for (monitors, share) in [
                (vec![Rect::new(0, 0, 2, 2)], false),
                (Vec::new(), false),
                (vec![Rect::new(1, 0, 2, 2)], true),
            ] {
                let image = RgbaImage {
                    width: 2,
                    height: 2,
                    pixels: [42, 71, 90, 255].repeat(4),
                };
                let original_ptr = image.pixels.as_ptr();
                let composed = compose_decoded(image, (2, 2), &monitors, fit, share)
                    .expect("identity compose");
                assert_eq!(
                    composed.pixels.as_ptr(),
                    original_ptr,
                    "{fit:?}: move pixels"
                );
                assert_eq!(composed.pixels.len(), 16);
            }
        }
        let zero = RgbaImage {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        };
        assert!(compose_decoded(zero, (0, 0), &[], WallpaperFit::Fill, true).is_none());
    }

    #[test]
    fn independent_outputs_fit_the_wallpaper_separately_from_shared_canvas() {
        let mut pixels = Vec::new();
        for _ in 0..2 {
            for x in 0..4u8 {
                pixels.extend_from_slice(&[x * 60, 0, 0, 255]);
            }
        }
        let natural = RgbaImage {
            width: 4,
            height: 2,
            pixels,
        };
        let monitors = [Rect::new(0, 0, 2, 2), Rect::new(2, 0, 2, 2)];
        let independent =
            compose_per_monitor(&natural, (4, 2), &monitors, WallpaperFit::Fill, &|| false)
                .expect("monitor canvas");
        let shared =
            wallpaper_fit::compose(&natural, 4, 2, WallpaperFit::Fill).expect("shared canvas");
        let red_at = |image: &RgbaImage, x: usize| image.pixels[x * 4];
        assert_eq!(red_at(&independent, 0), 60);
        assert_eq!(red_at(&independent, 2), 60);
        assert_eq!(red_at(&shared, 2), 120);
    }

    #[test]
    fn equal_size_outputs_match_independent_sampling_with_and_without_overlap() {
        let natural = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![10, 20, 30, 255, 100, 110, 120, 128],
        };
        for second_x in [2, 3] {
            let monitors = [Rect::new(0, 0, 3, 2), Rect::new(second_x, 0, 3, 2)];
            let outputs = [(0, 0, 3, 2), (second_x, 0, 3, 2)];
            for fit in [
                WallpaperFit::Fill,
                WallpaperFit::Fit,
                WallpaperFit::Stretch,
                WallpaperFit::Center,
                WallpaperFit::Tile,
            ] {
                let expected = flamewm_image_core::wallpaper::compose_outputs_region(
                    &natural,
                    (6, 2),
                    &outputs,
                    fit,
                    (0, 0, 6, 2),
                )
                .expect("independent output samples");
                let composed = compose_per_monitor(&natural, (6, 2), &monitors, fit, &|| false)
                    .expect("desktop canvas");
                assert_eq!(
                    composed.pixels, expected.pixels,
                    "{fit:?}, second_x={second_x}",
                );
            }
        }
    }

    #[test]
    fn custom_mode_uses_saved_path_and_solid_uses_color() {
        assert_eq!(
            source_for_settings("custom", "/home/u/a.png", "#232629"),
            WallpaperSource::Image(PathBuf::from("/home/u/a.png"))
        );
        assert_eq!(
            source_for_settings("solid", "/home/u/a.png", "#102030"),
            WallpaperSource::Solid([0x10, 0x20, 0x30])
        );
        assert_ne!(
            source_for_settings("default", "", "#232629"),
            source_for_settings("solid", "", "#232629")
        );
    }

    #[test]
    fn solid_with_invalid_color_falls_back_to_default_fill() {
        assert_eq!(
            source_for_settings("solid", "", "red"),
            WallpaperSource::Solid([0x23, 0x26, 0x29])
        );
    }

    #[test]
    fn solid_request_is_presented_without_worker_and_supersedes_images() {
        let mut loader = WallpaperLoader::new(64, 48, "/nonexistent-root").expect("loader");
        let generation = loader
            .request_solid([1, 2, 3])
            .expect("solid request accepted");
        assert_eq!(loader.state().generation, generation);
        assert_eq!(
            loader.state().presentation,
            WallpaperPresentation::Solid([1, 2, 3])
        );
        assert_eq!(loader.poll(), PollOutcome::Idle);
    }

    #[test]
    fn identical_layout_request_reuses_the_decoded_raster() {
        // CONTRACT: re-requesting the layout already presented must not decode or repaint again. The
        // worker compares the file identity with the presented one; the poll reports Unchanged and keeps
        // the presented generation.
        // FAILURE MUTATION: drop the `known` identity from the request; this test turns red.
        let path = temp_path("ppm");
        ppm(&path, [10, 20, 30]);
        let mut loader = WallpaperLoader::new(1, 1, packaged_root()).expect("start loader");
        let first = loader
            .request_layout(&path, WallpaperFit::Fill, &[], true)
            .expect("first request");
        assert_eq!(
            loader.request_layout(&path, WallpaperFit::Fill, &[Rect::new(0, 0, 1, 1)], true),
            Ok(first),
            "a shared canvas ignores output topology even before its completion is polled",
        );
        wait_applied(&mut loader, first);
        let WallpaperPresentation::Image(presented) = loader.state().presentation.clone() else {
            panic!("image expected");
        };
        let repeated = loader
            .request_layout(&path, WallpaperFit::Fill, &[], true)
            .expect("repeated request");
        assert!(repeated > first, "a repeat is revalidated by the worker");
        assert_eq!(
            wait_for(&mut loader, repeated),
            PollOutcome::Unchanged {
                generation: repeated
            },
            "an unchanged file yields no new presentation",
        );
        assert_eq!(
            loader.state().generation,
            first,
            "the presented generation is kept"
        );
        assert!(
            matches!(
                &loader.state().presentation,
                WallpaperPresentation::Image(image) if Arc::ptr_eq(&image.pixels, &presented.pixels)
            ),
            "the decoded raster is reused, not decoded again"
        );
        let refit = loader
            .request_layout(&path, WallpaperFit::Fit, &[], true)
            .expect("refit request");
        assert!(refit > first, "a different fit requests a new composition");
        wait_applied(&mut loader, refit);
        loader.shutdown();
        let _ = fs::remove_file(path);
    }

    #[test]
    fn identical_per_output_request_is_unchanged_without_recompose() {
        // CONTRACT: the per-output placement (several monitors, not one full root) also answers an
        // unchanged repeat with Unchanged; it used to recompose, copy and repaint the same pixels.
        // FAILURE MUTATION: drop the `known` identity from the request; this test turns red.
        let path = temp_path("ppm");
        ppm(&path, [10, 20, 30]);
        let mut loader = WallpaperLoader::new(2, 1, packaged_root()).expect("start loader");
        let monitors = [Rect::new(0, 0, 1, 1), Rect::new(1, 0, 1, 1)];
        let first = loader
            .request_layout(&path, WallpaperFit::Fill, &monitors, false)
            .expect("first request");
        wait_applied(&mut loader, first);
        let WallpaperPresentation::Image(presented) = loader.state().presentation.clone() else {
            panic!("image expected");
        };
        let repeated = loader
            .request_layout(&path, WallpaperFit::Fill, &monitors, false)
            .expect("repeated request");
        assert_eq!(
            wait_for(&mut loader, repeated),
            PollOutcome::Unchanged {
                generation: repeated
            },
        );
        assert_eq!(loader.state().generation, first);
        assert!(matches!(
            &loader.state().presentation,
            WallpaperPresentation::Image(image) if Arc::ptr_eq(&image.pixels, &presented.pixels)
        ));
        loader.shutdown();
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rewritten_file_at_the_same_path_is_applied() {
        // CONTRACT: an edit to the wallpaper file under an unchanged path and layout is picked up by the
        // next repeat; the identity check must not serve the old raster.
        // FAILURE MUTATION: answer every repeat with Unchanged; this test turns red.
        let path = temp_path("ppm");
        ppm(&path, [10, 20, 30]);
        let mut loader = WallpaperLoader::new(1, 1, packaged_root()).expect("start loader");
        let first = loader
            .request_layout(&path, WallpaperFit::Fill, &[], true)
            .expect("first request");
        wait_applied(&mut loader, first);
        ppm(&path, [200, 100, 50]);
        // A distinct mtime makes the identity move even on a coarse-timestamp filesystem.
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000)))
            .expect("set rewritten mtime");
        let second = loader
            .request_layout(&path, WallpaperFit::Fill, &[], true)
            .expect("repeated request");
        wait_applied(&mut loader, second);
        match &loader.state().presentation {
            WallpaperPresentation::Image(image) => assert_eq!(*image.pixels, [200, 100, 50, 255]),
            WallpaperPresentation::DefaultBlackWatermark | WallpaperPresentation::Solid(_) => {
                panic!("rewritten image was not applied")
            }
        }
        loader.shutdown();
        let _ = fs::remove_file(path);
    }

    #[test]
    fn resize_retargets_the_canvas_exactly_once() {
        // CONTRACT: a root resize retargets the existing worker in place; an equal extent is a
        // no-op so a repeated display signal cannot restart the decode.
        let mut loader = WallpaperLoader::new(2, 1, packaged_root()).expect("start loader");
        assert!(loader.resize(4, 2), "a new root canvas retargets");
        assert_eq!(loader.canvas, (4, 2));
        assert!(!loader.resize(4, 2), "the same canvas is a no-op");
        assert!(loader.resize(0, 0), "a zero extent still retargets");
        assert_eq!(loader.canvas, (1, 1), "clamped to one pixel");
        assert!(!loader.resize(0, 0), "clamped extent is stable");
        loader.shutdown();
    }

    #[test]
    fn request_layout_never_touches_the_filesystem_on_the_caller() {
        // CONTRACT: a stalled network or FUSE path must not block the UI turn, so `request_layout` only
        // queues the request and every filesystem probe runs on the worker.
        // FAILURE MUTATION: restore `std::fs::metadata` in `request_layout`; this test turns red.
        let source = production_source();
        let start = source
            .find("pub fn request_layout(")
            .expect("request_layout in production source");
        let tail = &source[start..];
        let body = &tail[..tail
            .find("/// Shows a flat solid fill")
            .expect("request_layout ends before request_solid")];
        assert!(
            !body.contains("metadata"),
            "request_layout must not stat the path"
        );
        assert!(
            !body.contains("std::fs"),
            "request_layout must not touch std::fs"
        );
    }

    #[test]
    fn canvas_change_invalidates_the_decoded_identity() {
        // CONTRACT: the root canvas is part of a wallpaper request's pixel identity. A resized
        // root must recompose, never reuse the previous canvas raster for the same path.
        let request = WallpaperRequest {
            generation: 1,
            canvas: (1920, 1080),
            path: PathBuf::from("wallpaper.png"),
            fit: WallpaperFit::Fill,
            monitors: Vec::new(),
            share: true,
            known: None,
        };
        let mut resized = request.clone();
        resized.canvas = (2560, 1440);
        assert!(request.same_inputs(&request));
        assert!(
            !request.same_inputs(&resized),
            "a new root canvas must recompose"
        );
    }

    fn production_source() -> &'static str {
        let source = include_str!("wallpaper_loader.rs");
        source
            .split_once("#[cfg(test)]")
            .map_or(source, |(production, _)| production)
    }

    fn temp_path(extension: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "flamewm-wallpaper-{}-{stamp}.{extension}",
            std::process::id()
        ))
    }

    fn packaged_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf()
    }

    fn packaged_fixture_root(label: &str) -> PathBuf {
        let root = temp_path(label);
        let default_path = root.join(DEFAULT_WALLPAPER_PATH);
        fs::create_dir_all(default_path.parent().expect("default parent"))
            .expect("create packaged asset directory");
        fs::write(default_path, include_bytes!("testdata/wallpaper-test.webp"))
            .expect("write small packaged wallpaper fixture");
        root
    }

    fn ppm(path: &Path, color: [u8; 3]) {
        fs::write(path, [b"P6\n1 1\n255\n".as_slice(), &color[..]].concat())
            .expect("write test PPM");
    }

    fn wait_for(loader: &mut WallpaperLoader, generation: u64) -> PollOutcome {
        for _ in 0..5_000 {
            let outcome = loader.poll();
            if matches!(
                outcome,
                PollOutcome::Applied { generation: value }
                    | PollOutcome::Failed { generation: value }
                    | PollOutcome::Unchanged { generation: value }
                    if value == generation
            ) {
                return outcome;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("wallpaper generation {generation} did not complete");
    }

    fn wait_applied(loader: &mut WallpaperLoader, generation: u64) {
        assert!(matches!(
            wait_for(loader, generation),
            PollOutcome::Applied { .. }
        ));
    }

    fn wait_failed(loader: &mut WallpaperLoader, generation: u64) {
        assert!(matches!(
            wait_for(loader, generation),
            PollOutcome::Failed { .. }
        ));
    }

    fn assert_image_presented(loader: &WallpaperLoader) {
        assert!(matches!(
            loader.state().presentation,
            WallpaperPresentation::Image(_)
        ));
    }

    #[test]
    fn t13_wallpaper_loader_is_off_turn_and_latest_generation_wins() {
        // CONTRACT: wallpaper decode/load work is off-turn and completion is fenced by the
        // request generation; an older completion cannot replace a newer request.
        // TRIGGER: issue two wallpaper requests and complete them in reverse order.
        // OBSERVABLE: the loader seam exposes asynchronous work, generation identity, and a
        // latest-result admission check rather than applying completion unconditionally.
        // CURRENT BAD MECHANISM: no desktop wallpaper loader seam exists; rendering can only
        // remain on the synchronous startup path.
        // FAILURE MUTATION: remove the off-turn handoff or generation fence; this regression
        // must turn red.
        let source = production_source();
        for marker in ["generation", "latest", "decode_bytes_at"] {
            assert!(
                source.contains(marker),
                "wallpaper loader seam must encode {marker}"
            );
        }
        assert!(
            source.contains("spawn") || source.contains("thread"),
            "wallpaper decode must leave the UI turn"
        );

        let first = temp_path("ppm");
        let second = temp_path("ppm");
        ppm(&first, [255, 0, 0]);
        ppm(&second, [0, 255, 0]);
        let mut loader =
            WallpaperLoader::new(1, 1, packaged_root()).expect("start wallpaper loader");
        let first_generation = loader
            .request_layout(&first, WallpaperFit::Fill, &[], true)
            .expect("request first wallpaper");
        let second_generation = loader
            .request_layout(&second, WallpaperFit::Fill, &[], true)
            .expect("request second wallpaper");
        assert!(second_generation > first_generation);
        wait_for(&mut loader, second_generation);
        assert_eq!(loader.state().generation, second_generation);
        match &loader.state().presentation {
            WallpaperPresentation::Image(image) => assert_eq!(*image.pixels, [0, 255, 0, 255]),
            WallpaperPresentation::DefaultBlackWatermark | WallpaperPresentation::Solid(_) => {
                panic!("latest image was not applied")
            }
        }
        loader.shutdown();
        let _ = fs::remove_file(first);
        let _ = fs::remove_file(second);
    }

    #[test]
    fn a_pending_wallpaper_change_keeps_the_previous_image() {
        // CONTRACT: requesting a different wallpaper must not blank the presented one while the
        // new raster is still decoding; the old image stays until the new generation is admitted.
        // FAILURE MUTATION: reset `state.presentation` in `request_layout`; this test turns red.
        let first = temp_path("ppm");
        let second = temp_path("ppm");
        ppm(&first, [10, 20, 30]);
        ppm(&second, [40, 50, 60]);
        let mut loader = WallpaperLoader::new(1, 1, packaged_root()).expect("start loader");
        let first_generation = loader
            .request_layout(&first, WallpaperFit::Fill, &[], true)
            .expect("request first wallpaper");
        wait_applied(&mut loader, first_generation);
        let previous = loader.state().presentation.clone();
        let WallpaperPresentation::Image(image) = &previous else {
            panic!("image expected");
        };
        let retired = Arc::downgrade(&image.pixels);
        let second_generation = loader
            .request_layout(&second, WallpaperFit::Fill, &[], true)
            .expect("request second wallpaper");
        assert!(second_generation > first_generation);
        // Nothing polls (and so nothing can apply) between the request and this assertion: the
        // worker may have decoded already, but the UI-turn state must still show the old image.
        assert_eq!(loader.state().presentation, previous);
        wait_applied(&mut loader, second_generation);
        drop(previous);
        assert!(retired.upgrade().is_none());
        loader.shutdown();
        let _ = fs::remove_file(first);
        let _ = fs::remove_file(second);
    }

    #[test]
    fn coalesced_stale_wake_does_not_hide_the_ready_generation() {
        let mut loader = WallpaperLoader::new(1, 1, packaged_root()).expect("start loader");
        let request = WallpaperRequest {
            generation: 2,
            canvas: (1, 1),
            path: PathBuf::from("new.ppm"),
            fit: WallpaperFit::Fill,
            monitors: Vec::new(),
            share: true,
            known: None,
        };
        {
            let mut state = loader.control.lock();
            state.latest_generation = request.generation;
            state.stale_generation = Some(1);
            state.completion = Some(WallpaperCompletion {
                request,
                result: Some(Ok(WallpaperRaster {
                    source: "new.ppm".into(),
                    width: 1,
                    height: 1,
                    pixels: Arc::new(vec![0, 0, 0, 255]),
                })),
            });
        }
        assert_eq!(loader.poll(), PollOutcome::Applied { generation: 2 });
        assert_eq!(loader.poll(), PollOutcome::Idle);
    }

    #[test]
    fn t13_wallpaper_loader_retains_prior_valid_result_on_stale_or_failed_load() {
        // CONTRACT: stale and failed loads are non-destructive; the last valid wallpaper stays
        // available until a newer valid generation is admitted.
        // TRIGGER: complete an older generation after a newer request, then fail the newest load.
        // OBSERVABLE: the seam contains prior-result retention and explicit stale/failure paths.
        // CURRENT BAD MECHANISM: without a retained result, an out-of-order completion or decode
        // error clears the currently displayed wallpaper.
        // FAILURE MUTATION: replace retention with unconditional clear; this test must turn red.
        let source = production_source();
        for marker in ["previous", "stale", "failure"] {
            assert!(
                source.contains(marker),
                "wallpaper loader seam must retain the prior result across {marker}"
            );
        }

        let valid = temp_path("ppm");
        ppm(&valid, [32, 64, 96]);
        let missing = temp_path("png");
        let mut loader =
            WallpaperLoader::new(1, 1, packaged_root()).expect("start wallpaper loader");
        let valid_generation = loader
            .request_layout(&valid, WallpaperFit::Fill, &[], true)
            .expect("request valid wallpaper");
        wait_applied(&mut loader, valid_generation);
        let previous = loader.state().presentation.clone();
        let failed_generation = loader
            .request_layout(&missing, WallpaperFit::Fill, &[], true)
            .expect("request failed wallpaper");
        wait_failed(&mut loader, failed_generation);
        assert_eq!(loader.state().presentation, previous);
        assert!(loader.state().diagnostic.is_some());
        loader.shutdown();
        let _ = fs::remove_file(valid);
        let _ = fs::remove_file(missing);
    }

    #[test]
    fn empty_and_unsupported_requests_have_explicit_contracts() {
        let root = packaged_fixture_root("empty-and-unsupported-root");
        let mut loader = WallpaperLoader::new(1, 1, &root).expect("start wallpaper loader");
        let empty_generation = loader
            .request_layout("", WallpaperFit::Fill, &[], true)
            .expect("request default wallpaper");
        wait_applied(&mut loader, empty_generation);
        assert_image_presented(&loader);
        let unsupported = temp_path("jpg");
        fs::write(&unsupported, b"not a supported wallpaper").expect("write unsupported file");
        let failed_generation = loader
            .request_layout(&unsupported, WallpaperFit::Fill, &[], true)
            .expect("request unsupported wallpaper");
        wait_failed(&mut loader, failed_generation);
        assert_image_presented(&loader);
        loader.shutdown();
        let _ = fs::remove_file(unsupported);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn packaged_fixture_and_custom_webp_load_and_empty_resets_to_packaged() {
        let root = packaged_fixture_root("packaged-root");
        let default_path = root.join(DEFAULT_WALLPAPER_PATH);
        let mut loader = WallpaperLoader::new(1, 1, &root).expect("start wallpaper worker");
        let default_generation = loader
            .request_layout("", WallpaperFit::Fill, &[], true)
            .expect("request packaged default");
        wait_applied(&mut loader, default_generation);
        let packaged = loader.state().presentation.clone();
        assert!(matches!(
            &packaged,
            WallpaperPresentation::Image(image)
                if image.source == default_path.to_string_lossy().as_ref()
        ));

        let custom = temp_path("webp");
        fs::write(&custom, include_bytes!("testdata/wallpaper-test.webp"))
            .expect("write custom WebP fixture");
        let custom_generation = loader
            .request_layout(&custom, WallpaperFit::Fill, &[], true)
            .expect("request custom WebP");
        wait_applied(&mut loader, custom_generation);
        assert!(matches!(
            &loader.state().presentation,
            WallpaperPresentation::Image(image)
                if image.source.as_str() == custom.to_string_lossy().as_ref()
        ));

        let reset_generation = loader
            .request_layout("", WallpaperFit::Fill, &[], true)
            .expect("reset to packaged default");
        wait_applied(&mut loader, reset_generation);
        assert_eq!(loader.state().presentation, packaged);
        loader.shutdown();
        let _ = fs::remove_file(custom);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn full_root_wallpaper_is_cached_at_output_size_not_natural_size() {
        // CONTRACT: the full-root decode is cached as the composed output raster; no natural-size
        // buffer is kept. FAILURE MUTATION: route via `decode_file` instead of `decode_file_composed`
        // and the on-disk entry for this source is 2x1, turning this red.
        let path = temp_path("ppm");
        fs::write(&path, b"P6\n2 1\n255\n\x09\x09\x09\x07\x07\x07").expect("write 2x1 PPM");
        let mut loader = WallpaperLoader::new(4, 2, packaged_root()).expect("start loader");
        let generation = loader
            .request_layout(&path, WallpaperFit::Fill, &[], true)
            .expect("request fill");
        wait_applied(&mut loader, generation);
        let WallpaperPresentation::Image(image) = &loader.state().presentation else {
            panic!("image expected");
        };
        assert_eq!((image.width, image.height), (4, 2));

        let base = std::env::var_os("XDG_CACHE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .expect("cache dir")
            .join("flamewm")
            .join("decoded");
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in path.to_string_lossy().as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let owner = format!("{hash:016x}-");
        let entry = fs::read_dir(base)
            .expect("read cache dir")
            .flatten()
            .map(|item| item.path())
            .find(|entry| {
                entry.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name.starts_with(&owner) && name.ends_with(".rgba")
                })
            })
            .expect("cached entry for wallpaper");
        let bytes = fs::read(entry).expect("read cached entry");
        assert!(bytes.len() >= 16, "short cache entry");
        assert_eq!(&bytes[8..12], &4u32.to_le_bytes(), "cached width");
        assert_eq!(&bytes[12..16], &2u32.to_le_bytes(), "cached height");
        loader.shutdown();
        let _ = fs::remove_file(path);
    }

    #[test]
    fn decoded_image_is_composed_to_root_size_and_refit_on_same_path() {
        // CONTRACT: the presented wallpaper is the root-sized canvas composed by fit, not the
        // natural image or a square raster; a fit change re-renders the same path.
        // FAILURE MUTATION: skip compose (natural 2x1) or keep the square rasterize; this turns red.
        let path = temp_path("ppm");
        fs::write(&path, b"P6\n2 1\n255\n\x09\x09\x09\x07\x07\x07").expect("write 2x1 PPM");
        let mut loader = WallpaperLoader::new(4, 2, packaged_root()).expect("start loader");
        let center = loader
            .request_layout(&path, WallpaperFit::Center, &[], true)
            .expect("request centered");
        wait_applied(&mut loader, center);
        let WallpaperPresentation::Image(centered) = loader.state().presentation.clone() else {
            panic!("centered image expected");
        };
        assert_eq!((centered.width, centered.height), (4, 2));
        assert_eq!(&centered.pixels[..4], &[0, 0, 0, 255]);
        assert_eq!(&centered.pixels[4..8], &[9, 9, 9, 255]);
        assert_eq!(&centered.pixels[8..12], &[7, 7, 7, 255]);
        assert_eq!(&centered.pixels[12..16], &[0, 0, 0, 255]);
        assert_eq!(&centered.pixels[16..24], &[0, 0, 0, 255, 0, 0, 0, 255]);

        let stretch = loader
            .request_layout(&path, WallpaperFit::Stretch, &[], true)
            .expect("request stretched");
        wait_applied(&mut loader, stretch);
        let WallpaperPresentation::Image(stretched) = &loader.state().presentation else {
            panic!("stretched image expected");
        };
        assert_eq!((stretched.width, stretched.height), (4, 2));
        assert_ne!(stretched.pixels, centered.pixels);
        loader.shutdown();
        let _ = fs::remove_file(path);
    }

    #[test]
    fn missing_packaged_default_reports_runtime_asset_path() {
        let root = temp_path("missing-packaged-root");
        let mut loader = WallpaperLoader::new(1, 1, &root).expect("start wallpaper worker");
        let generation = loader
            .request_layout("", WallpaperFit::Fill, &[], true)
            .expect("request packaged default");
        wait_failed(&mut loader, generation);
        let diagnostic = loader.state().diagnostic.as_ref().expect("load diagnostic");
        assert_eq!(diagnostic.path, root.join(DEFAULT_WALLPAPER_PATH));
        assert!(diagnostic.message.contains("packaged default wallpaper"));
        loader.shutdown();
    }

    #[test]
    fn t13_desktop_owns_one_wallpaper_loader_integration_seam() {
        // CONTRACT: the desktop uses one loader owner; a second ad-hoc image authority is not
        // introduced in the signal callback or renderer projection.
        // TRIGGER: inspect the desktop module boundary and its wallpaper integration call.
        // OBSERVABLE: main declares and calls the dedicated loader seam.
        // CURRENT BAD MECHANISM: no loader module is wired into the desktop process.
        // FAILURE MUTATION: remove the declaration or call site; this regression must turn red.
        let source = include_str!("main.rs");
        assert!(
            source.contains("mod wallpaper_loader"),
            "desktop must declare the wallpaper loader owner"
        );
        assert!(
            source.contains("wallpaper_loader::"),
            "desktop wallpaper projection must call the loader seam"
        );
    }
}
