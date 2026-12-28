use flamewm_api::{FlameError, FlameResult, Point, Rect};
use flamewm_x11_desktop::shared::root_work_area;
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

/// Work area in logical pixels of the monitor under the pointer: the monitor's `RandR` rectangle,
/// clipped to the current desktop's `_NET_WORKAREA` (so panels and docks are excluded).
/// X reports device pixels; the result is converted like `root_geometry` and window placement, so
/// callers place windows in the same space at every device scale.
/// `None` when the X server cannot be reached; callers fall back to the root window.
#[must_use]
pub fn pointer_work_area() -> Option<Rect> {
    let (conn, screen_index) = x11rb::connect(None).ok()?;
    let screen = &conn.setup().roots[screen_index];
    let root = screen.root;
    let pointer = conn.query_pointer(root).ok()?.reply().ok()?;
    let point = Point::new(i32::from(pointer.root_x), i32::from(pointer.root_y));
    let monitor = monitor_at(&conn, root, point).unwrap_or_else(|| {
        Rect::new(
            0,
            0,
            i32::from(screen.width_in_pixels),
            i32::from(screen.height_in_pixels),
        )
    });
    let work = root_work_area(|name| root_cardinals(&conn, root, name)).ok();
    let device_area = work
        .and_then(|area| monitor.intersection(area))
        .unwrap_or(monitor);
    Some(logical_area(device_area, crate::device_scale()))
}

/// Converts a device-pixel rectangle to logical pixels with the same rounding as `from_x`. Both
/// edges are converted and the size is taken from them, so the far edge stays where it is on screen.
fn logical_area(area: Rect, device_scale: f64) -> Rect {
    let factor = 1.0 / device_scale;
    let logical = |pixels: i32| (f64::from(pixels) * factor).round() as i32;
    let left = logical(area.x);
    let top = logical(area.y);
    let right = logical(area.x + area.width);
    let bottom = logical(area.y + area.height);
    Rect::new(left, top, right - left, bottom - top)
}

#[cfg(test)]
mod tests {
    use super::logical_area;
    use flamewm_api::Rect;

    #[test]
    fn unit_scale_keeps_device_pixels() {
        let area = Rect::new(1920, 48, 1920, 1032);
        assert_eq!(logical_area(area, 1.0), area);
    }

    #[test]
    fn scale_two_halves_position_and_size() {
        // A 3840x2160 X root at device scale 2 is a 1920x1080 logical desktop.
        assert_eq!(
            logical_area(Rect::new(3840, 0, 3840, 2080), 2.0),
            Rect::new(1920, 0, 1920, 1040)
        );
    }

    #[test]
    fn fractional_scale_rounds_the_far_edge() {
        // 1000 device px at 1.5 is 666.67 logical: the far edge rounds to 667.
        assert_eq!(
            logical_area(Rect::new(0, 0, 1000, 600), 1.5),
            Rect::new(0, 0, 667, 400)
        );
    }
}

/// The `RandR` monitor that contains `point`, if `RandR` answers.
fn monitor_at(conn: &RustConnection, root: Window, point: Point) -> Option<Rect> {
    let reply = conn.randr_get_monitors(root, true).ok()?.reply().ok()?;
    reply
        .monitors
        .iter()
        .map(|monitor| {
            Rect::new(
                i32::from(monitor.x),
                i32::from(monitor.y),
                i32::from(monitor.width),
                i32::from(monitor.height),
            )
        })
        .find(|area| area.contains(point))
}

/// Reads a root-window CARDINAL property as 32-bit words, for `root_work_area`.
fn root_cardinals(conn: &RustConnection, root: Window, name: &str) -> FlameResult<Vec<u32>> {
    let atom = conn
        .intern_atom(true, name.as_bytes())
        .map_err(FlameError::io)?
        .reply()
        .map_err(FlameError::io)?
        .atom;
    let reply = conn
        .get_property(false, root, atom, AtomEnum::CARDINAL, 0, 1024)
        .map_err(FlameError::io)?
        .reply()
        .map_err(FlameError::io)?;
    Ok(reply.value32().into_iter().flatten().collect())
}
