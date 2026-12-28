use std::collections::HashMap;
use std::ffi::CString;
use std::os::raw::c_ulong;

use crate::external_drawable::match_argb32_visual;
use crate::ffi::dynamic_library::DynamicLibrary;
use crate::xlib::{Display, Visual, Window, XInternAtom};

use super::window_material;

#[repr(C)]
struct XRenderDirectProbe {
    red: u16,
    red_mask: u16,
    green: u16,
    green_mask: u16,
    blue: u16,
    blue_mask: u16,
    alpha: u16,
    alpha_mask: u16,
}

#[repr(C)]
struct XRenderFormatProbe {
    pict_type: i32,
    depth: i32,
    direct: XRenderDirectProbe,
    colormap: c_ulong,
}

static MASK_BY_VISUAL: std::sync::OnceLock<std::sync::Mutex<HashMap<(usize, c_ulong), u32>>> =
    std::sync::OnceLock::new();

fn visual_mask_cache() -> &'static std::sync::Mutex<HashMap<(usize, c_ulong), u32>> {
    MASK_BY_VISUAL.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Per-display generation counters fencing all these caches against a
/// purge racing a probe. A probe captures its display's generation before
/// querying X (`visual_alpha_mask` / `compositor_detection`); the purge
/// bumps it while retaining. The probe inserts only if the generation is
/// unchanged, so a value queried before a concurrent same-display purge
/// is returned to its caller but never stored — without the fence it
/// would re-insert after the retain and survive into address reuse.
/// `X11App` is `!Send` (the `Rc<RefCell<_>>` xcursor field), so in-repo
/// owners serialize create/drop on one thread; the fence covers the
/// remaining static-constructor path, where `new_surface` takes the raw
/// display pointer and a second creator on the same live display can
/// overlap another app's drop. Entries are never removed (removal would
/// reset an address to generation 0 and re-open the race); one small
/// entry per distinct display address is the cost. Only the purge
/// inserts an entry (`entry(..).or_insert` in
/// `forget_visual_alpha_masks_for_display`, reached from `X11App::drop`
/// and the `new_surface` error path); probes only read via
/// `cache_generation_for`, and this module never opens a display
/// (`new_surface` takes a caller-owned raw display), so repeated
/// surfaces on one display reuse the single entry and growth is bounded
/// by the distinct displays a process ever purges — one entry, reused.
/// Lock order:
/// generations before either cache lock, and the purge holds it across
/// bump + retain so check-and-insert is atomic against both.
static CACHE_GENERATIONS: std::sync::OnceLock<std::sync::Mutex<HashMap<usize, u64>>> =
    std::sync::OnceLock::new();

fn cache_generations() -> &'static std::sync::Mutex<HashMap<usize, u64>> {
    CACHE_GENERATIONS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn cache_generation_for(display_key: usize) -> u64 {
    cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&display_key)
        .copied()
        .unwrap_or(0)
}

/// Drop every cached alpha mask for `display`.
///
/// The cache keys on the raw Display pointer. Every owner drops its
/// `X11App` before `XCloseDisplay` (runtime close sites and
/// `SurfaceController::drop` both do), so purging here — plus on the
/// `new_surface` error path, where no app exists to drop — runs before
/// the address can be reused by a different server's Display, whose
/// visual IDs could otherwise hit a stale format. Clearing while other
/// apps still share the display is harmless: masks are only read during
/// surface creation, so a later surface re-queries XRender. The same
/// purge drops cached compositor detection, so a later surface also
/// re-checks selection ownership and the backdrop property, and the
/// cached ARGB visual match, so it re-scans the visual list. Mutex-only;
/// safe on the broken-connection drop path.
pub(crate) fn forget_visual_alpha_masks_for_display(display: *mut Display) {
    let key = display as usize;
    // Bump first, under the generation lock held across both retains:
    // a probe that captured the old generation cannot insert after this.
    let mut generations = cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let generation = generations.entry(key).or_insert(0);
    *generation = generation.wrapping_add(1);
    // 0 is reserved for an absent entry (never-purged display), so a
    // wrapping bump must skip it rather than alias that default. The
    // only callers are `X11App::drop` and the `new_surface` error path
    // above (one bump per drop/failed creation, no loop in this file),
    // so reaching `u64::MAX` is unreachable in a process lifetime; a
    // full `2^64`-purge cycle back to a captured value remains
    // theoretical for the same reason.
    if *generation == 0 {
        *generation = 1;
    }
    visual_mask_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .retain(|(cached_display, _), _| *cached_display != key);
    compositor_detection_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .retain(|(cached_display, _), _| *cached_display != key);
    argb_visual_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .retain(|(cached_display, _), _| *cached_display != key);
}

/// ARGB32 visual lookup cached per `(display, screen)`.
type ArgbVisualCache = HashMap<(usize, i32), Option<usize>>;

static ARGB_VISUAL_BY_DISPLAY_SCREEN: std::sync::OnceLock<std::sync::Mutex<ArgbVisualCache>> =
    std::sync::OnceLock::new();

