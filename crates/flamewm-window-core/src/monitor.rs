//! Pure monitor-to-monitor placement policy, shared by the X11 and Wayland backends.
//!
//! A backend supplies the source and target work areas; this module only computes geometry.
//! The rule follows mango's `tagmon`: keep the window where it sits relative to the monitor it
//! came from, then make sure it lands fully inside the target work area.

use flamewm_api::{OutputId, Rect};

/// Moves `rect` from `source` into `target`, preserving its offset from the work-area origin and
/// its size, then clamps the result fully inside `target`.
///
/// A degenerate source (zero width or height) has no meaningful relative position, so the rect is
/// simply fitted into `target`. Oversized rects are capped to the target work area by [`fit_into`].
#[must_use]
pub fn relocate_to_work_area(rect: Rect, source: Rect, target: Rect) -> Rect {
    if source.width <= 0 || source.height <= 0 {
        return crate::fit_into(rect, target, 1);
    }
    let moved = Rect::new(
        target.x.saturating_add(rect.x.saturating_sub(source.x)),
        target.y.saturating_add(rect.y.saturating_sub(source.y)),
        rect.width,
        rect.height,
    );
    crate::fit_into(moved, target, 1)
}

/// Outer geometry for a window moved from output `from` to output `to`, given the per-output work
/// areas a backend reports. A maximized window fills the target work area; any other window keeps
/// its place via [`relocate_to_work_area`]. A `from` output that left the layout counts as
/// degenerate, so the window is only fitted. `None` when `to` is not in `areas`.
#[must_use]
pub fn move_to_output(
    rect: Rect,
    maximized: bool,
    areas: &[(OutputId, Rect)],
    from: &OutputId,
    to: &OutputId,
) -> Option<Rect> {
    let target = areas.iter().find(|(id, _)| id == to)?.1;
    if maximized {
        return Some(target);
    }
    let source = areas
        .iter()
        .find(|(id, _)| id == from)
        .map_or_else(Rect::default, |(_, area)| *area);
    Some(relocate_to_work_area(rect, source, target))
}

/// Connectors that drive the built-in panel: `eDP`, `LVDS`, `DSI` and parallel `DPI`. `RandR` and
/// DRM both name connectors by these prefixes, so the classification needs no output metadata.
///
/// `KWin` asks `KScreen` for `Output::Capability::Internal` instead
/// (`.vendor/kwin-master/src/outputconfigurationstore.cpp`); connector prefixes are the only
/// source the `RandR` snapshot carries here.
#[must_use]
pub fn is_internal_connector(connector: &str) -> bool {
    let connector = connector.to_ascii_lowercase();
    ["edp", "lvds", "dsi", "dpi"]
        .iter()
        .any(|prefix| connector.starts_with(prefix))
}

