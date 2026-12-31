use super::*;

/// True when `next` equals `held` in every field except `title`. The exhaustive destructuring
/// makes a new `WindowSnapshot` field a compile error here until it is classified.
fn windows_differ_only_in_title(held: &[WindowSnapshot], next: &[WindowSnapshot]) -> bool {
    held.len() == next.len()
        && held.iter().zip(next).all(|(old, new)| {
            let WindowSnapshot {
                reference,
                title: _,
                app_id,
                outer_geometry,
                restore_geometry,
                state,
                sticky,
                focused,
                workspace,
                output,
                state_generation,
                unresponsive,
                skip_taskbar,
                attention,
            } = old;
            *reference == new.reference
                && *app_id == new.app_id
                && *outer_geometry == new.outer_geometry
                && *restore_geometry == new.restore_geometry
                && *state == new.state
                && *sticky == new.sticky
                && *focused == new.focused
                && *workspace == new.workspace
                && *output == new.output
                && *state_generation == new.state_generation
                && *unresponsive == new.unresponsive
                && *skip_taskbar == new.skip_taskbar
                && *attention == new.attention
        })
}

impl ShellRuntime {
    #[must_use]
    pub fn new(snapshot: ShellSnapshot) -> Self {
        Self {
            snapshot: Rc::new(snapshot),
            selected_panel_output: None,
            controls: VecDeque::new(),
            dirty: ShellDirty::default(),
            session_locked: false,
            switcher: None,
            switcher_thumbs: Default::default(),
            tip_preview: None,
            tip_preview_serial: 0,
            switcher_applied: None,
            power_alerts: crate::power_alerts::PowerAlertTracker::default(),
        }
    }

    /// Raises battery alerts for a new power reading. A repeated reading raises nothing new.
    fn observe_power_alerts(&mut self, power: &flamewm_api::system::PowerSnapshot) {
        for alert in self.power_alerts.observe(power) {
            crate::power_alerts::deliver(alert);
        }
    }

    #[must_use]
    pub fn dirty(&self) -> ShellDirty {
        self.dirty
    }

    /// Replace the whole snapshot with a bus bootstrap that arrived after startup (degraded start).
    /// Only domains whose fields differ are marked dirty (E394), matching the
    /// per-field comparisons in `mark_signal`; a session-only difference has
    /// no single owning domain, so it conservatively dirties every domain.
    ///
    /// Field audit (E395) against `ShellSnapshot`: `displays` and `panels`
    /// dirty `panels`; `windows`, `workspaces`, `applications`, and `system`
    /// dirty their own domains; `session` dirties every domain. No field is
    /// projection-irrelevant, so a new `ShellSnapshot` field must be mapped
    /// here before it can be added.
    pub fn apply_bootstrap(&mut self, snapshot: ShellSnapshot) {
        // E393: an equal repeat bootstrap must not churn the held `Rc` or
        // re-dirty every domain. This path is rare (startup/resync), so the
        // whole-struct compare (early-exiting on the first differing field)
        // costs far less than the repaint an unconditional replace forces.
        if *self.snapshot == snapshot {
            return;
        }
        self.observe_power_alerts(&snapshot.system.power);
        // E394: diff against the held snapshot before replacing it. Displays
        // feed the panels projection (see `DisplaysSnapshotChanged` in `mark_signal`).
        // OR into any pending flags instead of overwriting, so an unchanged
        // domain with an unreconciled dirty flag is never cleared here.
        let old = &self.snapshot;
        let session_changed = snapshot.session != old.session;
        // Same title-only rule as `mark_signal`: a retitle is stored, not projected.
        let windows_changed = snapshot.windows != old.windows
            && !windows_differ_only_in_title(&old.windows, &snapshot.windows);
        self.dirty.windows |= session_changed || windows_changed;
        self.dirty.workspaces |= session_changed || snapshot.workspaces != old.workspaces;
        self.dirty.panels |=
            session_changed || snapshot.panels != old.panels || snapshot.displays != old.displays;
        self.dirty.system |= session_changed || snapshot.system != old.system;
        self.dirty.applications |= session_changed || snapshot.applications != old.applications;
        self.snapshot = Rc::new(snapshot);
    }

