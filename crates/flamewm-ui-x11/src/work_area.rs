use flamewm_api::{FlameError, FlameResult, Point, Rect};
use flamewm_x11_desktop::shared::root_work_area;
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

/// Work area in root pixels of the monitor under the pointer: the monitor's `RandR` rectangle,
/// clipped to the current desktop's `_NET_WORKAREA` (so panels and docks are excluded).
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
    Some(
        work.and_then(|area| monitor.intersection(area))
            .unwrap_or(monitor),
    )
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
