//! Xlib keyboard grab on the root window, plus pointer sampling and key decoding.
//! Grabs live on the lock screen's own connection, so every key press reaches
//! this process and never the WM's passive shortcut grabs.
use std::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use std::os::fd::RawFd;
use std::ptr;
use std::sync::Once;
use std::thread;
use std::time::{Duration, Instant};

use flamewm_api::keysym::keysym_char;
use flamewm_ui_wayland::keyboard::locale_compose_table;
use xkbcommon::xkb;

use crate::secret::push_key;
use crate::state::Key;

const CURRENT_TIME: c_ulong = 0;
const GRAB_MODE_ASYNC: c_int = 1;
const GRAB_SUCCESS: c_int = 0;
const KEY_PRESS: c_int = 2;
const BUTTON_PRESS: c_int = 4;
const BUTTON_RELEASE: c_int = 5;
const MOTION_NOTIFY: c_int = 6;
const FOCUS_OUT: c_int = 10;
const KEYMAP_NOTIFY: c_int = 11;
const MAPPING_NOTIFY: c_int = 34;
/// X11 `GenericEvent`: `XInput2` raw key/button/motion events arrive through this type.
const GENERIC_EVENT: c_int = 35;
const NOTIFY_NORMAL: c_int = 0;
const FOCUS_CHANGE_MASK: c_long = 1 << 21;
const KEYMAP_STATE_MASK: c_long = 1 << 14;
const POINTER_MOTION_MASK: c_long = 1 << 6;
const BUTTON_PRESS_MASK: c_long = 1 << 2;
const BUTTON_RELEASE_MASK: c_long = 1 << 3;
/// XI2 fake device id selecting all master keyboards and pointers.
const XI_ALL_MASTER_DEVICES: c_int = 1;
const XI_RAW_KEY_PRESS: c_int = 13;
const XI_RAW_BUTTON_PRESS: c_int = 15;
const XI_RAW_MOTION: c_int = 17;
/// `(XI_LASTEVENT >> 3) + 1` bytes: covers every XI2 event type.
const XI_MASK_LEN: usize = 5;
const SHIFT_MASK: c_uint = 1 << 0;
const CONTROL_MASK: c_uint = 1 << 2;
const MOD1_MASK: c_uint = 1 << 3;
const LOCK_MASK: c_uint = 1 << 1;
/// `NumLock`. Mod2 is the conventional binding, the same one the WM shortcut code assumes.
const MOD2_MASK: c_uint = 1 << 4;
const MOD4_MASK: c_uint = 1 << 6;
/// ISO Level 3 (`AltGr`) on the layouts that bind it to Mod5, which is the common case.
const MOD5_MASK: c_uint = 1 << 7;
const BUTTON_MASK: c_uint = (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (1 << 12);
const DPMS_MODE_ON: u16 = 0;
const DPMS_MODE_OFF: u16 = 3;
const RTLD_NOW: c_int = 2;

const KEYSYM_BACKSPACE: c_ulong = 0xff08;
const KEYSYM_LINEFEED: c_ulong = 0xff0a;
const KEYSYM_RETURN: c_ulong = 0xff0d;
const KEYSYM_ESCAPE: c_ulong = 0xff1b;
const KEYSYM_KP_ENTER: c_ulong = 0xff8d;
const KEYSYM_F1: c_ulong = 0xffbe;
const KEYSYM_F4: c_ulong = 0xffc1;
const KEYSYM_KP_SPACE: c_ulong = 0xff80;
const KEYSYM_KP_MULTIPLY: c_ulong = 0xffaa;
const KEYSYM_KP_ADD: c_ulong = 0xffab;
const KEYSYM_KP_SUBTRACT: c_ulong = 0xffad;
const KEYSYM_KP_SEPARATOR: c_ulong = 0xffac;
const KEYSYM_KP_DECIMAL: c_ulong = 0xffae;
const KEYSYM_KP_DIVIDE: c_ulong = 0xffaf;
const KEYSYM_KP_0: c_ulong = 0xffb0;
const KEYSYM_KP_9: c_ulong = 0xffb9;
const KEYSYM_KP_EQUAL: c_ulong = 0xffbd;

const KEYSYM_NO_SYMBOL: c_ulong = 0;

/// Interval between grab attempts while waiting for another client to let go.
const GRAB_RETRY_INTERVAL: Duration = Duration::from_millis(50);
/// How long the lock keeps retrying the keyboard grab before it refuses to lock.
const GRAB_TIMEOUT: Duration = Duration::from_secs(2);
/// Smallest gap between event-driven re-grabs, so an event storm cannot spin the reactor. The
/// per-tick retry still runs every turn, so a suppressed re-grab lands within one tick.
const REGRAB_SPACING: Duration = Duration::from_millis(50);

/// Opaque Xlib `Display`.
#[repr(C)]
pub struct Display {
    _private: [u8; 0],
}

/// Layout of Xlib's `XKeyEvent` on LP64 Linux.
#[repr(C)]
struct XKeyEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: c_ulong,
    root: c_ulong,
    subwindow: c_ulong,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    keycode: c_uint,
    same_screen: c_int,
}

/// Layout of Xlib's `XFocusChangeEvent` on LP64 Linux (`mode` is the grab mode).
#[repr(C)]
struct XFocusEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: c_ulong,
    mode: c_int,
    detail: c_int,
}

/// Raw storage for Xlib's `XEvent` union (192 bytes on LP64).
#[repr(C)]
struct XEventBuffer([c_long; 24]);

/// `XIEventMask` from XInput2.h: a device id and a bit mask of XI2 event types.
#[repr(C)]
struct XIEventMask {
    deviceid: c_int,
    mask_len: c_int,
    mask: *const u8,
}

/// Xlib's `XErrorHandler`: `int (*)(Display *, XErrorEvent *)`.
type XErrorHandlerFn = unsafe extern "C" fn(*mut Display, *mut c_void) -> c_int;

