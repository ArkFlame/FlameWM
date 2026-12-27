//! Notification placement in the same device coordinates as the owning panel.

use flamewm_api::{PanelEdge, Rect};
use flamewm_shell_core::popup::work_area_for_panel;

use flamewm_shell::runtime::panel_ui_scale;

use super::{
    ShellSnapshot, NOTIFICATION_CENTER_HEIGHT, NOTIFICATION_CENTER_WIDTH,
    NOTIFICATION_COMPACT_HEIGHT, NOTIFICATION_HEIGHT, NOTIFICATION_WIDTH,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NotificationPlacement {
    pub toast: Rect,
    /// The toast at `NOTIFICATION_COMPACT_HEIGHT`, anchored the same way, for notifications without actions.
    pub toast_compact: Rect,
    pub center: Rect,
    pub scale_percent: u16,
}

/// Placement on the primary output: the toasts' home, since no taskbar opened them.
pub(super) fn for_snapshot(snapshot: &ShellSnapshot) -> Option<NotificationPlacement> {
    for_output(snapshot, None, None)
}

/// Placement on `requested` when it is connected, else on the primary output. `requested` is the
/// output of the taskbar that was clicked. The centre is anchored to `icon` (the bell's root rect)
/// when given. Both the output and the panel record come from the same snapshot, so the work area
/// and scale always describe one monitor.
pub(super) fn for_output(
    snapshot: &ShellSnapshot,
    requested: Option<&flamewm_api::OutputId>,
    icon: Option<Rect>,
) -> Option<NotificationPlacement> {
    let requested = requested.and_then(|id| {
        snapshot
            .displays
            .outputs
            .iter()
            .find(|output| output.connected && &output.id == id)
    });
    let (panel, output) = match requested {
        Some(output) => (
            snapshot
                .panels
                .panels
                .iter()
                .find(|panel| panel.output == output.id),
            output,
        ),
        // The first panel record on a connected output (the primary panel), else the primary
        // connected output, else the first connected one. A `None` panel means panels have not
        // arrived yet.
        None => snapshot
            .panels
            .panels
            .iter()
            .find_map(|panel| {
                snapshot
                    .displays
                    .outputs
                    .iter()
                    .find(|output| output.connected && output.id == panel.output)
                    .map(|output| (Some(panel), output))
            })
            .or_else(|| {
                snapshot
                    .displays
                    .outputs
                    .iter()
                    .find(|output| output.connected && output.primary)
                    .or_else(|| {
                        snapshot
                            .displays
                            .outputs
                            .iter()
                            .find(|output| output.connected)
                    })
                    .map(|output| (None, output))
            })?,
    };
    place_with_visibility(
        output.geometry,
        panel.map(|panel| {
            (
                flamewm_shell::runtime::panel_native_logical_rect(panel.geometry),
                panel.edge,
                panel.visible,
            )
        }),
        output.shell_scale_percent,
        icon,
    )
}

#[cfg(test)]
fn place(
    output: Rect,
    panel: Option<(Rect, PanelEdge)>,
    scale_percent: u16,
) -> Option<NotificationPlacement> {
    place_with_visibility(
        output,
        panel.map(|(rect, edge)| (rect, edge, true)),
        scale_percent,
        None,
    )
}

fn place_with_visibility(
    output: Rect,
    panel: Option<(Rect, PanelEdge, bool)>,
    scale_percent: u16,
    icon: Option<Rect>,
) -> Option<NotificationPlacement> {
    if !output.is_valid() {
        return None;
    }
    let edge = panel.map_or(PanelEdge::Bottom, |(_, edge, _)| edge);
    let area = panel.map_or(output, |(rect, edge, visible)| {
        if !visible {
            return output;
        }
        // Intersect first so a stale or out-of-bounds panel rect cannot overflow the
        // subtraction in `work_area_for_panel` or reserve space outside this output.
        let rect = rect.intersection(output).unwrap_or(output);
        if rect.is_valid() {
            work_area_for_panel(output, rect, edge)
        } else {
            output
        }
    });
    if !area.is_valid() {
        return None;
    }
    let scale = panel_ui_scale(scale_percent);
    let scaled = |value: u32| (value as f32 * scale).round() as i32;
    let gap = scaled(16);
    let rect = |width, height| {
        let width = scaled(width).min(area.width).max(1);
        let height = scaled(height).min(area.height).max(1);
        let gap_x = gap.min((area.width - width) / 2);
        let gap_y = gap.min((area.height - height) / 2);
        let max_x = area.right().saturating_sub(width).max(area.x);
        let max_y = area.bottom().saturating_sub(height).max(area.y);
        let x = area
            .x
            .saturating_add(area.width.saturating_sub(width).saturating_sub(gap_x))
            .min(max_x);
        let y = if edge == PanelEdge::Top {
            area.y.saturating_add(gap_y).min(max_y)
        } else {
            area.y
                .saturating_add(area.height.saturating_sub(height).saturating_sub(gap_y))
                .min(max_y)
        };
        Rect::new(x, y, width, height)
    };
    let mut center = rect(NOTIFICATION_CENTER_WIDTH, NOTIFICATION_CENTER_HEIGHT);
    if let Some(icon) = icon.filter(|icon| icon.is_valid()) {
        // Right edge on the bell's right edge, kept inside the work area of this output.
        let left = area.x;
        let right_limit = area.right().saturating_sub(center.width).max(left);
        center.x = icon
            .right()
            .saturating_sub(center.width)
            .clamp(left, right_limit);
    }
    Some(NotificationPlacement {
        toast: rect(NOTIFICATION_WIDTH, NOTIFICATION_HEIGHT),
        toast_compact: rect(NOTIFICATION_WIDTH, NOTIFICATION_COMPACT_HEIGHT),
        center,
        scale_percent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bottom_panel_is_excluded_on_a_negative_origin_output() {
        let output = Rect::new(-1920, 100, 1920, 1080);
        let panel = Rect::new(-1920, 1124, 1920, 56);
        let placement = place(output, Some((panel, PanelEdge::Bottom)), 100).unwrap();
        assert_eq!(placement.toast, Rect::new(-376, 960, 360, 148));
        assert_eq!(placement.center, Rect::new(-396, 588, 380, 520));
        assert_eq!(placement.toast.bottom(), panel.y - 16);
        assert_eq!(placement.center.bottom(), panel.y - 16);
    }

    #[test]
    fn top_and_side_panels_and_scaled_surfaces_stay_in_work_area() {
        let output = Rect::new(1920, 0, 2560, 1440);
        let top = Rect::new(1920, 0, 2560, 80);
        let placement = place(output, Some((top, PanelEdge::Top)), 150).unwrap();
        assert_eq!(placement.toast, Rect::new(3916, 104, 540, 222));
        assert_eq!(placement.center, Rect::new(3886, 104, 570, 780));
        let right = Rect::new(4400, 0, 80, 1440);
        let placement = place(output, Some((right, PanelEdge::Right)), 150).unwrap();
        assert_eq!(placement.toast.right(), right.x - 24);
        let left = Rect::new(1920, 0, 80, 1440);
        let placement = place(output, Some((left, PanelEdge::Left)), 150).unwrap();
        assert!(placement.toast.x >= left.right());
    }

    #[test]
    fn small_and_invalid_work_areas_do_not_place_outside_the_output() {
        let output = Rect::new(20, 30, 200, 100);
        let placement = place(output, None, 200).unwrap();
        assert_eq!(placement.toast, output);
        assert_eq!(placement.center, output);
        assert!(place(Rect::new(0, 0, 0, 100), None, 100).is_none());
        assert!(place(output, Some((output, PanelEdge::Bottom)), 100).is_none());
    }

    #[test]
    fn hidden_panels_keep_their_edge_without_reserving_space() {
        let output = Rect::new(0, 0, 1920, 1080);
        let panel = Rect::new(0, 1036, 1920, 44);
        let bottom =
            place_with_visibility(output, Some((panel, PanelEdge::Bottom, false)), 100, None)
                .unwrap();
        assert_eq!(bottom.toast, Rect::new(1544, 916, 360, 148));
        assert_eq!(bottom.center, Rect::new(1524, 544, 380, 520));
        let top =
            place_with_visibility(output, Some((panel, PanelEdge::Top, false)), 100, None).unwrap();
        assert_eq!(top.toast.y, 16);
        assert_eq!(top.center.y, 16);
    }

    #[test]
    fn centre_anchors_to_the_bell_on_the_clicked_output_at_its_own_scale() {
        // Two outputs: eDP at the origin at 125%, HDMI to its right at 100%. Each panel sits on
        // its own output's bottom edge.
        let edp = Rect::new(0, 0, 1920, 1080);
        let edp_panel = Rect::new(0, 1024, 1920, 56);
        let hdmi = Rect::new(1920, 0, 1920, 1080);
        let hdmi_panel = Rect::new(1920, 1024, 1920, 56);
        let hdmi_bell = Rect::new(3700, 1030, 40, 40);
        let on_hdmi = place_with_visibility(
            hdmi,
            Some((hdmi_panel, PanelEdge::Bottom, true)),
            100,
            Some(hdmi_bell),
        )
        .unwrap();
        // Right edge on the bell's right edge (3740), bottom gap 16 above the panel strip.
        assert_eq!(on_hdmi.center, Rect::new(3360, 488, 380, 520));
        assert_eq!(on_hdmi.scale_percent, 100);
        let plain =
            place_with_visibility(hdmi, Some((hdmi_panel, PanelEdge::Bottom, true)), 100, None)
                .unwrap();
        assert_eq!(
            on_hdmi.toast, plain.toast,
            "the toast keeps its own placement"
        );

        let on_edp = place_with_visibility(
            edp,
            Some((edp_panel, PanelEdge::Bottom, true)),
            125,
            Some(Rect::new(1800, 1030, 40, 40)),
        )
        .unwrap();
        // 125%: 380x520 becomes 475x650, gap 16 becomes 20.
        assert_eq!(on_edp.center, Rect::new(1365, 354, 475, 650));
        assert_eq!(on_edp.scale_percent, 125);
        assert!(edp.x <= on_edp.center.x && on_edp.center.right() <= edp.right());
        assert!(hdmi.x <= on_hdmi.center.x && on_hdmi.center.right() <= hdmi.right());
    }

    #[test]
    fn centre_stays_inside_the_output_when_the_bell_is_at_its_edge() {
        let hdmi = Rect::new(1920, 0, 1920, 1080);
        let panel = Rect::new(1920, 1024, 1920, 56);
        let at_edge = place_with_visibility(
            hdmi,
            Some((panel, PanelEdge::Bottom, true)),
            100,
            Some(Rect::new(3830, 1030, 40, 40)),
        )
        .unwrap();
        assert_eq!(at_edge.center.x, 3460, "clamped to the output's right edge");
        assert!(at_edge.center.right() <= hdmi.right());
        // An invalid icon rect falls back to the bottom-right default: 1920 + (1920 - 380 - 16).
        let invalid = place_with_visibility(
            hdmi,
            Some((panel, PanelEdge::Bottom, true)),
            100,
            Some(Rect::new(0, 0, 0, 0)),
        )
        .unwrap();
        assert_eq!(invalid.center.x, 3444);
    }

    #[test]
    fn saturated_origins_stay_inside_the_representable_output() {
        let output = Rect::new(i32::MAX - 1000, i32::MAX - 1000, 2000, 2000);
        let placement = place(output, None, 100).unwrap();
        for rect in [placement.toast, placement.center] {
            assert!(rect.x >= output.x, "{rect:?}");
            assert!(rect.y >= output.y, "{rect:?}");
            assert!(i64::from(rect.x) + i64::from(rect.width) <= i64::from(i32::MAX));
            assert!(i64::from(rect.y) + i64::from(rect.height) <= i64::from(i32::MAX));
        }
    }
}
