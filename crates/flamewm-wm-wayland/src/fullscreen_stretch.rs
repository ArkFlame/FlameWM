//! Fullscreen policy for a client that keeps its own mode size (a game at 800x600 on a 1366x768
//! panel). The typed mapping lives in `presentation`; this module picks the aspect policy and keeps
//! the older tuple helpers as thin shims over [`Placement`], so their numbers cannot drift from the
//! canonical map. Callers migrate to `presentation` per docs/fusion/hunks/g06-presentation.md.
//!
//! Both axes scale independently under `Stretch`, as `KWin`'s fullscreen scaling does for X11
//! clients: the client fills the output rect exactly, so the output centre is the client centre.

#[cfg(test)]
use crate::presentation::ClientUnits;
use crate::presentation::{
    AspectPolicy, FullscreenFit, GlobalLogical, Placement, Point, Rect, Size, fit,
    fit_integer_physical,
};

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
    let fitted = fit(
        Size::new(f64::from(client.0), f64::from(client.1)),
        Rect {
            loc: Point::new(0.0, 0.0),
            size: Size::new(f64::from(target.0), f64::from(target.1)),
        },
        AspectPolicy::Stretch,
    )
    .ok()?;
    Some(fitted.stretch)
}

/// The one window-level stretch decision, shared by render, input, capture and the scene. `None`
/// unless the window is fullscreen and smithay draws it at a size other than `target`. `drawn` is
/// the size smithay draws (`render::drawn_surface_size`); `None` before the first buffer.
#[must_use]
#[cfg_attr(not(test), allow(dead_code))]
pub fn window_stretch_for(
    fullscreen: bool,
    drawn: Option<(i32, i32)>,
    target: (i32, i32),
) -> Option<(f64, f64)> {
    if !fullscreen {
        return None;
    }
    stretch(drawn?, target)
}

/// The fullscreen fit under `policy` (`fullscreenScaling`) for a managed window whose output rect is
/// `target` (x, y, w, h, global logical). `None` unless the window is fullscreen and smithay draws it
/// at a size, and `None` for the 1:1 case (client fills the rect exactly), so that path is untouched.
/// A fitted client with bars is `Some` even at stretch 1, because its origin moves.
#[must_use]
#[cfg(test)]
pub fn fullscreen_fit_for(
    fullscreen: bool,
    drawn: Option<(i32, i32)>,
    target: (f64, f64, f64, f64),
    policy: AspectPolicy,
) -> Option<FullscreenFit> {
    fullscreen_fit_scaled(fullscreen, drawn, target, policy, 1.0)
}

/// [`fullscreen_fit_for`] on an output whose scale is `output_scale` (`target` is logical). The
/// integer policy is taken in physical pixels, so a fractional scale never draws at a blurred factor.
#[must_use]
pub fn fullscreen_fit_scaled(
    fullscreen: bool,
    drawn: Option<(i32, i32)>,
    target: (f64, f64, f64, f64),
    policy: AspectPolicy,
    output_scale: f64,
) -> Option<FullscreenFit> {
    if !fullscreen {
        return None;
    }
    let (cw, ch) = drawn?;
    if cw <= 0 || ch <= 0 {
        return None;
    }
    let rect = Rect {
        loc: Point::new(target.0, target.1),
        size: Size::new(target.2, target.3),
    };
    let client = Size::new(f64::from(cw), f64::from(ch));
    let fitted = match policy {
        AspectPolicy::Integer => fit_integer_physical(client, rect, output_scale),
        AspectPolicy::Stretch | AspectPolicy::Fit => fit(client, rect, policy),
    }
    .ok()?;
    if fitted.stretch == (1.0, 1.0) && !fitted.letterboxed {
        return None;
    }
    Some(fitted)
}

/// Maps the `fullscreenScaling` setting onto the presentation aspect policy.
#[must_use]
pub fn aspect_policy(scaling: flamewm_api::settings::FullscreenScaling) -> AspectPolicy {
    use flamewm_api::settings::FullscreenScaling as Scaling;
    match scaling {
        Scaling::Stretch => AspectPolicy::Stretch,
        Scaling::Fit => AspectPolicy::Fit,
        Scaling::Integer => AspectPolicy::Integer,
    }
}

/// The solid letterbox bars of a fitted fullscreen window: `target` minus the fitted client rect, as
/// integer `(x, y, w, h)` logical rects. Edges round once each, so bars and client tile without gaps.
/// Left/right bars span the full height; top/bottom bars span the full width. Empty when nothing is left.
#[must_use]
#[cfg_attr(not(test), allow(dead_code))]
pub fn letterbox_bars(
    target: (i32, i32, i32, i32),
    fitted: (f64, f64, f64, f64),
) -> Vec<(i32, i32, i32, i32)> {
    let mut bars = Vec::with_capacity(4);
    letterbox_bars_into(target, fitted, &mut bars);
    bars
}