#[link(name = "X11")]
unsafe extern "C" {
    fn XOpenDisplay(name: *const c_char) -> *mut Display;
    fn XCloseDisplay(display: *mut Display) -> c_int;
    fn XSetErrorHandler(handler: Option<XErrorHandlerFn>) -> Option<XErrorHandlerFn>;
    fn XDefaultRootWindow(display: *mut Display) -> c_ulong;
    fn XConnectionNumber(display: *mut Display) -> c_int;
    fn XPending(display: *mut Display) -> c_int;
    fn XNextEvent(display: *mut Display, event: *mut XEventBuffer) -> c_int;
    fn XKeycodeToKeysym(display: *mut Display, keycode: c_uchar, index: c_int) -> c_ulong;
    /// Keysym of `keycode` in a group and shift level, from XKB; `NoSymbol` (0) when out of range.
    fn XkbKeycodeToKeysym(
        display: *mut Display,
        keycode: c_uchar,
        group: c_int,
        level: c_int,
    ) -> c_ulong;
    fn XGrabKeyboard(
        display: *mut Display,
        grab_window: c_ulong,
        owner_events: c_int,
        pointer_mode: c_int,
        keyboard_mode: c_int,
        time: c_ulong,
    ) -> c_int;
    fn XUngrabKeyboard(display: *mut Display, time: c_ulong) -> c_int;
    fn XFlush(display: *mut Display) -> c_int;
    fn XSelectInput(display: *mut Display, window: c_ulong, event_mask: c_long) -> c_int;
    fn XRefreshKeyboardMapping(event: *mut XEventBuffer) -> c_int;
    fn XQueryKeymap(display: *mut Display, keys_return: *mut c_char) -> c_int;
    fn XQueryPointer(
        display: *mut Display,
        window: c_ulong,
        root_return: *mut c_ulong,
        child_return: *mut c_ulong,
        root_x: *mut c_int,
        root_y: *mut c_int,
        win_x: *mut c_int,
        win_y: *mut c_int,
        mask_return: *mut c_uint,
    ) -> c_int;
}

// The DPMS extension lives in libXext, which is opened at run time, never linked.
// dlopen/dlsym come from the C library that std already links.
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

type DpmsEnableFn = unsafe extern "C" fn(*mut Display) -> c_int;
type DpmsForceLevelFn = unsafe extern "C" fn(*mut Display, u16) -> c_int;
/// `Status DPMSInfo(Display *, CARD16 *power_level, BOOL *state)`; X11/extensions/dpms.h:47.
/// `BOOL` is `CARD8` (one byte, X11/Xmd.h:124), so `state` must be a one-byte slot: a `c_int`
/// slot would leave three bytes unwritten and read garbage on big-endian targets.
type DpmsInfoFn = unsafe extern "C" fn(*mut Display, *mut u16, *mut u8) -> c_int;
/// Resolved from libXi at run time; no build-time Xi dependency is added.
type XiSelectEventsFn =
    unsafe extern "C" fn(*mut Display, c_ulong, *const XIEventMask, c_int) -> c_int;

/// DPMS entry points resolved from libXext at run time.
#[derive(Clone, Copy)]
struct Dpms {
    enable: DpmsEnableFn,
    force_level: DpmsForceLevelFn,
    info: DpmsInfoFn,
}

impl Dpms {
    /// Resolves the DPMS calls, or `None` when libXext or the symbols are absent.
    fn load() -> Option<Self> {
        // SAFETY: plain C library lookups with NUL-terminated names; the handle stays open only
        // when every symbol resolved.
        unsafe {
            let handle = dlopen(c"libXext.so.6".as_ptr(), RTLD_NOW);
            if handle.is_null() {
                return None;
            }
            let enable = dlsym(handle, c"DPMSEnable".as_ptr());
            let force_level = dlsym(handle, c"DPMSForceLevel".as_ptr());
            let info = dlsym(handle, c"DPMSInfo".as_ptr());
            if enable.is_null() || force_level.is_null() || info.is_null() {
                // Nothing was resolved, so the handle has no users: release it.
                // SAFETY: `handle` came from a successful dlopen and is not used after this.
                dlclose(handle);
                return None;
            }
            Some(Self {
                // SAFETY: the symbols are the documented libXext signatures.
                enable: std::mem::transmute::<*mut c_void, DpmsEnableFn>(enable),
                force_level: std::mem::transmute::<*mut c_void, DpmsForceLevelFn>(force_level),
                info: std::mem::transmute::<*mut c_void, DpmsInfoFn>(info),
            })
        }
    }
}

/// The two DPMS calls the lock makes, behind a trait so the sequence is unit-tested.
pub trait DpmsCalls {
    /// `DPMSEnable`: the server must have DPMS enabled before a forced level takes effect.
    fn enable(&mut self) -> bool;
    /// `DPMSForceLevel` with a DPMS level (0 = on, 3 = off). libXext always returns 1 here,
    /// so a success result is not proof; `info` is the check.
    fn force_level(&mut self, level: u16) -> bool;
    /// `DPMSInfo`: `(power_level, state)`, or `None` when no reply arrives.
    fn info(&mut self) -> Option<(u16, bool)>;
}

/// Result of a power request when the DPMS extension is absent. Turning the display on is already
/// true: without DPMS the display was never switched off, so there is nothing to restore and the
/// lock must not keep `display_on_pending` set (that would keep every reactor turn full forever).
/// Turning it off cannot happen, so it reports `false`.
#[must_use]
pub fn power_without_dpms(on: bool) -> bool {
    on
}

/// Both paths enable DPMS first: the server refuses `DPMSForceLevel` with `BadMatch` while DPMS is
/// disabled (xserver Xext/dpms.c:428), and that async error would kill the lock through Xlib's
/// default handler. Display on then reads back `DPMSInfo` and only reports success when the server
/// shows level ON and DPMS enabled, so a refusal reaches the retry branch in `settle_display`.
pub fn set_power(calls: &mut impl DpmsCalls, on: bool) -> bool {
    calls.enable();
    if on {
        let forced = calls.force_level(DPMS_MODE_ON);
        forced && calls.info() == Some((DPMS_MODE_ON, true))
    } else {
        calls.force_level(DPMS_MODE_OFF)
    }
}

