//! Live window backdrop: the desktop and the windows stacked behind a translucent window,
//! composed on the X server.
//!
//! The WM redirects its frames automatically through Composite (they still show on screen as
//! usual) and lists them on the root ([`crate::backdrop::REDIRECTED_FRAMES_PROPERTY`]), so each
//! frame's contents stay valid off screen even where other windows cover it. The root is never
//! read: the backdrop is the published desktop frame plus the redirected frames below this
//! window, scaled down and composited by XRender into a small pixmap. Only that small image is
//! read back, blurred and upscaled, so a refresh moves about 1/16 of the window's pixels.
//!
//! Windows above this one are never part of it, and every frame below is read as it is now, so
//! a window that moves away or closes leaves nothing behind. Refreshes follow root stacking and
//! geometry changes and XDamage on the frames below, at most every [`LIVE_INTERVAL`].

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::os::raw::{c_int, c_long, c_ulong};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::backdrop::{BLUR_DOWNSCALE, BlurredCanvas, blur_in_place_slice, blurred_argb_words};
use crate::ffi::dynamic_library::DynamicLibrary;
use crate::xlib::*;
use crate::xlib_ext::{IS_VIEWABLE, XGetWindowAttributes, XQueryTree, XWindowAttributes};
use crate::xrender_transform::{PICT_STANDARD_RGB_24, XRenderTransformApi};

/// Shortest spacing between two live refreshes while what lies behind keeps changing.
pub(crate) const LIVE_INTERVAL: Duration = Duration::from_millis(50);

/// Game mode pause: set by the shell's game-mode decision while a fullscreen window holds focus.
/// Paused refreshes stay stale without capturing, so the first refresh after exit captures once.
static GAME_MODE_PAUSED: AtomicBool = AtomicBool::new(false);

/// Sets the live-backdrop pause. Called by the shell on game-mode edges.
pub fn set_live_backdrop_paused(paused: bool) {
    GAME_MODE_PAUSED.store(paused, Ordering::Release);
}

/// Whether live refreshes are suspended by game mode.
pub(crate) fn live_backdrop_paused() -> bool {
    GAME_MODE_PAUSED.load(Ordering::Acquire)
}

/// Bounded age of the cached lock property: at most one root read per this window, not per frame.
const LOCK_STATE_TTL: Duration = Duration::from_millis(25);

/// `DamageReportNonEmpty`: one notify per damaged frame until the damage is subtracted.
const DAMAGE_REPORT_NON_EMPTY: c_int = 3;
const SUBSTRUCTURE_NOTIFY_MASK: std::os::raw::c_long = 1 << 19;
const PROPERTY_CHANGE_MASK: std::os::raw::c_long = 1 << 22;
const DESTROY_NOTIFY: c_int = 17;
const UNMAP_NOTIFY: c_int = 18;
const REPARENT_NOTIFY: c_int = 21;
const GRAVITY_NOTIFY: c_int = 24;
const CIRCULATE_NOTIFY: c_int = 26;
const PROPERTY_NOTIFY: c_int = 28;
/// Flat layer used where neither the desktop frame nor a frame covers the window.
const FALLBACK_RGB: (u16, u16, u16) = (0x2323, 0x2626, 0x2929);

/// The fields of `XPropertyEvent` this module needs. `XEvent` has no property variant, but its
/// layout starts with the same prefix (`type`, `serial`, `send_event`, `display`, `window`) used
/// by every X11 event, followed by `atom` here.
#[repr(C)]
#[derive(Clone, Copy)]
struct XPropertyEventFields {
    type_: c_int,
    serial: c_ulong,
    send_event: crate::xlib::Bool,
    display: *mut Display,
    window: Window,
    atom: Atom,
    time: crate::xlib::Time,
    state: c_int,
}

/// The fields of `XDamageNotifyEvent` this module reads: the common prefix, then `drawable`, the
/// damaged frame, and `damage`, the reporting subscription (Xlib's `damage.h` layout; the damaged
/// area is relative to that frame).
#[repr(C)]
#[derive(Clone, Copy)]
struct XDamageNotifyFields {
    type_: c_int,
    serial: c_ulong,
    send_event: crate::xlib::Bool,
    display: *mut Display,
    drawable: c_ulong,
    damage: c_ulong,
}

type NameWindowPixmapFn = unsafe extern "C" fn(*mut Display, Window) -> Pixmap;
type DamageQueryExtensionFn = unsafe extern "C" fn(*mut Display, *mut c_int, *mut c_int) -> Bool;
type DamageCreateFn = unsafe extern "C" fn(*mut Display, Drawable, c_int) -> c_ulong;
type DamageDestroyFn = unsafe extern "C" fn(*mut Display, c_ulong);
type DamageSubtractFn = unsafe extern "C" fn(*mut Display, c_ulong, c_ulong, c_ulong);

/// Composite and Damage entry points. The libraries stay loaded for the process: their close-
/// display hooks must outlive every display they touched.
struct Extensions {
    name_window_pixmap: NameWindowPixmapFn,
    damage_create: DamageCreateFn,
    damage_destroy: DamageDestroyFn,
    damage_subtract: DamageSubtractFn,
    damage_event_base: c_int,
}

impl Extensions {
    /// # Safety
    ///
    /// `display` must be live.
    unsafe fn load(display: *mut Display) -> Result<Self, String> {
        let composite = DynamicLibrary::open(&["libXcomposite.so.1", "libXcomposite.so"])?;
        let damage = DynamicLibrary::open(&["libXdamage.so.1", "libXdamage.so"])?;
        // SAFETY: static NUL-terminated names; the types match the C ABI of each symbol.
        let extensions = unsafe {
            let query: DamageQueryExtensionFn = damage.symbol(b"XDamageQueryExtension\0")?;
            let (mut event_base, mut error_base) = (0, 0);
            if query(display, &mut event_base, &mut error_base) == 0 {
                return Err("XDamage extension not present".to_string());
            }
            Self {
                name_window_pixmap: composite.symbol(b"XCompositeNameWindowPixmap\0")?,
                damage_create: damage.symbol(b"XDamageCreate\0")?,
                damage_destroy: damage.symbol(b"XDamageDestroy\0")?,
                damage_subtract: damage.symbol(b"XDamageSubtract\0")?,
                damage_event_base: event_base,
            }
        };
        std::mem::forget(composite);
        std::mem::forget(damage);
        Ok(extensions)
    }
}

/// A frame's named off-screen pixmap and the picture reading it, valid for one frame size.
struct NamedFrame {
    size: (u32, u32),
    pixmap: Pixmap,
    picture: c_ulong,
}

/// The small render target the scene is composed into.
struct Target {
    size: (u32, u32),
    pixmap: Pixmap,
    picture: c_ulong,
}

/// Outer root rect of a frame behind the window.
type FrameRect = (i32, i32, u32, u32);

/// One frame behind the window this refresh: its outer root rect.
#[derive(Clone, Copy)]
struct Behind {
    window: Window,
    rect: FrameRect,
}

/// Server state reused between refreshes. The mutation happens through the cells so event
/// classification can invalidate entries without an exclusive borrow of the scene.
#[derive(Default)]
struct LiveCache {
    /// WM's redirected-frame list, from the root property. `Rc` lets a refresh hold a borrowed
    /// slice while `frame_rect` mutates the rest of the cache, without copying the window list.
    frames: Option<Rc<[Window]>>,
    frames_dirty: Cell<bool>,
    /// Root children in stacking order, bottom first.
    stack: Option<Rc<[Window]>>,
    stack_dirty: Cell<bool>,
    /// Root rect of a viewable frame; `None` marks a frame that cannot be composited.
    attrs: HashMap<Window, Option<FrameRect>>,
    /// Frames whose cached attributes a root event made stale.
    dirty_windows: RefCell<HashSet<Window>>,
    /// Windows a root event destroyed, unmapped or reparented: their id may be reused, so the
    /// attributes cached under it and the X resources named after it must be released.
    gone_windows: RefCell<HashSet<Window>>,
    /// Damage reported since the last refresh: sampled pixels may have changed.
    damaged: Cell<bool>,
    /// Lock property value and when it was read; a PropertyNotify clears it for a fresh read.
    locked: Cell<Option<(Instant, bool)>>,
    /// Published desktop frame and its atom; a PropertyNotify on the atom or a scene reset clears
    /// the frame.
    desktop_frame: crate::backdrop::DesktopFrameCache,
}

impl LiveCache {
    fn invalidate_frames(&self) {
        self.frames_dirty.set(true);
    }

    fn invalidate_stack(&self) {
        self.stack_dirty.set(true);
    }

    fn invalidate_window(&self, window: Window) {
        self.dirty_windows.borrow_mut().insert(window);
    }

    /// Queues `window` for eviction: it was unmapped, destroyed or reparented, so nothing keyed by
    /// its id may outlive this refresh. Only ids with a cached entry are queued — the damage and
    /// named-pixmap resources are created for frames `frame_rect` cached first — so the queue can
    /// never outgrow the attribute map it drains.
    fn mark_gone(&self, window: Window) {
        if self.attrs.contains_key(&window) {
            self.gone_windows.borrow_mut().insert(window);
        }
    }

    /// Drops the cached attributes and dirty marks of the queued windows and returns them, so the
    /// caller can free the damage and named-pixmap resources keyed by the same id.
    fn take_gone(&mut self) -> Vec<Window> {
        let gone = self.gone_windows.take();
        for window in &gone {
            self.attrs.remove(window);
        }
        self.dirty_windows
            .borrow_mut()
            .retain(|window| !gone.contains(window));
        gone.into_iter().collect()
    }

