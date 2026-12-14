//! Checked X11 pixmap gateway + process ledger (J01).
//!
//! Pixmaps routed through [`X11ResourceAllocator`] use dimension validation,
//! a checked `XCreatePixmap` under an error-trap lock + `XSync`, and local plus
//! process-wide accounting. Pure validation/ledger math is unit-testable without X.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use super::super::xlib::{
    Bool, Display, Drawable, Pixmap, XCreatePixmap, XErrorEvent, XFreePixmap, XSetErrorHandler,
    XSync,
};

/// Process-wide ledger snapshot for native pixmap resources.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceLedger {
    pub current_bytes: usize,
    pub peak_bytes: usize,
    pub live_count: usize,
    pub peak_count: usize,
    pub allocs: u64,
    pub frees: u64,
    pub failures: u64,
}

/// Byte size of one `w`x`h` pixmap at `depth` bits: `w*h*ceil(depth/8)`.
/// Saturates (never wraps); `usize::MAX` signals overflow to callers.
pub fn pixmap_byte_estimate(width: u32, height: u32, depth: u32) -> usize {
    let row = ((depth as usize).saturating_add(7)) / 8;
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(row))
        .unwrap_or(usize::MAX)
}

/// Largest pixmap edge the X protocol can address.
pub const MAX_PIXMAP_EDGE: u32 = 32767;
/// A pixmap may cover this many root screens' worth of pixels. A single edge may exceed the root:
/// a frame wider than a small or freshly shrunk screen, or a window partly off screen, is legal.
pub const MAX_PIXMAP_ROOT_AREAS: u64 = 4;

/// Pure dimension gate: `w,h > 0`, each edge within the protocol limit, the area within
/// [`MAX_PIXMAP_ROOT_AREAS`] root screens, bytes checked.
/// Returns the native byte cost on success; never touches X.
pub fn validate_pixmap_dims(
    width: u32,
    height: u32,
    depth: u32,
    root_w: u32,
    root_h: u32,
) -> Result<usize, String> {
    if width == 0 || height == 0 {
        return Err("pixmap dimensions must be nonzero".to_string());
    }
    let root_area = u64::from(root_w.max(1)) * u64::from(root_h.max(1));
    if width > MAX_PIXMAP_EDGE
        || height > MAX_PIXMAP_EDGE
        || u64::from(width) * u64::from(height) > root_area.saturating_mul(MAX_PIXMAP_ROOT_AREAS)
    {
        return Err(format!(
            "pixmap {width}x{height} exceeds root {root_w}x{root_h}"
        ));
    }
    let bytes = pixmap_byte_estimate(width, height, depth);
    if bytes == usize::MAX {
        return Err(format!("pixmap {width}x{height}x{depth} size overflow"));
    }
    Ok(bytes)
}

pub const PIXMAP_GAUGE: &str = "render.x11.pixmap_bytes";
pub const BACKBUFFER_GAUGE: &str = "render.x11.backbuffer_bytes";
pub const IMAGE_GAUGE: &str = "render.x11.image_bytes";

fn set_gauge(label: &'static str, bytes: u64) {
    flamewm_profiler::MemoryGauge::new(label).set(bytes);
}

pub fn refresh_backbuffer_gauge(bytes: u64) {
    set_gauge(BACKBUFFER_GAUGE, bytes);
}

pub fn refresh_image_gauge(bytes: u64) {
    set_gauge(IMAGE_GAUGE, bytes);
}

static TRAP_LOCK: Mutex<()> = Mutex::new(());
static TRAP_FIRED: AtomicBool = AtomicBool::new(false);
static TRAP_ERROR: AtomicU8 = AtomicU8::new(0);
static TRAP_REQUEST: AtomicU8 = AtomicU8::new(0);
static TRAP_RESOURCE: AtomicU64 = AtomicU64::new(0);
static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);
static PROCESS_PIXMAPS: OnceLock<Mutex<ProcessPixmapLedger>> = OnceLock::new();

#[derive(Clone, Copy, Debug)]
struct LivePixmap {
    owner_id: u64,
    bytes: usize,
}

/// Aggregate for pixmaps routed through `X11ResourceAllocator`.
#[derive(Debug, Default)]
struct ProcessPixmapLedger {
    totals: ResourceLedger,
    live: HashMap<(usize, Pixmap), LivePixmap>,
}

