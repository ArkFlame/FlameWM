use crate::{DesktopAppId, OutputId, Rect, TaskEntryId, WindowRef};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PanelEdge {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
}

impl PanelEdge {
    #[must_use]
    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::Bottom | Self::Top)
    }

    /// Lowercase config name (`bottom`, `top`, `left`, `right`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Top => "top",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelSnapshot {
    pub output: OutputId,
    pub edge: PanelEdge,
    pub logical_size: u16,
    pub visible: bool,
    /// Bar rect (`OutputPanel::panel_rect`): the painted bar, reserved space and popup anchor.
    pub geometry: Rect,
    /// Native panel window rect (`OutputPanel::window_rect`): the bar plus the floating margin
    /// toward the screen edge. Equals `geometry` when classic or the margin is zero.
    pub window: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskEntryKind {
    PinnedSlot { window: Option<WindowRef> },
    Window { window: WindowRef },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEntry {
    pub id: TaskEntryId,
    pub app_id: DesktopAppId,
    pub kind: TaskEntryKind,
    pub order_index: usize,
}

/// A determinate task progress percentage, in the inclusive range 0–100.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskProgress(u8);

impl TaskProgress {
    #[must_use]
    pub const fn new(percent: u8) -> Option<Self> {
        if percent <= 100 {
            Some(Self(percent))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn percent(self) -> u8 {
        self.0
    }
}

/// Optional progress attached to a task entry by a provider. Absence means no authoritative
/// progress is available for that entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskProgressEntry {
    pub task_id: TaskEntryId,
    pub progress: TaskProgress,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelsSnapshot {
    pub revision: u64,
    pub panels: Vec<PanelSnapshot>,
    pub tasks: Vec<TaskEntry>,
    pub pinned_apps: Vec<DesktopAppId>,
}

/// Logical rect of a device-px panel rect at `percent` (the output's shell scale). The shell lays
/// out in logical px and the device factor is applied once when the window is placed, so a
/// panel window's `move_resize` takes this value. Identity at 100%.
#[must_use]
pub fn logical_rect(rect: Rect, percent: u16) -> Rect {
    let percent = i64::from(percent.max(1));
    let unscale = |value: i32| {
        let value = i64::from(value);
        let half = if value >= 0 {
            percent / 2
        } else {
            -(percent / 2)
        };
        ((value * 100 + half) / percent) as i32
    };
    Rect::new(
        unscale(rect.x),
        unscale(rect.y),
        unscale(rect.width),
        unscale(rect.height),
    )
}

#[cfg(test)]
mod tests {
    use super::{TaskProgress, logical_rect};
    use crate::Rect;

    #[test]
    fn logical_rect_inverts_device_px_once_and_is_identity_at_100() {
        let device = Rect::new(0, 1025, 1920, 55);
        assert_eq!(logical_rect(device, 100), device);
        assert_eq!(logical_rect(device, 125), Rect::new(0, 820, 1536, 44));
        assert_eq!(
            logical_rect(Rect::new(0, 0, 1920, 66), 150),
            Rect::new(0, 0, 1280, 44)
        );
    }

    #[test]
    fn task_progress_accepts_only_percentages_between_zero_and_one_hundred() {
        assert_eq!(TaskProgress::new(0).map(TaskProgress::percent), Some(0));
        assert_eq!(TaskProgress::new(100).map(TaskProgress::percent), Some(100));
        assert_eq!(TaskProgress::new(101), None);
    }
}
