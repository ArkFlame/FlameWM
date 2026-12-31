use super::*;

fn parse_resource_cursor_size(text: &str) -> Option<u32> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .filter_map(|(key, value)| {
            (key.trim() == "Xcursor.size")
                .then(|| value.trim().parse::<u32>().ok())
                .flatten()
                .filter(|size| (8..=256).contains(size))
        })
        .next_back()
}

/// Read the compositor-published device-pixel cursor size, not the inherited
/// environment, which cannot change after a client starts.
pub(crate) unsafe fn resource_cursor_size(display: *mut Display) -> Option<u32> {
    let root = unsafe { XRootWindow(display, XDefaultScreen(display)) };
    let scale = intern_cached(display, "_FLAMEWM_DEVICE_SCALE", true);
    if scale == 0 {
        return None;
    }
    let resource = intern_cached(display, "RESOURCE_MANAGER", true);
    if resource == 0 {
        return None;
    }
    let (mut actual, mut format, mut count, mut remaining, mut data) =
        (0, 0, 0, 0, std::ptr::null_mut());
    let status = unsafe {
        crate::xlib_ext::XGetWindowProperty(
            display,
            root,
            resource,
            0,
            16384,
            0,
            31,
            &mut actual,
            &mut format,
            &mut count,
            &mut remaining,
            &mut data,
        )
    };
    let size = if status == 0 && actual == 31 && format == 8 && remaining == 0 && !data.is_null() {
        let bytes = unsafe { std::slice::from_raw_parts(data, count as usize) };
        std::str::from_utf8(bytes)
            .ok()
            .and_then(parse_resource_cursor_size)
    } else {
        None
    };
    if !data.is_null() {
        unsafe { XFree(data.cast()) };
    }
    size
}

#[repr(C)]
struct CursorPropertyEvent {
    type_: std::os::raw::c_int,
    serial: std::os::raw::c_ulong,
    send_event: std::os::raw::c_int,
    display: *mut Display,
    window: Window,
    atom: Atom,
}

/// Consume root resource updates before the window event filter sees them.
pub(crate) unsafe fn sync_cursor_resource_event(display: *mut Display, event: &XEvent) -> bool {
    if unsafe { event.type_ } != 28 {
        return false;
    }
    let property = unsafe { &*(event as *const XEvent).cast::<CursorPropertyEvent>() };
    let root = unsafe { XRootWindow(display, XDefaultScreen(display)) };
    if property.window != root || property.atom != intern_cached(display, "RESOURCE_MANAGER", true)
    {
        return false;
    }
    if let Some(size) = unsafe { resource_cursor_size(display) } {
        crate::external_decoration::apply_cursor_size(size);
    }
    true
}

impl X11App {
    pub(crate) fn update_cursor(&mut self, document: &RuntimeDocument, hover: Option<u32>) {
        let kind = hover
            .and_then(|index| {
                document
                    .compiled()
                    .nodes
                    .get(index as usize)
                    .map(|node| (index, node))
            })
            .map(|(index, node)| self.interaction.style_for(index, node).cursor)
            .unwrap_or(CursorKind::Default);
        self.set_cursor(kind);
    }

    pub(crate) fn set_cursor(&mut self, kind: CursorKind) {
        if Some(kind) == self.current_cursor {
            return;
        }
        // Xcursor backend first (semantic names, cached); core font fallback
        // only when the Xcursor lookup fails.
        if let Some(xcursor) = self.xcursor.as_ref() {
            let resolved = xcursor.borrow_mut().define(kind);
            if resolved {
                unsafe { XFlush(self.display) };
                self.current_cursor = Some(kind);
                return;
            }
        }
        let cursor = self
            .cursors
            .get(&kind)
            .copied()
            .or_else(|| self.cursors.get(&CursorKind::Default).copied());
        if let Some(cursor) = cursor {
            // X11App owns the window and cursor handles while its display is live.
            unsafe {
                XDefineCursor(self.display, self.window, cursor);
                XFlush(self.display);
            }
            self.current_cursor = Some(kind);
        }
    }
}

pub(crate) fn cursor_shape(kind: CursorKind) -> u32 {
    match kind {
        CursorKind::Default => XC_LEFT_PTR,
        CursorKind::Pointer => XC_HAND2,
        CursorKind::Text => XC_XTERM,
        CursorKind::Move => XC_FLEUR,
        CursorKind::Grabbing => XC_FLEUR,
        CursorKind::ResizeHorizontal => XC_SB_H_DOUBLE_ARROW,
        CursorKind::ResizeVertical => XC_SB_V_DOUBLE_ARROW,
        CursorKind::ResizeNorthWestSouthEast => XC_BOTTOM_RIGHT_CORNER,
        CursorKind::ResizeNorthEastSouthWest => XC_BOTTOM_LEFT_CORNER,
    }
}
#[cfg(test)]
mod tests {
    use super::parse_resource_cursor_size;

    #[test]
    fn resource_cursor_size_uses_last_valid_device_size() {
        assert_eq!(
            parse_resource_cursor_size("Xcursor.size: 24\nXcursor.size: 30\n"),
            Some(30)
        );
        assert_eq!(
            parse_resource_cursor_size("Xcursor.size: 24\nXcursor.size: invalid\n"),
            Some(24)
        );
        assert_eq!(parse_resource_cursor_size("Xcursor.size: 7\n"), None);
    }
}