/// Drops built-in panel outputs from placement while the lid is shut and another output remains.
///
/// `KWin` disables the internal output on a closed lid unless it is the only one
/// (`.vendor/kwin-master/src/outputconfigurationstore.cpp`: `!isLidClosed || !isInternal ||
/// outputs.size() == 1`). The window manager cannot disable a CRTC without stealing the display
/// configuration, so it withholds the panel from placement instead: new windows, drag bounds and
/// rehomes then only see the surviving outputs, and the standard rehome pass moves windows that
/// were parked on the panel.
///
/// A panel that is the only output stays: with no external display the session must remain
/// reachable. When the withheld panel held the primary flag, the first remaining output takes it
/// over so the desktop always names a primary output.
#[must_use]
pub fn without_closed_lid_panel<T>(
    mut outputs: Vec<(T, Rect, Rect, bool)>,
    lid_closed: bool,
    is_internal: impl Fn(&T) -> bool,
) -> Vec<(T, Rect, Rect, bool)> {
    if !lid_closed {
        return outputs;
    }
    let externals = outputs
        .iter()
        .filter(|output| !is_internal(&output.0))
        .count();
    if externals == 0 {
        return outputs;
    }
    outputs.retain(|output| !is_internal(&output.0));
    if !outputs.iter().any(|output| output.3)
        && let Some(first) = outputs.first_mut()
    {
        first.3 = true;
    }
    outputs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect::new(x, y, width, height)
    }

    fn output(name: &str, x: i32, primary: bool) -> (String, Rect, Rect, bool) {
        (
            name.to_owned(),
            area(x, 0, 1280, 800),
            area(x, 0, 1280, 800),
            primary,
        )
    }

    fn names(outputs: &[(String, Rect, Rect, bool)]) -> Vec<&str> {
        outputs.iter().map(|output| output.0.as_str()).collect()
    }

    #[test]
    fn internal_connector_prefixes_match_case_insensitively() {
        for connector in ["eDP-1", "EDP-2", "LVDS-1", "lvds-1", "DSI-1", "DPI-1"] {
            assert!(is_internal_connector(connector), "{connector}");
        }
        for connector in ["HDMI-A-1", "DP-1", "DP-2", "Virtual-1", "DVI-I-1", ""] {
            assert!(!is_internal_connector(connector), "{connector}");
        }
    }

    #[test]
    fn open_lid_keeps_every_output() {
        let outputs = vec![output("eDP-1", 0, true), output("HDMI-A-1", 1280, false)];
        let kept =
            without_closed_lid_panel(outputs, false, |name: &String| is_internal_connector(name));
        assert_eq!(names(&kept), ["eDP-1", "HDMI-A-1"]);
    }

    #[test]
    fn closed_lid_drops_the_panel_and_hands_primary_to_the_external() {
        let outputs = vec![output("eDP-1", 0, true), output("HDMI-A-1", 1280, false)];
        let kept =
            without_closed_lid_panel(outputs, true, |name: &String| is_internal_connector(name));
        assert_eq!(names(&kept), ["HDMI-A-1"]);
        assert!(kept[0].3, "the surviving output takes over primary");
    }

    #[test]
    fn closed_lid_keeps_an_external_primary_flag_untouched() {
        let outputs = vec![output("eDP-1", 0, false), output("DP-1", 1280, true)];
        let kept =
            without_closed_lid_panel(outputs, true, |name: &String| is_internal_connector(name));
        assert_eq!(names(&kept), ["DP-1"]);
        assert!(kept[0].3);
    }

    #[test]
    fn closed_lid_keeps_the_panel_when_it_is_the_only_output() {
        let outputs = vec![output("eDP-1", 0, true)];
        let kept =
            without_closed_lid_panel(outputs, true, |name: &String| is_internal_connector(name));
        assert_eq!(names(&kept), ["eDP-1"]);
        assert!(kept[0].3);
    }

    #[test]
    fn no_outputs_stays_empty() {
        let kept: Vec<((), Rect, Rect, bool)> =
            without_closed_lid_panel(Vec::new(), true, |(): &()| true);
        assert_eq!(kept.len(), 0);
    }

    #[test]
    fn keeps_relative_offset_and_size_when_target_is_shifted() {
        let source = area(0, 0, 1280, 800);
        let target = area(1280, 0, 1280, 800);
        let rect = area(100, 50, 400, 300);
        assert_eq!(
            relocate_to_work_area(rect, source, target),
            area(1380, 50, 400, 300)
        );
    }

    #[test]
    fn clamps_fully_inside_a_smaller_target() {
        let source = area(0, 0, 1280, 800);
        let target = area(1280, 100, 800, 600);
        let rect = area(1100, 700, 300, 200);
        // Offset (1100, 700) lands at (2380, 800); fit_into slides it back to (1780, 500).
        assert_eq!(
            relocate_to_work_area(rect, source, target),
            area(1780, 500, 300, 200)
        );
    }

    #[test]
    fn negative_origins_preserve_the_offset() {
        let source = area(-1920, 0, 1920, 1080);
        let target = area(0, 0, 1280, 800);
        let rect = area(-1900, 20, 300, 200);
        assert_eq!(
            relocate_to_work_area(rect, source, target),
            area(20, 20, 300, 200)
        );
    }

    #[test]
    fn oversized_rect_is_capped_to_the_target_work_area() {
        let source = area(0, 0, 800, 600);
        let target = area(800, 0, 800, 600);
        assert_eq!(
            relocate_to_work_area(area(0, 0, 1000, 900), source, target),
            area(800, 0, 800, 600)
        );
    }

    #[test]
    fn degenerate_source_falls_back_to_clamping() {
        assert_eq!(
            relocate_to_work_area(
                area(50, 60, 100, 100),
                area(0, 0, 0, 0),
                area(1000, 0, 500, 400)
            ),
            area(1000, 60, 100, 100)
        );
    }

    #[test]
    fn move_to_output_keeps_place_and_fills_target_when_maximized() {
        let left = OutputId::new("left");
        let right = OutputId::new("right");
        let areas = [
            (left.clone(), area(0, 0, 1280, 760)),
            (right.clone(), area(1280, 0, 1280, 720)),
        ];
        assert_eq!(
            move_to_output(area(100, 50, 400, 300), false, &areas, &left, &right),
            Some(area(1380, 50, 400, 300))
        );
        assert_eq!(
            move_to_output(area(100, 50, 400, 300), true, &areas, &left, &right),
            Some(area(1280, 0, 1280, 720))
        );
    }

    #[test]
    fn move_to_output_refuses_an_unknown_target_and_fits_an_orphaned_window() {
        let left = OutputId::new("left");
        let gone = OutputId::new("gone");
        let areas = [(left.clone(), area(0, 0, 800, 600))];
        assert_eq!(
            move_to_output(area(10, 10, 100, 100), false, &areas, &left, &gone),
            None
        );
        assert_eq!(
            move_to_output(area(900, 700, 100, 100), false, &areas, &gone, &left),
            Some(area(700, 500, 100, 100))
        );
    }
}