/// Resolves `XISelectEvents` without linking libXi at build time. `None` leaves the
/// connection on core events only; the reactor still wakes on those.
fn load_xi_select_events() -> Option<XiSelectEventsFn> {
    // SAFETY: plain C library lookup with a NUL-terminated name; the handle stays open.
    unsafe {
        let handle = dlopen(c"libXi.so.6".as_ptr(), RTLD_NOW);
        if handle.is_null() {
            return None;
        }
        let symbol = dlsym(handle, c"XISelectEvents".as_ptr());
        if symbol.is_null() {
            // Nothing will use the handle: release it, as `Dpms::load` does.
            // SAFETY: `handle` came from a successful dlopen and is not used after this.
            dlclose(handle);
            return None;
        }
        Some(std::mem::transmute::<*mut c_void, XiSelectEventsFn>(symbol))
    }
}

/// Installed once per process, before the lock's first request. Xlib's default handler exits on
/// any protocol error, and selection errors such as `BadAccess` arrive asynchronously.
static X_ERROR_HANDLER: Once = Once::new();

/// Swallows an X protocol error: the failed request has no effect and the lock keeps running.
/// Xlib requires that an error handler return, so it must not call back into Xlib.
unsafe extern "C" fn survive_x_error(_display: *mut Display, _event: *mut c_void) -> c_int {
    0
}

/// Root-window event mask for the lock. Core `ButtonPress` is exclusive on any window (the server
/// answers a second client's selection with `BadAccess`), so it is taken only when XI2 raw button
/// presses are not selected; those presses wake the lock without the exclusive bit.
#[must_use]
fn root_event_mask(raw_buttons: bool) -> c_long {
    let base = FOCUS_CHANGE_MASK | KEYMAP_STATE_MASK | POINTER_MOTION_MASK | BUTTON_RELEASE_MASK;
    if raw_buttons {
        base
    } else {
        base | BUTTON_PRESS_MASK
    }
}

/// Sets one XI2 event bit, matching `XISetMask` in XI2.h.
fn set_xi_mask_bit(mask: &mut [u8; XI_MASK_LEN], event: c_int) {
    let byte = (event as usize) / 8;
    if byte < mask.len() {
        mask[byte] |= 1 << (event % 8);
    }
}

struct XDpms {
    display: *mut Display,
    dpms: Dpms,
}

impl DpmsCalls for XDpms {
    fn enable(&mut self) -> bool {
        // SAFETY: the display is live for the owning Session; the symbol came from libXext.
        unsafe { (self.dpms.enable)(self.display) != 0 }
    }

    fn force_level(&mut self, level: u16) -> bool {
        // SAFETY: as above.
        unsafe { (self.dpms.force_level)(self.display, level) != 0 }
    }

    fn info(&mut self) -> Option<(u16, bool)> {
        let mut power_level: u16 = 0;
        let mut state: u8 = 0;
        // SAFETY: both out-pointers are live locals of the exact width libXext writes (CARD16, BOOL=CARD8);
        // the symbol came from libXext.
        let ok =
            unsafe { (self.dpms.info)(self.display, &raw mut power_level, &raw mut state) } != 0;
        ok.then_some((power_level, state != 0))
    }
}

/// Pointer position and modifier/button state from `XQueryPointer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerState {
    pub x: i32,
    pub y: i32,
    pub mask: u32,
}

impl PointerState {
    /// Button or pointer activity relative to `previous`: a move or a button change.
    #[must_use]
    pub fn moved_or_buttons_changed(&self, previous: &Self) -> bool {
        self.x != previous.x
            || self.y != previous.y
            || (self.mask & BUTTON_MASK) != (previous.mask & BUTTON_MASK)
    }

    /// Caps Lock is on when the server reports the Lock modifier.
    #[must_use]
    pub fn caps_lock(&self) -> bool {
        self.mask & LOCK_MASK != 0
    }
}

/// Keyboard input drained in one call: decoded keys plus every raw key press.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct KeyBatch {
    pub keys: Vec<Key>,
    /// Raw `KeyPress` events, including keys that decode to nothing (wake input).
    pub presses: usize,
}

/// One event-driven drain of the lock's X connection. `any` is the reactor wake
/// signal; `pointer` and `raw_input` distinguish activity from focus/keymap noise.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct InputBatch {
    pub keys: KeyBatch,
    pub pointer: bool,
    pub raw_input: bool,
    pub any: bool,
}

/// An owned connection that holds the keyboard grab while alive and samples pointer activity.
pub struct Session {
    display: *mut Display,
    root: c_ulong,
    grabbed: bool,
    dpms: Option<Dpms>,
    /// Raw key/button/motion selection, resolved at run time when libXi is present.
    xi_select: Option<XiSelectEventsFn>,
    /// When the last event-driven re-grab ran; see [`REGRAB_SPACING`].
    last_regrab: Option<Instant>,
    /// Dead-key and Compose state for the locale, fed every key press; `None` when no table loads.
    compose: Option<Compose>,
}

impl Session {
    /// Opens the display and takes the keyboard grab, retrying for [`GRAB_TIMEOUT`].
    /// Callers do the slow lock setup only after this returns, so no key typed while the
    /// lock is starting reaches another client (xsecurelock and xscreensaver grab first too).
    pub fn open_grabbed() -> Result<Self, String> {
        let mut session = Self::open()?;
        if !grab_with_retry(&mut session, GRAB_TIMEOUT) {
            return Err("cannot grab keyboard; not locking".to_string());
        }
        Ok(session)
    }

