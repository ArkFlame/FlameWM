//! Launch-feedback motion, ported from KDE `KWin`'s `startupfeedback` effect (`BouncingFeedback`):
//! the launching application's icon sits beside the pointer, squeezes and lifts through a 500 ms
//! bounce, and stays inside the output it is on. Pure maths: no toolkit and no clock. Callers pass
//! the elapsed time and receive logical-pixel geometry, which they scale to device pixels.

use std::f64::consts::PI;
use std::time::Duration;

/// One bounce cycle (`KWin` `BOUNCE_DURATION`).
pub const BOUNCE_DURATION: Duration = Duration::from_millis(500);

/// Phase of the bounce in `0..1`, wrapping every [`BOUNCE_DURATION`].
#[must_use]
pub fn bounce_phase(elapsed: Duration) -> f64 {
    let period = BOUNCE_DURATION.as_secs_f64();
    (elapsed.as_secs_f64() % period) / period
}

/// `KWin`'s squeeze in the 64-unit bounce space: `cos²((t − ¼)π)·24 − 12`, from −12 to 12.
#[must_use]
pub fn squeeze(phase: f64) -> f64 {
    ((phase - 0.25) * PI).cos().powi(2) * 24.0 - 12.0
}

/// Lowest opacity of the fade pulse: the icon never disappears completely while its launch is pending.
pub const FADE_FLOOR: f64 = 0.3;

/// Opacity of the fade pulse at `phase`: one smooth dip to [`FADE_FLOOR`] per cycle, full at phase 0.
#[must_use]
pub fn fade(phase: f64) -> f64 {
    FADE_FLOOR + (1.0 - FADE_FLOOR) * 0.5 * (1.0 + (2.0 * PI * phase).cos())
}

/// One frame of the bounce: the icon's per-axis scale and its vertical lift in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounce {
    pub scale_x: f64,
    pub scale_y: f64,
    pub lift: f64,
}

impl Bounce {
    /// The resting pose: no squeeze and no lift.
    pub const REST: Self = Self {
        scale_x: 1.0,
        scale_y: 1.0,
        lift: 0.0,
    };
}

/// The bounce pose at `phase`. The squeeze is a stretch on one axis against the other, so the
/// product of the two scales stays near 1. The lift runs from +8 down to −16 px and back.
#[must_use]
pub fn bounce(phase: f64) -> Bounce {
    let squeeze = squeeze(phase);
    Bounce {
        scale_x: (64.0 + squeeze) / 64.0,
        scale_y: (64.0 - squeeze) / 64.0,
        lift: ((phase + 1.0) * PI).sin() * 24.0 + 8.0,
    }
}

/// Icon edge in logical pixels for a pointer of `cursor_size`: `KWin`'s `cursorSize / 1.5`, truncated,
/// with 16 px when that is zero.
#[must_use]
pub fn icon_side(cursor_size: u32) -> f64 {
    let side = (f64::from(cursor_size) / 1.5).trunc();
    if side < 1.0 { 16.0 } else { side }
}

/// Distance from the pointer to the icon's untransformed top-left corner, before the output clamp
/// (`KWin` `feedbackOffset`: 8, 16, 24 or 32 for the cursor size band, plus 7).
#[must_use]
pub fn offset(cursor_size: u32) -> f64 {
    match cursor_size {
        0..=16 => 15.0,
        17..=32 => 23.0,
        33..=48 => 31.0,
        _ => 39.0,
    }
}

/// Logical top-left of the icon's untransformed box. The box starts at the pointer plus [`offset`].
/// If it would cross the output edge, it moves back inside by a quarter offset, as `KWin` does. The
/// bounce lift is applied last and is never clamped. `output` is `(x, y, width, height)`.
#[must_use]
pub fn placement(
    pointer: (f64, f64),
    cursor_size: u32,
    side: f64,
    output: (f64, f64, f64, f64),
    bounce: Bounce,
) -> (f64, f64) {
    let off = offset(cursor_size);
    let margin = off / 4.0;
    let (ox, oy, ow, oh) = output;
    let (right, bottom) = (ox + ow, oy + oh);
    let (mut dx, mut dy) = (off, off);
    let (left_edge, top_edge) = (pointer.0 + off, pointer.1 + off);
    let (right_edge, bottom_edge) = (left_edge + side, top_edge + side);
    if right_edge > right - margin {
        dx += right - margin - right_edge;
    } else if left_edge < ox + margin {
        dx += ox + margin - left_edge;
    }
    if bottom_edge > bottom - margin {
        dy += bottom - margin - bottom_edge;
    } else if top_edge < oy + margin {
        dy += oy + margin - top_edge;
    }
    (pointer.0 + dx, pointer.1 + dy + bounce.lift)
}

