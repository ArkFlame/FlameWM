//! Desktop workspace snapshot authority and projection-boundary regressions.

use flamewm_api::workspace::WorkspaceSnapshot;

pub(crate) fn is_legacy_workspace_signal(signal: &flamewm_control_wire::ControlSignal) -> bool {
    matches!(
        signal,
        flamewm_control_wire::ControlSignal::WorkspacesChanged { .. }
    )
}

#[cfg(test)]
#[path = "wallpaper_loader.rs"]
mod wallpaper_loader;

/// The desktop keeps the complete delivered snapshot as its only workspace
/// authority. Presentation code reads the active index from this value; it
/// does not maintain a second active-workspace source.
#[derive(Debug, Clone)]
pub(crate) struct WorkspaceAuthority {
    snapshot: WorkspaceSnapshot,
}

impl WorkspaceAuthority {
    pub(crate) fn new(snapshot: WorkspaceSnapshot) -> Self {
        Self { snapshot }
    }

    pub(crate) fn snapshot(&self) -> &WorkspaceSnapshot {
        &self.snapshot
    }

    pub(crate) fn active_index(&self) -> usize {
        self.snapshot.active_index
    }

    /// Replace the authority with the delivered snapshot and report whether
    /// sticky/context presentation must be projected again.
    pub(crate) fn apply_snapshot(&mut self, snapshot: WorkspaceSnapshot) -> bool {
        let active_changed = self.snapshot.active_index != snapshot.active_index;
        self.snapshot = snapshot;
        active_changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(
        revision: u64,
        count: usize,
        active_index: usize,
        last_index: Option<usize>,
    ) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            revision,
            count,
            active_index,
            last_index,
            names: (1..=count).map(|index| index.to_string()).collect(),
            occupancy: Vec::new(),
        }
    }

    #[test]
    fn workspace_authority_reports_only_active_projection_changes() {
        let mut authority = WorkspaceAuthority::new(snapshot(1, 2, 0, None));
        assert!(!authority.apply_snapshot(snapshot(2, 3, 0, None)));
        assert!(authority.apply_snapshot(snapshot(3, 3, 1, Some(0))));
        assert_eq!(authority.active_index(), 1);
    }
}
