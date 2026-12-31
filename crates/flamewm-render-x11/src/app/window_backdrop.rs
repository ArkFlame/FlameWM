//! Window-level pseudo-transparency: what lies behind a whole Normal window.
//!
//! There is no compositor, and the root is never read back: a root read holds other windows as
//! they were at that instant (they move, close or are still unpainted), and baking them in left
//! permanent ghosts and black marks behind the window.
//!
//! When the WM redirects its frames, the backdrop is live: the desktop and the frames stacked
//! below this window, composed on the server from their own pixmaps (see `live_backdrop`) and
//! refreshed when they change, at most every `LIVE_INTERVAL`. Otherwise the window blends over the
//! desktop layer, the blurred wallpaper canvas shared through `backdrop::wallpaper_canvas` (about
//! half a megabyte at 1080p, cached on disk across processes), and a move only crops it.

use super::X11App;
use super::live_backdrop::{LIVE_INTERVAL, LiveFrame, LiveScene};
use crate::backdrop::{BlurredCanvas, CropScratch, WindowBackdrop, recapture_due};
use crate::xlib::*;
use crate::xlib_ext::XTranslateCoordinates;
use flamewm_render_core::{RuntimeDocument, WindowBackdropRequest};

/// An output rect in root coordinates (`x, y, width, height`).
type OutputRect = (i32, i32, u32, u32);

/// Window geometry a ConfigureNotify reports: `(x, y, width, height, above_sibling)`. The backdrop
/// snapshot is cropped from the root at this origin and stacking position, so any change to it
/// must refresh the snapshot.
pub(crate) type ConfigureKey = (i32, i32, u32, u32, u64);

/// Whether a ConfigureNotify must mark the window backdrop stale. Only a different key does:
/// a drag step that leaves origin, size and stacking alone cannot change the cropped snapshot.
pub(crate) fn configure_requires_refresh(prev: Option<ConfigureKey>, new: ConfigureKey) -> bool {
    prev != Some(new)
}

/// Per-window state: the spec, the desktop canvas and the uploaded snapshot.
#[derive(Debug)]
pub(crate) struct WindowBackdropState {
    pub(crate) spec: WindowBackdrop,
    /// Blurred desktop layer under the whole root, built (or loaded) once per root size and
    /// wallpaper output layout.
    canvas: Option<(Vec<OutputRect>, BlurredCanvas)>,
    /// Bumped whenever `canvas` is rebuilt; a snapshot cropped from an older canvas is not reused.
    canvas_epoch: u64,
    /// The window moved or resized since the snapshot was cropped.
    pub(crate) stale: bool,
    /// Geometry from the last ConfigureNotify that marked this backdrop stale; `None` until the
    /// first one, so the first configure always refreshes.
    pub(crate) last_configure: Option<ConfigureKey>,
    /// Last cropped snapshot and the root origin it was cropped at. A resized window mirror-extends
    /// it into the grown area until the settled crop replaces it.
    pub(crate) captured: Option<CapturedSnapshot>,
    /// Mirror-extended fill of `captured` for the last (size, origin); reused while it matches.
    pub(crate) mirror: Option<MirrorFill>,
    /// Bumped exactly when the window backdrop pixels change. A backbuffer painted at generation
    /// `g` holds this backdrop only while the generation is still `g`.
    pub(crate) generation: u64,
    /// Live backdrop of the windows behind; `None` until tried, `Some(None)` when unavailable.
    live: Option<Option<LiveScene>>,
    /// When the last non-live recapture ran; a moving window recaptures at most every
    /// [`MOVE_BACKDROP_INTERVAL`].
    last_capture: Option<std::time::Instant>,
    /// Spare word buffer: the displaced snapshot's allocation, reused by the next full crop.
    scratch: Vec<u32>,
    /// Strip buffers of the last moved crop. Kept between moves so a drag reuses their allocations,
    /// and freed once the drag settles (see [`MOVE_BUFFER_SETTLE`]).
    moved: Vec<MovedStrip>,
    /// Taps and line buffers for the moved crops, so a drag step crops without allocating.
    crop_scratch: CropScratch,
}

/// Non-live recaptures run at most this often while the window moves (the live path keeps
/// [`LIVE_INTERVAL`]). Motion that stops leaves a pending deadline, which recaptures the final
/// position.
const MOVE_BACKDROP_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

/// How long a drag's strip buffers outlive its last recapture. Drag steps land at least every
/// [`MOVE_BACKDROP_INTERVAL`] while the window moves, so a pause this long means the drag is over.
const MOVE_BUFFER_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// A strip a moved crop exposed: its `(x, y, width, height)` in window pixels and its words.
pub(crate) type MovedStrip = ((u32, u32, u32, u32), Vec<u32>);

/// When the next recapture at `interval` after `last` is due, if it is still ahead of `now`.
pub(crate) fn cadence_due(
    last: Option<std::time::Instant>,
    interval: std::time::Duration,
    now: std::time::Instant,
) -> Option<std::time::Instant> {
    last.map(|at| at + interval).filter(|due| *due > now)
}

/// Cropped ARGB snapshot as uploaded, with the root position of its top-left pixel.
#[derive(Debug)]
pub(crate) struct CapturedSnapshot {
    pub(crate) words: Vec<u32>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) root: (i32, i32),
    /// The canvas epoch the words were cropped from; `None` for a live composition.
    pub(crate) canvas_epoch: Option<u64>,
}

/// Scene size and snapshot origin (snapshot root position minus the window's root position)
/// that a mirrored fill was computed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MirrorKey {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) origin: (i64, i64),
}

/// Cached mirrored fill: the pixmap holds `mirror_extend_argb` of the snapshot.
///
/// `capacity` is the pixmap's pixel size and never shrinks, so a resize grows only the strips it
/// added instead of reallocating and re-uploading the whole window per frame. `filled` is the
/// top-left area already written for this origin; every pixel in it stays correct regardless of
/// the key, because the mirror of a pixel depends on its own coordinates and the origin only. A
/// shrink refills the key area and resets `filled`, so coverage is always one rectangle.
#[derive(Debug)]
pub(crate) struct MirrorFill {
    pub(crate) key: MirrorKey,
    pub(crate) capacity: (u32, u32),
    pub(crate) filled: (u32, u32),
    pub(crate) pixmap: Pixmap,
}

