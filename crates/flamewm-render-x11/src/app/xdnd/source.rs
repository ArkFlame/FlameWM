//! Outgoing-drag presentation: the requested action, the icon that follows the pointer, and the
//! "is the pointer over another window" probe.

use std::os::raw::{c_int, c_long, c_uint};
use std::path::PathBuf;
use std::ptr;

use crate::xlib::{
    CW_BACK_PIXEL, CW_OVERRIDE_REDIRECT, Display, GC, INPUT_OUTPUT_CLASS, Window, XChangeProperty,
    XCreateGC, XCreateWindow, XDefaultScreen, XDestroyWindow, XDrawString, XFree, XFreeGC,
    XMapWindow, XMoveResizeWindow, XOpenDisplay, XRootWindow, XSetForeground, XSetWindowAttributes,
};
use crate::xlib_ext::{XClearWindow, XQueryTree};

use super::super::xlib_util::intern_atom;
use super::{first_long, read_property};

const SHIFT_MASK: c_uint = 1 << 0;
const CONTROL_MASK: c_uint = 1 << 2;
const XA_ATOM: u64 = 4;
const PROP_MODE_REPLACE: c_int = 0;
/// Gap between the pointer and the icon, so the icon is never the window under the pointer.
const ICON_OFFSET: c_int = 14;
const ICON_HEIGHT: c_uint = 24;
/// Advance of the server's default `fixed` font.
const CHAR_WIDTH: usize = 6;
const MAX_LABEL: usize = 40;

/// Dolphin/KIO modifiers: Shift moves, Ctrl+Shift links, otherwise copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DragAction {
    Copy,
    Move,
    Link,
}

pub(super) const fn action_for_mask(mask: c_uint) -> DragAction {
    match (mask & SHIFT_MASK != 0, mask & CONTROL_MASK != 0) {
        (true, true) => DragAction::Link,
        (true, false) => DragAction::Move,
        _ => DragAction::Copy,
    }
}

/// Core-font text of the drag icon; characters outside printable ASCII show as `?`.
fn label(action: DragAction, paths: &[PathBuf]) -> String {
    let what = match paths {
        [one] => one
            .file_name()
            .map_or_else(|| one.to_string_lossy(), |name| name.to_string_lossy())
            .chars()
            .map(|c| {
                if c == ' ' || c.is_ascii_graphic() {
                    c
                } else {
                    '?'
                }
            })
            .take(MAX_LABEL)
            .collect(),
        many => format!("{} items", many.len()),
    };
    format!("{action:?}  {what}")
}

/// Override-redirect label window following the pointer for the length of one drag.
pub(super) struct DragIcon {
    display: *mut Display,
    window: Window,
    gc: GC,
}

impl DragIcon {
    /// # Safety
    ///
    /// `display` must be live and outlive the icon. `None` when the server refuses the window.
    pub(super) unsafe fn new(display: *mut Display) -> Option<Self> {
        // SAFETY: display is live per the caller; the attribute struct is initialised.
        unsafe {
            let root = XRootWindow(display, XDefaultScreen(display));
            let mut attributes: XSetWindowAttributes = std::mem::zeroed();
            attributes.background_pixel = 0x0030_3030;
            attributes.override_redirect = 1;
            let window = XCreateWindow(
                display,
                root,
                -200,
                -200,
                1,
                ICON_HEIGHT,
                0,
                0,
                INPUT_OUTPUT_CLASS,
                ptr::null_mut(),
                CW_BACK_PIXEL | CW_OVERRIDE_REDIRECT,
                &mut attributes,
            );
            if window == 0 {
                return None;
            }
            let kind = intern_atom(display, "_NET_WM_WINDOW_TYPE_DND") as c_long;
            XChangeProperty(
                display,
                window,
                intern_atom(display, "_NET_WM_WINDOW_TYPE"),
                XA_ATOM,
                32,
                PROP_MODE_REPLACE,
                (&raw const kind).cast(),
                1,
            );
            let gc = XCreateGC(display, window, 0, ptr::null_mut());
            XSetForeground(display, gc, 0x00ff_ffff);
            XMapWindow(display, window);
            Some(Self {
                display,
                window,
                gc,
            })
        }
    }