    /// Opens the default display. Grabs are not taken yet.
    pub fn open() -> Result<Self, String> {
        // SAFETY: a null name selects $DISPLAY; the result is checked below.
        let display = unsafe { XOpenDisplay(ptr::null()) };
        if display.is_null() {
            return Err("cannot open X display".to_string());
        }
        // Before the first request below, so a refused selection cannot exit the lock.
        X_ERROR_HANDLER.call_once(|| {
            // SAFETY: `survive_x_error` has the XErrorHandler signature and touches no Xlib state.
            unsafe { XSetErrorHandler(Some(survive_x_error)) };
        });
        // SAFETY: `display` is a live connection checked non-null above.
        let root = unsafe { XDefaultRootWindow(display) };
        let xi_select = load_xi_select_events();
        // SAFETY: display and root are live. Focus and keymap changes on the root tell the lock
        // that the server may have dropped its grab; pointer motion turns pointer activity into a
        // reactor wake instead of a per-tick XQueryPointer round trip.
        unsafe { XSelectInput(display, root, root_event_mask(xi_select.is_some())) };
        let mut session = Self {
            display,
            root,
            grabbed: false,
            dpms: Dpms::load(),
            xi_select,
            last_regrab: None,
            compose: Compose::new(),
        };
        session.select_raw_input();
        Ok(session)
    }

    /// Selects XI2 raw key presses, button presses and motion on the root. Unlike core
    /// key events these arrive even for a preview with no grab, so the reactor can wake
    /// on input and only then sample the keymask.
    fn select_raw_input(&mut self) {
        let Some(select) = self.xi_select else {
            return;
        };
        let mut mask = [0u8; XI_MASK_LEN];
        set_xi_mask_bit(&mut mask, XI_RAW_KEY_PRESS);
        set_xi_mask_bit(&mut mask, XI_RAW_BUTTON_PRESS);
        set_xi_mask_bit(&mut mask, XI_RAW_MOTION);
        let watch = XIEventMask {
            deviceid: XI_ALL_MASTER_DEVICES,
            mask_len: XI_MASK_LEN as c_int,
            mask: mask.as_ptr(),
        };
        // SAFETY: display and root are live; `watch.mask` points at the local array for
        // the duration of the call and the signature matches libXi's XISelectEvents.
        unsafe { select(self.display, self.root, &raw const watch, 1) };
        // SAFETY: display is live; the selection becomes visible to the server with a flush.
        unsafe { XFlush(self.display) };
    }

    /// Descriptor readable when key events are pending.
    #[must_use]
    pub fn fd(&self) -> RawFd {
        // SAFETY: `display` is live for the lifetime of `self`.
        unsafe { XConnectionNumber(self.display) }
    }

    /// Takes the keyboard grab on the root window. Interactive lock surfaces receive
    /// ordinary pointer events independently. Idempotent; the lock is never dropped by a failed retry.
    pub fn try_grab(&mut self) -> bool {
        // SAFETY: `display` is live; root is a valid window of this display.
        let keyboard = unsafe {
            XGrabKeyboard(
                self.display,
                self.root,
                0,
                GRAB_MODE_ASYNC,
                GRAB_MODE_ASYNC,
                CURRENT_TIME,
            )
        };
        self.grabbed = keyboard == GRAB_SUCCESS;
        // SAFETY: display is live.
        unsafe { XFlush(self.display) };
        self.grabbed
    }

    /// Drains the events that made the connection's descriptor readable. The reactor
    /// calls this on readiness, so key presses and pointer activity are consumed once and
    /// no timer has to poll `XQueryPointer` or `XQueryKeymap` to find them.
    ///
    /// A focus change, keymap change or keyboard-mapping change re-asserts the grab at once,
    /// rate-limited by [`REGRAB_SPACING`]; the safety-net retry covers any suppressed one.
    pub fn drain_events(&mut self) -> InputBatch {
        let mut batch = InputBatch::default();
        let mut reassert = false;
        // SAFETY: display is live; XNextEvent only runs while XPending reports events.
        unsafe {
            while XPending(self.display) > 0 {
                let mut event = XEventBuffer([0; 24]);
                XNextEvent(self.display, &raw mut event);
                batch.any = true;
                // A synthetic event (XSendEvent from another client) may wake the lock but is
                // not input: it never counts as a press, pointer or raw-input activity.
                let synthetic = is_synthetic(&event);
                match event.0[0] as c_int {
                    KEY_PRESS => {
                        // Synthetic presses still count here: the keyboard path (wake gate and
                        // key consumption in tick) is unchanged. Only pointer and raw activity
                        // ignore synthetic events.
                        batch.keys.presses += 1;
                        let press = &*(event.0.as_ptr().cast::<XKeyEvent>());
                        if let Some(key) = decode_key(self.display, press, &mut self.compose) {
                            push_key(&mut batch.keys.keys, key);
                        }
                    }
                    MAPPING_NOTIFY => {
                        // Xlib requires the keyboard map refreshed before keycodes decode again.
                        XRefreshKeyboardMapping(&raw mut event);
                        reset_compose(&mut self.compose);
                        reassert = true;
                    }
                    FOCUS_OUT => {
                        // A sequence cannot survive the focus leaving: the next press starts afresh.
                        reset_compose(&mut self.compose);
                        let focus = &*(event.0.as_ptr().cast::<XFocusEvent>());
                        reassert |= focus_out_reasserts(focus.mode);
                    }
                    KEYMAP_NOTIFY => {
                        reset_compose(&mut self.compose);
                        reassert = true;
                    }
                    BUTTON_PRESS | BUTTON_RELEASE | MOTION_NOTIFY => {
                        if !synthetic {
                            batch.pointer = true;
                        }
                    }
                    // XI2 raw events use GenericEvent; the cookie details are not needed
                    // because their only role here is to wake the loop and sample the input.
                    GENERIC_EVENT if !synthetic => batch.raw_input = true,
                    _ => {}
                }
                // The stack copy still holds the raw press (keycode and modifiers) until the next
                // read. Zero it here; a `[c_long; 24]` cannot go through the u8 `wipe_bytes` helper.
                event.0 = [0; 24];
                std::hint::black_box(&event);
            }
        }
        let now = Instant::now();
        if reassert && regrab_due(self.last_regrab, now) {
            self.last_regrab = Some(now);
            self.try_grab();
        }
        batch
    }