/// [`letterbox_bars`] into a caller-owned buffer: `out` is cleared, then filled. Per-frame callers
/// keep one buffer and pay no allocation in the steady state.
pub fn letterbox_bars_into(
    target: (i32, i32, i32, i32),
    fitted: (f64, f64, f64, f64),
    out: &mut Vec<(i32, i32, i32, i32)>,
) {
    out.clear();
    let (tx, ty, tw, th) = target;
    let x0 = (fitted.0.round() as i32).max(tx).min(tx + tw);
    let y0 = (fitted.1.round() as i32).max(ty).min(ty + th);
    let x1 = ((fitted.0 + fitted.2).round() as i32).max(tx).min(tx + tw);
    let y1 = ((fitted.1 + fitted.3).round() as i32).max(ty).min(ty + th);
    let bars = out;
    if x0 > tx {
        bars.push((tx, ty, x0 - tx, th));
    }
    if x1 < tx + tw {
        bars.push((x1, ty, tx + tw - x1, th));
    }
    if y0 > ty {
        bars.push((tx, ty, tw, y0 - ty));
    }
    if y1 < ty + th {
        bars.push((tx, y1, tw, ty + th - y1));
    }
}

/// Compat shim, legacy naming. Maps an output-global point into the client's coordinates for a
/// window whose rect starts at `origin` and is stretched by `stretch`, and returns the result offset
/// by `origin`: `origin + (point - origin) / stretch`. Prefer [`Placement::to_client`].
#[must_use]
pub fn to_client_space(point: (f64, f64), origin: (f64, f64), stretch: (f64, f64)) -> (f64, f64) {
    let Ok(placement) = placement_at(origin, stretch) else {
        return point;
    };
    let local = placement.to_client(Point::<GlobalLogical>::new(point.0, point.1));
    (origin.0 + local.x, origin.1 + local.y)
}

/// Compat shim, legacy naming. The output-global point of a client-local point (a lock's cursor
/// hint in client units): `origin + local * stretch`. Prefer [`Placement::to_global`].
#[cfg(test)]
#[must_use]
pub fn to_output_space(local: (f64, f64), origin: (f64, f64), stretch: (f64, f64)) -> (f64, f64) {
    let Ok(placement) = placement_at(origin, stretch) else {
        return local;
    };
    let global = placement.to_global(Point::<ClientUnits>::new(local.0, local.1));
    (global.x, global.y)
}