impl ProcessPixmapLedger {
    fn register(
        &mut self,
        owner_id: u64,
        display: *mut Display,
        pixmap: Pixmap,
        bytes: usize,
    ) -> bool {
        let key = (display as usize, pixmap);
        if self.live.contains_key(&key) {
            return false;
        }
        self.live.insert(key, LivePixmap { owner_id, bytes });
        self.totals.current_bytes = self.totals.current_bytes.saturating_add(bytes);
        self.totals.peak_bytes = self.totals.peak_bytes.max(self.totals.current_bytes);
        self.totals.live_count = self.totals.live_count.saturating_add(1);
        self.totals.peak_count = self.totals.peak_count.max(self.totals.live_count);
        self.totals.allocs = self.totals.allocs.saturating_add(1);
        true
    }

    fn release(&mut self, owner_id: u64, display: *mut Display, pixmap: Pixmap) -> Option<usize> {
        let key = (display as usize, pixmap);
        if self.live.get(&key)?.owner_id != owner_id {
            return None;
        }
        let bytes = self.live.remove(&key)?.bytes;
        self.totals.current_bytes = self.totals.current_bytes.saturating_sub(bytes);
        self.totals.live_count = self.totals.live_count.saturating_sub(1);
        self.totals.frees = self.totals.frees.saturating_add(1);
        Some(bytes)
    }

    fn note_failure(&mut self) {
        self.totals.failures = self.totals.failures.saturating_add(1);
    }

    /// Drop an entry whose X resource is already gone. The X server never hands
    /// out a live id twice, so a duplicate id on register proves the earlier
    /// holder was freed by a path that bypassed [`Self::release`] (for example
    /// `XCloseDisplay`). Keeping it would let its owner later `XFreePixmap` an
    /// id that now belongs to someone else.
    fn discard_stale(&mut self, display: *mut Display, pixmap: Pixmap) -> Option<LivePixmap> {
        let key = (display as usize, pixmap);
        let stale = self.live.remove(&key)?;
        self.totals.current_bytes = self.totals.current_bytes.saturating_sub(stale.bytes);
        self.totals.live_count = self.totals.live_count.saturating_sub(1);
        Some(stale)
    }
}

fn process_pixmaps() -> &'static Mutex<ProcessPixmapLedger> {
    PROCESS_PIXMAPS.get_or_init(|| Mutex::new(ProcessPixmapLedger::default()))
}

fn update_process_gauge(ledger: &ProcessPixmapLedger) {
    flamewm_profiler::MemoryGauge::new(PIXMAP_GAUGE).set(ledger.totals.current_bytes as u64);
}

fn process_register(owner_id: u64, display: *mut Display, pixmap: Pixmap, bytes: usize) -> bool {
    let mut ledger = process_pixmaps()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let registered = ledger.register(owner_id, display, pixmap, bytes);
    if registered {
        update_process_gauge(&ledger);
    } else if ledger.discard_stale(display, pixmap).is_some() {
        update_process_gauge(&ledger);
    }
    registered
}

fn process_release(owner_id: u64, display: *mut Display, pixmap: Pixmap) -> Option<usize> {
    let mut ledger = process_pixmaps()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let bytes = ledger.release(owner_id, display, pixmap);
    if bytes.is_some() {
        update_process_gauge(&ledger);
    }
    bytes
}

fn process_failure() {
    process_pixmaps()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .note_failure();
}

unsafe extern "C" fn trap_handler(
    _display: *mut Display,
    event: *mut XErrorEvent,
) -> std::os::raw::c_int {
    if let Some(event) = unsafe { event.as_ref() } {
        TRAP_ERROR.store(event.error_code, Ordering::SeqCst);
        TRAP_REQUEST.store(event.request_code, Ordering::SeqCst);
        TRAP_RESOURCE.store(event.resourceid as u64, Ordering::SeqCst);
    }
    TRAP_FIRED.store(true, Ordering::SeqCst);
    0
}

/// Checked pixmap owner: validates, traps X errors synchronously, and keeps
/// the process ledger (current/peak bytes + count, allocs/frees/failures).
#[derive(Debug)]
pub struct X11ResourceAllocator {
    ledger: ResourceLedger,
    owner_id: u64,
}

impl Default for X11ResourceAllocator {
    fn default() -> Self {
        Self::new()
    }
}

impl X11ResourceAllocator {
    pub fn new() -> Self {
        Self {
            ledger: ResourceLedger::default(),
            owner_id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
        }
    }

    #[cfg(test)]
    pub fn ledger(&self) -> ResourceLedger {
        self.ledger
    }

