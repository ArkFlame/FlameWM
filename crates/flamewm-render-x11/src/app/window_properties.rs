//! X11 window-property writes: ICCCM/EWMH hints published on app windows.
//!
//! Atom interning and `replace_property` stay in the parent module (XDND and
//! surface setup share them); this module reaches them through `super::*`.

use super::*;

/// Forward the launcher's startup notification to the first normal window before mapping.
/// Later windows in the same process must not reuse the original launch request.
pub(super) fn set_startup_id(display: *mut Display, window: Window) {
    use std::sync::atomic::{AtomicBool, Ordering};

    static USED: AtomicBool = AtomicBool::new(false);
    let Some(id) = flamewm_session_core::desktop_startup_id() else {
        return;
    };
    if USED.swap(true, Ordering::Relaxed) {
        return;
    }
    let property = intern_atom(display, "_NET_STARTUP_ID");
    let utf8 = intern_atom(display, "UTF8_STRING");
    if property != 0 && utf8 != 0 {
        unsafe {
            replace_property(
                display,
                window,
                property,
                utf8,
                8,
                id.as_ptr(),
                id.len() as c_int,
            )
        };
    }
}

/// Dock strut owner: sets `_NET_WM_STRUT_PARTIAL` (authority) +
/// `_NET_WM_STRUT` for dock windows from a root-space panel rect, or
/// deletes both when the rect touches no root edge. Must run before the
/// first map; callers re-apply on move/resize.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_dock_strut(
    display: *mut Display,
    window: Window,
    root_w: u32,
    root_h: u32,
    edge: Option<crate::config::DockEdge>,
    bar: Option<u32>,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) {
    let partial = intern_atom(display, "_NET_WM_STRUT_PARTIAL");
    let strut = intern_atom(display, "_NET_WM_STRUT");
    if partial == 0 || strut == 0 {
        return;
    }
    // A dock window reserves its bar only: the label room above or below the bar is not space
    // the bar takes from the work area.
    let reserved = match (edge, bar) {
        (Some(edge), Some(thickness)) => {
            let (bx, by, bw, bh) = edge.bar_rect(x, y, w, h, thickness);
            crate::config::DockStrut::from_edge_rect(root_w, root_h, edge, bx, by, bw, bh)
        }
        (Some(edge), None) => {
            crate::config::DockStrut::from_edge_rect(root_w, root_h, edge, x, y, w, h)
        }
        (None, _) => crate::config::DockStrut::from_root_and_rect(root_w, root_h, x, y, w, h),
    };
    match reserved {
        Some(reserved) => unsafe {
            let (p12, p4) = (reserved.partial12(), reserved.strut4());
            replace_property(
                display,
                window,
                partial,
                XA_CARDINAL,
                32,
                p12.as_ptr() as *const u8,
                12,
            );
            replace_property(
                display,
                window,
                strut,
                XA_CARDINAL,
                32,
                p4.as_ptr() as *const u8,
                4,
            );
        },
        None => unsafe {
            XDeleteProperty(display, window, partial);
            XDeleteProperty(display, window, strut);
        },
    }
}

/// Publishes the pager cell rectangles on a panel window as the
/// `FLAMEWM_PAGER_CELLS` CARDINAL list: four values (x, y, width, height)
/// per cell, window-relative, in cell order. Empty input deletes it.
pub(crate) fn apply_pager_cells(display: *mut Display, window: Window, cells: &[[u64; 4]]) {
    let property = intern_atom(display, "FLAMEWM_PAGER_CELLS");
    if property == 0 {
        return;
    }
    if cells.is_empty() {
        unsafe { XDeleteProperty(display, window, property) };
        return;
    }
    // `[[u64; 4]]` is already the flat CARDINAL list Xlib reads for format 32 (arrays have no
    // padding between elements), so the property can be written straight from `cells` instead
    // of collecting a copy.
    let data = cells.as_ptr() as *const u8;
    unsafe {
        replace_property(
            display,
            window,
            property,
            XA_CARDINAL,
            32,
            data,
            (cells.len() * 4) as c_int,
        )
    };
}

/// Writes (`Some`) or deletes (`None`) `_NET_WM_ICON_GEOMETRY` on a client
/// window. `rect` is root-space `[x, y, width, height]` as 4 CARDINAL values.
/// A vanished client raises BadWindow, which the process protocol handler
/// ignores, so this never aborts the shell.
pub(crate) fn apply_window_icon_geometry(
    display: *mut Display,
    window: Window,
    property: Atom,
    rect: Option<[u64; 4]>,
) {
    if property == 0 {
        return;
    }
    match rect {
        Some(values) => unsafe {
            replace_property(
                display,
                window,
                property,
                XA_CARDINAL,
                32,
                values.as_ptr() as *const u8,
                values.len() as c_int,
            )
        },
        None => unsafe {
            XDeleteProperty(display, window, property);
        },
    }
}