    /// Current pointer position and modifier/button mask. Called only after an input
    /// wake or a safety-net pass; core pointer events and XI2 raw motion now provide
    /// the wake that this sample used to poll for.
    #[must_use]
    pub fn pointer(&self) -> Option<PointerState> {
        let (mut root_return, mut child_return) = (0, 0);
        let (mut root_x, mut root_y, mut win_x, mut win_y) = (0, 0, 0, 0);
        let mut mask: c_uint = 0;
        // SAFETY: display is live; every out-pointer refers to a local of the right type.
        let same_screen = unsafe {
            XQueryPointer(
                self.display,
                self.root,
                &raw mut root_return,
                &raw mut child_return,
                &raw mut root_x,
                &raw mut root_y,
                &raw mut win_x,
                &raw mut win_y,
                &raw mut mask,
            )
        };
        // Logical like every surface the lock hit-tests (issue #501).
        (same_screen != 0).then_some(PointerState {
            x: flamewm_ui_x11::from_x(root_x),
            y: flamewm_ui_x11::from_x(root_y),
            mask,
        })
    }

    /// Bitmap of the keys held down, one bit per keycode, read without any grab.
    /// Sampled on reactor wake; an XI2 raw key press supplies that wake for previews,
    /// which hold no keyboard grab and therefore receive no core key events.
    #[must_use]
    pub fn keymap(&self) -> [u8; 32] {
        let mut keys = [0 as c_char; 32];
        // SAFETY: display is live; XQueryKeymap writes exactly 32 bytes into the buffer.
        unsafe { XQueryKeymap(self.display, keys.as_mut_ptr()) };
        keys.map(|byte| byte as u8)
    }

    /// Turns the display off (`on == false`) or back on through DPMS. `false` when the
    /// extension is unavailable or the server refuses; the lock stays up either way.
    pub fn set_display_power(&mut self, on: bool) -> bool {
        let Some(dpms) = self.dpms else {
            return power_without_dpms(on);
        };
        let ok = set_power(
            &mut XDpms {
                display: self.display,
                dpms,
            },
            on,
        );
        // SAFETY: display is live.
        unsafe { XFlush(self.display) };
        ok
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.grabbed {
            // SAFETY: display is live until XCloseDisplay below.
            unsafe {
                XUngrabKeyboard(self.display, CURRENT_TIME);
                XFlush(self.display);
            }
        }
        // SAFETY: the connection was opened by `open` and is closed exactly once.
        unsafe {
            XCloseDisplay(self.display);
        }
    }
}

/// A `FocusOut` re-asserts the grab only for an ordinary focus change. `NotifyGrab` and
/// `NotifyUngrab` are side effects of grabbing, so acting on them would loop on our own grab.
/// Precedent: `.vendor/xfwm4-master/src/events.c` (`handleFocusOut`) treats `FocusOut` as a focus event.
#[must_use]
pub fn focus_out_reasserts(mode: c_int) -> bool {
    mode == NOTIFY_NORMAL
}

/// Whether the event came from `XSendEvent` (another client) rather than the input devices.
/// Every `XEvent` variant starts with the `XAnyEvent` header, and `send_event` sits at the same
/// offset in the key, button, motion and `GenericEvent` cookie layouts used here.
#[must_use]
fn is_synthetic(event: &XEventBuffer) -> bool {
    // SAFETY: the buffer holds a full XEvent (192 bytes, 8-byte aligned); reading the shared
    // header through the XKeyEvent layout only reads its leading `send_event` field.
    unsafe { (*event.0.as_ptr().cast::<XKeyEvent>()).send_event != 0 }
}

/// Whether an event-driven re-grab may run now: at most one per [`REGRAB_SPACING`].
#[must_use]
pub fn regrab_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= REGRAB_SPACING)
}

/// Retries [`Session::try_grab`] until it succeeds or `timeout` elapses.
pub fn grab_with_retry(session: &mut Session, timeout: Duration) -> bool {
    retry_until(timeout, || session.try_grab())
}

/// Calls `attempt` every [`GRAB_RETRY_INTERVAL`] until it returns true or `timeout` elapses.
/// The first attempt always runs, so a zero timeout still tries once.
pub fn retry_until(timeout: Duration, mut attempt: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if attempt() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(GRAB_RETRY_INTERVAL);
    }
}

/// Whether a key press selects the shifted keysym group. Shift applies to every key; Caps Lock
/// (the `Lock` modifier) only changes letters, as xkb does, so the X11 path types the same
/// characters as the Wayland keymap path. Shift and Caps Lock together cancel out for letters.
#[must_use]
fn uses_upper_group(base: c_ulong, shift: bool, caps: bool) -> bool {
    // Letters of every script (Latin, Cyrillic, Greek) shift under Caps Lock, as xkb's ALPHABETIC
    // type does. Only characters with a one-character case pair count, so ß (whose upper form is
    // "SS") keeps its base level and does not pick up the shifted '?' of its key.
    let letter = keysym_char(base).is_some_and(has_case_pair);
    shift != (letter && caps)
}

/// Whether `c` maps to exactly one other character in either direction of case.
fn has_case_pair(c: char) -> bool {
    fn single_other(mut mapped: impl Iterator<Item = char>, c: char) -> bool {
        matches!((mapped.next(), mapped.next()), (Some(m), None) if m != c)
    }
    single_other(c.to_uppercase(), c) || single_other(c.to_lowercase(), c)
}

