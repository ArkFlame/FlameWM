//! Pure mirror of the workspace model for `ext_workspace_manager_v1`.
//!
//! `WindowModel` keeps one workspace count and one current index, shared by every output. The
//! protocol therefore exposes a single workspace group, and each workspace carries the active state
//! of the current index. [`view`] builds that picture from the two numbers, [`delta`] names what
//! changed so the wire adapter sends only those events before its `done`, and [`activation_index`]
//! resolves a client's `activate` request back to an index for `WindowModel::switch_workspace`.
//!
//! Ids are index based (`flamewm-workspace-{n}`, 1-based). They stay stable while the count is
//! unchanged, and a removed id is announced as removed on the wire.

use flamewm_api::workspace::MAX_WORKSPACES;

/// One workspace as the protocol presents it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceView {
    pub id: String,
    pub name: String,
    pub active: bool,
}

/// What changed between two views. Empty when nothing needs sending.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Delta {
    /// Ids present now and absent before, in order.
    pub created: Vec<String>,
    /// Ids present before and absent now, in order.
    pub removed: Vec<String>,
    /// The id that became active, when the active workspace changed.
    pub activated: Option<String>,
}

impl Delta {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.created.is_empty() && self.removed.is_empty() && self.activated.is_none()
    }
}

/// Protocol id of the workspace at `index` (0-based).
#[must_use]
pub fn workspace_id(index: usize) -> String {
    format!("flamewm-workspace-{}", index + 1)
}

/// Name shown to clients for the workspace at `index`.
#[must_use]
pub fn workspace_name(index: usize) -> String {
    format!("Workspace {}", index + 1)
}

/// The workspaces the model holds. The count is clamped to `1..=MAX_WORKSPACES`, the same bounds
/// `WindowModel::new` applies, and `current` is clamped into range.
#[must_use]
pub fn view(count: usize, current: usize) -> Vec<WorkspaceView> {
    let count = count.clamp(1, MAX_WORKSPACES);
    let current = current.min(count - 1);
    (0..count)
        .map(|index| WorkspaceView {
            id: workspace_id(index),
            name: workspace_name(index),
            active: index == current,
        })
        .collect()
}

fn active_id(views: &[WorkspaceView]) -> Option<&str> {
    views
        .iter()
        .find(|view| view.active)
        .map(|view| view.id.as_str())
}

/// The events needed to move a client from `previous` to `next`.
#[must_use]
pub fn delta(previous: &[WorkspaceView], next: &[WorkspaceView]) -> Delta {
    let created = next
        .iter()
        .filter(|view| !previous.iter().any(|old| old.id == view.id))
        .map(|view| view.id.clone())
        .collect();
    let removed = previous
        .iter()
        .filter(|old| !next.iter().any(|view| view.id == old.id))
        .map(|old| old.id.clone())
        .collect();
    let activated = match active_id(next) {
        Some(now) if active_id(previous) != Some(now) => Some(now.to_owned()),
        _ => None,
    };
    Delta {
        created,
        removed,
        activated,
    }
}

/// [`delta`] between two model states given as `(count, current)`. Identical to
/// `delta(&view(previous), &view(next))`, but when both states normalise to the same pair it returns
/// an empty delta without building any view, so an unchanged model costs no allocation.
#[must_use]
pub fn delta_for_model(previous: (usize, usize), next: (usize, usize)) -> Delta {
    let normalise = |(count, current): (usize, usize)| {
        let count = count.clamp(1, MAX_WORKSPACES);
        (count, current.min(count - 1))
    };
    let (before, now) = (normalise(previous), normalise(next));
    if before == now {
        return Delta::default();
    }
    delta(&view(before.0, before.1), &view(now.0, now.1))
}

/// Index a client's `activate` request selects, or `None` when the id names no workspace of a
/// model with `count` workspaces.
#[must_use]
pub fn activation_index(id: &str, count: usize) -> Option<usize> {
    let count = count.clamp(1, MAX_WORKSPACES);
    (0..count).find(|&index| workspace_id(index) == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_marks_only_the_current_workspace_active() {
        let views = view(3, 1);
        assert_eq!(views.len(), 3);
        assert_eq!(
            views.iter().map(|v| v.active).collect::<Vec<_>>(),
            vec![false, true, false]
        );
        assert_eq!(views[0].id, "flamewm-workspace-1");
        assert_eq!(views[2].name, "Workspace 3");
    }

    #[test]
    fn view_clamps_count_and_current_like_the_model() {
        assert_eq!(view(0, 0).len(), 1);
        assert_eq!(view(MAX_WORKSPACES + 10, 0).len(), MAX_WORKSPACES);
        let clamped = view(2, 9);
        assert!(clamped[1].active && !clamped[0].active);
    }

    #[test]
    fn unchanged_model_yields_an_empty_delta() {
        let before = view(4, 2);
        assert!(delta(&before, &before).is_empty());
    }

    #[test]
    fn growing_the_count_creates_the_new_ids_only() {
        let before = view(2, 0);
        let after = view(4, 0);
        let d = delta(&before, &after);
        assert_eq!(
            d.created,
            vec![
                "flamewm-workspace-3".to_owned(),
                "flamewm-workspace-4".to_owned()
            ]
        );
        assert_eq!(d.removed, Vec::<String>::new());
        assert!(d.activated.is_none());
    }

    #[test]
    fn shrinking_the_count_removes_the_trailing_ids() {
        let d = delta(&view(3, 0), &view(1, 0));
        assert_eq!(d.created, Vec::<String>::new());
        assert_eq!(
            d.removed,
            vec![
                "flamewm-workspace-2".to_owned(),
                "flamewm-workspace-3".to_owned()
            ]
        );
    }

    #[test]
    fn switching_reports_only_the_new_active_id() {
        let d = delta(&view(3, 0), &view(3, 2));
        assert_eq!(d.activated.as_deref(), Some("flamewm-workspace-3"));
        assert!(d.created.is_empty() && d.removed.is_empty());
    }

    #[test]
    fn model_delta_matches_the_view_delta_and_skips_equal_states() {
        let states = [
            (0, 0),
            (1, 0),
            (2, 1),
            (3, 2),
            (3, 9),
            (MAX_WORKSPACES + 4, 0),
            (5, 3),
        ];
        for &previous in &states {
            for &next in &states {
                let expected = delta(&view(previous.0, previous.1), &view(next.0, next.1));
                assert_eq!(
                    delta_for_model(previous, next),
                    expected,
                    "{previous:?} -> {next:?}"
                );
            }
        }
        // Out-of-range current and count normalise to the same state, so nothing is sent.
        assert_eq!(delta_for_model((3, 9), (3, 2)).len(), 0);
    }

    #[test]
    fn activation_index_resolves_known_ids_and_rejects_others() {
        assert_eq!(activation_index("flamewm-workspace-2", 3), Some(1));
        assert_eq!(activation_index("flamewm-workspace-4", 3), None);
        assert_eq!(activation_index("workspace-2", 3), None);
        assert_eq!(activation_index("flamewm-workspace-1", 0), Some(0));
    }
}