fn placement_at(origin: (f64, f64), stretch: (f64, f64)) -> Result<Placement, &'static str> {
    Placement::new(Point::new(origin.0, origin.1), stretch, None)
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
    fn window_stretch_needs_fullscreen_and_a_drawn_size() {
        assert_eq!(
            window_stretch_for(false, Some((800, 600)), (1366, 768)),
            None
        );
        assert_eq!(window_stretch_for(true, None, (1366, 768)), None);
        assert_eq!(
            window_stretch_for(true, Some((800, 600)), (1366, 768)),
            stretch((800, 600), (1366, 768))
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

    const OUTPUT: (f64, f64, f64, f64) = (0.0, 0.0, 1366.0, 768.0);

    #[test]
    fn fit_keeps_aspect_and_centres_with_bars() {
        let f = fullscreen_fit_for(true, Some((800, 600)), OUTPUT, AspectPolicy::Fit).expect("fit");
        assert!((f.stretch.0 - 1.28).abs() < 1e-9 && (f.stretch.1 - 1.28).abs() < 1e-9);
        assert!((f.rect.loc.x - 171.0).abs() < 1e-9 && f.rect.loc.y.abs() < 1e-9);
        assert!((f.rect.size.w - 1024.0).abs() < 1e-9 && (f.rect.size.h - 768.0).abs() < 1e-9);
        assert!(f.letterboxed);
    }

    #[test]
    fn integer_uses_whole_scale_and_falls_back_to_fit_when_larger() {
        let f = fullscreen_fit_for(true, Some((800, 600)), OUTPUT, AspectPolicy::Integer)
            .expect("integer");
        assert_eq!(f.stretch, (1.0, 1.0));
        assert!((f.rect.loc.x - 283.0).abs() < 1e-9 && (f.rect.loc.y - 84.0).abs() < 1e-9);
        let big = fullscreen_fit_for(true, Some((1920, 1080)), OUTPUT, AspectPolicy::Integer)
            .expect("fallback");
        assert!((big.stretch.0 - 768.0 / 1080.0).abs() < 1e-9);
    }

    /// Physical draw scale of a fit: the logical stretch times the output's fractional scale.
    fn physical_factor(fit: &FullscreenFit, output_scale: f64) -> f64 {
        fit.stretch.0 * output_scale
    }

    #[test]
    fn integer_at_125_percent_draws_at_a_whole_physical_factor() {
        // 1536x864 logical is 1920x1080 physical at 125%. 800x600 is 1.8x physical, floored to 1x.
        let target = (0.0, 0.0, 1536.0, 864.0);
        let f = fullscreen_fit_scaled(true, Some((800, 600)), target, AspectPolicy::Integer, 1.25)
            .expect("integer");
        assert!((physical_factor(&f, 1.25) - 1.0).abs() < 1e-9, "{f:?}");
        assert!(f.letterboxed);
        // The old logical floor drew this at 1.25x physical, the blurred case.
        let old =
            fullscreen_fit_for(true, Some((800, 600)), target, AspectPolicy::Integer).expect("old");
        assert!((physical_factor(&old, 1.25) - 1.25).abs() < 1e-9);
    }

    #[test]
    fn integer_at_125_percent_720p_mode_is_one_physical_pixel_per_pixel() {
        // 1280x720 on 1920x1080 physical: physical factor 1.5 floors to 1, centred with bars.
        let target = (0.0, 0.0, 1536.0, 864.0);
        let f = fullscreen_fit_scaled(true, Some((1280, 720)), target, AspectPolicy::Integer, 1.25)
            .expect("integer");
        assert!((physical_factor(&f, 1.25) - 1.0).abs() < 1e-9);
        assert!((f.rect.size.w - 1024.0).abs() < 1e-9 && (f.rect.size.h - 576.0).abs() < 1e-9);
        assert!((f.rect.loc.x - 256.0).abs() < 1e-9 && (f.rect.loc.y - 144.0).abs() < 1e-9);
    }

    #[test]
    fn integer_at_150_percent_draws_at_a_whole_physical_factor() {
        // 1280x720 logical is 1920x1080 physical at 150%. 800x600 floors 1.8 to 1 physical.
        let target = (0.0, 0.0, 1280.0, 720.0);
        let f = fullscreen_fit_scaled(true, Some((800, 600)), target, AspectPolicy::Integer, 1.5)
            .expect("integer");
        assert!((physical_factor(&f, 1.5) - 1.0).abs() < 1e-9, "{f:?}");
    }

    #[test]
    fn integer_larger_than_output_falls_back_to_the_physical_fit_factor() {
        // 3840x2160 on 1920x1080 physical: factor 0.5, drawn at half physical size, not an integer.
        let target = (0.0, 0.0, 1536.0, 864.0);
        let f = fullscreen_fit_scaled(
            true,
            Some((3840, 2160)),
            target,
            AspectPolicy::Integer,
            1.25,
        )
        .expect("fallback");
        assert!((physical_factor(&f, 1.25) - 0.5).abs() < 1e-9, "{f:?}");
    }

    #[test]
    fn scale_one_integer_matches_the_unscaled_policy() {
        let target = (0.0, 0.0, 1366.0, 768.0);
        for drawn in [(800, 600), (1920, 1080), (1366, 768)] {
            assert_eq!(
                fullscreen_fit_scaled(true, Some(drawn), target, AspectPolicy::Integer, 1.0),
                fullscreen_fit_for(true, Some(drawn), target, AspectPolicy::Integer),
            );
        }
    }

    #[test]
    fn stretch_policy_is_the_existing_window_stretch() {
        let fit = fullscreen_fit_for(true, Some((800, 600)), OUTPUT, AspectPolicy::Stretch)
            .expect("stretch");
        assert_eq!(
            Some(fit.stretch),
            window_stretch_for(true, Some((800, 600)), (1366, 768))
        );
        assert!(!fit.letterboxed);
        assert!((fit.rect.loc.x).abs() < 1e-9 && fit.rect.size.w == 1366.0);
    }

    #[test]
    fn one_to_one_and_non_fullscreen_windows_keep_the_normal_path() {
        assert!(fullscreen_fit_for(true, Some((1366, 768)), OUTPUT, AspectPolicy::Fit).is_none());
        assert!(
            fullscreen_fit_for(true, Some((1366, 768)), OUTPUT, AspectPolicy::Integer).is_none()
        );
        assert!(fullscreen_fit_for(false, Some((800, 600)), OUTPUT, AspectPolicy::Fit).is_none());
        assert!(fullscreen_fit_for(true, None, OUTPUT, AspectPolicy::Fit).is_none());
    }

    #[test]
    fn letterbox_bars_are_the_target_minus_the_fitted_client() {
        let fitted = fullscreen_fit_for(true, Some((800, 600)), OUTPUT, AspectPolicy::Fit)
            .expect("fit")
            .rect;
        let bars = letterbox_bars(
            (0, 0, 1366, 768),
            (fitted.loc.x, fitted.loc.y, fitted.size.w, fitted.size.h),
        );
        assert_eq!(bars, vec![(0, 0, 171, 768), (1195, 0, 171, 768)]);
    }

    #[test]
    fn letterbox_bars_cover_top_and_bottom_and_nothing_when_filled() {
        assert_eq!(
            letterbox_bars((0, 0, 1000, 1000), (0.0, 100.0, 1000.0, 800.0)),
            vec![(0, 0, 1000, 100), (0, 900, 1000, 100)]
        );
        assert_eq!(
            letterbox_bars((0, 0, 1366, 768), (0.0, 0.0, 1366.0, 768.0)),
            [] as [(i32, i32, i32, i32); 0]
        );
    }
}