/// The character a keypad keysym types with `NumLock` on (xkb level 2 of the keypad keys).
/// Returns `None` for keysyms that are not printable keypad keys, such as `KP_Enter`.
#[must_use]
fn keypad_char(keysym: c_ulong) -> Option<Key> {
    let character = match keysym {
        KEYSYM_KP_SPACE => ' ',
        KEYSYM_KP_MULTIPLY => '*',
        KEYSYM_KP_ADD => '+',
        KEYSYM_KP_SUBTRACT => '-',
        KEYSYM_KP_DECIMAL => '.',
        KEYSYM_KP_SEPARATOR => ',',
        KEYSYM_KP_DIVIDE => '/',
        KEYSYM_KP_EQUAL => '=',
        KEYSYM_KP_0..=KEYSYM_KP_9 => {
            char::from_digit(u32::try_from(keysym - KEYSYM_KP_0).ok()?, 10)?
        }
        _ => return None,
    };
    Some(Key::Char(character))
}

/// The keysym `keycode` yields in `group` at `level`: bit 0 is the shift level, bit 1 is ISO Level 3
/// (`AltGr`). XKB holds every group, so this reads the layout the user is typing in rather than the
/// core map's first group alone. A key with fewer groups or levels falls back to group 1 and to the
/// level without Level 3, as xkb does. Without XKB the core map answers for group 1.
///
/// # Safety
/// `display` must be a live connection.
unsafe fn keysym_at(
    display: *mut Display,
    keycode: c_uchar,
    group: c_uint,
    level: c_uint,
) -> c_ulong {
    for (g, l) in [
        (group, level),
        (0, level),
        (group, level & 1),
        (0, level & 1),
    ] {
        // SAFETY: the caller guarantees a live display; XKB loads its keyboard map on first use.
        let keysym = unsafe { XkbKeycodeToKeysym(display, keycode, g as c_int, l as c_int) };
        if keysym != 0 {
            return keysym;
        }
    }
    // SAFETY: as above; the core map holds group 1 in columns 0 (plain) and 1 (shifted).
    unsafe { XKeycodeToKeysym(display, keycode, (level & 1) as c_int) }
}

/// Maps a key press to a lock key. Only unmodified or Shift-modified printable
/// keys produce characters, and ISO Level 3 (`AltGr`) selects the third level; Control, Alt and
/// Super combinations are dropped. A dead key opens a Compose sequence in `compose`, and the press
/// that completes it yields the composed character.
///
/// # Safety
/// `display` must be a live connection and `event` a `KeyPress` from it.
unsafe fn decode_key(
    display: *mut Display,
    event: &XKeyEvent,
    compose: &mut Option<Compose>,
) -> Option<Key> {
    // The layout group the server reports for this press (XkbGroupForCoreState).
    let group = (event.state >> 13) & 3;
    let keycode = event.keycode as c_uchar;
    // SAFETY: the caller guarantees a live display; the keycode comes from the server.
    let base = unsafe { keysym_at(display, keycode, group, 0) };
    if is_modifier_keysym(base) {
        // A modifier is not a character and never abandons a sequence, even with Control, Alt or
        // Super already held. Shift, AltGr and Caps Lock can come between `^` and `e`.
        return None;
    }
    if event.state & (CONTROL_MASK | MOD1_MASK | MOD4_MASK) != 0 {
        // A shortcut-style press is not part of a dead-key sequence.
        reset_compose(compose);
        return None;
    }
    let shift = event.state & SHIFT_MASK != 0;
    if event.state & MOD2_MASK != 0 && !shift {
        // With NumLock on, a keypad key's level 1 is its digit or operator (xkb's keypad rule).
        // Other keys have no keypad keysym at level 1, so `keypad_char` returns None for them.
        // SAFETY: as above.
        let keypad = unsafe { keysym_at(display, keycode, group, 1) };
        if let Some(key) = keypad_char(keypad) {
            reset_compose(compose);
            return Some(key);
        }
    }
    let caps = event.state & LOCK_MASK != 0;
    let level = c_uint::from(uses_upper_group(base, shift, caps))
        + 2 * c_uint::from(event.state & MOD5_MASK != 0);
    // SAFETY: as above.
    let keysym = unsafe { keysym_at(display, keycode, group, level) };
    if let Some(key) = named_key(keysym) {
        // A named key is not a character: it abandons an open sequence and passes through.
        reset_compose(compose);
        return Some(key);
    }
    match compose
        .as_mut()
        .map_or(ComposeStep::Pass, |state| state.feed(keysym))
    {
        ComposeStep::Pass => keysym_char(keysym).map(Key::Char),
        ComposeStep::Consume => None,
        ComposeStep::Char(character) => Some(Key::Char(character)),
    }
}

/// The keys that name an action rather than a character, or `None` for every other keysym.
#[must_use]
fn named_key(keysym: c_ulong) -> Option<Key> {
    match keysym {
        KEYSYM_RETURN | KEYSYM_KP_ENTER | KEYSYM_LINEFEED => Some(Key::Enter),
        KEYSYM_BACKSPACE => Some(Key::Backspace),
        KEYSYM_ESCAPE => Some(Key::Escape),
        KEYSYM_F1..=KEYSYM_F4 => Some(Key::Function((keysym - KEYSYM_F1) as u8 + 1)),
        _ => None,
    }
}

/// What the compose state made of one key press.
#[derive(Debug, PartialEq, Eq)]
enum ComposeStep {
    /// No sequence is open, or the press cancelled one, and the keysym decodes as usual.
    Pass,
    /// The press opened or cancelled a sequence and types nothing.
    Consume,
    /// The press completed a sequence with this character.
    Char(char),
}

/// Dead-key and Compose state for the X11 lock. The table is built from the locale once per
/// session; the state is reset whenever a sequence ends.
struct Compose {
    state: xkb::compose::State,
    // Kept alive for the life of `state`; declared after it so it drops after.
    _table: xkb::compose::Table,
    _context: xkb::Context,
}

