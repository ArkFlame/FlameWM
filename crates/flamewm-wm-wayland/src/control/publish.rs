//! Bus signal publication: system, window, workspace, and panel snapshots.

use super::*;
use std::cell::RefCell;

/// Restores a publication cache when a signal send failed, so the next turn retries that snapshot.
fn restore_on_error<T>(cache: &RefCell<T>, before: T, sent: bool) {
    if !sent {
        *cache.borrow_mut() = before;
    }
}

/// Returns the system snapshot to announce when it differs from the last one published.
///
/// The compositor reads every system domain through one snapshot, so this comparison keeps a
/// quiet turn silent while still announcing a changed backlight or audio endpoint.
pub(super) fn system_change(
    published: &mut Option<SystemSnapshot>,
    snapshot: SystemSnapshot,
) -> Option<SystemSnapshot> {
    if published.as_ref() == Some(&snapshot) {
        return None;
    }
    *published = Some(snapshot.clone());
    Some(snapshot)
}

/// Returns the panels snapshot to announce when it differs from the last one published.
///
/// Panel edge, size and pins live in the same snapshot as the task strip, so an edge change must
/// reach the shell even when no window or workspace moved.
pub(super) fn panels_change(
    published: &mut Option<PanelsSnapshot>,
    snapshot: PanelsSnapshot,
) -> Option<PanelsSnapshot> {
    if published.as_ref() == Some(&snapshot) {
        return None;
    }
    *published = Some(snapshot.clone());
    Some(snapshot)
}

impl Service {
    /// Emits `SystemSnapshotChanged` when the host's system state moved since the last signal.
    ///
    /// The host borrow is released before the signal is emitted, so a D-Bus callback cannot see a
    /// half-updated host through a re-entrant read.
    pub(super) fn publish_system(&self) {
        let snapshot = self.host.borrow().system_snapshot();
        let before = self.published_system.borrow().clone();
        let Some(snapshot) = system_change(&mut self.published_system.borrow_mut(), snapshot)
        else {
            return;
        };
        // The revision is read before the snapshot moves into its signal: cloning it only to
        // keep the revision alive duplicated the whole system snapshot on every change.
        let revision = snapshot.revision;
        let mut sent = true;
        if let Err(error) = self
            .server
            .emit_signal(&ControlSignal::SystemSnapshotChanged { snapshot })
        {
            eprintln!("flamewm-wayland: system signal failed: {error}");
            sent = false;
        }
        if let Err(error) = self
            .server
            .emit_signal(&ControlSignal::SystemChanged { revision })
        {
            eprintln!("flamewm-wayland: system revision signal failed: {error}");
            sent = false;
        }
        restore_on_error(&self.published_system, before, sent);
    }