fn argb_visual_cache() -> &'static std::sync::Mutex<ArgbVisualCache> {
    ARGB_VISUAL_BY_DISPLAY_SCREEN.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// `match_argb32_visual` for `screen`, cached per display.
///
/// The server's visual set is fixed for a connection's lifetime (libX11
/// scans the list it recorded at `XOpenDisplay`, no roundtrip), and the
/// matched `Visual` points into that list, so both the match and a
/// `None` are display-static. Without this cache every surface creation
/// re-scans the list via `XMatchVisualInfo`; with it the scan runs once
/// per (display, screen), the lock is held only for lookup/insertion
/// (never across the scan), and the purge above drops the entry before
/// the display address can be reused. Stored as `usize` because
/// `*mut Visual` is not `Send`; the pointer is only dereferenced by
/// callers while the display is live, as with the raw match.
pub(crate) fn cached_argb32_visual(display: *mut Display, screen: i32) -> Option<*mut Visual> {
    if display.is_null() {
        return None;
    }
    let key = (display as usize, screen);
    let generation = cache_generation_for(key.0);
    let cache = argb_visual_cache();
    let cached = {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&key)
            .copied()
    };
    if let Some(visual) = cached {
        return visual.map(|address| address as *mut Visual);
    }
    let visual = match_argb32_visual(display, screen);
    let generations = cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if generations.get(&key.0).copied().unwrap_or(0) == generation {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(key, visual.map(|address| address as usize));
    }
    visual
}

/// `(compositor_backdrop, compositor)` cached per `(display, screen)`.
type CompositorCache = HashMap<(usize, i32), (bool, bool)>;

static COMPOSITOR_BY_DISPLAY_SCREEN: std::sync::OnceLock<std::sync::Mutex<CompositorCache>> =
    std::sync::OnceLock::new();

fn compositor_detection_cache() -> &'static std::sync::Mutex<CompositorCache> {
    COMPOSITOR_BY_DISPLAY_SCREEN.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// `(compositor_backdrop, compositor)` for `screen`.
///
/// Asymmetric staleness: a `true` component is sticky for this display's
/// lifetime and cleared only by the purge in
/// `forget_visual_alpha_masks_for_display` (on app drop / `new_surface`
/// error), so a compositor stopping after detection is not noticed until
/// then — accepted, as for the visual-mask cache. A `false` component is
/// not trusted: it is re-probed on every surface creation and merged
/// monotonically (`cached | fresh`), so a compositor or backdrop that
/// starts after the first surface is picked up by the next surface
/// instead of stranding it on the opaque/shape fallback. Surface
/// creation is rare (never per frame), so the re-probe cost when a
/// component is still false — one property read plus one selection-owner
/// query, each at most a couple of roundtrips — is negligible; once both
/// components are `true` no query runs at all.
///
/// # Safety
///
/// `display` must be live and `root` must be its root window for `screen`.
pub(super) unsafe fn compositor_detection(
    display: *mut Display,
    screen: i32,
    root: Window,
) -> (bool, bool) {
    if display.is_null() {
        return (false, false);
    }
    let key = (display as usize, screen);
    // Captured before the queries below; see `CACHE_GENERATIONS`.
    let generation = cache_generation_for(key.0);
    let cache = compositor_detection_cache();
    // Scoped so the guard drops before the queries below: concurrent
    // first surfaces may then both query and race to insert the same
    // value, which is benign (same pattern as `visual_alpha_mask`).
    let cached = {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&key)
            .copied()
    };
    if cached == Some((true, true)) {
        return (true, true);
    }
    // No lock is held across the queries below: `cache_generation_for`
    // dropped the generation guard on return and the lookup block above
    // dropped the cache guard, so a concurrent purge or surface creation
    // is not blocked for the duration of these X roundtrips.
    // SAFETY: forwarded from this function's contract.
    let backdrop = unsafe { window_material::read_compositor_backdrop(display, root) };
    let name =
        CString::new(format!("_NET_WM_CM_S{screen}")).expect("static compositor atom without NUL");
    let atom = unsafe { XInternAtom(display, name.as_ptr(), 1) };
    let compositor =
        atom != 0 && unsafe { crate::xlib_ext::XGetSelectionOwner(display, atom) } != 0;
    // Monotone per component: a previously observed `true` stays cached
    // (see the staleness note above); a `false` yields to the fresh probe.
    let (cached_backdrop, cached_compositor) = cached.unwrap_or((false, false));
    let detection = (cached_backdrop || backdrop, cached_compositor || compositor);
    // Merge under the lock too: a concurrent probe may have stored a
    // `true` component after our snapshot, and overwriting it would
    // regress a sticky component.
    // Generation check and insert under the generation lock (lock order:
    // generations before the cache), so a purge cannot slip its retain
    // between them. On a raced purge the fresh result is still returned,
    // just not cached; the next surface re-probes.
    let generations = cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if generations.get(&key.0).copied().unwrap_or(0) == generation {
        let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
        let entry = guard.entry(key).or_insert((false, false));
        *entry = (entry.0 || detection.0, entry.1 || detection.1);
        *entry
    } else {
        detection
    }
}

