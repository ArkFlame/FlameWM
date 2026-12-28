//! Window shadow policy shared by the X11 and Wayland backends.
//!
//! Both backends cast the same shadow from these parameters: the reach, the peak darkening, the
//! eligibility rule, the damage extent and the nine-slice layout. The shadow is centred on the
//! frame (no offset), fades quadratically from the frame edge to zero at its reach, is identical
//! for active and inactive frames, and is cut out under the frame's own rounded outline.
//!
//! Pure: no backend types and no I/O. The chosen values and their reference (Breeze) are recorded
//! in `docs/WINDOW_SHADOWS.md`.

/// Shadow reach beyond every frame edge at 100% scale, in logical pixels.
pub const SPREAD_LOGICAL: u32 = 14;
/// Largest reach any backend sizes its shadow for (3x scale). [`spread_px`] clamps to it.
pub const MAX_SPREAD: u32 = 3 * SPREAD_LOGICAL;
/// Darkening at the frame edge (0..=1). The same for active and inactive frames.
pub const PEAK: f32 = 0.20;

/// A rectangle `(x, y, width, height)` in shadow-local pixels.
pub type Slice = (u32, u32, u32, u32);

/// Reach in device pixels at a scale.
///
/// The scale is read from the titlebar: `titlebar_px` is the frame's titlebar height at the device
/// scale and `logical_titlebar_px` the same titlebar at 100%. That is the ratio which already scales
/// the frame's corner radius, so the shadow and the corners grow together.
#[must_use]
pub const fn spread_px(titlebar_px: u32, logical_titlebar_px: u32) -> u32 {
    if logical_titlebar_px == 0 {
        return SPREAD_LOGICAL;
    }
    let scaled = SPREAD_LOGICAL
        .saturating_mul(titlebar_px)
        .saturating_add(logical_titlebar_px / 2)
        / logical_titlebar_px;
    if scaled == 0 {
        1
    } else if scaled > MAX_SPREAD {
        MAX_SPREAD
    } else {
        scaled
    }
}

/// Darkening (0..=1) at `distance` pixels outward from the frame edge: `PEAK * t^2`, where `t` falls
/// linearly from 1 at the edge to 0 at `spread`. It is zero at and beyond `spread`.
#[must_use]
pub fn alpha_at(distance: f32, spread: u32) -> f32 {
    let reach = spread.max(1) as f32;
    let t = (1.0 - distance / reach).clamp(0.0, 1.0);
    PEAK * t * t
}

/// Darkening (0..=1) at a signed distance from a frame's outline: zero inside the frame, where the
/// frame covers the shadow and it is cut out, and [`alpha_at`] outside it.
#[must_use]
pub fn outside_alpha(distance: f32, spread: u32) -> f32 {
    if distance <= 0.0 {
        0.0
    } else {
        alpha_at(distance, spread)
    }
}