    fn note_damage(&self) {
        self.damaged.set(true);
    }

    fn invalidate_lock(&self) {
        self.locked.set(None);
    }

    /// Cached lock value while it is younger than `ttl`.
    fn cached_lock(&self, ttl: Duration) -> Option<bool> {
        self.locked
            .get()
            .filter(|(at, _)| at.elapsed() <= ttl)
            .map(|(_, locked)| locked)
    }

    fn invalidated(&self) -> bool {
        self.frames_dirty.get()
            || self.stack_dirty.get()
            || self.damaged.get()
            || !self.dirty_windows.borrow().is_empty()
            || !self.gone_windows.borrow().is_empty()
    }

    fn clear_invalidation(&self) {
        self.frames_dirty.set(false);
        self.stack_dirty.set(false);
        self.damaged.set(false);
        self.dirty_windows.borrow_mut().clear();
    }
}

/// Cached frame list for a refresh, or `None` when a property event made it stale. Only the
/// refcount is touched: the window slice itself is never cloned.
fn cached_frames(cache: &LiveCache) -> Option<Rc<[Window]>> {
    if cache.frames_dirty.get() {
        return None;
    }
    cache.frames.as_ref().map(Rc::clone)
}

/// Cached root stacking order for a refresh; see [`cached_frames`].
fn cached_stack(cache: &LiveCache) -> Option<Rc<[Window]>> {
    if cache.stack_dirty.get() {
        return None;
    }
    cache.stack.as_ref().map(Rc::clone)
}

/// Stores a freshly queried frame list and returns the exact slice `compose` will borrow.
fn store_frames(cache: &mut LiveCache, frames: Vec<Window>) -> Rc<[Window]> {
    let frames: Rc<[Window]> = frames.into();
    cache.frames = Some(Rc::clone(&frames));
    cache.frames_dirty.set(false);
    frames
}

/// Stores the frame list a property read returned. A list equal to the cached one changes nothing,
/// so a WM that rewrites its list unchanged costs one read, not a recomposition. A different list
/// stales the pixels and the root order, and each window that newly joined it gets its cached
/// attributes re-queried, since it may have changed while it was not listed.
fn settle_frames(cache: &mut LiveCache, frames: Vec<Window>) -> Rc<[Window]> {
    let same = cache
        .frames
        .as_ref()
        .filter(|known| known[..] == frames[..])
        .map(Rc::clone);
    if let Some(known) = same {
        cache.frames_dirty.set(false);
        return known;
    }
    let previous = cache.frames.as_deref().unwrap_or(&[]);
    for window in frames.iter().filter(|window| !previous.contains(*window)) {
        cache.invalidate_window(*window);
    }
    cache.note_damage();
    cache.invalidate_stack();
    store_frames(cache, frames)
}

/// Stores a freshly queried stacking order and returns the slice `frames_behind` will borrow.
fn store_stack(cache: &mut LiveCache, stack: Vec<Window>) -> Rc<[Window]> {
    let stack: Rc<[Window]> = stack.into();
    cache.stack = Some(Rc::clone(&stack));
    cache.stack_dirty.set(false);
    stack
}

/// Geometry and blur of the last composed image. Together with an empty invalidation set, an
/// equal key means the composited pixels cannot have changed and no X round trip is needed.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CleanKey {
    rect: FrameRect,
    size: (u32, u32),
    blur_percent: u8,
}

fn no_op_refresh(
    clean: Option<CleanKey>,
    rect: FrameRect,
    size: (u32, u32),
    blur_percent: u8,
    invalidated: bool,
) -> bool {
    !invalidated
        && clean
            == Some(CleanKey {
                rect,
                size,
                blur_percent,
            })
}

/// Live backdrop state of one translucent window.
pub(crate) struct LiveScene {
    api: XRenderTransformApi,
    extensions: Extensions,
    root: Window,
    frames_atom: Atom,
    desktop_atom: Atom,
    lock_atom: Atom,
    /// This window's top-level ancestor (its WM frame); 0 until found.
    own_top: Window,
    target: Option<Target>,
    named: HashMap<Window, NamedFrame>,
    damages: HashMap<Window, c_ulong>,
    /// Picture on the published desktop frame pixmap.
    desktop: Option<(Pixmap, c_ulong)>,
    /// Root rects of the frames composed by the last refresh, to filter root events.
    behind: Vec<Behind>,
    /// Redirected frames listed at the last refresh. Root events of other windows (the move
    /// outline, popups) never change the backdrop and are ignored. The slice is shared with the
    /// cache so a refresh does not copy it.
    frames: Rc<[Window]>,
    /// Root rect the last refresh was composed for.
    rect: (i32, i32, u32, u32),
    pub(crate) last_refresh: Option<Instant>,
    /// Key of the last composed image: hash of the sampled pixels, their size, the root rect and
    /// the blur strength. An equal key means the snapshot already on the window is current.
    last_small: Option<SmallKey>,
    /// Geometry of that composition, paired with [`Self::cache`]'s invalidation set: when no event
    /// made any input stale, the next refresh is a no-op without any X round trip.
    clean: Option<CleanKey>,
    cache: LiveCache,
    /// This scene's claim on the root's event mask, and the display key it was made under.
    root_claim: u64,
    claim_display: usize,
}

/// Identity of one composed live image; see [`LiveScene::last_small`].
type SmallKey = (u64, (u32, u32), (i32, i32, u32, u32), u8);

/// Result of one live composition.
pub(crate) enum LiveFrame {
    /// Same sampled pixels, size and rect as the last composition: the snapshot is current.
    Unchanged,
    /// Blurred ARGB words of the window's size.
    Pixels(Vec<u32>),
}

/// FNV-1a over the sampled pixel bytes, folding 8 bytes per step (the trailing bytes one at a
/// time). The value is only compared within one run, never persisted. Collisions only cost one
/// stale frame.
fn hash_pixels(bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let (chunks, tail) = bytes.as_chunks::<8>();
    let hash = chunks
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, chunk| {
            let word = u64::from_le_bytes(*chunk);
            (hash ^ word).wrapping_mul(PRIME)
        });
    tail.iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(PRIME)
    })
}

/// Clears the composed-image key so the next composition is never skipped.
fn forget_key(last: &mut Option<SmallKey>) {
    *last = None;
}

/// Records `key` as the composed image and reports whether it equalled the previous one, so the
/// blur and upload can be skipped.
fn is_unchanged(last: &mut Option<SmallKey>, key: SmallKey) -> bool {
    if *last == Some(key) {
        return true;
    }
    *last = Some(key);
    false
}

/// Covered-window pixels are composed only while the lock property did not report a lock.
fn covers_allowed(locked: bool) -> bool {
    !locked
}

/// Only an explicit CARDINAL `1` fails closed. An unset property, wrong type or format, or no
/// item keeps the current (unlocked) behavior, so a supervisor that has not published yet cannot
/// hide the backdrop.
fn locked_from_property(ty: Atom, format: c_int, items: c_ulong, first: Option<c_long>) -> bool {
    ty == XA_CARDINAL && format == 32 && items >= 1 && first == Some(1)
}

/// Reads the root's `_FLAMEWM_SESSION_LOCKED` CARDINAL.
///
/// # Safety
///
/// `display` must be live.
unsafe fn read_session_locked(display: *mut Display, root: Window, atom: Atom) -> bool {
    let (mut ty, mut format, mut items, mut after) = (0, 0, 0, 0);
    let mut data: *mut u8 = std::ptr::null_mut();
    // SAFETY: out-pointers reference live locals; Xlib allocates `data`, freed below.
    let status = unsafe {
        crate::xlib_ext::XGetWindowProperty(
            display,
            root,
            atom,
            0,
            1,
            0,
            XA_CARDINAL,
            &mut ty,
            &mut format,
            &mut items,
            &mut after,
            &mut data,
        )
    };
    if status != 0 || data.is_null() {
        return false;
    }
    // SAFETY: format-32 properties come back as C longs; the flag is the first item.
    let first = (items >= 1).then(|| unsafe { *data.cast::<c_long>() });
    let locked = locked_from_property(ty, format, items, first);
    unsafe { XFree(data.cast()) };
    locked
}

/// Whether two root rects overlap.
fn overlaps(a: (i32, i32, u32, u32), b: (i32, i32, u32, u32)) -> bool {
    let (ax1, ay1) = (
        i64::from(a.0) + i64::from(a.2),
        i64::from(a.1) + i64::from(a.3),
    );
    let (bx1, by1) = (
        i64::from(b.0) + i64::from(b.2),
        i64::from(b.1) + i64::from(b.3),
    );
    i64::from(a.0) < bx1 && i64::from(b.0) < ax1 && i64::from(a.1) < by1 && i64::from(b.1) < ay1
}

/// Whether a damage report on a frame whose cached root rect is `frame` can change the backdrop
/// composed over `backdrop`. A frame with no cached rect (unknown, or not composited) stays
/// relevant: only a known rect that misses the backdrop is skipped.
fn damage_relevant(frame: Option<Option<FrameRect>>, backdrop: FrameRect) -> bool {
    match frame {
        Some(Some(rect)) => overlaps(rect, backdrop),
        _ => true,
    }
}