impl Compose {
    /// Builds the table for the session's locale, as the Wayland path does. `None` disables compose,
    /// so keys decode as before.
    #[must_use]
    fn new() -> Option<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let table = locale_compose_table(&context)?;
        Some(Self::from_table(context, table))
    }

    fn from_table(context: xkb::Context, table: xkb::compose::Table) -> Self {
        let state = xkb::compose::State::new(&table, xkb::compose::STATE_NO_FLAGS);
        Self {
            state,
            _table: table,
            _context: context,
        }
    }

    /// Feeds the keysym of one press. Modifier keysyms and `NoSymbol` (a key with no symbol in the
    /// layout) are skipped: they neither type nor cancel a sequence.
    fn feed(&mut self, keysym: c_ulong) -> ComposeStep {
        if keysym == KEYSYM_NO_SYMBOL || is_modifier_keysym(keysym) {
            return ComposeStep::Pass;
        }
        let Ok(raw) = u32::try_from(keysym) else {
            return ComposeStep::Pass;
        };
        self.state.feed(xkb::Keysym::new(raw));
        match self.state.status() {
            xkb::compose::Status::Nothing => ComposeStep::Pass,
            xkb::compose::Status::Composing => ComposeStep::Consume,
            // The cancelling press is not part of the sequence and types as it would without
            // compose; the dead key or Compose key before it typed nothing either way.
            xkb::compose::Status::Cancelled => {
                self.state.reset();
                ComposeStep::Pass
            }
            xkb::compose::Status::Composed => {
                let text = self.state.utf8();
                self.state.reset();
                single_char(text.as_deref()).map_or(ComposeStep::Consume, ComposeStep::Char)
            }
        }
    }

    fn reset(&mut self) {
        self.state.reset();
    }
}

/// Abandons an open dead-key sequence, if the session has a compose state.
fn reset_compose(compose: &mut Option<Compose>) {
    if let Some(compose) = compose {
        compose.reset();
    }
}

/// Whether a keysym is a modifier (Shift, `AltGr`, Caps Lock and the rest). The list is shared with the
/// Wayland path, so both backends keep a sequence open across the same keys.
#[must_use]
fn is_modifier_keysym(keysym: c_ulong) -> bool {
    u32::try_from(keysym).is_ok_and(flamewm_ui_wayland::keyboard::is_modifier_keysym)
}