    fn note_alloc(&mut self, bytes: usize) {
        self.ledger.current_bytes = self.ledger.current_bytes.saturating_add(bytes);
        self.ledger.peak_bytes = self.ledger.peak_bytes.max(self.ledger.current_bytes);
        self.ledger.live_count = self.ledger.live_count.saturating_add(1);
        self.ledger.peak_count = self.ledger.peak_count.max(self.ledger.live_count);
        self.ledger.allocs = self.ledger.allocs.saturating_add(1);
    }

    fn note_free(&mut self, bytes: usize) {
        self.ledger.current_bytes = self.ledger.current_bytes.saturating_sub(bytes);
        self.ledger.live_count = self.ledger.live_count.saturating_sub(1);
        self.ledger.frees = self.ledger.frees.saturating_add(1);
    }

    fn note_failure(&mut self) {
        self.ledger.failures = self.ledger.failures.saturating_add(1);
        process_failure();
    }

    /// Test/headless ledger hooks: record an accounted alloc/free without X.
    #[cfg(test)]
    pub fn note_alloc_for_test(&mut self, bytes: usize) {
        self.note_alloc(bytes);
    }

    /// Test/headless ledger hooks: record an accounted free without X.
    #[cfg(test)]
    pub fn note_free_for_test(&mut self, bytes: usize) {
        self.note_free(bytes);
    }

    /// Checked create: validate dims, then `XCreatePixmap` under the
    /// error-trap lock + `XSync`. Trap fire or zero pixmap is an accounted
    /// failure; success records the byte cost in the ledger.
    ///
    /// # Safety
    /// `display`/`drawable` must be live on the calling thread.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn create_pixmap(
        &mut self,
        display: *mut Display,
        drawable: Drawable,
        width: u32,
        height: u32,
        depth: u32,
        root_w: u32,
        root_h: u32,
    ) -> Result<(Pixmap, usize), String> {
        let bytes = match validate_pixmap_dims(width, height, depth, root_w, root_h) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.note_failure();
                return Err(error);
            }
        };
        let _trap = TRAP_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        TRAP_FIRED.store(false, Ordering::SeqCst);
        let previous = unsafe { XSetErrorHandler(Some(trap_handler)) };
        // Drain earlier queued requests first: their async errors would otherwise be
        // reported by this call's XSync and misattributed to this pixmap.
        unsafe { XSync(display, 0 as Bool) };
        TRAP_FIRED.store(false, Ordering::SeqCst);
        TRAP_ERROR.store(0, Ordering::SeqCst);
        TRAP_REQUEST.store(0, Ordering::SeqCst);
        TRAP_RESOURCE.store(0, Ordering::SeqCst);
        // SAFETY: display/drawable are live per the caller contract.
        let pixmap = unsafe { XCreatePixmap(display, drawable, width, height, depth) };
        unsafe { XSync(display, 0 as Bool) };
        unsafe { XSetErrorHandler(previous) };
        if TRAP_FIRED.load(Ordering::SeqCst) || pixmap == 0 {
            self.note_failure();
            return Err(format!(
                "XCreatePixmap failed for {width}x{height}x{depth} pixmap: X11 error={} request={} resource=0x{:x}",
                TRAP_ERROR.load(Ordering::SeqCst),
                TRAP_REQUEST.load(Ordering::SeqCst),
                TRAP_RESOURCE.load(Ordering::SeqCst)
            ));
        }
        if !process_register(self.owner_id, display, pixmap, bytes) {
            // The X server allocated this id, so it is ours to free. The stale
            // ledger entry was already dropped by `process_register`.
            unsafe { free_pixmap_raw(display, pixmap) };
            self.note_failure();
            return Err("XCreatePixmap returned an already tracked resource id".to_owned());
        }
        self.note_alloc(bytes);
        Ok((pixmap, bytes))
    }

    /// Checked free: `XFreePixmap`, then subtract the tracked byte cost.
    ///
    /// # Safety
    /// `display`/`pixmap` must be live on the calling thread.
    pub unsafe fn free_pixmap(&mut self, display: *mut Display, pixmap: Pixmap, _bytes: usize) {
        if pixmap == 0 {
            return;
        }
        let Some(bytes) = process_release(self.owner_id, display, pixmap) else {
            return;
        };
        // SAFETY: display/pixmap are live per the caller contract.
        unsafe { free_pixmap_raw(display, pixmap) };
        self.note_free(bytes);
    }
}