/// Small-target rect `(x, y, w, h)` covering the part of root rect `area` inside `rect`, at
/// `factor` root pixels per target pixel. `None` when they do not overlap.
fn target_rect(
    rect: (i32, i32, u32, u32),
    area: (i32, i32, u32, u32),
    factor: u32,
    target: (u32, u32),
) -> Option<(i32, i32, u32, u32)> {
    if !overlaps(rect, area) {
        return None;
    }
    let f = i64::from(factor);
    let x0 = (i64::from(area.0.max(rect.0)) - i64::from(rect.0)).div_euclid(f);
    let y0 = (i64::from(area.1.max(rect.1)) - i64::from(rect.1)).div_euclid(f);
    let right = (i64::from(area.0) + i64::from(area.2)).min(i64::from(rect.0) + i64::from(rect.2));
    let bottom = (i64::from(area.1) + i64::from(area.3)).min(i64::from(rect.1) + i64::from(rect.3));
    let x1 = ((right - i64::from(rect.0)) + f - 1)
        .div_euclid(f)
        .min(i64::from(target.0));
    let y1 = ((bottom - i64::from(rect.1)) + f - 1)
        .div_euclid(f)
        .min(i64::from(target.1));
    (x1 > x0 && y1 > y0).then_some((x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32))
}

/// Whether `event` belongs to the live backdrop (a frame below changed its contents, or a root
/// child was mapped, unmapped, moved or restacked). Returns `(consumed, relevant)`: consumed
/// events never reach the window's own handlers; relevant ones need a refresh.
///
/// Every event addressed to the root is consumed. Selecting SubstructureNotify on the root also
/// delivers every client message other clients send there (EWMH `_NET_ACTIVE_WINDOW`,
/// `_NET_WM_STATE`, `_NET_WM_MOVERESIZE`, ...); none of them is for this window, and an event left
/// unconsumed here is one the window's own handlers would misread as theirs.
struct ClassifyContext<'a> {
    root: Window,
    damage_event_base: c_int,
    own_top: Window,
    frames: &'a [Window],
    behind: &'a [Behind],
    rect: FrameRect,
    frames_atom: Atom,
    desktop_atom: Atom,
    lock_atom: Atom,
    cache: &'a LiveCache,
}

fn classify_event(event: &XEvent, ctx: &ClassifyContext<'_>) -> (bool, bool) {
    // SAFETY: type_ is the common discriminator at the start of every XEvent variant.
    let kind = unsafe { event.type_ };
    if kind == ctx.damage_event_base {
        // SAFETY: the discriminator is the damage notify type; the struct is its Xlib prefix.
        let drawable =
            unsafe { (*(event as *const XEvent).cast::<XDamageNotifyFields>()).drawable };
        let relevant = damage_relevant(ctx.cache.attrs.get(&drawable).copied(), ctx.rect);
        if relevant {
            ctx.cache.note_damage();
        }
        return (true, relevant);
    }
    // SAFETY: xany is the common prefix of every event.
    if unsafe { event.xany.window } != ctx.root {
        return (false, false);
    }
    match kind {
        CONFIGURE_NOTIFY => {
            // SAFETY: the discriminator selects XConfigureEvent.
            let configure = unsafe { event.xconfigure };
            // A restack (raise/lower) is also a ConfigureNotify, with a new above-sibling: the cached
            // root order is stale for a frame or for our own top-level whatever its geometry did.
            if configure.window == ctx.own_top || ctx.frames.contains(&configure.window) {
                ctx.cache.invalidate_stack();
            }
            // Our own raise or lower moves frames across our layer: the backdrop only ever blurs what is
            // below us, so a restack of ourselves changes it and is relevant.
            if configure.window == ctx.own_top {
                return (true, true);
            }
            if !ctx.frames.contains(&configure.window) {
                return (true, false);
            }
            ctx.cache.invalidate_window(configure.window);
            let moved = (
                configure.x,
                configure.y,
                (configure.width + 2 * configure.border_width).max(0) as u32,
                (configure.height + 2 * configure.border_width).max(0) as u32,
            );
            let was_behind = ctx.behind.iter().any(|b| b.window == configure.window);
            (true, was_behind || overlaps(moved, ctx.rect))
        }
        // Only a listed frame or our own top-level is composed or ordered against the frames.
        // Another root child is never composed, so its map changes neither the pixels nor the
        // frames' order.
        // A frame listed after its map is caught by its PropertyNotify: the re-read list stales the
        // root order when it differs (see `settle_frames`).
        MAP_NOTIFY => {
            // SAFETY: the discriminator selects XMapEvent.
            let window = unsafe { event.xmap.window };
            if window != ctx.own_top && !ctx.frames.contains(&window) {
                return (true, false);
            }
            ctx.cache.invalidate_stack();
            ctx.cache.invalidate_window(window);
            (true, true)
        }
        PROPERTY_NOTIFY => {
            // SAFETY: the discriminator selects XPropertyEvent; the local layout matches Xlib's
            // XPropertyEvent and fits in XEvent. Only `atom` is read.
            let property = unsafe { *(event as *const XEvent).cast::<XPropertyEventFields>() };
            if property.atom == ctx.frames_atom {
                // Only the list is marked stale: the refresh re-reads it, and a list equal to the
                // cached one changes nothing (see `settle_frames`).
                ctx.cache.invalidate_frames();
                (true, true)
            } else if property.atom == ctx.lock_atom && ctx.lock_atom != 0 {
                // A lock change invalidates the cached value and forces a real composition.
                ctx.cache.invalidate_lock();
                ctx.cache.note_damage();
                (true, true)
            } else if (property.atom == ctx.desktop_atom && ctx.desktop_atom != 0)
                || ctx.cache.desktop_frame.is_desktop_atom(property.atom)
            {
                // The published pixmap may now hold different pixels; the cached frame (pixmap,
                // origin) may be stale too.
                ctx.cache.desktop_frame.invalidate();
                ctx.cache.note_damage();
                (true, true)
            } else {
                (true, false)
            }
        }
        UNMAP_NOTIFY | DESTROY_NOTIFY | REPARENT_NOTIFY | GRAVITY_NOTIFY | CIRCULATE_NOTIFY => {
            // SAFETY: Unmap, Destroy, Reparent, Gravity and Circulate events share
            // XConfigureEvent's prefix (`type`, `serial`, `send_event`, `display`, `event`, `window`).
            let window = unsafe { event.xconfigure.window };
            ctx.cache.invalidate_stack();
            ctx.cache.invalidate_window(window);
            // The id of an unmapped, destroyed or reparented window can be reused; mark it so the
            // next refresh drops its cached attributes and frees the resources named after it.
            if matches!(kind, UNMAP_NOTIFY | DESTROY_NOTIFY | REPARENT_NOTIFY) {
                ctx.cache.mark_gone(window);
            }
            (true, ctx.frames.contains(&window))
        }
        // CreateNotify (an unmapped child shows nothing), client messages and anything else.
        _ => (true, false),
    }
}

/// Children of `window` in stacking order (bottom first) and its parent.
///
/// # Safety
///
/// `display` must be live.
unsafe fn query_tree(display: *mut Display, window: Window) -> (Vec<Window>, Window) {
    let (mut root, mut parent, mut children, mut count) = (0, 0, std::ptr::null_mut(), 0);
    // SAFETY: live display; out-pointers are valid locals; the list is freed below.
    let ok = unsafe {
        XQueryTree(
            display,
            window,
            &mut root,
            &mut parent,
            &mut children,
            &mut count,
        )
    };
    let list = if ok != 0 && !children.is_null() {
        // SAFETY: XQueryTree returned `count` windows at `children`.
        unsafe { std::slice::from_raw_parts(children, count as usize) }.to_vec()
    } else {
        Vec::new()
    };
    if !children.is_null() {
        unsafe { XFree(children.cast()) };
    }
    (list, parent)
}

/// Event-mask claims on the root windows of this process, one table per (connection, root).
///
/// `XSelectInput` replaces the whole mask of the client's connection, so no user may select on the
/// root directly. Each user holds a claim, and the mask applied is the union of every live claim:
/// releasing one claim never clears another user's events (the surface controller's root watch, or
/// a sibling scene).
#[derive(Default)]
struct RootClaims {
    claims: Vec<(u64, c_long)>,
    /// Mask last applied with `XSelectInput`; `None` until the first application.
    applied: Option<c_long>,
}

impl RootClaims {
    /// Sets `claim`'s bits, replacing the bits it held before.
    fn set(&mut self, claim: u64, mask: c_long) {
        match self.claims.iter_mut().find(|(id, _)| *id == claim) {
            Some(slot) => slot.1 = mask,
            None => self.claims.push((claim, mask)),
        }
    }

    fn remove(&mut self, claim: u64) {
        self.claims.retain(|(id, _)| *id != claim);
    }

    /// The mask to apply now when the union differs from the one last applied; records it.
    fn take_change(&mut self) -> Option<c_long> {
        let mask = self.claims.iter().fold(0, |union, (_, bits)| union | bits);
        (self.applied != Some(mask)).then(|| {
            self.applied = Some(mask);
            mask
        })
    }
}

thread_local! {
    /// Keyed by the display address and root. The address is only compared, never dereferenced, so
    /// an entry of a closed display cannot be misused.
    static ROOT_CLAIMS: RefCell<HashMap<(usize, Window), RootClaims>> =
        RefCell::new(HashMap::new());
}

/// Claim of the surface controller's root watch (`SurfaceController::watch_root_changes`).
pub(crate) const ROOT_WATCH_CLAIM: u64 = 0;

/// Source of claim ids for scenes. Starts above [`ROOT_WATCH_CLAIM`], so ids never collide.
static NEXT_ROOT_CLAIM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A fresh claim id for one scene.
pub(crate) fn new_root_claim() -> u64 {
    NEXT_ROOT_CLAIM.fetch_add(1, Ordering::Relaxed)
}

/// Applies `change` to the claims of `root` under `display_key`. Returns the mask to select when
/// the union of the claims moved.
fn update_root_claims(
    display_key: usize,
    root: Window,
    change: impl FnOnce(&mut RootClaims),
) -> Option<c_long> {
    ROOT_CLAIMS.with_borrow_mut(|tables| {
        let claims = tables.entry((display_key, root)).or_default();
        change(claims);
        claims.take_change()
    })
}

