use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::os::raw::c_int;

use crate::config::X11WindowRole;
use crate::xlib::{
    Atom, Display, PROP_MODE_REPLACE, Window, XChangeProperty, XDisplayHeight, XDisplayWidth,
    XFontStructHead, XInternAtom, XLoadQueryFont, XRootWindow,
};
use crate::xshape::XShapeBridge;

pub(super) fn shape_available(display: *mut Display) -> bool {
    unsafe { XShapeBridge::new(display).is_ok() }
}

pub(super) fn composited_argb_for_surface<T>(
    role: X11WindowRole,
    compositor: bool,
    compositor_backdrop: bool,
    core_requested: bool,
    supported_argb: Option<T>,
) -> Option<T> {
    if !core_requested
        && ((compositor && matches!(role, X11WindowRole::Dock | X11WindowRole::Overlay))
            || compositor_backdrop)
    {
        supported_argb
    } else {
        None
    }
}

/// Live root window size of `screen` (`XGetGeometry`), clamped to at least 1x1. The single owner
/// of root-size reads: Xlib's cached screen size is not refreshed by a RandR mode change, so it is
/// only the fallback when the query fails.
pub(crate) fn display_extent(display: *mut Display, screen: i32) -> (u32, u32) {
    let root = unsafe { XRootWindow(display, screen) };
    let (mut root_return, mut x, mut y) = (0, 0, 0);
    let (mut width, mut height, mut border, mut depth) = (0u32, 0u32, 0u32, 0u32);
    let status = unsafe {
        crate::xlib_ext::XGetGeometry(
            display,
            root,
            &mut root_return,
            &mut x,
            &mut y,
            &mut width,
            &mut height,
            &mut border,
            &mut depth,
        )
    };
    let (cached_w, cached_h) = unsafe {
        (
            XDisplayWidth(display, screen),
            XDisplayHeight(display, screen),
        )
    };
    live_extent_or_cached(status != 0, (width, height), (cached_w, cached_h))
}

/// Picks the live query result when it succeeded with a non-empty size, else the cached size.
/// Both results are clamped to at least 1x1.
pub(super) fn live_extent_or_cached(
    queried: bool,
    live: (u32, u32),
    cached: (i32, i32),
) -> (u32, u32) {
    let (w, h) = if queried && live.0 > 0 && live.1 > 0 {
        live
    } else {
        (cached.0.max(0) as u32, cached.1.max(0) as u32)
    };
    (w.max(1), h.max(1))
}

thread_local! {
    /// Atom ids per display address, then per name. Only non-zero ids are stored: once the server
    /// has an id it never changes, while a `0` answer may turn non-zero later.
    static ATOM_CACHE: RefCell<HashMap<usize, HashMap<String, Atom>>> =
        RefCell::new(HashMap::new());
}

/// Interns a static atom name; `0` when the server refuses it.
pub(super) fn intern_atom(display: *mut Display, name: &str) -> Atom {
    intern_cached(display, name, false)
}

/// Interns `name` on `display` (`only_if_exists` as in `XInternAtom`), answering from the cache
/// after the first lookup on this thread. Property writers call this on every window and every
/// show, so a cached id saves one server round trip per name.
///
/// The cache is keyed by the display's address: a connection to a different server that reuses a
/// closed display's address would see stale ids unless the owner purges it first
/// (`forget_atoms_for_display`, called from `X11App::drop`).
pub(crate) fn intern_cached(display: *mut Display, name: &str, only_if_exists: bool) -> Atom {
    let key = display as usize;
    let cached = ATOM_CACHE.with(|cache| {
        cache
            .borrow()
            .get(&key)
            .and_then(|names| names.get(name))
            .copied()
    });
    if let Some(atom) = cached {
        return atom;
    }
    let Ok(c_name) = CString::new(name) else {
        return 0;
    };
    let atom = unsafe { XInternAtom(display, c_name.as_ptr(), c_int::from(only_if_exists)) };
    if atom != 0 {
        ATOM_CACHE.with(|cache| {
            cache
                .borrow_mut()
                .entry(key)
                .or_default()
                .insert(name.to_owned(), atom);
        });
    }
    atom
}

/// Drops this thread's cached atom ids for `display`. `X11App::drop` calls it before the owner
/// closes the connection, so a Display address reused by a later connection starts empty. A missed
/// purge costs one `XInternAtom` per name, never a wrong id.
pub(crate) fn forget_atoms_for_display(display: *mut Display) {
    let key = display as usize;
    let _ = ATOM_CACHE.try_with(|cache| cache.borrow_mut().remove(&key));
}

/// Replaces `property` on `window` with `nelements` items of `format` bits (PROP_MODE_REPLACE).
///
/// # Safety
///
/// `data` must point to `nelements * format / 8` readable bytes, and `display` must be live.
pub(super) unsafe fn replace_property(
    display: *mut Display,
    window: Window,
    property: Atom,
    type_: Atom,
    format: c_int,
    data: *const u8,
    nelements: c_int,
) {
    unsafe {
        XChangeProperty(
            display,
            window,
            property,
            type_,
            format,
            PROP_MODE_REPLACE,
            data,
            nelements,
        );
    }
}

/// Loads the core X bitmap fonts used by the core-text fallback, keyed by size bucket. A missing
/// face is skipped; a server with none of them falls back to `fixed` at bucket 13.
///
/// # Safety
///
/// `display` must be a live Xlib display that outlives the returned font handles.
pub(super) unsafe fn load_core_fonts(display: *mut Display) -> HashMap<u8, *mut XFontStructHead> {
    let mut fonts = HashMap::new();
    for (bucket, name) in [
        (10u8, "6x10"),
        (13u8, "6x13"),
        (15u8, "9x15"),
        (20u8, "10x20"),
    ] {
        let name = CString::new(name).expect("static font name contains no NUL");
        // SAFETY: `display` is live per this function's contract; `name` outlives the call.
        let font = unsafe { XLoadQueryFont(display, name.as_ptr()) };
        if !font.is_null() {
            fonts.insert(bucket, font);
        }
    }
    if fonts.is_empty() {
        let fixed = CString::new("fixed").expect("static font name contains no NUL");
        // SAFETY: same contract as the loop above.
        let font = unsafe { XLoadQueryFont(display, fixed.as_ptr()) };
        if !font.is_null() {
            fonts.insert(13, font);
        }
    }
    if fonts.is_empty() {
        eprintln!(
            "flamewm-render-x11: no core X font available; skipping core text; blast_radius=works:non-text-ui|degraded:core-text"
        );
    }
    fonts
}