/// ICCCM WM_CLASS (instance\0class\0, STRING) and EWMH `_NET_WM_NAME`
/// (UTF8_STRING). WM_CLASS is written only when an identity is configured.
pub(super) fn set_window_identity(
    display: *mut Display,
    window: Window,
    title: &str,
    identity: Option<&crate::config::X11WindowIdentity>,
) {
    const XA_STRING: Atom = 31;
    if let Some(identity) = identity {
        let wm_class = intern_atom(display, "WM_CLASS");
        if wm_class != 0 {
            let mut bytes = Vec::with_capacity(identity.instance.len() + identity.class.len() + 2);
            bytes.extend_from_slice(identity.instance.as_bytes());
            bytes.push(0);
            bytes.extend_from_slice(identity.class.as_bytes());
            bytes.push(0);
            unsafe {
                replace_property(
                    display,
                    window,
                    wm_class,
                    XA_STRING,
                    8,
                    bytes.as_ptr(),
                    bytes.len() as c_int,
                )
            };
        }
    }
    set_net_wm_name(display, window, title);
}

/// Sets the title the WM, taskbar and task switcher read: ICCCM `WM_NAME` (STRING) and EWMH
/// `_NET_WM_NAME` (UTF8_STRING). Creation sets `WM_NAME` through `XStoreName`; this is the runtime path.
pub(crate) fn set_window_title(display: *mut Display, window: Window, title: &str) {
    const XA_WM_NAME: Atom = 39;
    const XA_STRING: Atom = 31;
    unsafe {
        replace_property(
            display,
            window,
            XA_WM_NAME,
            XA_STRING,
            8,
            title.as_ptr(),
            title.len() as c_int,
        )
    };
    set_net_wm_name(display, window, title);
}

fn set_net_wm_name(display: *mut Display, window: Window, title: &str) {
    let net_wm_name = intern_atom(display, "_NET_WM_NAME");
    let utf8_string = intern_atom(display, "UTF8_STRING");
    if net_wm_name != 0 && utf8_string != 0 {
        unsafe {
            replace_property(
                display,
                window,
                net_wm_name,
                utf8_string,
                8,
                title.as_ptr(),
                title.len() as c_int,
            )
        };
    }
}

/// Overlays (switcher card, OSD, notifications, lock) ask to stay above fullscreen clients:
/// `_NET_WM_STATE` = `_NET_WM_STATE_ABOVE` + `_NET_WM_STATE_STAYS_ON_TOP`. The WM lifts an open
/// switcher card above fullscreen frames (`wm/stack_layer.rs`, `raise_switcher_cards`).
fn set_overlay_above_state(display: *mut Display, window: Window) {
    let state = intern_atom(display, "_NET_WM_STATE");
    let above = intern_atom(display, "_NET_WM_STATE_ABOVE");
    let stays_on_top = intern_atom(display, "_NET_WM_STATE_STAYS_ON_TOP");
    if state == 0 || above == 0 || stays_on_top == 0 {
        return;
    }
    let atoms: [Atom; 2] = [above, stays_on_top];
    unsafe {
        replace_property(
            display,
            window,
            state,
            XA_ATOM,
            32,
            atoms.as_ptr().cast::<u8>(),
            2,
        )
    };
}

impl X11App {
    /// Applies the title the UI requested (see `RuntimeDocument::request_window_title`). The properties are
    /// written only when the text differs from the title this window already shows.
    pub(crate) fn apply_window_title_request(&mut self, document: &mut RuntimeDocument) {
        let Some(title) = document.take_window_title() else {
            return;
        };
        if title == self.window_title {
            return;
        }
        set_window_title(self.display, self.window, &title);
        self.window_title = title;
    }
}

pub(super) fn set_window_role(display: *mut Display, window: Window, role: X11WindowRole) {
    if role == X11WindowRole::Overlay {
        set_overlay_above_state(display, window);
    }
    let role_name = crate::config::overlay_window_type_name(match role {
        X11WindowRole::Normal => crate::config::SurfaceRole::Normal,
        X11WindowRole::Desktop => crate::config::SurfaceRole::Desktop,
        X11WindowRole::Dock => crate::config::SurfaceRole::Dock,
        X11WindowRole::PopupMenu => crate::config::SurfaceRole::PopupMenu,
        X11WindowRole::DropdownMenu => crate::config::SurfaceRole::DropdownMenu,
        X11WindowRole::Overlay => crate::config::SurfaceRole::Overlay,
    });
    let property = intern_atom(display, "_NET_WM_WINDOW_TYPE");
    let role_atom = intern_atom(display, role_name);
    if property != 0 && role_atom != 0 {
        unsafe {
            replace_property(
                display,
                window,
                property,
                XA_ATOM,
                32,
                &role_atom as *const Atom as *const u8,
                1,
            )
        };
    }
}