    pub(super) fn publish_changes(&self) {
        // Compare through the mirror first: cloning every window snapshot on each quiet turn was
        // pure allocation, and the published copy is only needed once a change is known.
        if *self.published.borrow() != self.mirror.borrow().windows {
            let before = self.published.borrow().clone();
            let windows = self.mirror.borrow().windows.clone();
            let revision = windows
                .iter()
                .map(|window| window.state_generation)
                .max()
                .unwrap_or(0);
            (*self.published.borrow_mut()).clone_from(&windows);
            let sent = match self
                .server
                .emit_signal(&ControlSignal::WindowsSnapshotChanged { revision, windows })
            {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("flamewm-wayland: windows signal failed: {error}");
                    false
                }
            };
            restore_on_error(&self.published, before, sent);
            self.publish_panels();
        }
        self.publish_workspaces();
        // Cheap per-turn check: a Panels.SetEdge/SetSize/Pin changes only the panels snapshot.
        let panels = self.host.borrow().panels_snapshot();
        self.emit_panels_if_changed(panels);
    }

    /// Announces the workspace topology/active pair the way the X11 runtime does.
    ///
    /// Without this the pager keeps the snapshot it read at bootstrap: clicking a workspace queues a
    /// switch, the compositor switches, and no client is ever told, so the click looks like a no-op.
    /// `last_index` is `None` because the compositor has no "previous workspace" source of its own.
    pub(super) fn publish_workspaces(&self) {
        let (revision, count, active_index, occupancy) = {
            let mirror = self.mirror.borrow();
            (
                mirror.workspace_revision,
                mirror.workspace_count,
                mirror.active_workspace,
                mirror.workspace_occupancy(),
            )
        };
        // The names are derived from the count, and `last_index` is always `None` here, so the
        // cheap fields decide equality: a quiet turn no longer allocates one `String` per
        // workspace just to compare against the last published snapshot.
        let unchanged = self
            .published_workspaces
            .borrow()
            .as_ref()
            .is_some_and(|last| {
                last.revision == revision
                    && last.count == count
                    && last.active_index == active_index
                    && last.occupancy == occupancy
            });
        if unchanged {
            return;
        }
        let snapshot = WorkspaceSnapshot {
            revision,
            count,
            active_index,
            last_index: None,
            names: (1..=count).map(|index| index.to_string()).collect(),
            occupancy,
        };
        let before = self.published_workspaces.borrow().clone();
        *self.published_workspaces.borrow_mut() = Some(snapshot.clone());
        // Move the snapshot into its signal instead of cloning it a second time: the published
        // copy above is the only duplicate the comparison needs.
        let mut sent = true;
        if let Err(error) = self
            .server
            .emit_signal(&ControlSignal::WorkspacesSnapshotChanged { snapshot })
        {
            eprintln!("flamewm-wayland: workspace signal failed: {error}");
            sent = false;
        }
        if let Err(error) = self
            .server
            .emit_signal(&ControlSignal::WorkspacesChanged { revision })
        {
            eprintln!("flamewm-wayland: workspace signal failed: {error}");
            sent = false;
        }
        restore_on_error(&self.published_workspaces, before, sent);
        // The task strip shows the active workspace's windows, so it moves with the pager.
        self.publish_panels();
    }

    /// The taskbar task strip is reconciled from the platform window cache. The X11 runtime refreshes
    /// that cache every loop turn; here it is refreshed only when the windows change, and the panels
    /// snapshot is published when the strip moved (otherwise windows opened later have no task button).
    pub(super) fn publish_panels(&self) {
        let snapshot = {
            let mut host = self.host.borrow_mut();
            if let Err(error) = host.refresh_windows() {
                eprintln!("flamewm-wayland: window refresh failed: {error}");
                return;
            }
            host.panels_snapshot()
        };
        self.emit_panels_if_changed(snapshot);
    }

    /// Emits `PanelsSnapshotChanged` once per distinct snapshot, so the shell re-projects panel
    /// edge placement and the Dock follows without a restart.
    fn emit_panels_if_changed(&self, snapshot: PanelsSnapshot) {
        let before = self.published_panels.borrow().clone();
        let Some(snapshot) = panels_change(&mut self.published_panels.borrow_mut(), snapshot)
        else {
            return;
        };
        let sent = match self
            .server
            .emit_signal(&ControlSignal::PanelsSnapshotChanged { snapshot })
        {
            Ok(()) => true,
            Err(error) => {
                eprintln!("flamewm-wayland: panels signal failed: {error}");
                false
            }
        };
        restore_on_error(&self.published_panels, before, sent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_send_leaves_cache_unadvanced_and_retries_identical_snapshot() {
        let snapshot = SystemSnapshot::default();
        let cache = RefCell::new(None);
        let before = cache.borrow().clone();
        assert!(system_change(&mut cache.borrow_mut(), snapshot.clone()).is_some());
        restore_on_error(&cache, before, false);
        assert!(
            cache.borrow().is_none(),
            "a failed send must not mark the revision published"
        );
        let before = cache.borrow().clone();
        assert!(system_change(&mut cache.borrow_mut(), snapshot.clone()).is_some());
        restore_on_error(&cache, before, true);
        assert_eq!(*cache.borrow(), Some(snapshot.clone()));
        assert!(system_change(&mut cache.borrow_mut(), snapshot).is_none());
    }
}