/// Sets `claim`'s event mask on `root` and selects the union of all claims when it changed.
///
/// # Safety
///
/// `display` must be live.
pub(crate) unsafe fn set_root_claim(display: *mut Display, root: Window, claim: u64, mask: c_long) {
    if let Some(union) =
        update_root_claims(display as usize, root, |claims| claims.set(claim, mask))
    {
        // SAFETY: the caller guarantees `display` is live.
        unsafe { XSelectInput(display, root, union) };
    }
}

/// Drops `claim` from `root` and re-selects the union of the remaining claims when it changed.
///
/// # Safety
///
/// `display` must be live.
pub(crate) unsafe fn release_root_claim(display: *mut Display, root: Window, claim: u64) {
    if let Some(union) = update_root_claims(display as usize, root, |claims| claims.remove(claim)) {
        // SAFETY: the caller guarantees `display` is live.
        unsafe { XSelectInput(display, root, union) };
    }
}

/// Drops `claim` from the table without an X request, for a scene dropped unreleased. The applied
/// mask keeps its bits until the next change: a superset, never a loss.
fn forget_root_claim(display_key: usize, root: Window, claim: u64) {
    let _ = ROOT_CLAIMS.try_with(|tables| {
        if let Ok(mut tables) = tables.try_borrow_mut()
            && let Some(claims) = tables.get_mut(&(display_key, root))
        {
            claims.remove(claim);
        }
    });
}

impl LiveScene {
    /// A surface can be sampled before its first map. The cached root stack
    /// then has no anchor for it, so the composition contains only the desktop.
    pub(crate) fn invalidate_stack(&self) {
        self.cache.invalidate_stack();
    }

    /// Prepares the live backdrop and subscribes to root stacking changes. `None` when the
    /// Composite, Damage or XRender transform support is missing; the caller keeps the desktop
    /// layer then.
    ///
    /// # Safety
    ///
    /// `display` must be live and outlive the scene.
    pub(crate) unsafe fn new(display: *mut Display, screen: c_int) -> Option<Self> {
        let api = XRenderTransformApi::load().ok()?;
        if !api.capabilities().picture_transform {
            return None;
        }
        let extensions = unsafe { Extensions::load(display) }.ok()?;
        let root = unsafe { XRootWindow(display, screen) };
        let frames_atom =
            crate::app::intern_cached(display, crate::backdrop::REDIRECTED_FRAMES_PROPERTY, false);
        // Property notifications for the published desktop frame also change what lies behind the
        // window. `only_if_exists` avoids creating an atom nobody publishes.
        let desktop_atom =
            crate::app::intern_cached(display, crate::backdrop::DESKTOP_FRAME_PROPERTY, true);
        // The lock supervisor publishes this CARDINAL on the root; intern even before it exists
        // so a property created later still matches the event and the cached read.
        let lock_atom = crate::app::intern_cached(display, "_FLAMEWM_SESSION_LOCKED", false);
        // Root substructure and property changes invalidate the cached frame list and stacking
        // order. The claim adds them to the root mask without replacing other users' bits.
        let root_claim = new_root_claim();
        // SAFETY: live display; the claim is made only once every fallible step above succeeded.
        unsafe {
            set_root_claim(
                display,
                root,
                root_claim,
                SUBSTRUCTURE_NOTIFY_MASK | PROPERTY_CHANGE_MASK,
            )
        };
        Some(Self {
            api,
            extensions,
            root,
            frames_atom,
            desktop_atom,
            lock_atom,
            own_top: 0,
            target: None,
            named: HashMap::new(),
            damages: HashMap::new(),
            desktop: None,
            behind: Vec::new(),
            frames: Rc::from([]),
            rect: (0, 0, 0, 0),
            last_refresh: None,
            last_small: None,
            clean: None,
            cache: LiveCache::default(),
            root_claim,
            claim_display: display as usize,
        })
    }

    /// Whether `event` belongs to the live backdrop. See [`classify_event`].
    pub(crate) fn classify(&self, event: &XEvent) -> (bool, bool) {
        // Multiple scenes can watch the same drawable on one display. Damage
        // notifications identify the subscription as well as the drawable.
        if unsafe { event.type_ } == self.extensions.damage_event_base {
            let damage =
                unsafe { (*(event as *const XEvent).cast::<XDamageNotifyFields>()).damage };
            if !self.damages.values().any(|owned| *owned == damage) {
                return (false, false);
            }
        }
        classify_event(
            event,
            &ClassifyContext {
                root: self.root,
                damage_event_base: self.extensions.damage_event_base,
                own_top: self.own_top,
                frames: &self.frames,
                behind: &self.behind,
                rect: self.rect,
                frames_atom: self.frames_atom,
                desktop_atom: self.desktop_atom,
                lock_atom: self.lock_atom,
                cache: &self.cache,
            },
        )
    }

    /// Forgets the last composed image. A surface whose backdrop was cleared must not get
    /// `Unchanged` back for pixels another surface's install already covered: its next compose
    /// sends the pixels again.
    pub(crate) fn forget_composed(&mut self) {
        forget_key(&mut self.last_small);
        self.clean = None;
        self.cache.desktop_frame.invalidate();
    }

    /// Cached, TTL-bounded read of the lock property. `force` bypasses the TTL for the TOCTOU
    /// rechecks around pixmap naming and the returned pixels.
    ///
    /// # Safety
    ///
    /// `display` must be live.
    unsafe fn session_locked(&mut self, display: *mut Display, force: bool) -> bool {
        if !force && let Some(locked) = self.cache.cached_lock(LOCK_STATE_TTL) {
            return locked;
        }
        let locked = unsafe { read_session_locked(display, self.root, self.lock_atom) };
        self.cache.locked.set(Some((Instant::now(), locked)));
        locked
    }

    /// Paints the solid fallback and published desktop into `target`: the only pixels a locked
    /// session may show.
    ///
    /// # Safety
    ///
    /// Every picture lives on `display`; solid fills are freed after use.
    unsafe fn paint_base(
        &mut self,
        display: *mut Display,
        target: c_ulong,
        rect: FrameRect,
        factor: u32,
        size: (u32, u32),
    ) {
        unsafe {
            if let Ok(fill) = self.api.create_solid_fill(
                display,
                FALLBACK_RGB.0,
                FALLBACK_RGB.1,
                FALLBACK_RGB.2,
                0xffff,
            ) {
                self.api
                    .composite_src(display, fill, target, (0, 0, size.0, size.1));
                self.api.free_picture(display, fill);
            }
            self.compose_desktop(display, target, rect, factor, size);
        }
    }

    /// Composes what lies behind `window` at root `rect` and returns it as opaque ARGB32 words of
    /// the window's size, blurred per `blur_percent`. `None` when the WM publishes no redirected
    /// frames (the caller falls back to the desktop layer).
    ///
    /// # Safety
    ///
    /// `display` must be live; `window` is this app's window on it.
    pub(crate) unsafe fn compose(
        &mut self,
        display: *mut Display,
        screen: c_int,
        window: Window,
        rect: (i32, i32, u32, u32),
        blur_percent: u8,
    ) -> Option<LiveFrame> {
        let (width, height) = (rect.2, rect.3);
        if width == 0 || height == 0 {
            return None;
        }
        let radius = crate::backdrop::blur_radius_px(0, blur_percent);
        let factor = if radius >= 2.0 * BLUR_DOWNSCALE as f32 {
            BLUR_DOWNSCALE
        } else {
            1
        };
        let size = (width.div_ceil(factor), height.div_ceil(factor));
        let clean = CleanKey {
            rect,
            size,
            blur_percent,
        };
        // Nothing that feeds the composition has changed since the last one: skip the property,
        // tree, attribute and image round trips. The 50 ms deadline still advances, so damage
        // events keep driving refreshes at the same cadence.
        if no_op_refresh(
            self.clean,
            rect,
            size,
            blur_percent,
            self.cache.invalidated(),
        ) {
            self.rect = rect;
            self.last_refresh = Some(Instant::now());
            return Some(LiveFrame::Unchanged);
        }
        // A window that left the screen has no viewable attributes to keep and its id may be
        // reused: drop the cached entry and release every X resource named after it before the
        // tree is queried or damage is armed again.
        for window in self.cache.take_gone() {
            if let Some(damage) = self.damages.remove(&window) {
                unsafe { (self.extensions.damage_destroy)(display, damage) };
            }
            if let Some(named) = self.named.remove(&window) {
                unsafe { self.free_named(display, named) };
            }
        }
        let locked = unsafe { self.session_locked(display, false) };
        let frames = unsafe { self.redirected_frames(display) }?;
        // The list was rewritten unchanged and nothing else is stale: the image still holds.
        if no_op_refresh(
            self.clean,
            rect,
            size,
            blur_percent,
            self.cache.invalidated(),
        ) {
            self.frames = frames;
            self.rect = rect;
            self.last_refresh = Some(Instant::now());
            return Some(LiveFrame::Unchanged);
        }
        let target = unsafe { self.ensure_target(display, screen, size) }?;
        self.rect = rect;
        self.last_refresh = Some(Instant::now());
        // SAFETY: every picture below lives on `display`; solid fills are freed after use.
        unsafe { self.paint_base(display, target, rect, factor, size) };
        // The previous refresh's list is taken, cleared and refilled, so its allocation is reused.
        // `self.behind` stays empty until the assignment below; nothing between reads it.
        let mut behind = std::mem::take(&mut self.behind);
        behind.clear();
        if covers_allowed(locked) {
            unsafe { self.frames_behind(display, window, frames.as_ref(), rect, &mut behind) };
        }
        // Arm before reading: a paint landing during the read is then reported by the next event
        // (a subtract after the read would clear it, and a damage object created after it never
        // saw it). The cost is at most one extra refresh, bounded by the 50 ms deadline.
        unsafe { self.track_damage(display, &behind) };
        for frame in &behind {
            unsafe { self.compose_frame(display, target, *frame, rect, factor, size) };
        }
        self.behind = behind;
        self.frames = frames;
        if locked {
            unsafe { self.drop_named(display) };
            self.forget_composed();
        }
        let pixmap = self.target.as_ref()?.pixmap;
        // TOCTOU: a lock published after the first check must not leave composed window pixels in
        // the returned image. Repaint the base, drop named pixmaps and force a re-send.
        if unsafe { self.session_locked(display, true) } {
            if !locked {
                unsafe {
                    self.paint_base(display, target, rect, factor, size);
                    self.drop_named(display);
                }
                self.behind.clear();
            }
            self.forget_composed();
        }
        let small =
            crate::backdrop::capture_drawable_rect(display, pixmap as u64, (0, 0, size.0, size.1))
                .ok()?;
        let key = (hash_pixels(&small.pixels), size, rect, blur_percent);
        if is_unchanged(&mut self.last_small, key) {
            self.clean = Some(clean);
            self.cache.clear_invalidation();
            return Some(LiveFrame::Unchanged);
        }
        let pixels = if factor == 1 {
            blurred_argb_words(width, height, small.pixels, 0, blur_percent)
        } else {
            let mut pixels = small.pixels;
            blur_in_place_slice(&mut pixels, size.0, size.1, radius / factor as f32);
            BlurredCanvas::from_scaled(width, height, pixels)?.crop((0, 0), (width, height))
        };
        self.clean = Some(clean);
        self.cache.clear_invalidation();
        Some(LiveFrame::Pixels(pixels))
    }

