//! Logical <-> X pixel boundary for the XWayland device scale (issue #501).
//!
//! FlameWM X11 clients lay out in logical pixels. When the compositor runs XWayland at the output
//! scale, it publishes that scale as `_FLAMEWM_DEVICE_SCALE` (thousandths) on the root window, so one
//! X pixel is one device pixel. An absent or malformed property means 1.0: a plain X11 session keeps
//! its exact pixel geometry. Window geometry crosses this boundary: `to_x` on the way out, `from_x`
//! on the way in.

use std::os::raw::{c_int, c_long, c_ulong, c_void};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::xlib::{Atom, Display, Window, XDefaultScreen, XEvent, XFree, XRootWindow};
use crate::xlib_ext::XGetWindowProperty;

/// The compositor publishes the scale in thousandths of a unit.
const UNIT: u32 = 1000;
const SUCCESS: c_int = 0;
const FALSE: c_int = 0;
/// Predefined `XA_CARDINAL` atom.
const XA_CARDINAL: Atom = 6;
const PROPERTY_NOTIFY: c_int = 28;
/// `PropertyChangeMask` (`1L << 22`).
const PROPERTY_CHANGE_MASK: c_long = 1 << 22;
/// Root-watch claim of this module. Scene claims count up from 1 (`new_root_claim`), so the top id
/// never collides with them.
const WATCH_CLAIM: u64 = u64::MAX;

static DEVICE_SCALE_THOUSANDTHS: AtomicU32 = AtomicU32::new(UNIT);

/// The XWayland device scale last read by [`refresh`]; 1.0 until the compositor publishes one.
pub fn device_scale() -> f64 {
    f64::from(DEVICE_SCALE_THOUSANDTHS.load(Ordering::Relaxed)) / f64::from(UNIT)
}

/// Logical length to X pixels.
pub fn to_x(logical: i32) -> i32 {
    scale(logical, device_scale())
}

/// X pixel length to logical.
pub fn from_x(pixels: i32) -> i32 {
    scale(pixels, 1.0 / device_scale())
}

/// Unsigned logical length to X pixels.
pub fn to_x_u(logical: u32) -> u32 {
    scale_u(logical, device_scale())
}

/// Unsigned X pixel length to logical.
pub fn from_x_u(pixels: u32) -> u32 {
    scale_u(pixels, 1.0 / device_scale())
}

/// Re-reads `_FLAMEWM_DEVICE_SCALE` from the root window of `display` into the cache. Absent or
/// malformed means 1.0. One property round trip, so call it from relayout paths, not per frame.
///
/// # Safety
/// `display` must be a live Xlib display connection.
pub unsafe fn refresh(display: *mut Display) {
    let thousandths = unsafe { read_thousandths(display) }.unwrap_or(UNIT);
    DEVICE_SCALE_THOUSANDTHS.store(thousandths, Ordering::Relaxed);
}

/// # Safety
/// `display` must be a live Xlib display connection.
unsafe fn read_thousandths(display: *mut Display) -> Option<u32> {
    let atom = crate::app::intern_cached(display, "_FLAMEWM_DEVICE_SCALE", true);
    if atom == 0 {
        return None;
    }
    let root = unsafe { XRootWindow(display, XDefaultScreen(display)) };
    let mut actual_type: Atom = 0;
    let mut actual_format: c_int = 0;
    let mut item_count: c_ulong = 0;
    let mut bytes_after: c_ulong = 0;
    let mut data: *mut u8 = ptr::null_mut();
    let status = unsafe {
        XGetWindowProperty(
            display,
            root,
            atom,
            0,
            1,
            FALSE,
            XA_CARDINAL,
            &mut actual_type,
            &mut actual_format,
            &mut item_count,
            &mut bytes_after,
            &mut data,
        )
    };
    let value = if status == SUCCESS
        && actual_type == XA_CARDINAL
        && actual_format == 32
        && item_count >= 1
        && !data.is_null()
    {
        // Xlib stores 32-bit items as C longs.
        let raw = unsafe { *data.cast::<c_long>() };
        u32::try_from(raw).ok().filter(|value| *value >= 1)
    } else {
        None
    };
    if !data.is_null() {
        unsafe { XFree(data.cast::<c_void>()) };
    }
    value
}

