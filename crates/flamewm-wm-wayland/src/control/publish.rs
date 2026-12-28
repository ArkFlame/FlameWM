//! Bus signal publication: system, window, workspace, and panel snapshots.

use super::*;
use flamewm_api::snapshot_gate;
use std::cell::RefCell;
use std::time::Instant;

/// Restores a publication cache when a signal send failed, so the next turn retries that snapshot.
fn restore_on_error<T>(cache: &RefCell<T>, before: T, sent: bool) {
    if !sent {
        *cache.borrow_mut() = before;
    }
}

/// Stores `snapshot` as the published value when it differs from the cached one.
///
/// Returns the snapshot to announce and the previous cache value for `restore_on_error`. The
/// comparison runs first, so the previous value is cloned only when a change is known: a quiet turn
/// copies nothing. One helper serves the system and panels caches, so both share the rule.
pub(super) fn replace_if_changed<T: PartialEq + Clone>(
    published: &mut Option<T>,
    snapshot: T,
) -> Option<(T, Option<T>)> {
    if published.as_ref() == Some(&snapshot) {
        return None;
    }
    let before = published.replace(snapshot.clone());
    Some((snapshot, before))
}

/// Copies the window snapshots for the bus, blanking titles and app ids while the session is locked.
///
/// Reference, geometry, state, workspace and output stay intact so the shell can still lay out the
/// taskbar and switcher; only the free-text names that identify the user's apps are removed.
pub(super) fn windows_for_bus(windows: &[WindowSnapshot], locked: bool) -> Vec<WindowSnapshot> {
    windows
        .iter()
        .cloned()
        .map(|mut window| {
            if locked {
                window.title.clear();
                window.app_id = DesktopAppId::default();
            }
            window
        })
        .collect()
}

/// Copies the panels snapshot for the bus, blanking task and pinned app ids while the session is locked.
///
/// Panel geometry, task references, order and progress stay intact so the shell keeps its layout;
/// the app ids are the only free text here that names the user's apps.
pub(super) fn panels_for_bus(mut panels: PanelsSnapshot, locked: bool) -> PanelsSnapshot {
    if locked {
        for task in &mut panels.tasks {
            task.app_id = DesktopAppId::default();
        }
        for pinned in &mut panels.pinned_apps {
            *pinned = DesktopAppId::default();
        }
    }
    panels
}

impl Service {
    /// Emits `SystemSnapshotChanged` when the host's system state moved since the last signal.
    ///
    /// The host borrow is released before the signal is emitted, so a D-Bus callback cannot see a
    /// half-updated host through a re-entrant read.
    pub(super) fn publish_system(&self) {
        // The last published revision is the cached snapshot's own revision, so an unchanged system
        // state returns before the snapshot is deep-cloned. `restore_on_error` keeps this in step:
        // a failed send restores the previous snapshot and therefore its previous revision.
        let host_revision = self.host.borrow().system_revision();
        let published_revision = self
            .published_system
            .borrow()
            .as_ref()
            .map(|published| published.revision);
        if published_revision == Some(host_revision) {
            self.system_held.set(false);
            return;
        }
        // Same send interval as the windows list: a change inside it (WiFi access-point churn, for
        // one) is held with its revision unpublished, and the flush timer re-runs this at the deadline.
        if !snapshot_gate::is_due(self.system_emitted_at.get(), Instant::now()) {
            self.system_held.set(true);
            return;
        }
        self.system_held.set(false);
        let snapshot = self.host.borrow().system_snapshot();
        let Some((snapshot, before)) =
            replace_if_changed(&mut self.published_system.borrow_mut(), snapshot)
        else {
            return;
        };
        // The revision is read before the snapshot moves into its signal: cloning it only to
        // keep the revision alive duplicated the whole system snapshot on every change.
        let revision = snapshot.revision;
        self.system_emitted_at.set(Some(Instant::now()));
        let mut sent = true;
        if let Err(error) = self
            .server
            .emit_signal_owned(ControlSignal::SystemSnapshotChanged { snapshot })
        {
            flamewm_api::diag_eprintln!("flamewm-wayland: system signal failed: {error}");
            sent = false;
        }
        if let Err(error) = self
            .server
            .emit_signal_owned(ControlSignal::SystemChanged { revision })
        {
            flamewm_api::diag_eprintln!("flamewm-wayland: system revision signal failed: {error}");
            sent = false;
        }
        restore_on_error(&self.published_system, before, sent);
    }