    /// Frames the WM redirects, from the root property; `None` without one. The property is only
    /// re-read when a root `PropertyNotify` for it invalidated the cached list. A valid cache is
    /// returned as a refcounted slice, never as a copied `Vec`.
    unsafe fn redirected_frames(&mut self, display: *mut Display) -> Option<Rc<[Window]>> {
        // Pages of 4096 longs until `bytes_after` reports the end; `long_offset` and `long_length`
        // count 32-bit units, so each page advances by the `nitems` it returned.
        const PAGE_LONGS: std::os::raw::c_long = 4096;
        const MAX_FRAMES: usize = 65_536;
        if let Some(frames) = cached_frames(&self.cache) {
            return Some(frames);
        }
        let mut frames: Vec<Window> = Vec::new();
        let mut offset: std::os::raw::c_long = 0;
        loop {
            let (mut actual_type, mut actual_format, mut items, mut after) = (0, 0, 0, 0);
            let mut data: *mut u8 = std::ptr::null_mut();
            // SAFETY: out-pointers reference live locals; Xlib allocates `data`, freed below.
            let status = unsafe {
                crate::xlib_ext::XGetWindowProperty(
                    display,
                    self.root,
                    self.frames_atom,
                    offset,
                    PAGE_LONGS,
                    0,
                    XA_WINDOW,
                    &mut actual_type,
                    &mut actual_format,
                    &mut items,
                    &mut after,
                    &mut data,
                )
            };
            if status != 0 || data.is_null() {
                return None;
            }
            if actual_format != 32 {
                unsafe { XFree(data.cast()) };
                return None;
            }
            // SAFETY: format-32 properties come back as `items` C longs at `data`.
            let page = unsafe {
                std::slice::from_raw_parts(data.cast::<std::os::raw::c_long>(), items as usize)
            };
            frames.extend(page.iter().map(|&window| window as Window));
            unsafe { XFree(data.cast()) };
            if after == 0 || items == 0 || frames.len() >= MAX_FRAMES {
                break;
            }
            offset += items as std::os::raw::c_long;
        }
        frames.truncate(MAX_FRAMES);
        Some(settle_frames(&mut self.cache, frames))
    }

    unsafe fn ensure_target(
        &mut self,
        display: *mut Display,
        screen: c_int,
        size: (u32, u32),
    ) -> Option<c_ulong> {
        if let Some(target) = self.target.as_ref().filter(|target| target.size == size) {
            return Some(target.picture);
        }
        unsafe { self.free_target(display) };
        let depth = unsafe { XDefaultDepth(display, screen) } as u32;
        if depth != 24 {
            return None;
        }
        let pixmap = unsafe { XCreatePixmap(display, self.root, size.0, size.1, depth) };
        if pixmap == 0 {
            return None;
        }
        let picture = match unsafe {
            self.api
                .create_standard_picture(display, pixmap, PICT_STANDARD_RGB_24)
        } {
            Ok(picture) => picture,
            Err(_) => {
                unsafe { crate::native::xresource::free_pixmap_raw(display, pixmap) };
                return None;
            }
        };
        self.target = Some(Target {
            size,
            pixmap,
            picture,
        });
        Some(picture)
    }

    /// Scales the source picture `picture` (root pixel `origin` at its (0, 0)) into the target.
    unsafe fn scale_into(
        &self,
        display: *mut Display,
        picture: c_ulong,
        target: c_ulong,
        offset: (i32, i32),
        factor: u32,
        dest: (i32, i32, u32, u32),
    ) {
        let f = f64::from(factor);
        let matrix = [
            [f, 0.0, f64::from(offset.0)],
            [0.0, f, f64::from(offset.1)],
            [0.0, 0.0, 1.0],
        ];
        unsafe {
            if self.api.set_transform(display, picture, matrix).is_err() {
                return;
            }
            if factor > 1 {
                let _ = self.api.set_bilinear_filter(display, picture);
            }
            self.api.composite_src(display, picture, target, dest);
        }
    }

    unsafe fn compose_desktop(
        &mut self,
        display: *mut Display,
        target: c_ulong,
        rect: (i32, i32, u32, u32),
        factor: u32,
        size: (u32, u32),
    ) {
        // SAFETY: live display per the caller contract.
        let Some(frame) = (unsafe { self.cache.desktop_frame.get(display) }) else {
            return;
        };
        if self
            .desktop
            .is_none_or(|(pixmap, _)| pixmap != frame.pixmap)
        {
            if let Some((_, picture)) = self.desktop.take() {
                unsafe { self.api.free_picture(display, picture) };
            }
            let (mut root, mut x, mut y, mut w, mut h, mut border, mut depth) =
                (0, 0, 0, 0, 0, 0, 0);
            // SAFETY: live display; a pixmap freed since its publish fails here.
            let ok = unsafe {
                crate::xlib_ext::XGetGeometry(
                    display,
                    frame.pixmap,
                    &mut root,
                    &mut x,
                    &mut y,
                    &mut w,
                    &mut h,
                    &mut border,
                    &mut depth,
                )
            };
            let format = match depth {
                24 => PICT_STANDARD_RGB_24,
                32 => crate::xrender_transform::PICT_STANDARD_ARGB_32,
                _ => return,
            };
            if ok == 0 {
                return;
            }
            let Ok(picture) = (unsafe {
                self.api
                    .create_standard_picture(display, frame.pixmap, format)
            }) else {
                return;
            };
            self.desktop = Some((frame.pixmap, picture));
        }
        let Some((_, picture)) = self.desktop else {
            return;
        };
        unsafe {
            self.scale_into(
                display,
                picture,
                target,
                (rect.0 - frame.x, rect.1 - frame.y),
                factor,
                (0, 0, size.0, size.1),
            );
        }
    }

    /// Root rect of a viewable 24-bit frame, cached until a root event names that window.
    ///
    /// # Safety
    ///
    /// `display` must be live.
    unsafe fn frame_rect(&mut self, display: *mut Display, window: Window) -> Option<FrameRect> {
        if !self.cache.dirty_windows.borrow().contains(&window)
            && let Some(rect) = self.cache.attrs.get(&window).copied()
        {
            return rect;
        }
        let mut attributes = std::mem::MaybeUninit::<XWindowAttributes>::zeroed();
        // SAFETY: XGetWindowAttributes fills the struct on success; zeroed is a valid fallback.
        let ok = unsafe { XGetWindowAttributes(display, window, attributes.as_mut_ptr()) };
        // SAFETY: zero-initialised and possibly filled above.
        let attributes = unsafe { attributes.assume_init() };
        let rect =
            (ok != 0 && attributes.map_state == IS_VIEWABLE && attributes.depth == 24).then(|| {
                (
                    attributes.x,
                    attributes.y,
                    (attributes.width + 2 * attributes.border_width).max(0) as u32,
                    (attributes.height + 2 * attributes.border_width).max(0) as u32,
                )
            });
        self.cache.attrs.insert(window, rect);
        self.cache.dirty_windows.borrow_mut().remove(&window);
        rect
    }