/// Logical rect `(x, y, width, height)` the icon is drawn at. This is `KWin`'s transform: scale by the
/// bounce, then translate by `(−bw/16, −bh/16)` in scaled space. So icon point `p` lands at
/// `origin + (p + t)·s`.
#[must_use]
pub fn icon_rect(origin: (f64, f64), side: f64, bounce: Bounce) -> (f64, f64, f64, f64) {
    let (sx, sy) = (bounce.scale_x, bounce.scale_y);
    let (tx, ty) = (-(sx * 64.0) / 16.0, -(sy * 64.0) / 16.0);
    (origin.0 + tx * sx, origin.1 + ty * sy, side * sx, side * sy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn phase_wraps_every_bounce_cycle() {
        assert!(close(bounce_phase(Duration::ZERO), 0.0));
        assert!(close(bounce_phase(Duration::from_millis(250)), 0.5));
        assert!(close(bounce_phase(Duration::from_millis(500)), 0.0));
        assert!(close(bounce_phase(Duration::from_millis(750)), 0.5));
    }

    #[test]
    fn squeeze_spans_plus_and_minus_twelve() {
        assert!(close(squeeze(0.25), 12.0), "widest at a quarter cycle");
        assert!(close(squeeze(0.75), -12.0), "tallest at three quarters");
        assert!(close(squeeze(0.5), 0.0), "neutral at the midpoint");
    }

    #[test]
    fn bounce_scales_stretch_one_axis_against_the_other() {
        let wide = bounce(0.25);
        assert!(close(wide.scale_x, 76.0 / 64.0));
        assert!(close(wide.scale_y, 52.0 / 64.0));
        // The extremes are reached exactly in real arithmetic; allow float rounding at the bounds.
        let eps = 1e-9;
        assert!((0..=100).all(|step| {
            let b = bounce(f64::from(step) / 100.0);
            (-16.0 - eps..=8.0 + eps).contains(&b.lift)
                && (0.8125 - eps..=1.1875 + eps).contains(&b.scale_x)
                && (0.8125 - eps..=1.1875 + eps).contains(&b.scale_y)
        }));
    }

    #[test]
    fn lift_rises_then_settles_below_the_rest_pose() {
        assert!(close(bounce(0.0).lift, 8.0), "starts 8 px low");
        assert!(close(bounce(0.5).lift, -16.0), "peaks 16 px high");
        assert!(close(bounce(1.0).lift, 8.0), "returns to the start");
    }

    #[test]
    fn icon_side_and_offset_follow_the_cursor_size_bands() {
        assert!(close(icon_side(24), 16.0));
        assert!(close(icon_side(32), 21.0));
        assert!(close(icon_side(48), 32.0));
        assert!(close(icon_side(0), 16.0));
        assert!(close(offset(16), 15.0));
        assert!(close(offset(24), 23.0));
        assert!(close(offset(48), 31.0));
        assert!(close(offset(64), 39.0));
    }

    #[test]
    fn placement_sits_offset_from_the_pointer_when_clear_of_edges() {
        let output = (0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(
            placement((100.0, 100.0), 24, 16.0, output, Bounce::REST),
            (123.0, 123.0)
        );
    }

    #[test]
    fn placement_pushes_back_inside_the_right_and_left_edges() {
        let output = (0.0, 0.0, 1920.0, 1080.0);
        let (x, _) = placement((1910.0, 100.0), 24, 16.0, output, Bounce::REST);
        assert!(
            close(x + 16.0, 1920.0 - 23.0 / 4.0),
            "right edge keeps the margin"
        );
        let (x, _) = placement((-20.0, 100.0), 24, 16.0, output, Bounce::REST);
        assert!(close(x, 23.0 / 4.0), "left edge keeps the margin");
    }

    #[test]
    fn placement_adds_the_lift_after_the_clamp() {
        let output = (0.0, 0.0, 1920.0, 1080.0);
        let (_, y) = placement((100.0, 100.0), 24, 16.0, output, bounce(0.5));
        assert!(close(y, 123.0 - 16.0));
    }

    #[test]
    fn icon_rect_is_kwins_transform_applied_to_the_box() {
        let rest = icon_rect((10.0, 20.0), 16.0, Bounce::REST);
        assert_eq!(rest, (6.0, 16.0, 16.0, 16.0));
        let squeezed = icon_rect((0.0, 0.0), 16.0, bounce(0.25));
        assert!(close(squeezed.2, 16.0 * 76.0 / 64.0));
        assert!(close(squeezed.3, 16.0 * 52.0 / 64.0));
    }
}