    /// Moves the icon next to the root point and repaints its text.
    pub(super) fn show(&self, (x, y): (c_int, c_int), action: DragAction, paths: &[PathBuf]) {
        let text = label(action, paths);
        let width = (text.len() * CHAR_WIDTH + 16) as c_uint;
        // SAFETY: display, window and GC live as long as `self`; `text` outlives the draw call.
        unsafe {
            XMoveResizeWindow(
                self.display,
                self.window,
                x + ICON_OFFSET,
                y + ICON_OFFSET,
                width,
                ICON_HEIGHT,
            );
            XClearWindow(self.display, self.window);
            XDrawString(
                self.display,
                self.window,
                self.gc,
                8,
                16,
                text.as_ptr().cast(),
                text.len() as c_int,
            );
        }
    }
}

impl Drop for DragIcon {
    fn drop(&mut self) {
        // SAFETY: both were created on this live display by `new`.
        unsafe {
            XFreeGC(self.display, self.gc);
            XDestroyWindow(self.display, self.window);
        }
    }
}

/// True when the pointer is over a top-level window that is not a desktop surface: the point
/// where a drag of desktop icons must become an XDND drag. False over the bare root and when no
/// display can be opened.
#[must_use]
pub fn pointer_over_foreign_window() -> bool {
    thread_local! {
        // SAFETY: a null name selects $DISPLAY; the connection lives as long as the thread.
        static DISPLAY: *mut Display = unsafe { XOpenDisplay(ptr::null()) };
    }
    DISPLAY.with(|&display| {
        if display.is_null() {
            return false;
        }
        // SAFETY: the display is live and owned by this thread; out-pointers reference locals.
        unsafe {
            let root = XRootWindow(display, XDefaultScreen(display));
            let (mut r, mut top, mut rx, mut ry, mut wx, mut wy, mut mask) =
                (0 as Window, 0 as Window, 0, 0, 0, 0, 0 as c_uint);
            if native_hover(display, root) {
                return true;
            }
            if crate::xinput::XQueryPointer(
                display, root, &mut r, &mut top, &mut rx, &mut ry, &mut wx, &mut wy, &mut mask,
            ) == 0
                || top == 0
            {
                return false;
            }
            !is_desktop(display, top)
        }
    })
}

/// Set by the Wayland compositor while the held pointer is over a native window, where X sees
/// only the desktop underneath.
///
/// # Safety
///
/// `display` must be live.
unsafe fn native_hover(display: *mut Display, root: Window) -> bool {
    let property = intern_atom(display, "_FLAMEWM_NATIVE_HOVER");
    // SAFETY: forwarded from the caller.
    unsafe { read_property(display, root, property, false) }
        .is_some_and(|(_, format, bytes)| format == 32 && first_long(&bytes) == Some(1))
}

/// Whether `top` or one of its children (the client inside a WM frame) is a desktop window.
///
/// # Safety
///
/// `display` must be live.
unsafe fn is_desktop(display: *mut Display, top: Window) -> bool {
    let property = intern_atom(display, "_NET_WM_WINDOW_TYPE");
    let desktop = intern_atom(display, "_NET_WM_WINDOW_TYPE_DESKTOP") as u64;
    let (mut root, mut parent, mut count) = (0 as Window, 0 as Window, 0 as c_uint);
    let mut children: *mut Window = ptr::null_mut();
    let mut windows = vec![top];
    // SAFETY: the display is live; Xlib allocates `children`, which is copied and then freed.
    unsafe {
        if XQueryTree(
            display,
            top,
            &mut root,
            &mut parent,
            &mut children,
            &mut count,
        ) != 0
            && !children.is_null()
        {
            windows.extend_from_slice(std::slice::from_raw_parts(children, count as usize));
            XFree(children.cast());
        }
        windows.iter().any(|&window| {
            read_property(display, window, property, false).is_some_and(|(_, format, bytes)| {
                format == 32 && first_long(&bytes) == Some(desktop)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_pick_the_drag_action() {
        assert_eq!(action_for_mask(0), DragAction::Copy);
        assert_eq!(action_for_mask(CONTROL_MASK), DragAction::Copy);
        assert_eq!(action_for_mask(SHIFT_MASK | (1 << 8)), DragAction::Move);
        assert_eq!(action_for_mask(SHIFT_MASK | CONTROL_MASK), DragAction::Link);
    }

    #[test]
    fn label_names_one_file_and_counts_many() {
        let one = [PathBuf::from("/tmp/a \u{e9}.txt")];
        assert_eq!(label(DragAction::Copy, &one), "Copy  a ?.txt");
        let two = [PathBuf::from("/a"), PathBuf::from("/b")];
        assert_eq!(label(DragAction::Move, &two), "Move  2 items");
    }
}