    /// Viewable redirected frames stacked below `window`'s top-level ancestor that overlap
    /// `rect`, bottom first, pushed into `behind` (cleared by the caller). The root tree and each
    /// frame's attributes are only re-queried after an event that can change them.
    unsafe fn frames_behind(
        &mut self,
        display: *mut Display,
        window: Window,
        frames: &[Window],
        rect: (i32, i32, u32, u32),
        behind: &mut Vec<Behind>,
    ) {
        let stack = match cached_stack(&self.cache) {
            Some(stack) => stack,
            None => {
                let (stack, _) = unsafe { query_tree(display, self.root) };
                store_stack(&mut self.cache, stack)
            }
        };
        // One scan for the common case (the cached top-level ancestor is still in the
        // stack); only a stale/absent ancestor falls back to walking the parent chain.
        let position = match stack.iter().position(|w| *w == self.own_top) {
            Some(position) => position,
            None => {
                self.own_top = window;
                loop {
                    let (_, parent) = unsafe { query_tree(display, self.own_top) };
                    if parent == 0 || parent == self.root {
                        break;
                    }
                    self.own_top = parent;
                }
                let Some(position) = stack.iter().position(|w| *w == self.own_top) else {
                    return;
                };
                position
            }
        };
        for &candidate in stack[..position].iter().filter(|w| frames.contains(w)) {
            let Some(outer) = (unsafe { self.frame_rect(display, candidate) }) else {
                continue;
            };
            if overlaps(outer, rect) {
                behind.push(Behind {
                    window: candidate,
                    rect: outer,
                });
            }
        }
    }

    unsafe fn compose_frame(
        &mut self,
        display: *mut Display,
        target: c_ulong,
        frame: Behind,
        rect: (i32, i32, u32, u32),
        factor: u32,
        size: (u32, u32),
    ) {
        let Some(dest) = target_rect(rect, frame.rect, factor, size) else {
            return;
        };
        let frame_size = (frame.rect.2, frame.rect.3);
        // Resolve the cached picture once: the create branch below inserts instead of
        // re-looking-up the entry it just built.
        let cached = self
            .named
            .get(&frame.window)
            .filter(|named| named.size == frame_size)
            .map(|named| named.picture);
        let picture = match cached {
            Some(picture) => picture,
            None => {
                if let Some(old) = self.named.remove(&frame.window) {
                    unsafe { self.free_named(display, old) };
                }
                // TOCTOU: recheck before naming; a lock published since compose's first check must
                // not materialize this covered window's pixels.
                if unsafe { self.session_locked(display, true) } {
                    unsafe { self.drop_named(display) };
                    self.forget_composed();
                    return;
                }
                // SAFETY: the WM redirects every listed frame, so naming its pixmap is valid; a frame
                // destroyed meanwhile yields an X error that the protocol handler ignores.
                let pixmap = unsafe { (self.extensions.name_window_pixmap)(display, frame.window) };
                if pixmap == 0 {
                    return;
                }
                let Ok(picture) = (unsafe {
                    self.api
                        .create_standard_picture(display, pixmap, PICT_STANDARD_RGB_24)
                }) else {
                    unsafe { crate::native::xresource::free_pixmap_raw(display, pixmap) };
                    return;
                };
                self.named.insert(
                    frame.window,
                    NamedFrame {
                        size: frame_size,
                        pixmap,
                        picture,
                    },
                );
                picture
            }
        };
        unsafe {
            self.scale_into(
                display,
                picture,
                target,
                (rect.0 - frame.rect.0, rect.1 - frame.rect.1),
                factor,
                dest,
            );
        }
    }

    /// Watches exactly the frames composed this refresh, re-armed for the next change.
    unsafe fn track_damage(&mut self, display: *mut Display, behind: &[Behind]) {
        // Named pixmaps are released with their damage object, but a window whose damage object
        // could not be created (`damage_create` returned 0) has no damage entry: its named pixmap
        // must be released here too, or it leaks until the scene is released.
        let gone: Vec<Window> = self
            .damages
            .keys()
            .chain(self.named.keys())
            .copied()
            .filter(|window| !behind.iter().any(|b| b.window == *window))
            .collect();
        for window in gone {
            if let Some(damage) = self.damages.remove(&window) {
                unsafe { (self.extensions.damage_destroy)(display, damage) };
            }
            if let Some(named) = self.named.remove(&window) {
                unsafe { self.free_named(display, named) };
            }
        }
        for frame in behind {
            match self.damages.get(&frame.window) {
                Some(&damage) => unsafe {
                    (self.extensions.damage_subtract)(display, damage, 0, 0)
                },
                None => {
                    let damage = unsafe {
                        (self.extensions.damage_create)(
                            display,
                            frame.window,
                            DAMAGE_REPORT_NON_EMPTY,
                        )
                    };
                    if damage != 0 {
                        self.damages.insert(frame.window, damage);
                    }
                }
            }
        }
    }

    /// Frees every named covered-window pixmap: a locked session retains none of their pixels.
    ///
    /// # Safety
    ///
    /// `display` must be live.
    unsafe fn drop_named(&mut self, display: *mut Display) {
        for (_, named) in std::mem::take(&mut self.named) {
            unsafe { self.free_named(display, named) };
        }
    }

    unsafe fn free_named(&self, display: *mut Display, named: NamedFrame) {
        unsafe {
            self.api.free_picture(display, named.picture);
            crate::native::xresource::free_pixmap_raw(display, named.pixmap);
        }
    }

    unsafe fn free_target(&mut self, display: *mut Display) {
        if let Some(target) = self.target.take() {
            unsafe {
                self.api.free_picture(display, target.picture);
                crate::native::xresource::free_pixmap_raw(display, target.pixmap);
            }
        }
    }

    /// Releases every X resource the scene created. Idempotent.
    ///
    /// # Safety
    ///
    /// `display` must be live.
    pub(crate) unsafe fn release(&mut self, display: *mut Display) {
        unsafe {
            self.free_target(display);
            for (_, named) in std::mem::take(&mut self.named) {
                self.free_named(display, named);
            }
            for (_, damage) in std::mem::take(&mut self.damages) {
                (self.extensions.damage_destroy)(display, damage);
            }
            if let Some((_, picture)) = self.desktop.take() {
                self.api.free_picture(display, picture);
            }
            // SAFETY: live display; drops this scene's claim and re-selects the rest of the mask.
            release_root_claim(display, self.root, self.root_claim);
        }
        self.behind.clear();
        self.frames = Rc::from([]);
        self.last_small = None;
        self.clean = None;
        self.cache = LiveCache::default();
    }
}

impl Drop for LiveScene {
    fn drop(&mut self) {
        // A scene dropped without `release` (teardown, a failed display) must not keep its bits in
        // the claim table. A released scene has already left it, so this is then a no-op.
        forget_root_claim(self.claim_display, self.root, self.root_claim);
    }
}