    pub(super) fn publish_changes(&self) {
        self.publish_output_brightness();
        // The windows cache is a view of the mirror, and only `sync` changes the mirror. While the
        // generation the cache last matched is current, the window scan is skipped entirely: a quiet
        // turn costs one counter read instead of a pass over every window.
        let generation = self.mirror_generation.get();
        // The panels snapshot is reconciled once per turn, after both publishes: each of them used
        // to refresh the window cache and emit on its own, so one turn could do that work three
        // times. A moved window or workspace list needs the refresh; anything else only needs the
        // cheap key check (a Panels.SetEdge/SetSize/Pin moves that snapshot alone).
        self.windows_held.set(false);
        let mut panels_moved = self.publish_displays();
        if self.published_windows_generation.get() != Some(generation) {
            match self.publish_windows() {
                // Nothing moved: the cache already matches this generation, so later quiet turns skip the scan.
                None => self.published_windows_generation.set(Some(generation)),
                Some(sent) => {
                    panels_moved = true;
                    if sent {
                        self.published_windows_generation.set(Some(generation));
                    }
                }
            }
        }
        // A workspace switch does not move the panels: the task strip reconciles against every live
        // window, and the shell filters tasks by the active workspace itself. So it does not force the
        // panels publish (and the window refresh behind it).
        self.publish_workspaces();
        // A held windows change keeps the panels back too: the flush timer re-runs this whole pass.
        if self.windows_held.get() {
            return;
        }
        if panels_moved {
            self.publish_panels();
        } else {
            self.publish_panels_if_moved();
        }
    }

    /// The earliest interval end among the held snapshots (windows list, system state), if any.
    fn held_snapshot_deadline(&self) -> Option<Instant> {
        let windows = self
            .windows_held
            .get()
            .then(|| snapshot_gate::deadline(self.windows_emitted_at.get()))
            .flatten();
        let system = self
            .system_held
            .get()
            .then(|| snapshot_gate::deadline(self.system_emitted_at.get()))
            .flatten();
        windows.into_iter().chain(system).min()
    }