/// Pixmap size chosen for `size`: the window plus a quarter, so a drag that grows the window
/// reallocates a handful of times instead of on every frame.
#[must_use]
pub(crate) fn mirror_capacity(size: (u32, u32)) -> (u32, u32) {
    let grow = |v: u32| v.saturating_add((v / 4).max(64));
    (grow(size.0), grow(size.1))
}

/// The exposed rects [`shift_patches`] returns, held inline: a move step allocates nothing for them.
/// Derefs to the live rects, so callers index and iterate it like a slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShiftPatches {
    rects: [(u32, u32, u32, u32); 2],
    len: usize,
}

impl ShiftPatches {
    fn push(&mut self, rect: (u32, u32, u32, u32)) {
        self.rects[self.len] = rect;
        self.len += 1;
    }
}

impl std::ops::Deref for ShiftPatches {
    type Target = [(u32, u32, u32, u32)];

    fn deref(&self) -> &Self::Target {
        &self.rects[..self.len]
    }
}

/// Pixmap regions that a crop moved from `old_root` to `new_root` does not already hold, as
/// `(x, y, width, height)` in window pixels. `None` when the shift covers the whole window (or
/// none of it), where a full upload is simpler.
#[must_use]
pub(crate) fn shift_patches(
    old_root: (i32, i32),
    new_root: (i32, i32),
    size: (u32, u32),
) -> Option<ShiftPatches> {
    let (w, h) = (i64::from(size.0), i64::from(size.1));
    let dx = i64::from(new_root.0) - i64::from(old_root.0);
    let dy = i64::from(new_root.1) - i64::from(old_root.1);
    if (dx, dy) == (0, 0) || dx.abs() >= w || dy.abs() >= h {
        return None;
    }
    // The new pixel at `(x, y)` is the old pixel at `(x + dx, y + dy)`, so a move right or down
    // exposes the right or bottom edge, and a move left or up exposes the left or top edge.
    // At most one rect per axis, so two slots always suffice.
    let mut patches = ShiftPatches {
        rects: [(0, 0, 0, 0); 2],
        len: 0,
    };
    if dx > 0 {
        patches.push(((w - dx) as u32, 0, dx as u32, size.1));
    } else if dx < 0 {
        patches.push((0, 0, (-dx) as u32, size.1));
    }
    if dy > 0 {
        patches.push((0, (h - dy) as u32, size.0, dy as u32));
    } else if dy < 0 {
        patches.push((0, 0, size.0, (-dy) as u32));
    }
    Some(patches)
}

/// Moves the overlap of a `size` snapshot in place by `delta` (new root minus old root): the new
/// pixel at `(x, y)` becomes the old pixel at `(x + dx, y + dy)`, as a crop at the new root reads
/// the canvas. Pixels without an old source keep their values; the caller pastes the exposed
/// strips over them (see [`shift_patches`]).
pub(crate) fn shift_words_in_place(words: &mut [u32], size: (u32, u32), delta: (i64, i64)) {
    let (w, h) = (i64::from(size.0), i64::from(size.1));
    let (dx, dy) = delta;
    if words.len() != size.0 as usize * size.1 as usize || dx.abs() >= w || dy.abs() >= h {
        return;
    }
    let stride = size.0 as usize;
    // Destination columns and rows whose old source lies inside the snapshot.
    let (x0, x1) = ((-dx).max(0), (w - dx).min(w));
    let (y0, y1) = ((-dy).max(0), (h - dy).min(h));
    let mut copy_row = |y: i64| {
        let dst = y as usize * stride + x0 as usize;
        let src = (y + dy) as usize * stride + (x0 + dx) as usize;
        words.copy_within(src..src + (x1 - x0) as usize, dst);
    };
    // A row reads its source from `dy` rows ahead, so walk toward that side: no source row is
    // overwritten before it is read.
    if dy > 0 {
        (y0..y1).for_each(&mut copy_row);
    } else {
        (y0..y1).rev().for_each(&mut copy_row);
    }
}

/// Writes `pixels`, a block of `rect` = `(x, y, width, height)`, into a `stride`-wide snapshot.
pub(crate) fn paste_words(
    dst: &mut [u32],
    stride: u32,
    rect: (u32, u32, u32, u32),
    pixels: &[u32],
) {
    let (x, y, w, h) = rect;
    let (stride, w) = (stride as usize, w as usize);
    for (row, words) in pixels.chunks_exact(w).take(h as usize).enumerate() {
        let start = (y as usize + row) * stride + x as usize;
        dst[start..start + w].copy_from_slice(words);
    }
}

/// Writes the strips a retained snapshot must be patched with, cropped straight from `canvas`, into
/// `strips`, and returns how many of its entries are live (the first `n`). Entries past `n` keep
/// their buffers for the next move, so a warm move allocates nothing. `None` when the snapshot
/// cannot be shifted (other size, a jump of a whole window, or no move): the caller then crops the
/// whole window.
pub(crate) fn moved_strips(
    canvas: &BlurredCanvas,
    old: &CapturedSnapshot,
    new_root: (i32, i32),
    size: (u32, u32),
    strips: &mut Vec<MovedStrip>,
    crop: &mut CropScratch,
) -> Option<usize> {
    if (old.width, old.height) != size || old.words.len() != size.0 as usize * size.1 as usize {
        return None;
    }
    let patches = shift_patches(old.root, new_root, size)?;
    for (index, rect) in patches.iter().copied().enumerate() {
        let (x, y, w, h) = rect;
        let origin = (
            new_root.0.saturating_add(x as i32),
            new_root.1.saturating_add(y as i32),
        );
        if index == strips.len() {
            strips.push((rect, Vec::new()));
        }
        let strip = &mut strips[index];
        strip.0 = rect;
        canvas.crop_into_with(origin, (w, h), &mut strip.1, crop);
    }
    Some(patches.len())
}

/// Copies one `(x, y, width, height)` sub-rect of `width`-wide words.
pub(crate) fn crop_words(src: &[u32], src_width: u32, rect: (u32, u32, u32, u32)) -> Vec<u32> {
    let (x, y, w, h) = rect;
    let mut out = Vec::with_capacity(w as usize * h as usize);
    for row in 0..h {
        let start = (y + row) as usize * src_width as usize + x as usize;
        out.extend_from_slice(&src[start..start + w as usize]);
    }
    out
}