pub(super) unsafe fn visual_alpha_mask(display: *mut Display, visual: *mut Visual) -> u32 {
    // A null display cannot be queried (libXrender would dereference it);
    // like a null visual, return 0 uncached before any cache or X query.
    if display.is_null() || visual.is_null() {
        return 0;
    }
    // Per-visual results are cached process-wide: VisualIDs are assigned by
    // the server, stable for the connection's lifetime, and only finitely
    // many visuals exist per connection. The display pointer is part of
    // the key so formats from one connection are never reused for a visual
    // of another, and entries are purged when the display's apps drop (see
    // `forget_visual_alpha_masks_for_display`) so a reused Display address
    // cannot inherit them. A null format
    // (a visual with no alpha) is cached as a 0 entry, distinct from a
    // function-resolution failure below, which is process-wide, logged
    // once, and not stored per visual. The lock is held only for lookup
    // and insertion, never across the XRender call.
    #[repr(C)]
    struct VisualProbe {
        visualid: c_ulong,
    }
    // SAFETY: `visual` is a valid `Visual` for `display` (the only caller
    // passes a visual matched/defaulted from that display); `visualid` is
    // the first field of libX11's documented `Visual` layout.
    let visual_id = unsafe { (*(visual as *const VisualProbe)).visualid };
    let key = (display as usize, visual_id);
    // Captured before the XRender query below; see `CACHE_GENERATIONS`.
    let generation = cache_generation_for(key.0);
    let cache = visual_mask_cache();
    // Scoped so the guard is dropped before the query below, not merely
    // after the `if let`: two threads may then both query the same visual
    // and race to insert the same mask, which is benign.
    let cached = {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&key)
            .copied()
    };
    if let Some(mask) = cached {
        return mask;
    }
    // `open_nodelete` loads libXrender with explicit
    // `RTLD_NOW | RTLD_LOCAL | RTLD_NODELETE` (retaining the handle instead
    // where NODELETE is unavailable): NOW resolves relocations at load, LOCAL
    // avoids interposing libXrender internals, and NODELETE keeps it mapped
    // after the handle drops. That retention is required because calling
    // XRenderFindVisualFormat registers an XESetCloseDisplay hook on
    // `display` that jumps into libXrender, so unmapping it before
    // XCloseDisplay would SIGSEGV. `symbol` validates the name, null/dlerror
    // result and pointer size before any transmute. Any load/lookup failure
    // yields mask 0, as the previous raw-dlopen loop did.
    //
    // The resolution itself is cached process-wide (address, or 0 on
    // failure): `new_surface` is the only caller, so on a healthy install
    // this saves one dlopen/dlsym pair per surface, and on a broken install
    // (libXrender missing) it replaces a silent dlopen retry on every
    // surface with one logged failure. Per-visual results are cached
    // above, so the format query below runs at most once per visual.
    type FindFn = unsafe extern "C" fn(*mut Display, *mut Visual) -> *mut XRenderFormatProbe;
    static FIND_VISUAL_FORMAT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let address = *FIND_VISUAL_FORMAT.get_or_init(|| {
        let resolve = || -> Result<FindFn, String> {
            let library = DynamicLibrary::open_nodelete(&["libXrender.so.1", "libXrender.so"])?;
            // SAFETY: the name is a static NUL-terminated string naming a
            // function and `FindFn` is its exact C signature. `library` is
            // dropped at the end of this closure, but `open_nodelete`
            // retains it mapped (NODELETE/retention), so the returned
            // pointer stays callable for the process lifetime.
            unsafe { library.symbol::<FindFn>(b"XRenderFindVisualFormat\0") }
        };
        match resolve() {
            Ok(func) => func as usize,
            Err(error) => {
                eprintln!("FLAMEWM_RENDER_ALPHA_MASK unavailable reason={error}; mask=0");
                0
            }
        }
    });
    if address == 0 {
        return 0;
    }
    // SAFETY: `address` is nonzero only after `symbol` validated a
    // pointer-sized result for `FindFn`'s exact C signature, and the
    // library stays mapped as above. `usize` is also pointer-sized.
    let func: FindFn = unsafe { std::mem::transmute_copy(&address) };
    let format = unsafe { func(display, visual) };
    let mask = if format.is_null() {
        0
    } else {
        unsafe { u32::from((*format).direct.alpha_mask) }
    };
    // Generation check and insert under the generation lock (lock order:
    // generations before the cache), so a purge cannot slip its retain
    // between them. On a raced purge the queried mask is still returned
    // to this caller, just not cached; the next surface re-queries.
    let generations = cache_generations()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if generations.get(&key.0).copied().unwrap_or(0) == generation {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(key, mask);
    }
    mask
}
