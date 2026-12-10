//! `wp_pointer_warp_v1` (staging): a client asks the compositor to move the pointer to a point on its
//! own surface, for example a game that recentres the cursor between menus. Ported from the
//! protocol contract in smithay-master `wayland/pointer_warp.rs` and cosmic-comp
//! `wayland/handlers/pointer_warp.rs`. The vendored smithay here has no pointer-warp module, so the
//! global is bound directly against `wayland_protocols` (staging feature), like the tearing manager.
//!
//! Policy, from the protocol: honour the warp only when the surface holds pointer focus and the
//! serial is the pointer's last enter serial; reject a point outside the surface. A warp never moves
//! a pointer that a constraint holds (the constraint owns the cursor), and is never applied while the
//! session is locked. The move itself, the scene hit and the client motion are in
//! `input::pointer::State::warp_pointer_request`.

use smithay::reexports::wayland_protocols::wp::pointer_warp::v1::server::wp_pointer_warp_v1::{
    self, WpPointerWarpV1,
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New,
};
use smithay::utils::{Logical, Point, Serial};

use crate::state::State;

/// Whether a warp request may move the pointer. `focused` is "the surface holds pointer focus",
/// `inside` is "the point lies inside the surface", and the serial must be the pointer's last enter
/// serial (`last_enter`). Any failed check rejects the warp; nothing is clamped to a near edge.
pub(crate) fn warp_accepted<S: PartialEq>(
    last_enter: Option<S>,
    request: S,
    focused: bool,
    inside: bool,
) -> bool {
    focused && inside && last_enter.is_some_and(|last| last == request)
}

/// Whether a surface-local point lies inside the surface. `client` is the surface size in output
/// logical pixels; a stretched window maps local points by `stretch` (output = local * stretch), so
/// the test is done in output space, where the window rect is.
pub(crate) fn inside_surface(
    local: Point<f64, Logical>,
    client: (i32, i32),
    stretch: Option<(f64, f64)>,
) -> bool {
    let (sx, sy) = stretch.unwrap_or((1.0, 1.0));
    let (ox, oy) = (local.x * sx, local.y * sy);
    ox >= 0.0 && oy >= 0.0 && ox < f64::from(client.0) && oy < f64::from(client.1)
}

impl GlobalDispatch<WpPointerWarpV1, ()> for State {
    fn bind(
        _state: &mut State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<WpPointerWarpV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WpPointerWarpV1, ()> for State {
    fn request(
        state: &mut State,
        _client: &Client,
        _manager: &WpPointerWarpV1,
        request: wp_pointer_warp_v1::Request,
        _data: &(),
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let wp_pointer_warp_v1::Request::WarpPointer {
            surface,
            pointer,
            x,
            y,
            serial,
        } = request
        {
            state.warp_pointer_request(surface, pointer, Point::from((x, y)), Serial::from(serial));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warp_needs_focus_the_last_enter_serial_and_a_point_inside() {
        assert!(warp_accepted(Some(7u32), 7, true, true));
    }

    #[test]
    fn warp_is_rejected_for_a_stale_or_missing_enter_serial() {
        assert!(!warp_accepted(Some(7u32), 6, true, true));
        assert!(!warp_accepted(None::<u32>, 7, true, true));
    }

    #[test]
    fn warp_is_rejected_without_pointer_focus_or_outside_the_surface() {
        assert!(!warp_accepted(Some(7u32), 7, false, true));
        assert!(!warp_accepted(Some(7u32), 7, true, false));
    }

    #[test]
    fn unstretched_point_is_inside_the_half_open_surface() {
        let size = (640, 480);
        assert!(inside_surface(Point::from((0.0, 0.0)), size, None));
        assert!(inside_surface(Point::from((639.5, 479.9)), size, None));
        assert!(!inside_surface(Point::from((640.0, 10.0)), size, None));
        assert!(!inside_surface(Point::from((-0.1, 10.0)), size, None));
    }

    #[test]
    fn stretched_point_is_tested_in_output_space() {
        // A 320x240 client stretched 2x to a 640x480 output: local (300, 200) is output (600, 400).
        let size = (640, 480);
        assert!(inside_surface(
            Point::from((300.0, 200.0)),
            size,
            Some((2.0, 2.0))
        ));
        assert!(!inside_surface(
            Point::from((330.0, 200.0)),
            size,
            Some((2.0, 2.0))
        ));
    }
}