/// What a requested backdrop change does to the installed one. `None` means the installed backdrop
/// already matches (or stays absent); `Some(next)` replaces it with `next`. Opaque requests are
/// dropped, as `UiDocument::with_window_backdrop` does at creation.
pub(crate) fn backdrop_replacement(
    installed: Option<&WindowBackdrop>,
    requested: Option<WindowBackdrop>,
) -> Option<Option<WindowBackdrop>> {
    let requested = requested.filter(WindowBackdrop::is_translucent);
    (installed != requested.as_ref()).then_some(requested)
}

/// Whether a composed snapshot repeats the retained one: same root position, size and pixels.
/// Only then may the upload be skipped; the generation stays put, so a region paint can reuse the
/// backbuffer.
pub(crate) fn snapshot_unchanged(
    old: &CapturedSnapshot,
    words: &[u32],
    size: (u32, u32),
    root: (i32, i32),
) -> bool {
    old.root == root && (old.width, old.height) == size && old.words == words
}

/// Bounding box `(x, y, width, height)` of the words that differ between two `size` snapshots, or
/// `None` when they are equal. Malformed input reports the whole window, so it is never skipped.
#[must_use]
pub(crate) fn changed_rect(
    old: &[u32],
    new: &[u32],
    size: (u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let stride = size.0 as usize;
    if stride == 0 {
        return None;
    }
    if old.len() != new.len() || new.len() != stride * size.1 as usize {
        return Some((0, 0, size.0, size.1));
    }
    // (min x, min y, max x, max y) over the rows that differ.
    let mut bounds: Option<(usize, usize, usize, usize)> = None;
    let rows = old
        .chunks_exact(stride)
        .zip(new.chunks_exact(stride))
        .enumerate();
    for (row, (before, after)) in rows {
        let Some(first) = before.iter().zip(after).position(|(p, q)| p != q) else {
            continue;
        };
        let last = before
            .iter()
            .zip(after)
            .rposition(|(p, q)| p != q)
            .unwrap_or(first);
        bounds = Some(match bounds {
            Some((x0, y0, x1, _)) => (x0.min(first), y0, x1.max(last), row),
            None => (first, row, last, row),
        });
    }
    bounds.map(|(x0, y0, x1, y1)| {
        (
            x0 as u32,
            y0 as u32,
            (x1 - x0 + 1) as u32,
            (y1 - y0 + 1) as u32,
        )
    })
}

/// Source origin, destination origin and extent of the pixels a `delta` move keeps: the pixel at
/// `dst` takes the old pixel at `dst + delta`, as [`shift_words_in_place`] does. `None` when the
/// move keeps nothing.
#[allow(clippy::type_complexity)]
pub(crate) fn overlap_copy(
    size: (u32, u32),
    delta: (i64, i64),
) -> Option<((u32, u32), (u32, u32), (u32, u32))> {
    let (w, h) = (i64::from(size.0), i64::from(size.1));
    let (dx, dy) = delta;
    if dx.abs() >= w || dy.abs() >= h {
        return None;
    }
    let src = (dx.max(0) as u32, dy.max(0) as u32);
    let dst = ((-dx).max(0) as u32, (-dy).max(0) as u32);
    let extent = ((w - dx.abs()) as u32, (h - dy.abs()) as u32);
    Some((src, dst, extent))
}

/// Loop wake-up for a recapture deferred behind queued events: due at once (the loop drains the
/// queue, then recaptures), or sooner if an earlier wake-up is already pending.
pub(crate) fn deferred_recapture_deadline(
    pending: Option<std::time::Instant>,
    now: std::time::Instant,
) -> Option<std::time::Instant> {
    Some(pending.map_or(now, |at| at.min(now)))
}

impl WindowBackdropState {
    pub(crate) fn new(spec: WindowBackdrop) -> Self {
        Self {
            spec,
            canvas: None,
            canvas_epoch: 0,
            stale: true,
            last_configure: None,
            captured: None,
            mirror: None,
            generation: 0,
            live: None,
            last_capture: None,
            scratch: Vec::new(),
            moved: Vec::new(),
            crop_scratch: CropScratch::default(),
        }
    }

    /// Frees the strip buffers and crop taps kept for the last moved crop.
    fn release_move_buffers(&mut self) {
        self.moved = Vec::new();
        self.crop_scratch = CropScratch::default();
    }

    /// When the next recapture may run, if it is not due yet: a live refresh paces by
    /// [`LIVE_INTERVAL`], a non-live recapture by [`MOVE_BACKDROP_INTERVAL`].
    pub(crate) fn recapture_due(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        let live_at = self
            .live
            .as_ref()
            .and_then(|live| live.as_ref()?.last_refresh);
        match live_at {
            Some(at) => cadence_due(Some(at), LIVE_INTERVAL, now),
            None => cadence_due(self.last_capture, MOVE_BACKDROP_INTERVAL, now),
        }
    }
}

impl X11App {
    /// A backdrop captured before mapping may have had no position in the
    /// root stack. Recompose once the window is actually visible.
    pub(crate) fn mapped_window_backdrop(&mut self) {
        let Some(state) = self.window_backdrop.as_mut() else {
            return;
        };
        if let Some(Some(scene)) = state.live.as_ref() {
            scene.invalidate_stack();
        }
        self.request_window_backdrop_refresh();
    }

    /// Applies a backdrop the UI requested after window creation (see `RuntimeDocument::request_window_backdrop`).
    /// A different spec drops the snapshot, canvas and live scene, then repaints once; the next paint
    /// recaptures before the scene is cleared. An equal spec changes nothing and repaints nothing.
    pub(crate) fn apply_window_backdrop_request(&mut self, document: &mut RuntimeDocument) {
        let Some(requested) = document.take_window_backdrop() else {
            return;
        };
        let installed = self.window_backdrop.as_ref().map(|state| &state.spec);
        let requested = match requested {
            WindowBackdropRequest::Remove => None,
            WindowBackdropRequest::Install(spec) => Some(spec),
        };
        let requested = requested.filter(WindowBackdrop::is_translucent);
        let material = requested.as_ref().and_then(|spec| {
            super::window_material::material_words(spec.opacity_percent, spec.blur_percent)
        });
        // SAFETY: request dispatch runs on the app's live display thread.
        unsafe {
            super::window_material::publish_window_material(
                self.display,
                self.window,
                &mut self.published_window_material,
                material,
            );
        }
        let Some(next) = backdrop_replacement(installed, requested) else {
            return;
        };
        self.clear_window_backdrop();
        match (self.window_backdrop.as_mut(), next) {
            (Some(state), Some(spec)) => {
                state.spec = spec;
                state.canvas = None;
                state.stale = true;
            }
            (None, Some(spec)) => {
                self.window_backdrop = Some(WindowBackdropState::new(spec));
            }
            (_, None) => self.window_backdrop = None,
        }
        self.mark_full();
    }

    /// The window moved or resized: the snapshot is recropped on the next paint.
    ///
    /// The generation is not bumped here: a recapture that lands the same pixels at the same size
    /// and root leaves the installed backdrop valid, so a retained backbuffer may still be reused.
    /// `capture_window_backdrop` bumps it exactly when the cropped pixels change.
    pub(crate) fn mark_window_backdrop_stale(&mut self) {
        if let Some(state) = self.window_backdrop.as_mut() {
            state.stale = true;
        }
    }

    /// Recrops the window snapshot for this paint when the window moved or resized. Failure is
    /// nonfatal: the slot is cleared and translucent fills show as straight colour.
    ///
    /// # Safety
    ///
    /// Must run on the app's display thread, before the scene is cleared for a paint.
    pub(crate) unsafe fn refresh_window_backdrop(&mut self) {
        if self.compositor_backdrop || super::live_backdrop::live_backdrop_paused() {
            return;
        }
        if !self
            .window_backdrop
            .as_ref()
            .is_some_and(|state| state.stale)
        {
            self.settle_move_buffers();
            return;
        }
        let snapshot_size = self
            .window_backdrop_pixmap
            .as_ref()
            .map(|b| (b.width, b.height));
        let queued = unsafe { XEventsQueued(self.display, crate::xlib::QUEUED_AFTER_READING) } > 0;
        if !recapture_due(snapshot_size, (self.width, self.height), queued) {
            // Events are queued behind a resize. Nothing else wakes the loop once they drain, so
            // the stale snapshot would stay until an unrelated event repaints the window.
            let now = std::time::Instant::now();
            self.backdrop_deadline = deferred_recapture_deadline(self.backdrop_deadline, now);
            return;
        }
        let now = std::time::Instant::now();
        if let Some(due) = self
            .window_backdrop
            .as_ref()
            .and_then(|state| state.recapture_due(now))
        {
            // A recapture ran moments ago: keep the current backdrop and wake when it is due. The
            // wake-up is the trailing recapture that lands the final position once motion stops.
            self.backdrop_deadline = Some(self.backdrop_deadline.map_or(due, |at| at.min(due)));
            return;
        }
        if let Some(state) = self.window_backdrop.as_mut() {
            state.stale = false;
            state.last_capture = Some(now);
        }
        // The recapture the deadline was armed for is running now: drop the wake, or the loop
        // would sleep until it and then find nothing left to do. A capture that paints nothing
        // unchanged leaves no deadline behind either.
        self.backdrop_deadline = None;
        if let Err(error) = unsafe { self.capture_window_backdrop() } {
            eprintln!("FLAMEWM_WINDOW_BACKDROP degraded reason={error}");
            self.clear_window_backdrop();
        }
        // This capture may have been the last drag step: arm the settle wake now, since nothing
        // else calls back once the window stops.
        self.settle_move_buffers();
    }

    /// Frees a finished drag's strip buffers. A drag keeps them for its next step, so they go once
    /// no recapture has run for [`MOVE_BUFFER_SETTLE`]. Until then the deadline wakes the loop,
    /// which runs this again through `refresh_window_backdrop`.
    fn settle_move_buffers(&mut self) {
        let Some(state) = self.window_backdrop.as_mut() else {
            return;
        };
        if state.moved.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        match cadence_due(state.last_capture, MOVE_BUFFER_SETTLE, now) {
            Some(due) => {
                self.backdrop_deadline = Some(self.backdrop_deadline.map_or(due, |at| at.min(due)));
            }
            None => state.release_move_buffers(),
        }
    }

    /// Root (screen) size in device pixels.
    unsafe fn root_size(&self) -> (u32, u32) {
        crate::app::display_extent(self.display, self.screen)
    }

    /// Crops the desktop canvas under the window's rect and uploads it as the window snapshot.
    unsafe fn capture_window_backdrop(&mut self) -> Result<(), String> {
        if self.compositor_backdrop {
            return Ok(());
        }
        let _capture_span = flamewm_profiler::start("render.backdrop.capture");
        let root_span = flamewm_profiler::start("render.backdrop.root_origin");
        let root = unsafe { self.root_size() };
        let root_window = unsafe { XRootWindow(self.display, self.screen) };
        let pending = unsafe { XEventsQueued(self.display, crate::xlib::QUEUED_AFTER_READING) } > 0;
        let (rx, ry) = match super::render::root_origin_reuse(self.root_origin, pending) {
            Some(origin) => origin,
            None => {
                let (mut x, mut y, mut child) = (0, 0, 0);
                unsafe {
                    XTranslateCoordinates(
                        self.display,
                        self.window,
                        root_window,
                        0,
                        0,
                        &mut x,
                        &mut y,
                        &mut child,
                    );
                }
                self.root_origin = Some((x, y));
                (x, y)
            }
        };
        drop(root_span);
        let (width, height) = (self.width, self.height);
        let live = unsafe { self.compose_live_backdrop((rx, ry, width, height)) };
        let (words, canvas_epoch) = match live {
            // What lies behind the window is unchanged since the snapshot on it was uploaded.
            Some(LiveFrame::Unchanged) => return Ok(()),
            Some(LiveFrame::Pixels(words)) => (words, None),
            None => {
                let state = self
                    .window_backdrop
                    .as_mut()
                    .ok_or("window backdrop: no spec")?;
                // SAFETY: the window's display is live.
                let outputs_span = flamewm_profiler::start("render.backdrop.outputs");
                let outputs = unsafe { crate::backdrop::published_wallpaper_outputs(self.display) };
                drop(outputs_span);
                if state
                    .canvas
                    .as_ref()
                    .is_none_or(|(layout, canvas)| canvas.size() != root || *layout != outputs)
                {
                    let _compose_span = flamewm_profiler::start("render.backdrop.compose");
                    let canvas = crate::backdrop::wallpaper_canvas(&state.spec, root, &outputs)?;
                    state.canvas = Some((outputs, canvas));
                    state.canvas_epoch = state.canvas_epoch.wrapping_add(1);
                }
                let pixmap_fits = self
                    .window_backdrop_pixmap
                    .as_ref()
                    .is_some_and(|pixmap| (pixmap.width, pixmap.height) == (width, height));
                let state = self
                    .window_backdrop
                    .as_mut()
                    .ok_or("window backdrop: no spec")?;
                // Same root, size and canvas: the uploaded crop is still the desktop under the window.
                let epoch = state.canvas_epoch;
                if pixmap_fits
                    && state.captured.as_ref().is_some_and(|old| {
                        old.root == (rx, ry)
                            && (old.width, old.height) == (width, height)
                            && old.canvas_epoch == Some(epoch)
                    })
                {
                    return Ok(());
                }
                let (_, canvas) = state.canvas.as_ref().ok_or("window backdrop: no canvas")?;
                let _crop_span = flamewm_profiler::start("render.backdrop.crop");
                // A moved window shows the same canvas shifted: crop only the exposed strips and
                // shift the retained words in place.
                let moved = state
                    .captured
                    .as_ref()
                    .filter(|old| {
                        pixmap_fits
                            && old.canvas_epoch == Some(epoch)
                            && (old.width, old.height) == (width, height)
                    })
                    .and_then(|old| {
                        moved_strips(
                            canvas,
                            old,
                            (rx, ry),
                            (width, height),
                            &mut state.moved,
                            &mut state.crop_scratch,
                        )
                    });
                if let Some(count) = moved {
                    // The strip buffers leave the state so `self` can be borrowed for the patch, then
                    // return to it with their allocations.
                    let strips = std::mem::take(&mut state.moved);
                    // SAFETY: forwarded from this function's own contract.
                    let result = unsafe {
                        self.patch_moved_window_backdrop(&strips[..count], (rx, ry), epoch)
                    };
                    if let Some(state) = self.window_backdrop.as_mut() {
                        state.moved = strips;
                    }
                    return result;
                }
                // Full crop into the scratch buffer, which keeps the last snapshot's allocation.
                let mut words = std::mem::take(&mut state.scratch);
                canvas.crop_into((rx, ry), (width, height), &mut words);
                (words, Some(epoch))
            }
        };
        if words.len() != width as usize * height as usize {
            return Err("window backdrop: snapshot size mismatch".to_string());
        }
        // Identical pixels at the same root and size: the uploaded snapshot already holds them. A
        // canvas crop is keyed by (root, epoch, size), which the early return above has already
        // compared, so only a live composition needs the pixel compare.
        let unchanged = canvas_epoch.is_none()
            && self
                .window_backdrop_pixmap
                .as_ref()
                .is_some_and(|old| (old.width, old.height) == (width, height))
            && self
                .window_backdrop
                .as_ref()
                .and_then(|state| state.captured.as_ref())
                .is_some_and(|old| snapshot_unchanged(old, &words, (width, height), (rx, ry)));
        if unchanged {
            return Ok(());
        }
        self.drop_mirror_fill();
        let upload_span = flamewm_profiler::start("render.backdrop.upload");
        let reuse = self
            .window_backdrop_pixmap
            .as_ref()
            .filter(|old| (old.width, old.height) == (width, height))
            .map(|old| old.pixmap);
        // The retained pixmap always holds `captured.words` (only this file's capture and move paths
        // write it), so a live composition re-uploads just the bounding box of the pixels that
        // changed. A canvas crop keeps the full upload: its canvas epoch already bounds what changed.
        let previous = self
            .window_backdrop
            .as_ref()
            .and_then(|state| state.captured.as_ref())
            .filter(|old| (old.width, old.height) == (width, height));
        let changed = match (canvas_epoch, previous) {
            (None, Some(old)) => changed_rect(&old.words, &words, (width, height)),
            _ => Some((0, 0, width, height)),
        };
        let upload = match (reuse, changed) {
            (Some(_), None) => Ok(None),
            (Some(pixmap), Some((x, y, w, h))) => {
                let block =
                    (w < width || h < height).then(|| crop_words(&words, width, (x, y, w, h)));
                let pixels = block.as_deref().unwrap_or(&words[..]);
                match self.backdrop_argb_visual() {
                    // SAFETY: `pixmap` is the retained snapshot of this size and the region lies inside it.
                    Ok(visual) => unsafe {
                        self.upload_argb32_words_at(
                            pixmap,
                            visual,
                            pixels,
                            w,
                            h,
                            (x as i32, y as i32),
                        )
                    }
                    .map(|()| None),
                    Err(error) => Err(error),
                }
            }
            (None, _) => unsafe { self.upload_argb_pixmap(&words, width, height) }.map(Some),
        };
        drop(upload_span);
        if let Some(state) = self.window_backdrop.as_mut() {
            let changed = state.captured.as_ref().is_none_or(|old| {
                old.canvas_epoch != canvas_epoch
                    || (old.width, old.height) != (width, height)
                    || old.root != (rx, ry)
                    || (canvas_epoch.is_none() && old.words != words)
            });
            if changed {
                state.generation += 1;
            }
            let previous = state.captured.replace(CapturedSnapshot {
                words,
                width,
                height,
                root: (rx, ry),
                canvas_epoch,
            });
            // The displaced snapshot's allocation serves as the next full crop's scratch buffer.
            state.scratch = previous.map(|old| old.words).unwrap_or_default();
        }
        if let Some(pixmap) = upload?
            && let Some(old) =
                self.window_backdrop_pixmap
                    .replace(super::surface_backdrop::SurfaceBackdrop {
                        pixmap,
                        width,
                        height,
                        rgba: None,
                    })
        {
            unsafe { crate::native::xresource::free_pixmap_raw(self.display, old.pixmap) };
        }
        Ok(())
    }

    /// A same-size crop that moved on the canvas: uploads only the `strips` the shift exposed and
    /// shifts the retained snapshot in place, so a drag neither crops nor uploads the whole window.
    ///
    /// `strips` come from [`moved_strips`] for the retained snapshot, which the caller checked
    /// holds the canvas crop of the same size and epoch.
    ///
    /// # Safety
    ///
    /// Must run on the app's display thread, before the scene is cleared for a paint.
    pub(crate) unsafe fn patch_moved_window_backdrop(
        &mut self,
        strips: &[MovedStrip],
        root: (i32, i32),
        epoch: u64,
    ) -> Result<(), String> {
        let (width, height) = (self.width, self.height);
        let pixmap = self
            .window_backdrop_pixmap
            .as_ref()
            .filter(|backdrop| (backdrop.width, backdrop.height) == (width, height))
            .map(|backdrop| backdrop.pixmap)
            .ok_or("window backdrop: no snapshot pixmap")?;
        let visual = self.backdrop_argb_visual()?;
        // The pixmap still holds the snapshot at the old root. Move the overlap on the server, so the
        // strips below are the only pixels that cross to it and the pixmap matches the shifted words.
        let old_root = self
            .window_backdrop
            .as_ref()
            .and_then(|state| state.captured.as_ref())
            .map(|old| old.root);
        if let Some(old_root) = old_root {
            let delta = (
                i64::from(root.0) - i64::from(old_root.0),
                i64::from(root.1) - i64::from(old_root.1),
            );
            if let Some((src, dst, extent)) = overlap_copy((width, height), delta) {
                // SAFETY: the pixmap and the GC live on this display; both rects lie inside the pixmap.
                unsafe {
                    let gc = XCreateGC(self.display, pixmap, 0, std::ptr::null_mut());
                    if !gc.is_null() {
                        XCopyArea(
                            self.display,
                            pixmap,
                            pixmap,
                            gc,
                            src.0 as std::os::raw::c_int,
                            src.1 as std::os::raw::c_int,
                            extent.0,
                            extent.1,
                            dst.0 as std::os::raw::c_int,
                            dst.1 as std::os::raw::c_int,
                        );
                        XFreeGC(self.display, gc);
                    }
                }
            }
        }
        for ((x, y, w, h), pixels) in strips {
            unsafe {
                self.upload_argb32_words_at(
                    pixmap,
                    visual,
                    pixels,
                    *w,
                    *h,
                    (*x as i32, *y as i32),
                )?;
            }
        }
        self.drop_mirror_fill();
        if let Some(state) = self.window_backdrop.as_mut() {
            // The pixels at a moved root position differ, so the backbuffer no longer holds this
            // backdrop.
            state.generation += 1;
            if let Some(captured) = state.captured.as_mut() {
                let delta = (
                    i64::from(root.0) - i64::from(captured.root.0),
                    i64::from(root.1) - i64::from(captured.root.1),
                );
                shift_words_in_place(&mut captured.words, (width, height), delta);
                for ((x, y, w, h), pixels) in strips {
                    paste_words(&mut captured.words, width, (*x, *y, *w, *h), pixels);
                }
                captured.root = root;
                captured.canvas_epoch = Some(epoch);
            }
        }
        Ok(())
    }

    /// What lies behind the window at root `rect`, composed live from the desktop and the frames
    /// below it; `None` keeps the desktop layer (no redirected frames, or no Composite/Damage).
    unsafe fn compose_live_backdrop(&mut self, rect: (i32, i32, u32, u32)) -> Option<LiveFrame> {
        let (display, screen, window) = (self.display, self.screen, self.window);
        let state = self.window_backdrop.as_mut()?;
        let blur_percent = state.spec.blur_percent;
        let live = state
            .live
            .get_or_insert_with(|| {
                // Runs once per window: the extension, atom and root-claim round trips.
                let _setup_span = flamewm_profiler::start("render.backdrop.live_setup");
                unsafe { LiveScene::new(display, screen) }
            })
            .as_mut()?;
        let _span = flamewm_profiler::start("render.backdrop.live");
        unsafe { live.compose(display, screen, window, rect, blur_percent) }
    }

    /// Routes a live-backdrop event (root stacking or geometry, or damage on a frame behind).
    /// Returns whether the event was consumed. A relevant change refreshes the backdrop now, or
    /// once [`LIVE_INTERVAL`] has passed since the last refresh.
    pub(crate) fn note_live_backdrop_event(&mut self, event: &XEvent) -> bool {
        let Some(live) = self
            .window_backdrop
            .as_ref()
            .and_then(|state| state.live.as_ref()?.as_ref())
        else {
            return false;
        };
        let (consumed, relevant) = live.classify(event);
        if relevant {
            self.request_window_backdrop_refresh();
        }
        consumed
    }

    /// The backdrop needs recomputing: repaint now, or when [`LIVE_INTERVAL`] has passed since the
    /// last live refresh. Painting earlier would only redraw the old backdrop.
    pub(crate) fn request_window_backdrop_refresh(&mut self) {
        let Some(state) = self.window_backdrop.as_mut() else {
            return;
        };
        state.stale = true;
        if super::live_backdrop::live_backdrop_paused() {
            // Game mode: no deadline and no repaint; the stale flag holds until exit.
            return;
        }
        let due = state.recapture_due(std::time::Instant::now());
        match due {
            Some(due) => {
                self.backdrop_deadline = Some(self.backdrop_deadline.map_or(due, |at| at.min(due)));
            }
            None => self.mark_full(),
        }
    }

    /// Whether the window snapshot the backbuffer was last painted over is still the current one
    /// (same generation, same size). Only then may a region paint reuse the backbuffer's backdrop.
    pub(crate) fn window_backdrop_unchanged(&self) -> bool {
        self.window_backdrop_pixmap
            .as_ref()
            .is_some_and(|b| (b.width, b.height) == (self.width, self.height))
            && self.window_backdrop_painted.is_some()
            && self.window_backdrop_painted == self.window_backdrop.as_ref().map(|s| s.generation)
    }

    /// Records the generation of the snapshot the backbuffer now holds (called after a paint).
    pub(crate) fn record_window_backdrop_painted(&mut self) {
        self.window_backdrop_painted = self
            .window_backdrop_pixmap
            .as_ref()
            .and(self.window_backdrop.as_ref())
            .map(|state| state.generation);
    }

    /// Frees the window snapshot, if any. Translucent fills then show as straight colour.
    pub(crate) fn clear_window_backdrop(&mut self) {
        if let Some(old) = self.window_backdrop_pixmap.take() {
            unsafe { crate::native::xresource::free_pixmap_raw(self.display, old.pixmap) };
        }
        let display = self.display;
        if let Some(state) = self.window_backdrop.as_mut() {
            state.captured = None;
            state.release_move_buffers();
            state.generation += 1;
            if let Some(Some(mut live)) = state.live.take() {
                // SAFETY: the app's display is live until after Drop releases its resources.
                unsafe { live.release(display) };
            }
        }
        self.drop_mirror_fill();
    }

    /// Retains `fill` as the cached mirror, freeing the pixmap it replaces.
    ///
    /// A grown fill keeps its pixmap, so the replaced entry may hold the same handle; only a
    /// different, dropped pixmap is freed.
    pub(crate) fn store_mirror_fill(&mut self, fill: MirrorFill) {
        let display = self.display;
        let new_pixmap = fill.pixmap;
        match self.window_backdrop.as_mut() {
            Some(state) => {
                if let Some(old) = state.mirror.replace(fill)
                    && old.pixmap != new_pixmap
                {
                    unsafe { crate::native::xresource::free_pixmap_raw(display, old.pixmap) };
                }
            }
            None => {
                unsafe { crate::native::xresource::free_pixmap_raw(display, new_pixmap) };
            }
        }
    }

    /// Frees the cached mirrored fill, if any.
    pub(crate) fn drop_mirror_fill(&mut self) {
        let display = self.display;
        if let Some(old) = self.window_backdrop.as_mut().and_then(|s| s.mirror.take()) {
            unsafe { crate::native::xresource::free_pixmap_raw(display, old.pixmap) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey(value: u32) -> u32 {
        0xff00_0000 | value << 16 | value << 8 | value
    }

    /// Unblurred 4x3 canvas whose grey value is `y * 4 + x`.
    fn grey_canvas() -> BlurredCanvas {
        let pixels = (0..12u8)
            .flat_map(|value| [value, value, value, 0xff])
            .collect();
        BlurredCanvas::new(4, 3, pixels, 0, 0)
    }

    fn snapshot(words: Vec<u32>, root: (i32, i32), epoch: Option<u64>) -> CapturedSnapshot {
        CapturedSnapshot {
            words,
            width: 2,
            height: 2,
            root,
            canvas_epoch: epoch,
        }
    }

    #[test]
    fn repeated_snapshot_is_unchanged_only_for_same_root_size_and_pixels() {
        let kept = snapshot(vec![1, 2, 3, 4], (10, 20), Some(1));
        assert!(snapshot_unchanged(&kept, &[1, 2, 3, 4], (2, 2), (10, 20)));
        assert!(!snapshot_unchanged(&kept, &[1, 2, 3, 5], (2, 2), (10, 20)));
        assert!(!snapshot_unchanged(&kept, &[1, 2, 3, 4], (2, 2), (11, 20)));
        assert!(!snapshot_unchanged(&kept, &[1, 2, 3, 4], (1, 4), (10, 20)));
    }

    #[test]
    fn a_move_recrops_the_same_canvas_at_the_new_origin() {
        let root = grey_canvas();
        assert_eq!(root.crop((0, 0), (2, 2)), [0, 1, 4, 5].map(grey).to_vec());
        assert_eq!(root.crop((1, 1), (2, 2)), [5, 6, 9, 10].map(grey).to_vec());
    }

    #[test]
    fn a_move_patches_only_the_strips_the_shift_exposed() {
        // Moved right and down: the new right column and bottom row are the only unknown pixels.
        assert_eq!(
            shift_patches((0, 0), (2, 3), (10, 8)).map(|p| p.to_vec()),
            Some(vec![(8, 0, 2, 8), (0, 5, 10, 3)])
        );
        // Moved left and up: the new left column and top row.
        assert_eq!(
            shift_patches((5, 5), (3, 2), (10, 8)).map(|p| p.to_vec()),
            Some(vec![(0, 0, 2, 8), (0, 0, 10, 3)])
        );
        // A whole-window jump or no move at all rebuilds.
        assert_eq!(shift_patches((0, 0), (10, 0), (10, 8)), None);
        assert_eq!(shift_patches((4, 4), (4, 4), (10, 8)), None);
    }

    #[test]
    fn a_patched_strip_carries_the_moved_crop_pixels() {
        let new = grey_canvas().crop((1, 0), (3, 2));
        let (x, y, w, h) = shift_patches((0, 0), (1, 0), (3, 2)).expect("overlap")[0];
        assert_eq!((x, y, w, h), (2, 0, 1, 2));
        assert_eq!(crop_words(&new, 3, (x, y, w, h)), [new[2], new[5]]);
        assert_eq!(crop_words(&new, 3, (2, 1, 1, 1)), [new[5]]);
    }

    /// Unblurred canvas whose every pixel is distinct, so any misplaced word shows.
    fn ramp_canvas(width: u32, height: u32) -> BlurredCanvas {
        let pixels = (0..width * height)
            .flat_map(|value| {
                let v = value as u8;
                [v, v, v, 0xff]
            })
            .collect();
        BlurredCanvas::new(width, height, pixels, 0, 0)
    }

    #[test]
    fn a_moved_snapshot_patched_in_place_equals_a_fresh_crop() {
        let canvas = ramp_canvas(9, 7);
        let size = (4, 3);
        let moves = [
            ((0, 0), (1, 0)),
            ((0, 0), (0, 2)),
            ((2, 1), (0, 0)),
            ((3, 3), (1, 5)),
            ((1, 1), (-2, 0)),
            ((0, 0), (-1, -1)),
            ((2, 2), (5, 4)),
        ];
        // One strip buffer set and one crop scratch across every move, as the live state keeps them.
        let mut strips = Vec::new();
        let mut crop = CropScratch::default();
        for (old, new) in moves {
            let mut words = canvas.crop(old, size);
            let retained = CapturedSnapshot {
                words: words.clone(),
                width: size.0,
                height: size.1,
                root: old,
                canvas_epoch: Some(1),
            };
            let count = moved_strips(&canvas, &retained, new, size, &mut strips, &mut crop)
                .expect("an overlap");
            let delta = (
                i64::from(new.0) - i64::from(old.0),
                i64::from(new.1) - i64::from(old.1),
            );
            shift_words_in_place(&mut words, size, delta);
            for (rect, pixels) in &strips[..count] {
                paste_words(&mut words, size.0, *rect, pixels);
            }
            assert_eq!(words, canvas.crop(new, size), "move {old:?} -> {new:?}");
        }
    }

    #[test]
    fn releasing_a_finished_drag_frees_its_strip_buffers() {
        let mut state = WindowBackdropState::new(WindowBackdrop {
            wallpaper: crate::backdrop::DesktopSource::Solid([0x23, 0x26, 0x29]),
            opacity_percent: 80,
            blur_percent: 40,
        });
        state.moved.push(((0, 0, 1, 1), vec![0; 4096]));
        state.release_move_buffers();
        assert!(state.moved.is_empty());
        assert_eq!(state.moved.capacity(), 0, "the allocation is returned");
    }

    #[test]
    fn a_whole_window_jump_has_no_strip_patch() {
        let canvas = ramp_canvas(9, 7);
        let retained = CapturedSnapshot {
            words: canvas.crop((0, 0), (4, 3)),
            width: 4,
            height: 3,
            root: (0, 0),
            canvas_epoch: Some(1),
        };
        let (mut strips, mut crop) = (Vec::new(), CropScratch::default());
        assert!(moved_strips(&canvas, &retained, (4, 0), (4, 3), &mut strips, &mut crop).is_none());
        assert!(moved_strips(&canvas, &retained, (0, 0), (4, 3), &mut strips, &mut crop).is_none());
        assert!(strips.is_empty(), "a rebuild leaves no strips behind");
    }

    #[test]
    fn changed_rect_bounds_only_the_differing_pixels() {
        assert_eq!(changed_rect(&[1, 2, 3, 4], &[1, 2, 3, 4], (2, 2)), None);
        // Row 0 differs at column 1 and row 1 at column 2: the box is columns 1..=2, rows 0..=1.
        assert_eq!(
            changed_rect(&[0; 6], &[0, 9, 0, 0, 0, 8], (3, 2)),
            Some((1, 0, 2, 2))
        );
        assert_eq!(changed_rect(&[0; 4], &[1; 4], (2, 2)), Some((0, 0, 2, 2)));
    }

    #[test]
    fn overlap_copy_keeps_exactly_the_pixels_a_shift_keeps() {
        assert_eq!(
            overlap_copy((10, 8), (2, 3)),
            Some(((2, 3), (0, 0), (8, 5)))
        );
        assert_eq!(
            overlap_copy((10, 8), (-2, -3)),
            Some(((0, 0), (2, 3), (8, 5)))
        );
        assert_eq!(overlap_copy((10, 8), (10, 0)), None);
    }

    #[test]
    fn mirror_capacity_covers_the_window_it_was_chosen_for() {
        for size in [(1, 1), (80, 40), (900, 700), (3840, 2160)] {
            let capacity = mirror_capacity(size);
            assert!(capacity.0 >= size.0 && capacity.1 >= size.1);
        }
    }

    #[test]
    fn crop_replicates_the_root_edge_off_root() {
        let crop = grey_canvas().crop((-1, 1), (3, 2));
        assert_eq!(crop, [4, 4, 5, 8, 8, 9].map(grey).to_vec());
    }
}

#[cfg(test)]
mod deferred_recapture_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_deferred_recapture_wakes_the_loop_at_once_when_nothing_is_pending() {
        let now = Instant::now();
        assert_eq!(deferred_recapture_deadline(None, now), Some(now));
    }

    #[test]
    fn a_deferred_recapture_keeps_an_earlier_pending_wake_up() {
        let now = Instant::now();
        let earlier = now - Duration::from_millis(5);
        assert_eq!(
            deferred_recapture_deadline(Some(earlier), now),
            Some(earlier)
        );
        let later = now + Duration::from_millis(40);
        assert_eq!(deferred_recapture_deadline(Some(later), now), Some(now));
    }
}

#[cfg(test)]
mod cadence_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_recapture_waits_out_its_interval_and_no_longer() {
        let now = Instant::now();
        assert_eq!(cadence_due(None, MOVE_BACKDROP_INTERVAL, now), None);
        let elapsed = now - MOVE_BACKDROP_INTERVAL;
        assert_eq!(
            cadence_due(Some(elapsed), MOVE_BACKDROP_INTERVAL, now),
            None
        );
        assert_eq!(
            cadence_due(Some(now), MOVE_BACKDROP_INTERVAL, now),
            Some(now + Duration::from_millis(16))
        );
    }
}

#[cfg(test)]
mod request_tests {
    use super::*;

    fn spec(opacity_percent: u8, blur_percent: u8) -> WindowBackdrop {
        WindowBackdrop {
            wallpaper: crate::backdrop::DesktopSource::Solid([0x23, 0x26, 0x29]),
            opacity_percent,
            blur_percent,
        }
    }

    #[test]
    fn an_equal_spec_is_not_a_replacement() {
        let installed = spec(80, 40);
        assert_eq!(
            backdrop_replacement(Some(&installed), Some(spec(80, 40))),
            None
        );
    }

    #[test]
    fn an_opaque_request_with_no_backdrop_is_not_a_replacement() {
        assert_eq!(backdrop_replacement(None, None), None);
        assert_eq!(backdrop_replacement(None, Some(spec(100, 40))), None);
    }

    #[test]
    fn a_changed_spec_replaces_once_and_removal_is_explicit() {
        let installed = spec(80, 40);
        let changed = spec(80, 60);
        assert_eq!(
            backdrop_replacement(Some(&installed), Some(changed.clone())),
            Some(Some(changed.clone()))
        );
        assert_eq!(backdrop_replacement(Some(&installed), None), Some(None));
        assert_eq!(
            backdrop_replacement(None, Some(installed.clone())),
            Some(Some(installed))
        );
    }
}