/// Pixmap ids freed since the last drain are queued here so any cache keyed by
/// pixmap XID (XRender source pictures) can drop its entry before the XID can be
/// reused by a later `XCreatePixmap`. Bounded: on overflow the queue collapses
/// into a single "invalidate everything" flag.
pub const PIXMAP_INVALIDATION_CAP: usize = 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PixmapInvalidations {
    ids: Vec<Pixmap>,
    overflowed: bool,
}

impl PixmapInvalidations {
    pub fn push(&mut self, pixmap: Pixmap) {
        if self.overflowed {
            return;
        }
        if self.ids.len() >= PIXMAP_INVALIDATION_CAP {
            self.ids.clear();
            self.overflowed = true;
        } else {
            self.ids.push(pixmap);
        }
    }

    /// Returns `(freed ids, overflowed)` and resets the queue.
    pub fn take(&mut self) -> (Vec<Pixmap>, bool) {
        let overflowed = std::mem::take(&mut self.overflowed);
        (std::mem::take(&mut self.ids), overflowed)
    }
}

thread_local! {
    static PIXMAP_INVALIDATIONS: std::cell::RefCell<PixmapInvalidations> =
        std::cell::RefCell::default();
}

/// Drain the pixmap ids freed since the previous call (see [`PixmapInvalidations`]).
pub fn take_pixmap_invalidations() -> (Vec<Pixmap>, bool) {
    PIXMAP_INVALIDATIONS.with(|queue| queue.borrow_mut().take())
}

