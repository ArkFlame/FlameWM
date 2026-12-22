//! Text entry through the X input method (XIM). Dead keys, Compose sequences and IME commits reach
//! the app as Unicode from `Xutf8LookupString`. Keysyms still drive shortcuts; this module only
//! supplies the text a key inserts. With no input method the context stays null and callers keep
//! the keysym path.

use std::ffi::CStr;
use std::os::raw::{c_char, c_int, c_ulong};
use std::ptr;

use crate::xlib::{
    Display, FOCUS_IN, FOCUS_OUT, KEY_PRESS, Status, Window, XCloseIM, XCreateIC, XDestroyIC,
    XEvent, XFilterEvent, XIC, XIM, XKeyEvent, XOpenIM, XSetICFocus, XSetLocaleModifiers,
    XUnsetICFocus, Xutf8LookupString, x_error_seen, x_io_broken,
};

// glibc and musl both define LC_CTYPE as 0.
const LC_CTYPE: c_int = 0;

unsafe extern "C" {
    fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
}

/// `XIMPreeditNothing | XIMStatusNothing`: the method draws no preedit or status of its own.
const XIM_PREEDIT_NOTHING_STATUS_NOTHING: c_ulong = 0x0008 | 0x0400;
/// `Xutf8LookupString` statuses that carry text, and the one that reports a short buffer.
const XLOOKUP_CHARS: Status = 2;
const XLOOKUP_BOTH: Status = 4;
const XBUFFER_OVERFLOW: Status = -1;

/// Whether an LC_CTYPE name is single-byte, so the method has no Unicode text to give.
fn is_byte_ctype_locale(ctype: &[u8]) -> bool {
    matches!(ctype, b"C" | b"POSIX")
}

/// The input context of one native window. `context` stays null when the display has no usable
/// input method, and every method then does nothing.
pub(crate) struct TextInput {
    window: Window,
    im: XIM,
    context: XIC,
    focused: bool,
}

impl TextInput {
    /// Opens the input method for `display` and one context on `window`.
    ///
    /// # Safety
    ///
    /// `display` must be a live Xlib display and `window` a window on it. The owner drops this
    /// value before `XCloseDisplay`, which releases the method and context.
    pub(crate) unsafe fn open(display: *mut Display, window: Window) -> Self {
        let mut text_input = Self {
            window,
            im: ptr::null_mut(),
            context: ptr::null_mut(),
            focused: false,
        };
        // SAFETY: the literals are NUL-terminated. Unicode text needs a multibyte LC_CTYPE: the
        // environment's locale is adopted, and C/POSIX (single-byte) falls back to C.UTF-8.
        unsafe {
            let adopted = setlocale(LC_CTYPE, c"".as_ptr());
            if adopted.is_null() || is_byte_ctype_locale(CStr::from_ptr(adopted).to_bytes()) {
                setlocale(LC_CTYPE, c"C.UTF-8".as_ptr());
            }
            XSetLocaleModifiers(c"".as_ptr());
            let im = XOpenIM(display, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            if im.is_null() {
                return text_input;
            }
            text_input.im = im;
            text_input.context = XCreateIC(
                im,
                c"inputStyle".as_ptr(),
                XIM_PREEDIT_NOTHING_STATUS_NOTHING,
                c"clientWindow".as_ptr(),
                window,
                c"focusWindow".as_ptr(),
                window,
                ptr::null::<c_char>(),
            );
        }
        text_input
    }

    /// Gives `event` to the input method before the app dispatches it. Returns true when the method
    /// consumed it (a dead key or Compose prefix, an IME key, or XIM protocol traffic). A consumed
    /// event must not be dispatched.
    pub(crate) fn filter(&mut self, event: &mut XEvent) -> bool {
        // SAFETY: xany is the common prefix of every XEvent variant.
        let (kind, window) = unsafe { (event.type_, event.xany.window) };
        if window == self.window {
            match kind {
                // Focus-in, or a key press on this window, gives the context focus.
                KEY_PRESS | FOCUS_IN => self.set_focus(true),
                FOCUS_OUT => self.set_focus(false),
                _ => {}
            }
        }
        // SAFETY: event is a complete XEvent from the display it names; Xlib only reads it.
        unsafe { XFilterEvent(event, 0) != 0 }
    }

    /// The text the input method gives for `key`, or None when it gives none: no context, a key
    /// from another window, or a keysym-only result. The text may hold control characters, which
    /// the caller filters.
    pub(crate) fn lookup(&self, key: &XKeyEvent) -> Option<String> {
        if self.context.is_null() || key.window != self.window {
            return None;
        }
        let mut event = *key;
        let mut buffer = vec![0u8; 64];
        for _ in 0..2 {
            let mut keysym: c_ulong = 0;
            let mut status: Status = 0;
            // SAFETY: the context is live; event is a private copy; buffer and out-params outlive
            // the call, and the length passed is the buffer's own.
            let len = unsafe {
                Xutf8LookupString(
                    self.context,
                    &mut event,
                    buffer.as_mut_ptr().cast::<c_char>(),
                    buffer.len() as c_int,
                    &mut keysym,
                    &mut status,
                )
            };
            match status {
                XLOOKUP_CHARS | XLOOKUP_BOTH => {
                    return buffer
                        .get(..usize::try_from(len).ok()?)
                        .map(|text| String::from_utf8_lossy(text).into_owned());
                }
                // Xlib reports the byte count it needs. One retry with that much room.
                XBUFFER_OVERFLOW => buffer.resize(len.unsigned_abs() as usize, 0),
                _ => return None,
            }
        }
        None
    }

    fn set_focus(&mut self, focused: bool) {
        if self.context.is_null() || self.focused == focused {
            return;
        }
        self.focused = focused;
        // SAFETY: the context came from XCreateIC and stays open until the display closes.
        unsafe {
            if focused {
                XSetICFocus(self.context);
            } else {
                XUnsetICFocus(self.context);
            }
        }
    }
}

impl Drop for TextInput {
    fn drop(&mut self) {
        // Same backstop as X11App::drop: after an I/O error or a failed X request the display may
        // be dead, so Xlib is not called again and the handles leak with it.
        if x_io_broken() || x_error_seen() {
            return;
        }
        // SAFETY: the owner drops this before XCloseDisplay. Each handle came from this display and
        // is released once: the context first, then the method that owns it.
        unsafe {
            if !self.context.is_null() {
                XDestroyIC(self.context);
            }
            if !self.im.is_null() {
                XCloseIM(self.im);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_byte_ctype_locale;

    #[test]
    fn only_c_and_posix_are_single_byte_ctype() {
        assert!(is_byte_ctype_locale(b"C"));
        assert!(is_byte_ctype_locale(b"POSIX"));
        assert!(!is_byte_ctype_locale(b"C.UTF-8"));
        assert!(!is_byte_ctype_locale(b"en_US.UTF-8"));
    }
}