/// Euclidean signed distance in pixels from `(x, y)` to the outline of a rounded frame.
///
/// `frame` is `(x, y, width, height)` and `radius` the frame's corner radius, in the same pixel space
/// as `x` and `y`. Callers pass pixel centres (`+ 0.5`) so that the first pixel beyond a straight edge
/// is 0.5 away, the same measure a square frame uses. Negative inside the frame, zero on its edge,
/// positive outside. The radius is clamped to half the smaller side, as every backend clamps it. The
/// isolines are concentric with the frame's corner arcs, so a shadow shaded from them has no square
/// corner leak.
#[must_use]
pub fn rounded_distance(x: f32, y: f32, frame: (f32, f32, f32, f32), radius: f32) -> f32 {
    let (left, top, width, height) = frame;
    let half_w = width * 0.5;
    let half_h = height * 0.5;
    let r = radius.max(0.0).min(half_w).min(half_h);
    let qx = (x - (left + half_w)).abs() - (half_w - r);
    let qy = (y - (top + half_h)).abs() - (half_h - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

/// Whether a managed window casts a shadow.
///
/// It must be on screen, floating (not snapped, maximized or fullscreen) and a normal or utility
/// window (not a dock, desktop, popup or splash). Each backend checks its own user setting first.
#[must_use]
pub const fn casts_shadow(visible: bool, floating: bool, shell_window: bool) -> bool {
    visible && floating && shell_window
}

/// Bounds `(x, y, width, height)` of a frame's shadow, which is also everything it can damage: the
/// frame grown by `spread` on every side.
#[must_use]
pub const fn shadow_extent(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    spread: u32,
) -> (i32, i32, u32, u32) {
    let grow = spread as i32;
    (x - grow, y - grow, width + 2 * spread, height + 2 * spread)
}

/// Nine-slice layout of a frame's shadow, row by row from the top left, in shadow-local pixels.
///
/// The shadow box is the frame grown by `spread` on every side. Its corners are `radius + spread`
/// square: the silhouette radius, concentric with the frame's own arc, so one corner texture holds
/// the whole rounded cast. Edges stretch between the corners. The centre lies inside the frame, so it
/// is never drawn and the window shape is cut out. The frame radius is clamped to half of the
/// smaller side, as every backend clamps it.
#[must_use]
pub fn nine_slice(frame_width: u32, frame_height: u32, radius: u32, spread: u32) -> [Slice; 9] {
    let radius = radius.min(frame_width / 2).min(frame_height / 2);
    let width = frame_width + 2 * spread;
    let height = frame_height + 2 * spread;
    let corner = radius + spread;
    let middle_width = width - 2 * corner;
    let middle_height = height - 2 * corner;
    let right = width - corner;
    let bottom = height - corner;
    [
        (0, 0, corner, corner),
        (corner, 0, middle_width, corner),
        (right, 0, corner, corner),
        (0, corner, corner, middle_height),
        (corner, corner, middle_width, middle_height),
        (right, corner, corner, middle_height),
        (0, bottom, corner, corner),
        (corner, bottom, middle_width, corner),
        (right, bottom, corner, corner),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_reach_and_peak_are_the_documented_values() {
        assert_eq!(SPREAD_LOGICAL, 14);
        assert_eq!(MAX_SPREAD, 42);
        assert!((PEAK - 0.20).abs() < f32::EPSILON);
    }

    #[test]
    fn spread_scales_with_the_titlebar_ratio_and_is_clamped() {
        assert_eq!(spread_px(36, 36), 14, "100% scale keeps the logical reach");
        assert_eq!(
            spread_px(45, 36),
            18,
            "125% scale: 14 * 1.25 = 17.5 rounds up"
        );
        assert_eq!(spread_px(72, 36), 28, "200% scale doubles the reach");
        assert_eq!(
            spread_px(1000, 36),
            MAX_SPREAD,
            "huge scales clamp to the table size"
        );
        assert_eq!(
            spread_px(0, 36),
            1,
            "a zero titlebar still leaves one pixel of reach"
        );
        assert_eq!(
            spread_px(36, 0),
            SPREAD_LOGICAL,
            "no logical reference keeps the default"
        );
    }

    #[test]
    fn alpha_is_peak_at_the_edge_zero_at_the_reach_and_quadratic_between() {
        assert!((alpha_at(0.0, 14) - PEAK).abs() < 1e-6);
        assert_eq!(alpha_at(14.0, 14), 0.0);
        assert_eq!(alpha_at(20.0, 14), 0.0);
        // Halfway out the falloff factor is 0.5, so alpha is a quarter of the peak.
        assert!((alpha_at(7.0, 14) - PEAK * 0.25).abs() < 1e-6);
        let mut previous = f32::MAX;
        for d in 0..=14 {
            let a = alpha_at(d as f32, 14);
            assert!(a <= previous, "alpha rose moving outward at {d}");
            previous = a;
        }
    }

    #[test]
    fn eligibility_needs_visible_floating_and_a_shell_window() {
        for visible in [false, true] {
            for floating in [false, true] {
                for shell in [false, true] {
                    assert_eq!(
                        casts_shadow(visible, floating, shell),
                        visible && floating && shell,
                        "visible={visible} floating={floating} shell={shell}"
                    );
                }
            }
        }
    }

    #[test]
    fn damage_extent_is_the_frame_grown_by_the_reach_on_every_side() {
        assert_eq!(shadow_extent(10, 20, 200, 150, 14), (-4, 6, 228, 178));
        assert_eq!(shadow_extent(10, 20, 200, 150, 0), (10, 20, 200, 150));
    }

    #[test]
    fn nine_slice_tiles_the_shadow_box_exactly() {
        for (w, h, radius, spread) in [(200, 150, 24, 14), (40, 40, 100, 14), (300, 80, 0, 18)] {
            let slices = nine_slice(w, h, radius, spread);
            let box_w = w + 2 * spread;
            let box_h = h + 2 * spread;
            let covered: u32 = slices.iter().map(|&(_, _, sw, sh)| sw * sh).sum();
            assert_eq!(covered, box_w * box_h, "{w}x{h} r{radius} s{spread}");
            for &(x, y, sw, sh) in &slices {
                assert!(x + sw <= box_w && y + sh <= box_h, "slice escapes the box");
            }
        }
    }

    #[test]
    fn nine_slice_corners_are_radius_plus_spread_square_and_edges_stretch() {
        let slices = nine_slice(200, 150, 24, 14);
        // Corners: 24 + 14 = 38 square. Middle column and row are the frame minus 2 * radius.
        assert_eq!(slices[0], (0, 0, 38, 38));
        assert_eq!(slices[2], (190, 0, 38, 38));
        assert_eq!(slices[6], (0, 140, 38, 38));
        assert_eq!(slices[1], (38, 0, 152, 38));
        assert_eq!(slices[3], (0, 38, 38, 102));
        assert_eq!(slices[4], (38, 38, 152, 102));
    }

    #[test]
    fn nine_slice_centre_lies_inside_the_frame_inset_by_its_radius() {
        let (frame_w, frame_h, radius, spread) = (200u32, 150u32, 24u32, 14u32);
        let (cx, cy, cw, ch) = nine_slice(frame_w, frame_h, radius, spread)[4];
        // Shadow-local to frame-local: subtract the spread.
        let left = cx as i64 - spread as i64;
        let top = cy as i64 - spread as i64;
        assert_eq!(left, radius as i64);
        assert_eq!(top, radius as i64);
        assert_eq!(cw, frame_w - 2 * radius);
        assert_eq!(ch, frame_h - 2 * radius);
    }

    #[test]
    fn nine_slice_clamps_an_oversized_radius_and_a_square_frame_has_square_corners() {
        // radius 100 on a 40 px frame clamps to 20: corners 34 square, no middle column left.
        let clamped = nine_slice(40, 40, 100, 14);
        assert_eq!(clamped[0], (0, 0, 34, 34));
        assert_eq!(clamped[1].2, 0);
        // A square frame keeps a spread-sized square corner (pure falloff, no arc).
        let square = nine_slice(200, 150, 0, 14);
        assert_eq!(square[0], (0, 0, 14, 14));
        assert_eq!(square[1], (14, 0, 200, 14));
    }

    #[test]
    fn rounded_distance_is_zero_on_the_edge_and_signed_either_side() {
        let frame = (10.0, 10.0, 100.0, 60.0);
        assert!(
            rounded_distance(10.0, 40.0, frame, 0.0).abs() < 1e-6,
            "left edge"
        );
        assert!(
            (rounded_distance(5.0, 40.0, frame, 0.0) - 5.0).abs() < 1e-6,
            "5 px outside"
        );
        assert!(
            (rounded_distance(60.0, 40.0, frame, 0.0) + 30.0).abs() < 1e-6,
            "centre, 30 px deep"
        );
    }

    #[test]
    fn rounded_distance_follows_the_corner_arc_and_clamps_the_radius() {
        // Arc centre (20, 20), radius 20: a point 5 px outside the arc on the diagonal, at 25 px from
        // the centre along (-1, -1) / sqrt(2).
        let frame = (0.0, 0.0, 100.0, 100.0);
        let step = 25.0 / std::f32::consts::SQRT_2;
        let d = rounded_distance(20.0 - step, 20.0 - step, frame, 20.0);
        assert!((d - 5.0).abs() < 1e-3, "arc distance {d}");
        // A radius larger than half the frame clamps to it: the centre of a 100x60 frame is 30 deep.
        let frame = (10.0, 10.0, 100.0, 60.0);
        assert!((rounded_distance(60.0, 40.0, frame, 1000.0) + 30.0).abs() < 1e-6);
    }

    #[test]
    fn outside_alpha_is_zero_inside_and_follows_alpha_at_outside() {
        assert_eq!(outside_alpha(-3.0, 14), 0.0);
        assert_eq!(outside_alpha(0.0, 14), 0.0);
        assert!((outside_alpha(0.5, 14) - alpha_at(0.5, 14)).abs() < 1e-7);
        assert_eq!(outside_alpha(14.0, 14), 0.0);
    }
}
