//! Fullscreen stretch: a client that keeps its own mode size (a game at 800x600 on a 1366x768
//! panel) is drawn scaled to the whole output, and pointer input is mapped back into the client's
//! own coordinates. Pure math only; the render and input paths call these helpers.
//!
//! Both axes scale independently, as KWin's fullscreen scaling does for X11 clients: the client
//! fills the output rect exactly, so a point at the output's centre is the client's centre.

/// Per-axis stretch from client size to target size, or `None` when no stretch applies.
///
/// `None` covers a client that already fills the target, a zero or negative size (no buffer yet),
/// so the caller paints and hit-tests exactly as before.
#[must_use]
pub fn stretch(client: (i32, i32), target: (i32, i32)) -> Option<(f64, f64)> {
    if client.0 <= 0 || client.1 <= 0 || target.0 <= 0 || target.1 <= 0 {
        return None;
    }
    if client == target {
        return None;
    }
    Some((
        f64::from(target.0) / f64::from(client.0),
        f64::from(target.1) / f64::from(client.1),
    ))
}

/// The client-space position of an output-space point, for a surface whose top-left is `origin`
/// and which is stretched by `stretch`. Stretch is output size over client size, so the client's
/// local coordinate is the output offset divided by the stretch.
#[must_use]
pub fn to_client_space(point: (f64, f64), origin: (f64, f64), stretch: (f64, f64)) -> (f64, f64) {
    (
        origin.0 + (point.0 - origin.0) / stretch.0,
        origin.1 + (point.1 - origin.1) / stretch.1,
    )
}

/// The output-space position of a surface-local point (a client's own coordinates, such as a lock's
/// cursor position hint), the inverse of [`to_client_space`]: the client's local point scaled out to
/// the output and offset by the surface origin.
#[must_use]
pub fn to_output_space(local: (f64, f64), origin: (f64, f64), stretch: (f64, f64)) -> (f64, f64) {
    (
        origin.0 + local.0 * stretch.0,
        origin.1 + local.1 * stretch.1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    /// A lock hint of (400,300) in an 800x600 game shown on a 1366x768 output lands at the output
    /// centre (683,384) when the window sits at the origin.
    #[test]
    fn lock_hint_maps_to_the_scaled_output_point() {
        let s = stretch((800, 600), (1366, 768)).expect("stretch");
        let out = to_output_space((400.0, 300.0), (0.0, 0.0), s);
        assert!(close(out, (683.0, 384.0)), "got {out:?}");
    }

    /// Output-space and client-space mapping are inverses for any origin and stretch.
    #[test]
    fn output_and_client_space_round_trip() {
        let s = stretch((800, 600), (1366, 768)).expect("stretch");
        let origin = (1366.0, 0.0);
        let local = (123.5, 456.25);
        let out = to_output_space(local, origin, s);
        let back = to_client_space(out, origin, s);
        assert!(
            close(back, (origin.0 + local.0, origin.1 + local.1)),
            "got {back:?}"
        );
    }

    #[test]
    fn no_stretch_when_the_client_fills_the_target_or_has_no_size() {
        assert_eq!(stretch((1366, 768), (1366, 768)), None);
        assert_eq!(stretch((0, 600), (1366, 768)), None);
        assert_eq!(stretch((800, 600), (0, 768)), None);
    }

    /// The numbers from the Coradir G5 report: a 1366x768 panel showing an 800x600 game.
    #[test]
    fn centre_of_the_output_maps_to_centre_of_the_client() {
        let s = stretch((800, 600), (1366, 768)).expect("800x600 on 1366x768 stretches");
        let mapped = to_client_space((683.0, 384.0), (0.0, 0.0), s);
        assert!(close(mapped, (400.0, 300.0)), "got {mapped:?}");
    }

    #[test]
    fn corners_map_to_corners() {
        let s = stretch((800, 600), (1366, 768)).expect("stretch");
        assert!(close(
            to_client_space((0.0, 0.0), (0.0, 0.0), s),
            (0.0, 0.0)
        ));
        assert!(close(
            to_client_space((1366.0, 768.0), (0.0, 0.0), s),
            (800.0, 600.0)
        ));
    }

    /// A nonzero output origin (a second output at x=1366) maps from that origin, not from 0.
    #[test]
    fn origin_offset_is_subtracted_before_scaling() {
        let s = stretch((800, 600), (1366, 768)).expect("stretch");
        let mapped = to_client_space((1366.0 + 683.0, 384.0), (1366.0, 0.0), s);
        assert!(close(mapped, (1366.0 + 400.0, 300.0)), "got {mapped:?}");
    }

    /// Scale above 1 on a larger client (a 1920x1080 window on a 1024x768 output) shrinks it.
    #[test]
    fn larger_client_than_output_is_shrunk() {
        let s = stretch((1920, 1080), (1024, 768)).expect("stretch");
        let mapped = to_client_space((512.0, 384.0), (0.0, 0.0), s);
        assert!(close(mapped, (960.0, 540.0)), "got {mapped:?}");
    }
}
