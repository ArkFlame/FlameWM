//! Grouping of task entries by application. Pure over `TaskEntry` slices, so the rule is testable
//! without a compositor.

use flamewm_api::panels::{TaskEntry, TaskEntryKind};
use flamewm_api::{DesktopAppId, TaskEntryId};

/// One application's task entries, in the order the projection lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskGroup {
    pub app_id: DesktopAppId,
    pub members: Vec<TaskEntryId>,
    /// Members with a live window. A pinned launcher without a window is a member but not running.
    pub running: usize,
}

/// Groups entries by `app_id`. Groups keep the position of their first member, and members keep
/// projection order, so a grouped strip reads in the same order as the ungrouped one.
#[must_use]
pub fn group_by_app(entries: &[TaskEntry]) -> Vec<TaskGroup> {
    let mut groups: Vec<TaskGroup> = Vec::new();
    for entry in entries {
        let running = usize::from(is_running(entry));
        if let Some(group) = groups.iter_mut().find(|group| group.app_id == entry.app_id) {
            group.members.push(entry.id.clone());
            group.running += running;
        } else {
            groups.push(TaskGroup {
                app_id: entry.app_id.clone(),
                members: vec![entry.id.clone()],
                running,
            });
        }
    }
    groups
}

const fn is_running(entry: &TaskEntry) -> bool {
    match entry.kind {
        TaskEntryKind::Window { .. } => true,
        TaskEntryKind::PinnedSlot { window } => window.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::WindowRef;

    fn entry(id: &str, app: &str, kind: TaskEntryKind, order: usize) -> TaskEntry {
        TaskEntry {
            id: TaskEntryId::new(id),
            app_id: DesktopAppId::new(app),
            kind,
            order_index: order,
        }
    }

    fn window(id: u64) -> TaskEntryKind {
        TaskEntryKind::Window {
            window: WindowRef::new(id, 1),
        }
    }

    #[test]
    fn three_windows_of_one_app_form_one_group_with_count_three() {
        let entries = [
            entry("a1", "editor", window(1), 0),
            entry("a2", "editor", window(2), 1),
            entry("a3", "editor", window(3), 2),
        ];
        let groups = group_by_app(&entries);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].members.len(), 3);
        assert_eq!(groups[0].running, 3);
        assert_eq!(
            groups[0].members,
            vec![
                TaskEntryId::new("a1"),
                TaskEntryId::new("a2"),
                TaskEntryId::new("a3")
            ]
        );
    }

    #[test]
    fn groups_keep_first_member_position_across_interleaved_apps() {
        let entries = [
            entry("a1", "editor", window(1), 0),
            entry("b1", "browser", window(2), 1),
            entry("a2", "editor", window(3), 2),
        ];
        let groups = group_by_app(&entries);
        let apps: Vec<&str> = groups.iter().map(|group| group.app_id.as_str()).collect();
        assert_eq!(apps, ["editor", "browser"]);
        assert_eq!(groups[0].members.len(), 2);
        assert_eq!(groups[1].members, vec![TaskEntryId::new("b1")]);
    }

    #[test]
    fn pinned_launcher_without_window_is_a_member_but_not_running() {
        let entries = [
            entry(
                "p1",
                "editor",
                TaskEntryKind::PinnedSlot { window: None },
                0,
            ),
            entry("a1", "editor", window(1), 1),
        ];
        let groups = group_by_app(&entries);
        assert_eq!(groups[0].members.len(), 2);
        assert_eq!(groups[0].running, 1);
    }

    #[test]
    fn empty_input_gives_no_groups() {
        assert_eq!(group_by_app(&[]).len(), 0);
    }
}