    /// Arms one calloop timer at the end of the earliest interval when a snapshot was held back. Without
    /// it an idle compositor would keep the held change until unrelated traffic arrived. The callback
    /// clears the flag before re-running both publish passes, which send whatever is due.
    pub(super) fn arm_windows_flush(&self, state: &State) {
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        if self.windows_flush_armed.get() {
            return;
        }
        let Some(at) = self.held_snapshot_deadline() else {
            return;
        };
        let inserted = state
            .loop_handle
            .insert_source(Timer::from_deadline(at), |_, (), state| {
                if let Some(service) = state.control.clone() {
                    service.windows_flush_armed.set(false);
                    service.publish_changes();
                    service.publish_system();
                    // A second change can be held by the interval that ends with this timer, and an idle
                    // loop has no other wake to send it, so the timer re-arms for whatever is still held.
                    service.arm_windows_flush(state);
                }
                TimeoutAction::Drop
            });
        match inserted {
            Ok(_) => self.windows_flush_armed.set(true),
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: windows flush timer could not be armed: {error}"
            ),
        }
    }

    /// Hands the system state the connector under the pointer and every output level. Both come
    /// from the mirror, so a quiet turn costs one copy of a short list.
    fn publish_output_brightness(&self) {
        let mirror = self.mirror.borrow();
        let pointer_connector = displays::output_at_point(&mirror.outputs, mirror.pointer)
            .map(|output| output.connector.as_str());
        // Compare against the published copy by reference: the levels are cloned only when they moved.
        let unchanged = {
            let host = self.host.borrow();
            let current = &host.system().snapshot().output_brightness;
            current.pointer_connector.as_deref() == pointer_connector
                && current.levels == mirror.output_levels
        };
        if unchanged {
            return;
        }
        let snapshot = OutputBrightnessSnapshot {
            pointer_connector: pointer_connector.map(str::to_owned),
            levels: mirror.output_levels.clone(),
        };
        drop(mirror);
        self.host
            .borrow_mut()
            .system_mut()
            .update_output_brightness(snapshot);
    }

    /// Refresh the platform topology when the compositor changes it, then announce the
    /// authoritative platform snapshot and reconcile panels before publishing them.
    /// Returns whether the panels strip moved.
    fn publish_displays(&self) -> bool {
        let engine_revision = self.mirror.borrow().display_revision;
        let mut host = self.host.borrow_mut();
        if self.display_engine_revision.get() != Some(engine_revision) {
            if let Err(error) = host.display_snapshot() {
                flamewm_api::diag_eprintln!("flamewm-wayland: display refresh failed: {error}");
                self.publish_pending.set(true);
                return false;
            }
            self.display_engine_revision.set(Some(engine_revision));
        }
        let revision = host.displays_revision();
        if self.published_display_revision.get() == Some(revision) {
            return false;
        }
        let Some(snapshot) = host.cached_display_snapshot() else {
            self.publish_pending.set(true);
            return false;
        };
        let panels_moved = match host.resync_panels_for_displays(&snapshot) {
            Ok(changed) => changed,
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: display panel resync failed: {error}"
                );
                self.publish_pending.set(true);
                return false;
            }
        };
        drop(host);
        match self
            .server
            .emit_signal_owned(ControlSignal::DisplaysSnapshotChanged { snapshot })
        {
            Ok(()) => self.published_display_revision.set(Some(revision)),
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: display signal failed: {error}");
                self.publish_pending.set(true);
            }
        }
        panels_moved
    }

    /// Re-emits `ResourceStatus` when the runner stored a new verdict. `after_dispatch` runs on every
    /// wake, including the runner's ping, so an unchanged verdict costs one atomic swap.
    pub(super) fn sync_resource_status(&self) {
        if let Err(error) = self.server.sync_resource_status() {
            flamewm_api::diag_eprintln!("flamewm-wayland: resource status signal failed: {error}");
        }
    }

    /// Takes the panels snapshot and emits it only when the key moved since the cache last matched.
    /// The key is the host's panels revision plus the session lock that redacts the snapshot. It is
    /// recorded only when the cache is known to match (unchanged or sent), so a failed send retries.
    fn publish_panels_if_moved(&self) {
        let key = (
            self.host.borrow().panels_revision(),
            self.mirror.borrow().session_locked,
        );
        if self.published_panels_key.get() == Some(key) {
            return;
        }
        let snapshot = self.host.borrow().panels_snapshot();
        if self.emit_panels_if_changed(snapshot) {
            self.published_panels_key.set(Some(key));
        }
    }

    /// `true` when the interval since the last windows send has not passed. The change is then held:
    /// `windows_held` is set so the publish pass waits, and the caller leaves the cache unadvanced.
    fn hold_windows(&self) -> bool {
        if snapshot_gate::is_due(self.windows_emitted_at.get(), Instant::now()) {
            return false;
        }
        self.windows_held.set(true);
        true
    }

    /// Announces the windows when the bus view of them moved.
    ///
    /// `None` when nothing moved; otherwise `Some(sent)`, where `sent` is `true` when the cache
    /// matches the mirror afterwards and `false` when a failed send restored the previous cache or the
    /// change was held back by `snapshot_gate::SNAPSHOT_MIN_INTERVAL` (`windows_held` is then set).
    fn publish_windows(&self) -> Option<bool> {
        // Compare through the mirror first: cloning every window snapshot on each quiet turn was
        // pure allocation, and the published copy is only needed once a change is known.
        // While the session is locked the bus sees blank titles and app ids; the comparison is
        // against that same redacted view, so unlock is one change that resends the real names.
        let locked = self.mirror.borrow().session_locked;
        // Build the bus view at most once per change. Unlocked, compare without cloning: the copy
        // only exists once a change is known. Locked, the redacted view is both the comparison
        // value and the payload, so it is built once instead of twice. The interval check follows the
        // comparison; unlocked, it runs before the copy, so a held change allocates nothing.
        let windows = if locked {
            let redacted = windows_for_bus(&self.mirror.borrow().windows, true);
            if *self.published.borrow() == redacted {
                return None;
            }
            if self.hold_windows() {
                return Some(false);
            }
            redacted
        } else {
            {
                let mirror = self.mirror.borrow();
                if *self.published.borrow() == mirror.windows {
                    return None;
                }
            }
            if self.hold_windows() {
                return Some(false);
            }
            self.mirror.borrow().windows.clone()
        };
        let revision = windows
            .iter()
            .map(|window| window.state_generation)
            .max()
            .unwrap_or(0);
        // The one copy: the published cache keeps its own. The previous cache comes back by
        // move, so a failed emit restores it without a second clone.
        let before = std::mem::replace(&mut *self.published.borrow_mut(), windows.clone());
        self.windows_emitted_at.set(Some(Instant::now()));
        let sent = match self
            .server
            .emit_signal_owned(ControlSignal::WindowsSnapshotChanged { revision, windows })
        {
            Ok(()) => true,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: windows signal failed: {error}");
                false
            }
        };
        restore_on_error(&self.published, before, sent);
        Some(sent)
    }

    /// Announces the workspace topology/active pair the way the X11 runtime does.
    ///
    /// Without this the pager keeps the snapshot it read at bootstrap: clicking a workspace queues a
    /// switch, the compositor switches, and no client is ever told, so the click looks like a no-op.
    /// `last_index` is `None` because the compositor has no "previous workspace" source of its own.
    pub(super) fn publish_workspaces(&self) {
        // Every workspace field is derived from the mirror, so a cache that matched this generation
        // needs no occupancy pass (one `Vec` per turn) and no field comparison.
        let generation = self.mirror_generation.get();
        if self.published_workspaces_generation.get() == Some(generation) {
            return;
        }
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
            self.published_workspaces_generation.set(Some(generation));
            return;
        }
        // The cache keeps only the fields the comparison reads. Names follow from `count` and are
        // never compared, so the cache holds none: copying them would allocate one `String` per
        // workspace a second time on every change. The emitted snapshot still carries them.
        let cached = WorkspaceSnapshot {
            revision,
            count,
            active_index,
            last_index: None,
            names: Vec::new(),
            occupancy: occupancy.clone(),
        };
        let snapshot = WorkspaceSnapshot {
            revision,
            count,
            active_index,
            last_index: None,
            names: (1..=count).map(|index| index.to_string()).collect(),
            occupancy,
        };
        // The previous cache entry comes back by move when a signal fails: no deep clone.
        let before = self.published_workspaces.borrow_mut().replace(cached);
        // The snapshot moves into its signal; nothing else needs a copy of it.
        let mut sent = true;
        if let Err(error) = self
            .server
            .emit_signal_owned(ControlSignal::WorkspacesSnapshotChanged { snapshot })
        {
            flamewm_api::diag_eprintln!("flamewm-wayland: workspace signal failed: {error}");
            sent = false;
        }
        if let Err(error) = self
            .server
            .emit_signal_owned(ControlSignal::WorkspacesChanged { revision })
        {
            flamewm_api::diag_eprintln!("flamewm-wayland: workspace signal failed: {error}");
            sent = false;
        }
        restore_on_error(&self.published_workspaces, before, sent);
        if sent {
            self.published_workspaces_generation.set(Some(generation));
        }
    }

    /// The taskbar task strip is reconciled from the platform window cache. The X11 runtime refreshes
    /// that cache every loop turn; here it is refreshed only when the windows change, and the panels
    /// snapshot is published when the strip moved (otherwise windows opened later have no task button).
    pub(super) fn publish_panels(&self) {
        {
            let mut host = self.host.borrow_mut();
            if let Err(error) = host.refresh_windows() {
                flamewm_api::diag_eprintln!("flamewm-wayland: window refresh failed: {error}");
                return;
            }
        }
        // The refresh can move the task strip, so the key is read after it.
        let key = (
            self.host.borrow().panels_revision(),
            self.mirror.borrow().session_locked,
        );
        if self.published_panels_key.get() == Some(key) {
            return;
        }
        let snapshot = self.host.borrow().panels_snapshot();
        if self.emit_panels_if_changed(snapshot) {
            self.published_panels_key.set(Some(key));
        }
    }

    /// Emits `PanelsSnapshotChanged` once per distinct snapshot, so the shell re-projects panel
    /// edge placement and the Dock follows without a restart. Returns `true` when the cache matches
    /// the snapshot afterwards (unchanged or sent), and `false` when a failed send restored the old cache.
    fn emit_panels_if_changed(&self, snapshot: PanelsSnapshot) -> bool {
        // Redacted like the windows snapshot: while locked the cache holds the blank view, so the
        // unlock publish differs from it and resends the real app ids.
        let locked = self.mirror.borrow().session_locked;
        let snapshot = panels_for_bus(snapshot, locked);
        // Panel edge, size and pins share this snapshot with the task strip, so an edge change
        // reaches the shell even when no window or workspace moved.
        let Some((snapshot, before)) =
            replace_if_changed(&mut self.published_panels.borrow_mut(), snapshot)
        else {
            return true;
        };
        let sent = match self
            .server
            .emit_signal_owned(ControlSignal::PanelsSnapshotChanged { snapshot })
        {
            Ok(()) => true,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: panels signal failed: {error}");
                false
            }
        };
        restore_on_error(&self.published_panels, before, sent);
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_send_leaves_cache_unadvanced_and_retries_identical_snapshot() {
        let snapshot = SystemSnapshot::default();
        let cache = RefCell::new(None);
        let (_, before) = replace_if_changed(&mut cache.borrow_mut(), snapshot.clone())
            .expect("first observation is a change");
        restore_on_error(&cache, before, false);
        assert!(
            cache.borrow().is_none(),
            "a failed send must not mark the revision published"
        );
        let (_, before) = replace_if_changed(&mut cache.borrow_mut(), snapshot.clone())
            .expect("the retry is still a change");
        restore_on_error(&cache, before, true);
        assert_eq!(*cache.borrow(), Some(snapshot.clone()));
        assert!(replace_if_changed(&mut cache.borrow_mut(), snapshot).is_none());
    }

    fn window(title: &str, app_id: &str) -> WindowSnapshot {
        WindowSnapshot {
            reference: WindowRef {
                id: 7,
                generation: 2,
            },
            title: title.to_owned(),
            app_id: DesktopAppId::new(app_id),
            outer_geometry: flamewm_api::Rect::default(),
            restore_geometry: flamewm_api::Rect::default(),
            state: flamewm_api::window::WindowState::Normal,
            sticky: false,
            focused: true,
            workspace: flamewm_api::WorkspaceRef::default(),
            output: OutputId::new("wayland-0"),
            state_generation: 5,
            unresponsive: false,
            skip_taskbar: false,
            attention: true,
        }
    }

    #[test]
    fn unlocked_windows_pass_to_the_bus_unchanged() {
        let windows = vec![window("Secret mail", "thunderbird")];
        assert_eq!(windows_for_bus(&windows, false), windows);
    }

    #[test]
    fn locked_windows_lose_title_and_app_id_but_keep_structure() {
        let windows = vec![window("Secret mail", "thunderbird")];
        let redacted = windows_for_bus(&windows, true);
        assert_eq!(redacted.len(), 1);
        assert_eq!(redacted[0].title.len(), 0);
        assert_eq!(redacted[0].app_id, DesktopAppId::default());
        assert_eq!(redacted[0].reference, windows[0].reference);
        assert_eq!(redacted[0].state, windows[0].state);
        assert_eq!(redacted[0].state_generation, windows[0].state_generation);
        assert_eq!(redacted[0].focused, windows[0].focused);
        assert_eq!(redacted[0].attention, windows[0].attention);
        assert_eq!(redacted[0].output, windows[0].output);
    }

    #[test]
    fn unlock_restores_the_real_names_on_the_next_publish() {
        let windows = vec![window("Terminal", "foot")];
        let locked = windows_for_bus(&windows, true);
        assert_ne!(locked, windows);
        assert_eq!(windows_for_bus(&windows, false), windows);
    }

    fn panels_with_apps(app: &str) -> PanelsSnapshot {
        PanelsSnapshot {
            revision: 3,
            panels: Vec::new(),
            tasks: vec![flamewm_api::panels::TaskEntry {
                id: flamewm_api::TaskEntryId::default(),
                app_id: DesktopAppId::new(app),
                kind: flamewm_api::panels::TaskEntryKind::Window {
                    window: WindowRef {
                        id: 7,
                        generation: 2,
                    },
                },
                order_index: 0,
            }],
            pinned_apps: vec![DesktopAppId::new(app)],
        }
    }

    #[test]
    fn unlocked_panels_pass_to_the_bus_unchanged() {
        let panels = panels_with_apps("thunderbird");
        assert_eq!(panels_for_bus(panels.clone(), false), panels);
    }

    #[test]
    fn locked_panels_blank_task_and_pinned_app_ids_but_keep_structure() {
        let panels = panels_with_apps("thunderbird");
        let redacted = panels_for_bus(panels.clone(), true);
        assert_eq!(redacted.tasks.len(), 1);
        assert_eq!(redacted.tasks[0].app_id, DesktopAppId::default());
        assert_eq!(redacted.tasks[0].kind, panels.tasks[0].kind);
        assert_eq!(redacted.tasks[0].id, panels.tasks[0].id);
        assert_eq!(redacted.tasks[0].order_index, panels.tasks[0].order_index);
        assert_eq!(redacted.pinned_apps, vec![DesktopAppId::default()]);
        assert_eq!(redacted.revision, panels.revision);
    }

    #[test]
    fn unlock_resends_the_real_app_ids_as_a_change() {
        let panels = panels_with_apps("foot");
        let mut cache = Some(panels_for_bus(panels.clone(), true));
        assert!(replace_if_changed(&mut cache, panels_for_bus(panels.clone(), true)).is_none());
        assert!(replace_if_changed(&mut cache, panels_for_bus(panels, false)).is_some());
    }
}