impl std::fmt::Debug for LiveScene {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveScene")
            .field("frames_behind", &self.behind.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_rect_covers_the_overlap_at_the_scale() {
        let window = (100, 50, 400, 200);
        assert_eq!(
            target_rect(window, (0, 0, 1000, 1000), 4, (100, 50)),
            Some((0, 0, 100, 50))
        );
        assert_eq!(
            target_rect(window, (300, 100, 50, 50), 4, (100, 50)),
            Some((50, 12, 13, 13))
        );
        assert_eq!(target_rect(window, (600, 0, 10, 10), 4, (100, 50)), None);
        assert_eq!(
            target_rect(window, (90, 40, 20, 20), 1, (400, 200)),
            Some((0, 0, 10, 10))
        );
    }

    const ROOT: Window = 0x2cf;
    const DAMAGE_BASE: c_int = 91;
    const FRAMES_ATOM: Atom = 0x1234;
    const DESKTOP_ATOM: Atom = 0x1235;
    const LOCK_ATOM: Atom = 0x1236;

    fn root_event(kind: c_int, window: Window) -> XEvent {
        // SAFETY: an all-zero XEvent is a valid value of every variant.
        let mut event: XEvent = unsafe { std::mem::zeroed() };
        let configure = XConfigureEvent {
            type_: kind,
            serial: 0,
            send_event: 0,
            display: std::ptr::null_mut(),
            event: ROOT,
            window,
            x: 0,
            y: 0,
            width: 10,
            height: 10,
            border_width: 0,
            above: 0,
            override_redirect: 0,
        };
        event.xconfigure = configure;
        event
    }

    fn context<'a>(
        cache: &'a LiveCache,
        frames: &'a [Window],
        behind: &'a [Behind],
        rect: FrameRect,
    ) -> ClassifyContext<'a> {
        ClassifyContext {
            root: ROOT,
            damage_event_base: DAMAGE_BASE,
            own_top: 0x500,
            frames,
            behind,
            rect,
            frames_atom: FRAMES_ATOM,
            desktop_atom: DESKTOP_ATOM,
            lock_atom: LOCK_ATOM,
            cache,
        }
    }

    fn classify_root(kind: c_int, window: Window) -> (bool, bool) {
        let cache = LiveCache::default();
        classify_event(
            &root_event(kind, window),
            &context(&cache, &[0x400], &[], (0, 0, 100, 100)),
        )
    }

    /// A root PropertyNotify with a chosen atom, the one event variant `XEvent` does not name.
    fn property_event(window: Window, atom: Atom) -> XEvent {
        // SAFETY: an all-zero XEvent is a valid value of every variant.
        let mut event: XEvent = unsafe { std::mem::zeroed() };
        let property = XPropertyEventFields {
            type_: PROPERTY_NOTIFY,
            serial: 0,
            send_event: 0,
            display: std::ptr::null_mut(),
            window,
            atom,
            time: 0,
            state: 0,
        };
        // SAFETY: `XPropertyEventFields` shares XEvent's prefix and fits in its storage.
        unsafe { *(&mut event as *mut XEvent).cast::<XPropertyEventFields>() = property };
        event
    }

    #[test]
    fn every_event_addressed_to_the_root_is_consumed() {
        for kind in 2..=35 {
            assert!(
                classify_root(kind, 0x777).0,
                "root event type {kind} must never reach the window's handlers"
            );
        }
        assert_eq!(classify_root(CLIENT_MESSAGE, 0x777), (true, false));
        assert_eq!(classify_root(PROPERTY_NOTIFY, 0x777), (true, false));
    }

    #[test]
    fn frame_changes_behind_refresh_and_others_do_not() {
        assert_eq!(classify_root(MAP_NOTIFY, 0x400), (true, true));
        assert_eq!(classify_root(MAP_NOTIFY, 0x777), (true, false));
        assert_eq!(classify_root(UNMAP_NOTIFY, 0x400), (true, true));
        assert_eq!(classify_root(UNMAP_NOTIFY, 0x777), (true, false));
        assert_eq!(classify_root(CONFIGURE_NOTIFY, 0x400), (true, true));
        // Our own restack changes which frames sit below us: relevant, and the stack is invalidated.
        assert_eq!(classify_root(CONFIGURE_NOTIFY, 0x500), (true, true));
    }

    #[test]
    fn damage_counts_and_events_of_other_windows_pass_through() {
        let cache = LiveCache::default();
        let damage = root_event(DAMAGE_BASE, 0x400);
        assert_eq!(
            classify_event(&damage, &context(&cache, &[], &[], (0, 0, 1, 1))),
            (true, true)
        );
        let mut own = root_event(CLIENT_MESSAGE, 0);
        own.xany.window = 0x500;
        assert_eq!(
            classify_event(&own, &context(&cache, &[], &[], (0, 0, 1, 1))),
            (false, false)
        );
    }

    #[test]
    fn events_invalidate_only_the_cached_state_they_can_change() {
        let cache = LiveCache::default();
        let frames = [0x400];
        let behind: [Behind; 0] = [];
        let ctx = context(&cache, &frames, &behind, (0, 0, 100, 100));
        // An unrelated root property is still consumed, but invalidates nothing.
        assert_eq!(
            classify_event(&property_event(ROOT, 0x999), &ctx),
            (true, false)
        );
        assert!(!cache.invalidated());

        // The WM's redirected-frame list was written: re-read it at the refresh. Whether the pixels
        // are stale is decided there, by comparing the list (`settle_frames`).
        assert_eq!(
            classify_event(&property_event(ROOT, FRAMES_ATOM), &ctx),
            (true, true)
        );
        assert!(cache.frames_dirty.get());
        assert!(!cache.damaged.get());
        cache.clear_invalidation();
        assert!(!cache.invalidated());

        // A new published desktop frame keeps the property list but changes the pixels.
        assert_eq!(
            classify_event(&property_event(ROOT, DESKTOP_ATOM), &ctx),
            (true, true)
        );
        assert!(cache.damaged.get());
        assert!(!cache.frames_dirty.get());
        cache.clear_invalidation();

        // A frame configure invalidates its cached geometry and the root order: a restack is also
        // a ConfigureNotify.
        assert_eq!(
            classify_event(&root_event(CONFIGURE_NOTIFY, 0x400), &ctx),
            (true, true)
        );
        assert!(cache.dirty_windows.borrow().contains(&0x400));
        assert!(cache.stack_dirty.get());
        cache.clear_invalidation();

        // An unmap can also change the stacking order and the geometry of its window.
        assert_eq!(
            classify_event(&root_event(UNMAP_NOTIFY, 0x400), &ctx),
            (true, true)
        );
        assert!(cache.stack_dirty.get());
        assert!(cache.dirty_windows.borrow().contains(&0x400));
        cache.clear_invalidation();
        assert!(!cache.invalidated());
    }

    #[test]
    fn unmapped_and_destroyed_windows_are_evicted_from_the_attribute_cache() {
        let mut cache = LiveCache::default();
        cache.attrs.insert(0x400, Some((0, 0, 10, 10)));
        cache.attrs.insert(0x401, Some((0, 0, 20, 20)));
        cache.dirty_windows.borrow_mut().insert(0x400);
        let frames = [0x400, 0x401];
        let behind: [Behind; 0] = [];
        {
            let ctx = context(&cache, &frames, &behind, (0, 0, 100, 100));
            assert_eq!(
                classify_event(&root_event(UNMAP_NOTIFY, 0x400), &ctx),
                (true, true)
            );
            // Gravity changes do not remove the window: its cached attributes stay.
            assert_eq!(
                classify_event(&root_event(GRAVITY_NOTIFY, 0x401), &ctx),
                (true, true)
            );
            assert_eq!(cache.attrs.len(), 2, "gravity kept both cached entries");
            assert_eq!(
                classify_event(&root_event(DESTROY_NOTIFY, 0x401), &ctx),
                (true, true)
            );
        }
        let mut gone = cache.take_gone();
        gone.sort_unstable();
        assert_eq!(gone, vec![0x400, 0x401]);
        assert!(
            cache.attrs.is_empty(),
            "the attributes of unmapped and destroyed windows must be evicted"
        );
        assert!(!cache.dirty_windows.borrow().contains(&0x400));
    }

    #[test]
    fn only_explicit_cardinal_one_locks() {
        assert!(locked_from_property(XA_CARDINAL, 32, 1, Some(1)));
        assert!(!locked_from_property(XA_CARDINAL, 32, 1, Some(0)));
        assert!(!locked_from_property(XA_CARDINAL, 32, 1, Some(2)));
        assert!(!locked_from_property(XA_CARDINAL, 32, 1, None));
        assert!(!locked_from_property(XA_CARDINAL, 32, 0, Some(1)));
        assert!(!locked_from_property(XA_WINDOW, 32, 1, Some(1)));
        assert!(!locked_from_property(XA_CARDINAL, 8, 1, Some(1)));
    }

    #[test]
    fn covered_pixels_are_composed_only_while_unlocked() {
        assert!(covers_allowed(false));
        assert!(!covers_allowed(true));
    }

    #[test]
    fn lock_cache_is_bounded_by_its_ttl() {
        let cache = LiveCache::default();
        assert_eq!(cache.cached_lock(LOCK_STATE_TTL), None);
        cache.locked.set(Some((Instant::now(), true)));
        assert_eq!(cache.cached_lock(LOCK_STATE_TTL), Some(true));
        cache.locked.set(Some((
            Instant::now() - LOCK_STATE_TTL - LOCK_STATE_TTL,
            false,
        )));
        assert_eq!(cache.cached_lock(LOCK_STATE_TTL), None);
        cache.locked.set(Some((Instant::now(), true)));
        cache.invalidate_lock();
        assert_eq!(cache.cached_lock(LOCK_STATE_TTL), None);
    }

    #[test]
    fn lock_property_event_forces_a_fresh_read_and_refresh() {
        let cache = LiveCache::default();
        cache.locked.set(Some((Instant::now(), false)));
        let event = property_event(ROOT, LOCK_ATOM);
        assert_eq!(
            classify_event(&event, &context(&cache, &[], &[], (0, 0, 1, 1))),
            (true, true)
        );
        assert_eq!(cache.cached_lock(LOCK_STATE_TTL), None);
        assert!(cache.invalidated());
    }

    #[test]
    fn damage_relevant_skips_only_frames_known_to_miss_the_backdrop() {
        let backdrop = (100, 100, 200, 200);
        assert!(!damage_relevant(Some(Some((0, 0, 50, 50))), backdrop));
        assert!(damage_relevant(Some(Some((250, 150, 50, 50))), backdrop));
        assert!(damage_relevant(Some(Some((50, 50, 60, 60))), backdrop));
        assert!(damage_relevant(Some(None), backdrop));
        assert!(damage_relevant(None, backdrop));
    }

    #[test]
    fn mapping_invalidates_a_previously_clean_stack() {
        let cache = LiveCache::default();
        cache.clear_invalidation();
        assert!(!cache.invalidated());
        cache.invalidate_stack();
        assert!(cache.invalidated());
        let clean = CleanKey {
            rect: (0, 0, 100, 80),
            size: (25, 20),
            blur_percent: 40,
        };
        assert!(!no_op_refresh(
            Some(clean),
            clean.rect,
            clean.size,
            clean.blur_percent,
            cache.invalidated()
        ));
    }

    #[test]
    fn no_op_refresh_needs_same_geometry_and_no_invalidation() {
        let clean = CleanKey {
            rect: (0, 0, 100, 80),
            size: (25, 20),
            blur_percent: 40,
        };
        assert!(no_op_refresh(
            Some(clean),
            clean.rect,
            clean.size,
            clean.blur_percent,
            false
        ));
        assert!(!no_op_refresh(
            None,
            clean.rect,
            clean.size,
            clean.blur_percent,
            false
        ));
        assert!(!no_op_refresh(
            Some(clean),
            (1, 0, 100, 80),
            clean.size,
            clean.blur_percent,
            false
        ));
        assert!(!no_op_refresh(
            Some(clean),
            clean.rect,
            (25, 21),
            clean.blur_percent,
            false
        ));
        assert!(!no_op_refresh(
            Some(clean),
            clean.rect,
            clean.size,
            41,
            false
        ));
        assert!(
            !no_op_refresh(
                Some(clean),
                clean.rect,
                clean.size,
                clean.blur_percent,
                true
            ),
            "damage or a property change forces a real refresh"
        );
    }

    #[test]
    fn forgotten_composition_is_sent_again() {
        // Regression: a surface whose backdrop was cleared on hide got `Unchanged` back for the
        // pixels cached before the clear, so the shown dock never reinstalled its backdrop.
        let pixels = vec![0x20_u8; 256];
        let base = (hash_pixels(&pixels), (8, 8), (0, 0, 100, 80), 40);
        let mut last = None;
        assert!(!is_unchanged(&mut last, base));
        assert!(is_unchanged(&mut last, base), "same pixels are skipped");
        forget_key(&mut last);
        assert!(
            !is_unchanged(&mut last, base),
            "after a forget the same pixels are composed and sent again"
        );
    }

    #[test]
    fn overlap_excludes_touching_edges() {
        assert!(overlaps((0, 0, 10, 10), (9, 9, 5, 5)));
        assert!(!overlaps((0, 0, 10, 10), (10, 0, 5, 5)));
        assert!(!overlaps((0, 0, 10, 10), (0, 10, 5, 5)));
    }

    #[test]
    fn unchanged_composition_is_skipped_only_when_every_input_matches() {
        let pixels = vec![0x20_u8; 256];
        let key =
            |bytes: &[u8], size: (u32, u32), rect, blur| (hash_pixels(bytes), size, rect, blur);
        let mut last = None;
        let base = key(&pixels, (8, 8), (0, 0, 100, 80), 40);
        assert!(
            !is_unchanged(&mut last, base),
            "first composition is never skipped"
        );
        assert!(is_unchanged(&mut last, base), "zero damage is a no-op");
        let mut moved = pixels.clone();
        moved[0] ^= 0x01;
        assert!(!is_unchanged(
            &mut last,
            key(&moved, (8, 8), (0, 0, 100, 80), 40)
        ));
        assert!(!is_unchanged(
            &mut last,
            key(&moved, (8, 8), (1, 0, 100, 80), 40)
        ));
        assert!(!is_unchanged(
            &mut last,
            key(&moved, (8, 8), (1, 0, 100, 80), 41)
        ));
        assert!(!is_unchanged(
            &mut last,
            key(&moved, (8, 9), (1, 0, 100, 80), 41)
        ));
    }

    #[test]
    fn hash_changes_with_any_sampled_byte_and_not_otherwise() {
        let base = vec![0x20_u8; 256];
        let mut changed = base.clone();
        changed[255] ^= 1;
        assert_eq!(hash_pixels(&base), hash_pixels(&base.clone()));
        assert_ne!(hash_pixels(&base), hash_pixels(&changed));
    }

    #[test]
    fn hash_covers_every_byte_including_the_word_tail() {
        // 8-byte folding: lengths that are not multiples of 8 must still hash their tail bytes,
        // and a byte inside a full word must change the hash.
        for len in [0_usize, 1, 7, 8, 9, 13, 16, 31] {
            let base = (0..len).map(|i| i as u8).collect::<Vec<u8>>();
            assert_eq!(hash_pixels(&base), hash_pixels(&base.clone()), "len {len}");
            for at in 0..len {
                let mut changed = base.clone();
                changed[at] ^= 0x80;
                assert_ne!(
                    hash_pixels(&base),
                    hash_pixels(&changed),
                    "len {len} byte {at}"
                );
            }
        }
        assert_ne!(hash_pixels(&[0; 8]), hash_pixels(&[0; 9]));
    }

    /// The frames slice `compose` borrows after a frame change: only the invalidated list is
    /// replaced, and the unchanged stacking slice keeps its identity (no per-refresh Vec clone).
    #[test]
    fn compose_after_frame_change_reuses_the_stacking_slice() {
        let mut cache = LiveCache::default();
        let frames = store_frames(&mut cache, vec![0x10, 0x11]);
        let stack = store_stack(&mut cache, vec![0x10, 0x11, 0x12]);
        assert!(Rc::ptr_eq(&frames, &cached_frames(&cache).unwrap()));
        cache.invalidate_frames();
        assert!(
            cached_frames(&cache).is_none(),
            "frame change forces a property read"
        );
        let next = store_frames(&mut cache, vec![0x10, 0x11, 0x13]);
        assert_eq!(&*next, &[0x10, 0x11, 0x13]);
        assert!(!Rc::ptr_eq(&frames, &next));
        assert!(
            Rc::ptr_eq(&stack, &cached_stack(&cache).unwrap()),
            "the unchanged stack must not be copied"
        );
    }

    /// The stack slice `frames_behind` borrows after a root restack: the frame list is preserved.
    #[test]
    fn compose_after_stack_change_reuses_the_frame_slice() {
        let mut cache = LiveCache::default();
        let frames = store_frames(&mut cache, vec![0x20, 0x21]);
        let stack = store_stack(&mut cache, vec![0x20, 0x21, 0x22]);
        cache.invalidate_stack();
        assert!(
            cached_stack(&cache).is_none(),
            "stack change forces QueryTree"
        );
        let next = store_stack(&mut cache, vec![0x22, 0x20, 0x21]);
        assert_eq!(&*next, &[0x22, 0x20, 0x21]);
        assert!(!Rc::ptr_eq(&stack, &next));
        assert!(
            Rc::ptr_eq(&frames, &cached_frames(&cache).unwrap()),
            "the unchanged frame list must not be copied"
        );
    }

    /// A property refresh stores the new slice once; each refresh then only clones the refcount.
    #[test]
    fn compose_after_property_refresh_keeps_the_same_frame_slice() {
        let mut cache = LiveCache::default();
        let frames = store_frames(&mut cache, vec![0x30, 0x31]);
        let borrowed = cached_frames(&cache).unwrap();
        assert!(Rc::ptr_eq(&frames, &borrowed));
        assert_eq!(
            Rc::strong_count(&frames),
            3,
            "cache and two borrowers, no Vec copy"
        );
        assert!(!cache.frames_dirty.get());
    }

    const WATCH_BITS: c_long = (1 << 19) | (1 << 17) | (1 << 22);
    const SCENE_BITS: c_long = (1 << 19) | (1 << 22);

    #[test]
    fn root_mask_is_the_union_of_live_claims() {
        let mut claims = RootClaims::default();
        claims.set(ROOT_WATCH_CLAIM, WATCH_BITS);
        claims.set(1, SCENE_BITS);
        assert_eq!(claims.take_change(), Some(WATCH_BITS | SCENE_BITS));
        assert_eq!(
            claims.take_change(),
            None,
            "an unchanged union selects nothing"
        );
        claims.set(2, SCENE_BITS);
        assert_eq!(
            claims.take_change(),
            None,
            "a second scene adds no new bits"
        );
    }

    #[test]
    fn releasing_one_scene_keeps_the_root_watch_and_other_scenes() {
        // Regression: a scene's release selected root mask 0, silencing the surface controller's
        // root watch and every other scene's events.
        let mut claims = RootClaims::default();
        claims.set(ROOT_WATCH_CLAIM, WATCH_BITS);
        claims.set(1, SCENE_BITS);
        claims.set(2, SCENE_BITS);
        claims.take_change();
        claims.remove(1);
        assert_eq!(
            claims.take_change(),
            None,
            "scene 2 still holds the same bits"
        );
        claims.remove(2);
        assert_eq!(
            claims.take_change(),
            Some(WATCH_BITS),
            "the watch keeps its bits once the scene bits go"
        );
        assert_eq!(claims.claims, vec![(ROOT_WATCH_CLAIM, WATCH_BITS)]);
        claims.remove(ROOT_WATCH_CLAIM);
        assert_eq!(
            claims.take_change(),
            Some(0),
            "the last release clears the mask"
        );
    }

    #[test]
    fn setting_a_claim_replaces_its_bits() {
        let mut claims = RootClaims::default();
        claims.set(1, WATCH_BITS);
        claims.take_change();
        claims.set(1, SCENE_BITS);
        assert_eq!(claims.take_change(), Some(SCENE_BITS));
        assert_eq!(claims.claims.len(), 1);
    }

    #[test]
    fn unrelated_root_children_do_not_invalidate_the_composition() {
        let cache = LiveCache::default();
        cache.clear_invalidation();
        let frames = [0x400];
        let ctx = context(&cache, &frames, &[], (0, 0, 100, 100));
        assert_eq!(
            classify_event(&root_event(MAP_NOTIFY, 0x777), &ctx),
            (true, false)
        );
        assert!(
            !cache.invalidated(),
            "an unlisted map keeps the root order cached"
        );
        assert_eq!(
            classify_event(&root_event(MAP_NOTIFY, 0x400), &ctx),
            (true, true)
        );
        assert!(cache.stack_dirty.get());
        cache.clear_invalidation();
        assert_eq!(
            classify_event(&root_event(MAP_NOTIFY, 0x500), &ctx),
            (true, true),
            "our own top-level is always ordered against the frames"
        );
        assert!(cache.stack_dirty.get());
    }

    #[test]
    fn identical_frame_list_changes_nothing() {
        let mut cache = LiveCache::default();
        let first = settle_frames(&mut cache, vec![0x10, 0x11]);
        cache.clear_invalidation();
        cache.invalidate_frames();
        let again = settle_frames(&mut cache, vec![0x10, 0x11]);
        assert!(Rc::ptr_eq(&first, &again), "an equal list keeps its slice");
        assert!(
            !cache.invalidated(),
            "a rewritten but equal list stales nothing"
        );
    }

    #[test]
    fn changed_frame_list_stales_pixels_and_root_order_and_requeries_new_windows() {
        let mut cache = LiveCache::default();
        settle_frames(&mut cache, vec![0x10, 0x11]);
        cache.attrs.insert(0x10, Some((0, 0, 10, 10)));
        cache.clear_invalidation();
        cache.invalidate_frames();
        let next = settle_frames(&mut cache, vec![0x10, 0x12]);
        assert_eq!(&*next, &[0x10, 0x12]);
        assert!(cache.damaged.get());
        assert!(cache.stack_dirty.get());
        assert!(
            cache.dirty_windows.borrow().contains(&0x12),
            "a newly listed window is re-queried"
        );
        assert!(
            !cache.dirty_windows.borrow().contains(&0x10),
            "a window that stayed listed keeps its cached attributes"
        );
    }
}