    /// Record a delivered `ControlSignal` by applying snapshot payloads
    /// directly. No fetch happens here and legacy revision-only signals
    /// (`WindowsChanged` / `WorkspacesChanged` / `PanelsChanged` /
    /// `SystemChanged`) are ignored for normal refresh; the shell loop
    /// projects from the already-applied snapshot once per turn.
    pub fn mark_signal(&mut self, signal: &ControlSignal) {
        match signal {
            ControlSignal::WindowsSnapshotChanged { windows, .. } => {
                let _s = crate::runtime::shell_span("shell.signal_to_visual.windows").start();
                if *windows != self.snapshot.windows {
                    // Terminals and browsers retitle windows many times a second. Titles are read
                    // from the stored snapshot only when a dock preview opens, so a title-only edit
                    // is stored but dirties nothing: no panel, dock, icon or settings pass runs.
                    let title_only = windows_differ_only_in_title(&self.snapshot.windows, windows);
                    Rc::make_mut(&mut self.snapshot).windows.clone_from(windows);
                    self.dirty.windows |= !title_only;
                }
            }
            ControlSignal::WorkspacesSnapshotChanged { snapshot } => {
                let _s = crate::runtime::shell_span("shell.signal_to_visual.workspaces").start();
                if self.snapshot.workspaces.as_ref() != Some(snapshot) {
                    Rc::make_mut(&mut self.snapshot).workspaces = Some(snapshot.clone());
                    self.dirty.workspaces = true;
                }
            }
            ControlSignal::PanelsSnapshotChanged { snapshot } => {
                if *snapshot != self.snapshot.panels {
                    Rc::make_mut(&mut self.snapshot).panels = snapshot.clone();
                    self.dirty.panels = true;
                }
            }
            ControlSignal::DisplaysSnapshotChanged { snapshot } => {
                // Output shell scale lives only in the display snapshot. Refreshing it here lets
                // resync_panel_geometry see the scale drift; panels are marked dirty so the
                // frame loop runs the panel projection path this turn.
                if *snapshot != self.snapshot.displays {
                    Rc::make_mut(&mut self.snapshot).displays = snapshot.clone();
                    self.dirty.panels = true;
                }
            }
            ControlSignal::SystemSnapshotChanged { snapshot } => {
                let _s = crate::runtime::shell_span("shell.signal_to_visual.system").start();
                self.observe_power_alerts(&snapshot.power);
                if snapshot != self.snapshot.system.as_ref() {
                    Rc::make_mut(&mut self.snapshot).system = Rc::new(snapshot.clone());
                    self.dirty.system = true;
                }
            }
            ControlSignal::SystemChanged { .. } => {}
            // Same path as the `start.toggle` dispatch: one queued ToggleStart control.
            ControlSignal::StartMenuToggleRequested => {
                self.controls.push_back(ShellControl::ToggleStart {
                    output: None,
                    interaction: None,
                });
            }
            // The WM saw a press outside the Start surfaces. Its own control so the apply step can
            // latch the Start opener: a press on the Start button arrives here before its release
            // toggles Start, and that release must not reopen the menu this press just closed.
            ControlSignal::TransientDismissRequested => {
                self.controls.push_back(ShellControl::DismissStartOutside);
            }
            // Same shape as the Start toggle: one queued control per request.
            ControlSignal::ClipboardHistoryRequested => {
                self.controls.push_back(ShellControl::ToggleClipboard {
                    output: None,
                    interaction: None,
                });
            }
            ControlSignal::LauncherToggleRequested => {
                self.controls.push_back(ShellControl::ToggleLauncher {
                    output: None,
                    interaction: None,
                });
            }
            // Latest snapshot wins; the overlay renders it and never decides the switch.
            // An equal repeat of the applied signal changes nothing on screen: the held frame
            // and its previews already stand, so resolution and the frame hand-off are skipped.
            ControlSignal::WindowSwitcherChanged {
                open,
                immediate,
                selected,
                entries,
            } => {
                let unchanged = self
                    .switcher_applied
                    .as_ref()
                    .is_some_and(|applied| applied.matches(*open, *immediate, *selected, entries));
                if !unchanged {
                    self.switcher_applied = Some(crate::switcher::AppliedSwitcher::record(
                        *open, *immediate, *selected, entries,
                    ));
                    let mut entries = entries.clone();
                    let previews = if *open {
                        self.switcher_thumbs.resolve(&mut entries)
                    } else {
                        // Closed switcher snapshots can still carry thumbnail pixels. Do not
                        // resolve or retain them until the overlay is actually open.
                        self.switcher_thumbs = Default::default();
                        for entry in &mut entries {
                            entry.thumb = None;
                        }
                        vec![None; entries.len()]
                    };
                    self.switcher = Some(crate::switcher::SwitcherFrame {
                        open: *open,
                        immediate: *immediate,
                        selected: usize::try_from(*selected).unwrap_or(0),
                        entries,
                        previews,
                    });
                }
            }
            // An external lock (logind, a hotkey, another client) must not leave Start, a context menu or
            // a quick-control popup mapped and interactive over the locked session. The same close
            // transaction as `CloseStart`; it is idempotent when nothing is open.
            ControlSignal::WindowPreview { window_id, entry } => {
                let mut thumb = entry.thumb.clone();
                if let Some(mut preview) = thumb.as_mut().and_then(crate::switcher::take_preview) {
                    // The sender does not number tooltip pictures; the image key needs one.
                    self.tip_preview_serial += 1;
                    preview.generation = u64::MAX - self.tip_preview_serial;
                    self.tip_preview = Some((*window_id, preview));
                }
            }
            ControlSignal::SessionLocked => {
                self.session_locked = true;
                self.controls.push_back(ShellControl::CloseStart);
            }
            // The mirror edge: the panel clock may arm again on the next tick.
            ControlSignal::SessionUnlocked => {
                self.session_locked = false;
            }
            _ => {}
        }
    }

