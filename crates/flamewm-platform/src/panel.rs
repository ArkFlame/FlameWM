use std::collections::BTreeMap;

use flamewm_api::{OutputId, PanelEdge, Point, Rect};

use crate::scale::{effective_scale, scale_value};

pub const DEFAULT_PANEL_LOGICAL_SIZE: u16 = 44;
pub const MIN_PANEL_LOGICAL_SIZE: u16 = 30;
pub const MAX_PANEL_LOGICAL_SIZE: u16 = 72;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Strut {
    pub left: i32,
    pub right: i32,
    pub top: i32,
    pub bottom: i32,
}

#[must_use]
pub fn logical_to_physical(logical: u16, scale_percent: u16) -> i32 {
    // One rounding owner with the rest of the shell (`crate::scale`), in i64 so no input overflows.
    scale_value(i32::from(logical), scale_percent)
}

/// Taskbar layout from `taskbarStyle`, `taskbarFloatingMargin` and `taskbarFloatingRadius`.
/// `margin` and `radius` are logical px. Classic ignores both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TaskbarFrame {
    pub floating: bool,
    pub margin: u16,
    pub radius: u16,
}

impl TaskbarFrame {
    #[must_use]
    pub fn from_settings(settings: &crate::settings::ProductSettings) -> Self {
        let settings = settings.effective();
        Self {
            floating: settings.taskbar_style == crate::settings::TaskbarStyle::Floating,
            margin: settings.taskbar_floating_margin,
            radius: settings.taskbar_floating_radius,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPanel {
    pub output: OutputId,
    pub output_rect: Rect,
    pub edge: PanelEdge,
    pub scale_percent: u16,
    /// Native pixels per desktop-layout coordinate. Independent of UI scale.
    pub coordinate_scale_percent: u16,
    pub logical_size: u16,
    pub frame: TaskbarFrame,
    /// `taskbar.enabled`. False: the bar reserves no strut or work area.
    pub taskbar_enabled: bool,
}

impl OutputPanel {
    #[must_use]
    pub fn new(output: OutputId, output_rect: Rect, edge: PanelEdge, scale_percent: u16) -> Self {
        Self {
            output,
            output_rect,
            edge,
            scale_percent: effective_scale(scale_percent),
            coordinate_scale_percent: effective_scale(scale_percent),
            logical_size: DEFAULT_PANEL_LOGICAL_SIZE,
            frame: TaskbarFrame::default(),
            taskbar_enabled: true,
        }
    }

    /// Physical gap between the bar and each screen edge it touches. Zero when classic.
    #[must_use]
    pub fn inset(&self) -> i32 {
        if self.frame.floating {
            logical_to_physical(self.frame.margin, self.x_px_per_logical())
        } else {
            0
        }
    }

    /// Corner radius in physical px, clamped to half the bar thickness. Zero when classic.
    #[must_use]
    pub fn corner_radius(&self) -> i32 {
        if self.frame.floating {
            logical_to_physical(self.frame.radius, self.x_px_per_logical())
                .min(self.thickness() / 2)
        } else {
            0
        }
    }

    /// X pixels per logical px for this bar. `XWayland` runs at the largest output scale, so the shared
    /// coordinate scale covers every output. Plain X11 reports 100 (its root is physical), so the output's
    /// own scale is the only source there. Either way a 100% output on a 125% X root gets 125.
    #[must_use]
    pub fn x_px_per_logical(&self) -> u16 {
        self.coordinate_scale_percent.max(self.scale_percent)
    }

    pub fn set_logical_size(&mut self, size: u16) -> bool {
        if !(MIN_PANEL_LOGICAL_SIZE..=MAX_PANEL_LOGICAL_SIZE).contains(&size) {
            return false;
        }
        self.logical_size = size;
        true
    }

    #[must_use]
    pub fn thickness(&self) -> i32 {
        logical_to_physical(self.logical_size, self.x_px_per_logical())
    }

    #[must_use]
    pub fn panel_rect(&self) -> Rect {
        let thickness = self.thickness();
        let inset = self.inset();
        let out = self.output_rect;
        match self.edge {
            PanelEdge::Bottom => Rect::new(
                out.x + inset,
                out.bottom() - inset - thickness,
                out.width - 2 * inset,
                thickness,
            ),
            PanelEdge::Top => Rect::new(
                out.x + inset,
                out.y + inset,
                out.width - 2 * inset,
                thickness,
            ),
            PanelEdge::Left => Rect::new(
                out.x + inset,
                out.y + inset,
                thickness,
                out.height - 2 * inset,
            ),
            PanelEdge::Right => Rect::new(
                out.right() - inset - thickness,
                out.y + inset,
                thickness,
                out.height - 2 * inset,
            ),
        }
    }

    /// Native window rect for the bar: `panel_rect()` extended by the floating margin toward the
    /// screen edge the bar touches. The bar paints at the window's inner edge (top for a bottom
    /// bar, bottom for a top bar, and so on) and the strip between the bar and the screen edge is
    /// transparent but still belongs to the window so pointer events reach the bar entries.
    /// Classic (inset zero) returns exactly `panel_rect()`. Reserved space (`strut`, `work_area`)
    /// stays derived from the bar, not from this rect.
    #[must_use]
    pub fn window_rect(&self) -> Rect {
        let bar = self.panel_rect();
        let out = self.output_rect;
        match self.edge {
            PanelEdge::Bottom => Rect::new(bar.x, bar.y, bar.width, out.bottom() - bar.y),
            PanelEdge::Top => Rect::new(bar.x, out.y, bar.width, bar.bottom() - out.y),
            PanelEdge::Left => Rect::new(out.x, bar.y, bar.right() - out.x, bar.height),
            PanelEdge::Right => Rect::new(bar.x, bar.y, out.right() - bar.x, bar.height),
        }
    }

    /// Pointer hit region for one bar entry whose visual rect is `entry`. The entry's column
    /// along the bar is kept and extended across the full bar thickness and through the floating
    /// margin to the screen edge the bar touches, so the pixel row at the very edge hits the
    /// entry under it. `entry` itself (the painted rect) is never changed.
    #[must_use]
    pub fn dock_hit_rect(&self, entry: Rect) -> Rect {
        let bar = self.panel_rect();
        let out = self.output_rect;
        match self.edge {
            PanelEdge::Bottom => Rect::new(entry.x, bar.y, entry.width, out.bottom() - bar.y),
            PanelEdge::Top => Rect::new(entry.x, out.y, entry.width, bar.bottom() - out.y),
            PanelEdge::Left => Rect::new(out.x, entry.y, bar.right() - out.x, entry.height),
            PanelEdge::Right => Rect::new(bar.x, entry.y, out.right() - bar.x, entry.height),
        }
    }

    /// Index of the entry that receives a pointer at `point`: the visual rect wins, then the
    /// extended edge column of `dock_hit_rect`. `None` in gaps between entries.
    #[must_use]
    pub fn dock_hit_entry(&self, entries: &[Rect], point: Point) -> Option<usize> {
        entries
            .iter()
            .position(|entry| entry.contains(point))
            .or_else(|| {
                entries
                    .iter()
                    .position(|entry| self.dock_hit_rect(*entry).contains(point))
            })
    }

    /// Screen space reserved on the anchored edge: bar thickness plus the floating margin.
    /// Zero while `taskbar.enabled` is false.
    #[must_use]
    fn reserved(&self) -> i32 {
        if !self.taskbar_enabled {
            return 0;
        }
        self.thickness() + self.inset()
    }

    #[must_use]
    pub fn strut(&self) -> Strut {
        let reserved = self.reserved();
        let mut strut = Strut::default();
        match self.edge {
            PanelEdge::Bottom => strut.bottom = reserved,
            PanelEdge::Top => strut.top = reserved,
            PanelEdge::Left => strut.left = reserved,
            PanelEdge::Right => strut.right = reserved,
        }
        strut
    }

    #[must_use]
    pub fn work_area(&self) -> Rect {
        let reserved = self.reserved();
        match self.edge {
            PanelEdge::Bottom => Rect::new(
                self.output_rect.x,
                self.output_rect.y,
                self.output_rect.width,
                self.output_rect.height - reserved,
            ),
            PanelEdge::Top => Rect::new(
                self.output_rect.x,
                self.output_rect.y + reserved,
                self.output_rect.width,
                self.output_rect.height - reserved,
            ),
            PanelEdge::Left => Rect::new(
                self.output_rect.x + reserved,
                self.output_rect.y,
                self.output_rect.width - reserved,
                self.output_rect.height,
            ),
            PanelEdge::Right => Rect::new(
                self.output_rect.x,
                self.output_rect.y,
                self.output_rect.width - reserved,
                self.output_rect.height,
            ),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PanelManager {
    panels: BTreeMap<OutputId, OutputPanel>,
    focused_frame_output: Option<OutputId>,
    pointer_output: Option<OutputId>,
    primary_output: Option<OutputId>,
    generation: u64,
}

impl PanelManager {
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub fn upsert_output(&mut self, panel: OutputPanel) {
        if let Some(existing) = self.panels.get_mut(&panel.output) {
            if *existing == panel {
                return;
            }
            // Reuse the stored key: only a brand-new panel needs its id clone.
            *existing = panel;
        } else {
            let output = panel.output.clone();
            self.panels.insert(output, panel);
        }
        self.generation = self.generation.saturating_add(1);
    }

    pub fn remove_output(&mut self, output: &OutputId) -> bool {
        if self.panels.remove(output).is_none() {
            return false;
        }
        if self.focused_frame_output.as_ref() == Some(output) {
            self.focused_frame_output = None;
        }
        if self.pointer_output.as_ref() == Some(output) {
            self.pointer_output = None;
        }
        if self.primary_output.as_ref() == Some(output) {
            self.primary_output = None;
        }
        self.generation = self.generation.saturating_add(1);
        true
    }

    pub fn set_focused_frame_output(&mut self, output: Option<OutputId>) {
        self.focused_frame_output = output;
    }

    pub fn set_pointer_output(&mut self, output: Option<OutputId>) {
        self.pointer_output = output;
    }

    /// Read-only: output currently holding the pointer, if known. Not yet consumed by the shell.
    #[must_use]
    pub fn pointer_output(&self) -> Option<&OutputId> {
        self.pointer_output.as_ref()
    }

    pub fn set_primary_output(&mut self, output: Option<OutputId>) {
        self.primary_output = output;
    }

    #[must_use]
    pub fn active_output(&self) -> Option<OutputId> {
        // Current native Shell contract: focused window output, then primary, then first.
        // Pointer location no longer redirects keyboard Start toggling.
        for output in [
            self.focused_frame_output.as_ref(),
            self.primary_output.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if self.panels.contains_key(output) {
                return Some(output.clone());
            }
        }
        self.panels.keys().next().cloned()
    }

    #[must_use]
    pub fn panel(&self, output: &OutputId) -> Option<&OutputPanel> {
        self.panels.get(output)
    }

    pub fn panel_mut(&mut self, output: &OutputId) -> Option<&mut OutputPanel> {
        self.panels.get_mut(output)
    }

    #[must_use]
    pub fn outputs(&self) -> Vec<OutputId> {
        self.panels.keys().cloned().collect()
    }

    pub fn panels(&self) -> impl Iterator<Item = &OutputPanel> {
        self.panels.values()
    }

    /// Mutable panels without materializing the key list first.
    pub fn panels_mut(&mut self) -> impl Iterator<Item = &mut OutputPanel> {
        self.panels.values_mut()
    }

    #[must_use]
    pub fn primary_output(&self) -> Option<&OutputId> {
        self.primary_output.as_ref()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StartController {
    open_output: Option<OutputId>,
}

impl StartController {
    /// Toggle Start on the resolved output. At most one Start surface is open globally.
    pub fn toggle(&mut self, active_output: Option<OutputId>) -> bool {
        let Some(target) = active_output else {
            self.open_output = None;
            return false;
        };
        if self.open_output.as_ref() == Some(&target) {
            self.open_output = None;
            return false;
        }
        self.open_output = Some(target);
        true
    }

    pub fn close(&mut self) {
        self.open_output = None;
    }

    pub fn output_removed(&mut self, output: &OutputId) {
        if self.open_output.as_ref() == Some(output) {
            self.close();
        }
    }

    #[must_use]
    pub fn open_output(&self) -> Option<&OutputId> {
        self.open_output.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scale::is_supported_scale;

    fn id(value: &str) -> OutputId {
        OutputId::new(value)
    }

    fn fhd_bottom(output: &str, scale: u16) -> OutputPanel {
        OutputPanel::new(
            id(output),
            Rect::new(0, 0, 1920, 1080),
            PanelEdge::Bottom,
            scale,
        )
    }

    #[test]
    fn disabled_taskbar_reserves_no_strut_or_work_area() {
        let mut panel = fhd_bottom("eDP-1", 100);
        panel.taskbar_enabled = false;
        assert_eq!(panel.strut(), Strut::default());
        assert_eq!(panel.work_area(), Rect::new(0, 0, 1920, 1080));
    }

    #[test]
    fn panel_geometry_supports_all_four_edges_and_negative_origins() {
        let output = Rect::new(-1920, 0, 1920, 1080);
        let right = OutputPanel::new(id("HDMI-1"), output, PanelEdge::Right, 100);
        assert_eq!(right.panel_rect(), Rect::new(-44, 0, 44, 1080));
        assert_eq!(right.strut().right, 44);
        assert_eq!(right.work_area(), Rect::new(-1920, 0, 1876, 1080));
    }

    #[test]
    fn default_logical_panel_size_scales_to_physical_geometry() {
        let output = Rect::new(0, 0, 1920, 1080);
        for (scale, expected) in [(100, 44), (125, 55), (150, 66), (175, 77), (200, 88)] {
            let panel = OutputPanel::new(id("eDP-1"), output, PanelEdge::Bottom, scale);
            assert_eq!(panel.logical_size, 44);
            assert_eq!(panel.thickness(), expected);
            assert_eq!(
                panel.panel_rect(),
                Rect::new(0, 1080 - expected, 1920, expected)
            );
        }
    }

    #[test]
    fn panel_thickness_obeys_five_percent_scale() {
        for scale in (100..=200).step_by(5) {
            let panel = fhd_bottom("eDP-1", scale);
            assert_eq!(panel.thickness(), logical_to_physical(44, scale));
        }
        assert_eq!(fhd_bottom("eDP-1", 135).thickness(), 59);
        assert_eq!(fhd_bottom("eDP-1", 195).thickness(), 86);
    }

    #[test]
    fn unsupported_panel_scale_falls_back_to_one_hundred_percent() {
        assert!(!is_supported_scale(111));
        let panel = fhd_bottom("eDP-1", 111);
        assert_eq!(panel.scale_percent, 100);
        assert_eq!(panel.thickness(), 44);
    }

    #[test]
    fn active_output_resolution_is_focus_then_primary_then_first() {
        let mut manager = PanelManager::default();
        manager.upsert_output(fhd_bottom("eDP-1", 100));
        manager.upsert_output(OutputPanel::new(
            id("HDMI-1"),
            Rect::new(1920, 0, 2560, 1440),
            PanelEdge::Bottom,
            100,
        ));
        manager.set_primary_output(Some(id("eDP-1")));
        manager.set_pointer_output(Some(id("HDMI-1")));
        assert_eq!(manager.pointer_output(), Some(&id("HDMI-1")));
        assert_eq!(manager.active_output(), Some(id("eDP-1")));
        manager.set_focused_frame_output(Some(id("HDMI-1")));
        assert_eq!(manager.active_output(), Some(id("HDMI-1")));
    }

    fn floating_panel(edge: PanelEdge, margin: u16, radius: u16) -> OutputPanel {
        let mut panel = OutputPanel::new(id("eDP-1"), Rect::new(0, 0, 1920, 1080), edge, 100);
        panel.frame = TaskbarFrame {
            floating: true,
            margin,
            radius,
        };
        panel
    }

    #[test]
    fn classic_frame_ignores_margin_and_radius() {
        let mut panel = fhd_bottom("eDP-1", 100);
        panel.frame = TaskbarFrame {
            floating: false,
            margin: 8,
            radius: 12,
        };
        assert_eq!(panel.inset(), 0);
        assert_eq!(panel.corner_radius(), 0);
        assert_eq!(panel.panel_rect(), Rect::new(0, 1036, 1920, 44));
        assert_eq!(
            panel.strut(),
            Strut {
                bottom: 44,
                ..Strut::default()
            }
        );
        assert_eq!(panel.work_area(), Rect::new(0, 0, 1920, 1036));
    }

    #[test]
    fn floating_bottom_insets_bar_and_reserves_thickness_plus_margin() {
        let panel = floating_panel(PanelEdge::Bottom, 8, 12);
        assert_eq!(panel.panel_rect(), Rect::new(8, 1028, 1904, 44));
        assert_eq!(
            panel.strut(),
            Strut {
                bottom: 52,
                ..Strut::default()
            }
        );
        assert_eq!(panel.work_area(), Rect::new(0, 0, 1920, 1028));
        assert_eq!(panel.corner_radius(), 12);
    }

    #[test]
    fn floating_top_left_right_inset_and_reserve_per_edge() {
        let top = floating_panel(PanelEdge::Top, 8, 0);
        assert_eq!(top.panel_rect(), Rect::new(8, 8, 1904, 44));
        assert_eq!(
            top.strut(),
            Strut {
                top: 52,
                ..Strut::default()
            }
        );
        assert_eq!(top.work_area(), Rect::new(0, 52, 1920, 1028));

        let left = floating_panel(PanelEdge::Left, 8, 0);
        assert_eq!(left.panel_rect(), Rect::new(8, 8, 44, 1064));
        assert_eq!(
            left.strut(),
            Strut {
                left: 52,
                ..Strut::default()
            }
        );
        assert_eq!(left.work_area(), Rect::new(52, 0, 1868, 1080));

        let right = floating_panel(PanelEdge::Right, 8, 0);
        assert_eq!(right.panel_rect(), Rect::new(1868, 8, 44, 1064));
        assert_eq!(
            right.strut(),
            Strut {
                right: 52,
                ..Strut::default()
            }
        );
        assert_eq!(right.work_area(), Rect::new(0, 0, 1868, 1080));
    }

    #[test]
    fn dock_hit_region_reaches_the_screen_edge_under_each_entry_on_every_edge() {
        // Bottom: bar (8, 1028, 1904, 44) with an 8 px margin; the screen bottom row is y = 1079.
        let bottom = floating_panel(PanelEdge::Bottom, 8, 0);
        let entries = [Rect::new(20, 1032, 100, 36), Rect::new(200, 1032, 100, 36)];
        assert_eq!(
            bottom.dock_hit_rect(entries[0]),
            Rect::new(20, 1028, 100, 52)
        );
        assert_eq!(
            bottom.dock_hit_entry(&entries, Point::new(50, 1079)),
            Some(0)
        );
        assert_eq!(
            bottom.dock_hit_entry(&entries, Point::new(250, 1079)),
            Some(1)
        );
        assert_eq!(
            bottom.dock_hit_entry(&entries, Point::new(50, 1040)),
            Some(0)
        );
        // Gap between entries (x 120..200) does not hit at any row, edge row included.
        assert_eq!(bottom.dock_hit_entry(&entries, Point::new(150, 1079)), None);
        assert_eq!(bottom.dock_hit_entry(&entries, Point::new(150, 1040)), None);

        // Top: bar (8, 8, 1904, 44); the screen top row is y = 0.
        let top = floating_panel(PanelEdge::Top, 8, 0);
        let entry = Rect::new(20, 12, 100, 36);
        assert_eq!(top.dock_hit_rect(entry), Rect::new(20, 0, 100, 52));
        assert_eq!(top.dock_hit_entry(&[entry], Point::new(50, 0)), Some(0));
        assert_eq!(top.dock_hit_entry(&[entry], Point::new(120, 0)), None);

        // Left: bar (8, 8, 44, 1064); the screen left column is x = 0.
        let left = floating_panel(PanelEdge::Left, 8, 0);
        let entry = Rect::new(12, 20, 36, 100);
        assert_eq!(left.dock_hit_rect(entry), Rect::new(0, 20, 52, 100));
        assert_eq!(left.dock_hit_entry(&[entry], Point::new(0, 50)), Some(0));
        assert_eq!(left.dock_hit_entry(&[entry], Point::new(0, 120)), None);

        // Right: bar (1868, 8, 44, 1064); the screen right column is x = 1919.
        let right = floating_panel(PanelEdge::Right, 8, 0);
        let entry = Rect::new(1872, 20, 36, 100);
        assert_eq!(right.dock_hit_rect(entry), Rect::new(1868, 20, 52, 100));
        assert_eq!(
            right.dock_hit_entry(&[entry], Point::new(1919, 50)),
            Some(0)
        );
        assert_eq!(right.dock_hit_entry(&[entry], Point::new(1919, 120)), None);
    }

    #[test]
    fn dock_hit_region_is_the_bar_column_when_classic_and_visual_rect_is_unchanged() {
        let mut classic = floating_panel(PanelEdge::Bottom, 0, 0);
        classic.frame = TaskbarFrame::default();
        let entry = Rect::new(20, 1036, 100, 36);
        // Classic bars already touch the edge: the extended column is the bar's own column.
        assert_eq!(classic.dock_hit_rect(entry), Rect::new(20, 1036, 100, 44));
        assert_eq!(
            classic.dock_hit_entry(&[entry], Point::new(50, 1079)),
            Some(0)
        );

        // The painted entry rect is an input value and is never widened.
        let floating = floating_panel(PanelEdge::Bottom, 8, 0);
        let painted = Rect::new(20, 1032, 100, 36);
        let _ = floating.dock_hit_rect(painted);
        assert_eq!(painted, Rect::new(20, 1032, 100, 36));
        assert_eq!(floating.panel_rect(), Rect::new(8, 1028, 1904, 44));
    }

    #[test]
    fn window_rect_extends_bar_through_margin_toward_each_screen_edge() {
        // Bottom: bar (8, 1028, 1904, 44) -> window reaches the screen bottom row (1080 exclusive).
        let bottom = floating_panel(PanelEdge::Bottom, 8, 12);
        assert_eq!(bottom.window_rect(), Rect::new(8, 1028, 1904, 52));
        assert_eq!(bottom.window_rect().bottom(), 1080);
        assert_eq!(bottom.panel_rect(), Rect::new(8, 1028, 1904, 44));

        // Top: bar (8, 8, 1904, 44) -> window starts at the screen top row.
        let top = floating_panel(PanelEdge::Top, 8, 0);
        assert_eq!(top.window_rect(), Rect::new(8, 0, 1904, 52));
        assert_eq!(top.window_rect().y, 0);
        assert_eq!(top.panel_rect(), Rect::new(8, 8, 1904, 44));

        // Left: bar (8, 8, 44, 1064) -> window starts at the screen left column.
        let left = floating_panel(PanelEdge::Left, 8, 0);
        assert_eq!(left.window_rect(), Rect::new(0, 8, 52, 1064));
        assert_eq!(left.window_rect().x, 0);
        assert_eq!(left.panel_rect(), Rect::new(8, 8, 44, 1064));

        // Right: bar (1868, 8, 44, 1064) -> window reaches the screen right column (1920 exclusive).
        let right = floating_panel(PanelEdge::Right, 8, 0);
        assert_eq!(right.window_rect(), Rect::new(1868, 8, 52, 1064));
        assert_eq!(right.window_rect().right(), 1920);
        assert_eq!(right.panel_rect(), Rect::new(1868, 8, 44, 1064));
    }

    #[test]
    fn window_rect_keeps_bar_paint_strut_and_work_area_unchanged() {
        for edge in [
            PanelEdge::Bottom,
            PanelEdge::Top,
            PanelEdge::Left,
            PanelEdge::Right,
        ] {
            let panel = floating_panel(edge, 8, 12);
            let bar = panel.panel_rect();
            let window = panel.window_rect();
            // The window contains the bar and only adds the margin strip on the edge side.
            assert!(window.contains(Point::new(bar.x, bar.y)));
            assert_eq!(window.width * window.height - bar.width * bar.height, {
                match edge {
                    PanelEdge::Bottom | PanelEdge::Top => bar.width * 8,
                    PanelEdge::Left | PanelEdge::Right => bar.height * 8,
                }
            });
            // Reserved space is still bar thickness plus margin, not the window rect.
            let strut = panel.strut();
            let reserved = panel.thickness() + panel.inset();
            assert_eq!(reserved, 52);
            match edge {
                PanelEdge::Bottom => assert_eq!(strut.bottom, reserved),
                PanelEdge::Top => assert_eq!(strut.top, reserved),
                PanelEdge::Left => assert_eq!(strut.left, reserved),
                PanelEdge::Right => assert_eq!(strut.right, reserved),
            }
        }
        let bottom = floating_panel(PanelEdge::Bottom, 8, 12);
        assert_eq!(bottom.strut().bottom, 52);
        assert_eq!(bottom.work_area(), Rect::new(0, 0, 1920, 1028));
    }

    #[test]
    fn window_rect_is_the_bar_when_classic_or_margin_zero() {
        let classic = fhd_bottom("eDP-1", 100);
        assert_eq!(classic.window_rect(), classic.panel_rect());
        assert_eq!(classic.window_rect(), Rect::new(0, 1036, 1920, 44));

        for edge in [
            PanelEdge::Bottom,
            PanelEdge::Top,
            PanelEdge::Left,
            PanelEdge::Right,
        ] {
            let zero = floating_panel(edge, 0, 12);
            assert_eq!(zero.window_rect(), zero.panel_rect());
        }
    }

    #[test]
    fn window_rect_scales_margin_with_output_scale() {
        let mut panel = floating_panel(PanelEdge::Bottom, 8, 0);
        panel.coordinate_scale_percent = 150;
        // Margin 8 logical at 150% is 12 physical; bar thickness is 66.
        let bar = panel.panel_rect();
        assert_eq!(bar.height, 66);
        assert_eq!(panel.inset(), 12);
        assert_eq!(panel.window_rect(), Rect::new(12, 1080 - 78, 1896, 78));
        assert_eq!(panel.window_rect().bottom(), 1080);
    }

    #[test]
    fn floating_zero_margin_matches_classic_geometry_with_radius_only() {
        let floating = floating_panel(PanelEdge::Bottom, 0, 12);
        let mut classic = floating.clone();
        classic.frame = TaskbarFrame::default();
        assert_eq!(floating.panel_rect(), classic.panel_rect());
        assert_eq!(floating.strut(), classic.strut());
        assert_eq!(floating.work_area(), classic.work_area());
        assert_eq!(floating.corner_radius(), 12);
    }

    #[test]
    fn floating_radius_clamps_to_half_thickness_and_margin_scales() {
        let huge = floating_panel(PanelEdge::Bottom, 8, 60);
        assert_eq!(huge.corner_radius(), 22);

        let mut scaled = floating_panel(PanelEdge::Bottom, 8, 60);
        scaled.coordinate_scale_percent = 125;
        assert_eq!(scaled.thickness(), 55);
        assert_eq!(scaled.inset(), 10);
        assert_eq!(scaled.corner_radius(), 27);
        assert_eq!(scaled.strut().bottom, 65);
        assert_eq!(scaled.panel_rect(), Rect::new(10, 1080 - 65, 1900, 55));
    }

    #[test]
    fn per_output_panel_reservation_uses_own_scale_and_survives_hotplug() {
        let t100 = logical_to_physical(DEFAULT_PANEL_LOGICAL_SIZE, 100);
        let t150 = logical_to_physical(DEFAULT_PANEL_LOGICAL_SIZE, 150);
        assert_ne!(t100, t150);
        let mut manager = PanelManager::default();
        manager.upsert_output(fhd_bottom("L", 100));
        manager.upsert_output(OutputPanel::new(
            id("R"),
            Rect::new(1920, 180, 1280, 720),
            PanelEdge::Bottom,
            150,
        ));
        assert_eq!(
            manager.panel(&id("L")).map(|p| p.strut().bottom),
            Some(t100)
        );
        assert_eq!(
            manager.panel(&id("R")).map(|p| p.strut().bottom),
            Some(t150)
        );
        assert_eq!(
            manager.panel(&id("R")).map(OutputPanel::work_area),
            Some(Rect::new(1920, 180, 1280, 720 - t150))
        );

        // Unplug R, re-plug it at a negative origin: its reservation still uses its own scale and L is untouched.
        assert!(manager.remove_output(&id("R")));
        manager.upsert_output(OutputPanel::new(
            id("R"),
            Rect::new(-1280, 0, 1280, 720),
            PanelEdge::Bottom,
            150,
        ));
        assert_eq!(
            manager.panel(&id("R")).map(|p| p.strut().bottom),
            Some(t150)
        );
        assert_eq!(
            manager.panel(&id("R")).map(OutputPanel::work_area),
            Some(Rect::new(-1280, 0, 1280, 720 - t150))
        );
        assert_eq!(
            manager.panel(&id("L")).map(|p| p.strut().bottom),
            Some(t100)
        );
    }

    #[test]
    fn start_is_single_open_and_toggle_is_output_local() {
        let mut start = StartController::default();
        assert!(start.toggle(Some(id("eDP-1"))));
        assert_eq!(start.open_output(), Some(&id("eDP-1")));
        assert!(start.toggle(Some(id("HDMI-1"))));
        assert_eq!(start.open_output(), Some(&id("HDMI-1")));
        assert!(!start.toggle(Some(id("HDMI-1"))));
        assert_eq!(start.open_output(), None);
    }
}