/// The one printable character in `text`, or `None` for an empty, multi-character or control string.
#[must_use]
fn single_char(text: Option<&str>) -> Option<char> {
    let mut chars = text?.chars();
    match (chars.next(), chars.next()) {
        (Some(character), None) if !character.is_control() => Some(character),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_lock_shifts_letters_only_and_cancels_with_shift() {
        let a: c_ulong = 0x61;
        let one = 0x31;
        assert!(!uses_upper_group(a, false, false));
        assert!(uses_upper_group(a, true, false));
        assert!(uses_upper_group(a, false, true));
        assert!(!uses_upper_group(a, true, true));
        assert!(uses_upper_group(one, true, false));
        assert!(!uses_upper_group(one, false, true));
        // Cyrillic_a (0x6c1) is a letter too: Caps Lock types its capital.
        assert!(uses_upper_group(0x6c1, false, true));
        assert!(!uses_upper_group(0x6c1, false, false));
        // ä (0xe4) has a case pair; ß (0xdf) does not, so Caps Lock leaves it alone.
        assert!(uses_upper_group(0xe4, false, true));
        assert!(!uses_upper_group(0xdf, false, true));
    }

    #[test]
    fn keypad_digits_and_operators_type_with_numlock() {
        assert_eq!(keypad_char(KEYSYM_KP_0), Some(Key::Char('0')));
        assert_eq!(keypad_char(KEYSYM_KP_0 + 7), Some(Key::Char('7')));
        assert_eq!(keypad_char(KEYSYM_KP_9), Some(Key::Char('9')));
        assert_eq!(keypad_char(KEYSYM_KP_DECIMAL), Some(Key::Char('.')));
        assert_eq!(keypad_char(KEYSYM_KP_SEPARATOR), Some(Key::Char(',')));
        assert_eq!(keypad_char(KEYSYM_KP_ADD), Some(Key::Char('+')));
        assert_eq!(keypad_char(KEYSYM_KP_SPACE), Some(Key::Char(' ')));
        // KP_Enter is handled by the named-key arm, and navigation keys are not characters.
        assert_eq!(keypad_char(KEYSYM_KP_ENTER), None);
        assert_eq!(keypad_char(0xff9c), None, "KP_End (level 0) types nothing");
        assert_eq!(keypad_char(0x61), None);
    }

    #[derive(Default)]
    struct Recorder {
        calls: Vec<String>,
        result: bool,
        info: Option<(u16, bool)>,
    }

    impl DpmsCalls for Recorder {
        fn enable(&mut self) -> bool {
            self.calls.push("enable".to_string());
            true
        }

        fn force_level(&mut self, level: u16) -> bool {
            self.calls.push(format!("force({level})"));
            self.result
        }

        fn info(&mut self) -> Option<(u16, bool)> {
            self.calls.push("info".to_string());
            self.info
        }
    }

    #[test]
    fn display_off_enables_dpms_then_forces_off() {
        let mut calls = Recorder {
            result: true,
            ..Recorder::default()
        };
        assert!(set_power(&mut calls, false));
        assert_eq!(calls.calls, vec!["enable", "force(3)"]);
    }

    #[test]
    fn display_on_enables_dpms_then_forces_on_and_confirms() {
        let mut calls = Recorder {
            result: true,
            info: Some((DPMS_MODE_ON, true)),
            ..Recorder::default()
        };
        assert!(set_power(&mut calls, true));
        assert_eq!(calls.calls, vec!["enable", "force(0)", "info"]);
    }

    #[test]
    fn display_on_refused_by_server_state_reports_failure() {
        // Server still at standby, or DPMS reported disabled: the retry branch must run.
        for info in [Some((3, true)), Some((DPMS_MODE_ON, false)), None] {
            let mut calls = Recorder {
                result: true,
                info,
                ..Recorder::default()
            };
            assert!(
                !set_power(&mut calls, true),
                "info {info:?} must not settle"
            );
        }
    }

    #[test]
    fn missing_dpms_counts_as_already_on_so_the_lock_settles() {
        assert!(
            power_without_dpms(true),
            "display-on must settle without DPMS"
        );
        assert!(
            !power_without_dpms(false),
            "display-off is unavailable without DPMS"
        );
    }

    #[test]
    fn refused_force_is_reported_as_failure() {
        let mut calls = Recorder::default();
        assert!(!set_power(&mut calls, false));
        assert_eq!(calls.calls, vec!["enable", "force(3)"]);
    }

    #[test]
    fn focus_out_reasserts_only_for_ordinary_focus_changes() {
        assert!(focus_out_reasserts(NOTIFY_NORMAL));
        assert!(!focus_out_reasserts(1), "NotifyGrab must not re-grab");
        assert!(!focus_out_reasserts(2), "NotifyUngrab must not re-grab");
    }

    #[test]
    fn event_regrabs_are_spaced_so_a_storm_cannot_spin() {
        let now = Instant::now();
        assert!(regrab_due(None, now));
        assert!(!regrab_due(Some(now), now + Duration::from_millis(49)));
        assert!(regrab_due(Some(now), now + REGRAB_SPACING));
    }

    #[test]
    fn retry_stops_at_first_success() {
        let mut calls = 0;
        assert!(retry_until(Duration::from_secs(5), || {
            calls += 1;
            calls == 3
        }));
        assert_eq!(calls, 3);
    }

    #[test]
    fn retry_gives_up_after_timeout_with_one_attempt() {
        let mut calls = 0;
        assert!(!retry_until(Duration::ZERO, || {
            calls += 1;
            false
        }));
        assert_eq!(calls, 1);
    }

    #[test]
    fn xi_mask_selects_raw_key_button_and_motion_bits() {
        let mut mask = [0u8; XI_MASK_LEN];
        set_xi_mask_bit(&mut mask, XI_RAW_KEY_PRESS);
        set_xi_mask_bit(&mut mask, XI_RAW_BUTTON_PRESS);
        set_xi_mask_bit(&mut mask, XI_RAW_MOTION);
        assert_eq!(mask, [0x00, 0xa0, 0x02, 0x00, 0x00]);
    }

    #[test]
    fn exclusive_root_button_press_is_taken_only_without_raw_input() {
        assert_eq!(root_event_mask(true) & BUTTON_PRESS_MASK, 0);
        assert_ne!(root_event_mask(false) & BUTTON_PRESS_MASK, 0);
        for raw in [true, false] {
            let mask = root_event_mask(raw);
            assert_ne!(mask & POINTER_MOTION_MASK, 0);
            assert_ne!(mask & BUTTON_RELEASE_MASK, 0);
            assert_ne!(mask & FOCUS_CHANGE_MASK, 0);
        }
    }

    const KEYSYM_DEAD_CIRCUMFLEX: c_ulong = 0xfe52;
    const KEYSYM_LOWER_E: c_ulong = 0x65;
    const KEYSYM_LOWER_X: c_ulong = 0x78;

    /// A compose state with one rule, built from a buffer so no locale or display is needed.
    fn test_compose() -> Compose {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let table = xkb::compose::Table::new_from_buffer(
            &context,
            "<dead_circumflex> <e> : \"ê\"\n",
            "C",
            xkb::compose::FORMAT_TEXT_V1,
            xkb::compose::COMPILE_NO_FLAGS,
        )
        .expect("the test rule parses");
        Compose::from_table(context, table)
    }

    #[test]
    fn dead_key_then_letter_composes_one_character() {
        let mut compose = test_compose();
        assert_eq!(compose.feed(KEYSYM_DEAD_CIRCUMFLEX), ComposeStep::Consume);
        assert_eq!(compose.feed(KEYSYM_LOWER_E), ComposeStep::Char('ê'));
        // The sequence ended, so the next letter is an ordinary press.
        assert_eq!(compose.feed(KEYSYM_LOWER_E), ComposeStep::Pass);
    }

    #[test]
    fn unmatched_key_cancels_the_sequence_and_still_types() {
        let mut compose = test_compose();
        assert_eq!(compose.feed(KEYSYM_DEAD_CIRCUMFLEX), ComposeStep::Consume);
        assert_eq!(compose.feed(KEYSYM_LOWER_X), ComposeStep::Pass);
        assert_eq!(compose.feed(KEYSYM_LOWER_E), ComposeStep::Pass);
    }

    #[test]
    fn modifier_press_does_not_disturb_an_open_sequence() {
        let mut compose = test_compose();
        assert_eq!(compose.feed(KEYSYM_DEAD_CIRCUMFLEX), ComposeStep::Consume);
        // Shift_L, ISO_Level3_Shift (AltGr) and Caps_Lock: none of them cancels the sequence.
        for modifier in [0xffe1, 0xfe03, 0xffe5] {
            assert_eq!(compose.feed(modifier), ComposeStep::Pass);
        }
        assert_eq!(compose.feed(KEYSYM_LOWER_E), ComposeStep::Char('ê'));
    }

    #[test]
    fn reset_abandons_an_open_sequence() {
        let mut compose = test_compose();
        assert_eq!(compose.feed(KEYSYM_DEAD_CIRCUMFLEX), ComposeStep::Consume);
        compose.reset();
        assert_eq!(compose.feed(KEYSYM_LOWER_E), ComposeStep::Pass);
    }

    #[test]
    fn named_keys_are_not_characters() {
        assert_eq!(named_key(KEYSYM_RETURN), Some(Key::Enter));
        assert_eq!(named_key(KEYSYM_BACKSPACE), Some(Key::Backspace));
        assert_eq!(named_key(KEYSYM_LOWER_E), None);
    }

    #[test]
    fn locale_compose_table_build_does_not_panic() {
        // Only the build is checked: a machine without X locale data has no table, and `new` then
        // returns `None`, which disables compose as the Wayland path does.
        let _ = Compose::new();
    }
}