/// The single raw pixmap free point for this crate. Every `XFreePixmap` goes
/// through here so the invalidation queue cannot miss a free.
///
/// # Safety
/// `display`/`pixmap` must be live on the calling thread.
pub unsafe fn free_pixmap_raw(display: *mut Display, pixmap: Pixmap) {
    if pixmap == 0 {
        return;
    }
    PIXMAP_INVALIDATIONS.with(|queue| queue.borrow_mut().push(pixmap));
    // SAFETY: display/pixmap are live per the caller contract.
    unsafe { XFreePixmap(display, pixmap) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixmap_invalidations_collapse_on_overflow() {
        let mut queue = PixmapInvalidations::default();
        queue.push(5);
        queue.push(6);
        assert_eq!(queue.take(), (vec![5, 6], false));
        for id in 1..=(PIXMAP_INVALIDATION_CAP as Pixmap + 1) {
            queue.push(id);
        }
        assert_eq!(queue.take(), (Vec::new(), true));
        queue.push(9);
        assert_eq!(queue.take(), (vec![9], false));
    }

    #[test]
    fn rejects_zero_and_oversize_dims() {
        assert!(validate_pixmap_dims(0, 8, 32, 800, 600).is_err());
        assert!(validate_pixmap_dims(8, 0, 32, 800, 600).is_err());
        assert!(validate_pixmap_dims(1601, 1200, 32, 800, 600).is_err());
        assert!(validate_pixmap_dims(32768, 1, 32, 800, 600).is_err());
        assert_eq!(validate_pixmap_dims(2, 3, 32, 800, 600).unwrap(), 24);
        assert_eq!(validate_pixmap_dims(2, 3, 1, 800, 600).unwrap(), 6);
    }

    /// A titlebar wider than a small screen is a legal pixmap; only the area is bounded.
    #[test]
    fn an_edge_wider_than_the_root_is_accepted() {
        assert_eq!(
            validate_pixmap_dims(1920, 31, 32, 931, 486).unwrap(),
            1920 * 31 * 4
        );
        assert!(validate_pixmap_dims(880, 540, 32, 931, 486).is_ok());
    }

    #[test]
    fn checked_bytes_never_wrap() {
        assert_eq!(pixmap_byte_estimate(u32::MAX, u32::MAX, 32), usize::MAX);
        assert!(validate_pixmap_dims(u32::MAX, u32::MAX, 32, u32::MAX, u32::MAX).is_err());
    }

    /// A failed request on an earlier, unsynced call (here a `XDeleteProperty` on a
    /// destroyed window) must not be attributed to a later, valid `XCreatePixmap`.
    /// Needs a live X server (`FLAMEWM_TEST_DISPLAY`); skipped otherwise.
    #[test]
    fn stale_async_error_is_not_attributed_to_later_pixmap() {
        let Some(name) = std::env::var_os("FLAMEWM_TEST_DISPLAY") else {
            return;
        };
        let name = std::ffi::CString::new(name.to_string_lossy().as_bytes()).unwrap();
        let display = unsafe { super::super::super::xlib::XOpenDisplay(name.as_ptr()) };
        assert!(!display.is_null(), "XOpenDisplay failed");
        unsafe {
            let screen = super::super::super::xlib::XDefaultScreen(display);
            let root = super::super::super::xlib::XRootWindow(display, screen);
            let window =
                super::super::super::xlib::XCreateSimpleWindow(display, root, 0, 0, 8, 8, 0, 0, 0);
            super::super::super::xlib::XSync(display, 0);
            super::super::super::xlib::XDestroyWindow(display, window);
            let atom_name = std::ffi::CString::new("FLAMEWM_STALE_ERROR_TEST").unwrap();
            let atom = super::super::super::xlib::XInternAtom(display, atom_name.as_ptr(), 0);
            // Async BadWindow: queued on a destroyed window, not yet synced.
            super::super::super::xlib::XDeleteProperty(display, window, atom);
            let mut alloc = X11ResourceAllocator::new();
            let (root_w, root_h) = (1280, 800);
            let result = alloc.create_pixmap(display, root, 25, 25, 32, root_w, root_h);
            super::super::super::xlib::XCloseDisplay(display);
            assert!(result.is_ok(), "stale error misattributed: {result:?}");
            assert_eq!(alloc.ledger().failures, 0);
        }
    }

    #[test]
    fn ledger_tracks_current_peak_and_failures() {
        let mut alloc = X11ResourceAllocator::new();
        alloc.note_alloc_for_test(100);
        alloc.note_alloc_for_test(50);
        let snap = alloc.ledger();
        assert_eq!(
            snap,
            ResourceLedger {
                current_bytes: 150,
                peak_bytes: 150,
                live_count: 2,
                peak_count: 2,
                allocs: 2,
                frees: 0,
                failures: 0,
            }
        );
        alloc.note_free_for_test(100);
        let snap = alloc.ledger();
        assert_eq!(snap.current_bytes, 50);
        assert_eq!(snap.peak_bytes, 150);
        assert_eq!(snap.live_count, 1);
        assert_eq!((snap.allocs, snap.frees), (2, 1));
        alloc.note_failure();
        assert_eq!(alloc.ledger().failures, 1);
    }

    #[test]
    fn process_ledger_aggregates_multiple_owners_and_releases_only_the_owner() {
        let display = std::ptr::dangling_mut::<Display>();
        let mut ledger = ProcessPixmapLedger::default();
        assert!(ledger.register(10, display, 101, 100));
        assert!(ledger.register(11, display, 102, 50));
        assert_eq!(ledger.totals.current_bytes, 150);
        assert_eq!(ledger.totals.live_count, 2);

        assert_eq!(ledger.release(10, display, 101), Some(100));
        assert_eq!(ledger.totals.current_bytes, 50);
        assert_eq!(ledger.totals.live_count, 1);
        assert_eq!(ledger.release(10, display, 102), None);
        assert_eq!(ledger.totals.current_bytes, 50);
        assert_eq!(ledger.release(11, display, 102), Some(50));
        assert_eq!(ledger.totals.current_bytes, 0);
        assert_eq!((ledger.totals.allocs, ledger.totals.frees), (2, 2));
        assert_eq!(ledger.totals.peak_bytes, 150);
    }

    #[test]
    fn process_ledger_duplicate_release_is_idempotent() {
        let display = 2usize as *mut Display;
        let mut ledger = ProcessPixmapLedger::default();
        assert!(ledger.register(20, display, 201, 64));
        assert_eq!(ledger.release(20, display, 201), Some(64));
        assert_eq!(ledger.release(20, display, 201), None);
        assert_eq!(ledger.totals.current_bytes, 0);
        assert_eq!(ledger.totals.live_count, 0);
        assert_eq!(ledger.totals.frees, 1);
    }

    #[test]
    fn process_ledger_rejects_duplicate_resource_ids_and_counts_failure_only() {
        let display = 3usize as *mut Display;
        let mut ledger = ProcessPixmapLedger::default();
        assert!(ledger.register(30, display, 301, 32));
        assert!(!ledger.register(31, display, 301, 64));
        ledger.note_failure();
        assert_eq!(ledger.totals.current_bytes, 32);
        assert_eq!(ledger.totals.live_count, 1);
        assert_eq!((ledger.totals.allocs, ledger.totals.frees), (1, 0));
        assert_eq!(ledger.totals.failures, 1);
    }
}