/// Selects `PropertyChange` on the root for this process, so a republished device scale arrives as
/// a `PropertyNotify` (see [`is_scale_event`]). The union of masks shared with the other root
/// claims is what gets selected.
///
/// # Safety
/// `display` must be a live Xlib display connection.
pub unsafe fn watch(display: *mut Display) {
    // SAFETY: `display` is live per the caller contract.
    let root = unsafe { XRootWindow(display, XDefaultScreen(display)) };
    unsafe {
        crate::app::live_backdrop::set_root_claim(display, root, WATCH_CLAIM, PROPERTY_CHANGE_MASK)
    };
}

/// Drops the claim made by [`watch`]. Call before the display closes.
///
/// # Safety
/// `display` must be a live Xlib display connection.
pub unsafe fn unwatch(display: *mut Display) {
    // SAFETY: `display` is live per the caller contract.
    let root = unsafe { XRootWindow(display, XDefaultScreen(display)) };
    unsafe { crate::app::live_backdrop::release_root_claim(display, root, WATCH_CLAIM) };
}

/// Leading fields of `XPropertyEvent`, which every `PropertyNotify` shares. Read through a pointer
/// so `XEvent` needs no new union member. Field types match Xlib's on both LP64 and ILP32.
#[repr(C)]
#[allow(dead_code)]
struct PropertyPrefix {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: Window,
    atom: Atom,
}

/// Whether `event` is a `PropertyNotify` for `_FLAMEWM_DEVICE_SCALE` on the root of `display`.
///
/// # Safety
/// `display` must be live and `event` a complete event read from it.
pub unsafe fn is_scale_event(display: *mut Display, event: &XEvent) -> bool {
    // SAFETY: `type_` is the first member of every `XEvent` variant.
    if unsafe { event.type_ } != PROPERTY_NOTIFY {
        return false;
    }
    // SAFETY: a PropertyNotify event is laid out as `PropertyPrefix` at the start of the union.
    let note = unsafe { &*(event as *const XEvent).cast::<PropertyPrefix>() };
    // SAFETY: `display` is live per the caller contract.
    let root = unsafe { XRootWindow(display, XDefaultScreen(display)) };
    let atom = crate::app::intern_cached(display, "_FLAMEWM_DEVICE_SCALE", true);
    atom != 0 && note.window == root && note.atom == atom
}

/// Logical viewport of a `width` x `height` device-pixel window at UI `scale`.
pub fn logical_viewport(width: u32, height: u32, scale: f32) -> (f32, f32) {
    (width as f32 / scale, height as f32 / scale)
}

fn scale(value: i32, factor: f64) -> i32 {
    (f64::from(value) * factor).round() as i32
}

fn scale_u(value: u32, factor: f64) -> u32 {
    (f64::from(value) * factor).round() as u32
}

#[cfg(test)]
mod tests {
    use super::{scale, scale_u};

    #[test]
    fn unit_factor_is_identity() {
        assert_eq!(scale(55, 1.0), 55);
        assert_eq!(scale(-7, 1.0), -7);
        assert_eq!(scale_u(1920, 1.0), 1920);
    }

    #[test]
    fn panel_thickness_round_trips_at_125_percent() {
        // 44 css px at ui 1.25 is 55 logical; 55 logical is 69 device px; 69 px is 55 logical again.
        assert_eq!(scale(55, 1.25), 69);
        assert_eq!(scale(69, 1.0 / 1.25), 55);
        assert_eq!(scale_u(1920, 1.25), 2400);
        assert_eq!(scale_u(2400, 1.0 / 1.25), 1920);
    }

    #[test]
    fn logical_viewport_follows_the_scale_the_window_keeps() {
        // The X window stays 2400x1500 device px; a 1.25 device scale makes it 1920x1200 logical,
        // and a removed property (1.0) makes it 2400x1500 logical again.
        assert_eq!(super::logical_viewport(2400, 1500, 1.25), (1920.0, 1200.0));
        assert_eq!(super::logical_viewport(2400, 1500, 1.0), (2400.0, 1500.0));
    }
}
