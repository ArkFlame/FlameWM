//! Notification placement in the same device coordinates as the owning panel.

use flamewm_api::{PanelEdge, Rect};
use flamewm_shell_core::popup::work_area_for_panel;

use flamewm_shell::runtime::panel_ui_scale;

use super::{
    ShellSnapshot, NOTIFICATION_CENTER_HEIGHT, NOTIFICATION_CENTER_WIDTH, NOTIFICATION_HEIGHT,
    NOTIFICATION_WIDTH,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NotificationPlacement {
    pub toast: Rect,
    pub center: Rect,
    pub scale_percent: u16,
}

/// Use the primary panel record's output, matching the shell's primary panel selection. If
/// panels have not arrived yet, use the primary connected output until the next snapshot.
pub(super) fn for_snapshot(snapshot: &ShellSnapshot) -> Option<NotificationPlacement> {
    let panel_output = snapshot.panels.panels.iter().find_map(|panel| {
        snapshot
            .displays
            .outputs
            .iter()
            .find(|output| output.connected && output.id == panel.output)
            .map(|output| (Some(panel), output))
    });
    let (panel, output) = panel_output.or_else(|| {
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
    })?;
    place(
        output.geometry,
        panel.map(|panel| (panel.geometry, panel.edge)),
        output.shell_scale_percent,
    )
}

fn place(
    output: Rect,
    panel: Option<(Rect, PanelEdge)>,
    scale_percent: u16,
) -> Option<NotificationPlacement> {
    if !output.is_valid() {
        return None;
    }
    let edge = panel.map_or(PanelEdge::Bottom, |(_, edge)| edge);
    let area = panel.map_or(output, |(rect, edge)| {
        work_area_for_panel(output, rect, edge)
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
        let x = area.right().saturating_sub(width).saturating_sub(gap_x);
        let y = if edge == PanelEdge::Top {
            area.y.saturating_add(gap_y)
        } else {
            area.bottom().saturating_sub(height).saturating_sub(gap_y)
        };
        Rect::new(x, y, width, height)
    };
    Some(NotificationPlacement {
        toast: rect(NOTIFICATION_WIDTH, NOTIFICATION_HEIGHT),
        center: rect(NOTIFICATION_CENTER_WIDTH, NOTIFICATION_CENTER_HEIGHT),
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
}