    /// Reconcile already-applied snapshot domains into a change set without
    /// any fetch. Every steady-state domain is supplied by a snapshot signal;
    /// this method only consumes dirty flags and never owns a control client.
    ///
    /// Take semantics (E397 audit, all five domains): each flag is
    /// `mem::take`n exactly once here, so a second reconcile in the same
    /// turn reports no change for it, and the per-kind counter increments
    /// only when that take observed `true`. `ChangedDomains::any` is the
    /// OR of exactly these five taken values, so it is true iff any
    /// domain was taken. Nothing clears `dirty` after this returns, so a
    /// flag re-set by `mark_signal` after the take (a later signal batch)
    /// survives untouched and is taken by the next turn's reconcile; a
    /// flag still pending from before the take is the one consumed here.
    /// Setters only set on an actual payload difference (`mark_signal`,
    /// `apply_bootstrap`), so an equal repeat cannot re-dirty a domain
    /// and leave a sticky flag behind.
    pub fn reconcile_dirty(&mut self) -> ChangedDomains {
        let take = |flag: &mut bool, kind: DomainKind| {
            let set = std::mem::take(flag);
            if set {
                domain_reconcile_counter(kind).increment();
            }
            set
        };
        ChangedDomains {
            windows: take(&mut self.dirty.windows, DomainKind::Windows),
            workspaces: take(&mut self.dirty.workspaces, DomainKind::Workspaces),
            panels: take(&mut self.dirty.panels, DomainKind::Panels),
            system: take(&mut self.dirty.system, DomainKind::System),
            applications: take(&mut self.dirty.applications, DomainKind::Applications),
        }
    }

    /// Compatibility name for callers that only consume applied snapshots.
    pub fn reconcile_applied(&mut self) -> ChangedDomains {
        self.reconcile_dirty()
    }

    /// Always-initialized snapshot: `new` requires a complete
    /// [`ShellSnapshot`] and there is no lazy-initialization path, so this
    /// never reads an uninitialized or partially constructed value.
    /// Writers replace whole fields through `Rc::make_mut` on this same
    /// thread, so a read here never observes a torn field update.
    #[must_use]
    pub fn snapshot(&self) -> &ShellSnapshot {
        &self.snapshot
    }

    /// True while logind reports the session locked (`SessionLocked` until `SessionUnlocked`).
    #[must_use]
    pub fn session_locked(&self) -> bool {
        self.session_locked
    }

    /// Cheap shared handle to the current snapshot (refcount bump, no copy).
    /// Writers use `Rc::make_mut`, so a held handle keeps its original value.
    ///
    /// Clone-cost audit (E392/E393): `mark_signal` compares the incoming payload
    /// against the held field before every `make_mut`, so an unchanged
    /// repeat signal neither clones nor writes. The compare is per-field
    /// (not whole-snapshot), so a changed windows payload never scans the
    /// panels/tasks lists and vice versa; `apply_bootstrap` likewise
    /// returns early on an equal snapshot instead of replacing the `Rc`
    /// and dirtying every domain. The only share sites are
    /// short-lived synchronous locals in the panel and usage projections
    /// (`app/panels.rs`, `app/usage.rs`); no field or async task stores an
    /// `Rc<ShellSnapshot>`, so by the next signal batch the count is back
    /// to one and `make_mut` edits in place with no whole-snapshot clone.
    /// Even if a future caller retains a handle across a batch, `make_mut`
    /// clones once on the first changed field and later fields in that
    /// same batch hit the now-unique `Rc`, bounding any retained-handle
    /// cost to one clone per batch rather than one per field per tick.
    #[must_use]
    pub fn snapshot_rc(&self) -> Rc<ShellSnapshot> {
        Rc::clone(&self.snapshot)
    }

    /// Select the panel output that originated the current taskbar input.
    /// Stale outputs are ignored; callers must resolve global actions separately.
    pub fn select_panel_output(&mut self, output: flamewm_api::OutputId) {
        // Every routed event mirrors its origin here; re-selecting the same output
        // would clone the id into the slot for nothing.
        if self.selected_panel_output.as_ref() == Some(&output) {
            return;
        }
        if self
            .snapshot
            .panels
            .panels
            .iter()
            .any(|panel| panel.output == output)
        {
            self.selected_panel_output = Some(output);
        }
    }

    pub(super) fn selected_output(&self) -> Option<flamewm_api::OutputId> {
        self.shown_panel_output().cloned()
    }
}
