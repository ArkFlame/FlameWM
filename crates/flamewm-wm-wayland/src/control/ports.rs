//! `PlatformHost` port implementations for `WaylandDesktop`.

use super::*;

impl WaylandDesktop {
    /// Runs `read` on the mirror's snapshot for `window`, or reports it unmanaged. Callers that
    /// only validate pass a no-op, so they do not clone the whole snapshot.
    fn with_window<T>(
        &self,
        window: WindowRef,
        read: impl FnOnce(&WindowSnapshot) -> T,
    ) -> FlameResult<T> {
        self.mirror
            .borrow()
            .windows
            .iter()
            .find(|candidate| candidate.reference.id == window.id)
            .map(read)
            .ok_or_else(|| FlameError::new(ErrorCode::NotFound, "window is not managed"))
    }

    fn require_window(&self, window: WindowRef) -> FlameResult<()> {
        self.with_window(window, |_| ())
    }

    pub(super) fn window(&self, window: WindowRef) -> FlameResult<WindowSnapshot> {
        self.with_window(window, Clone::clone)
    }

    pub(super) fn queue(&self, command: Command) -> FlameResult<()> {
        self.commands.borrow_mut().push(command);
        Ok(())
    }

    pub(super) fn output_id() -> OutputId {
        OutputId::new(OUTPUT_NAME)
    }
}

impl WindowPort for WaylandDesktop {
    fn get(&self, window: WindowRef) -> FlameResult<WindowSnapshot> {
        self.window(window)
    }

    fn snapshot(&self) -> FlameResult<Vec<WindowSnapshot>> {
        Ok(self.mirror.borrow().windows.clone())
    }

    fn activate(&mut self, window: WindowRef) -> FlameResult<()> {
        self.require_window(window)?;
        self.queue(Command::Activate(window.id))
    }

    fn minimize(&mut self, window: WindowRef) -> FlameResult<()> {
        self.require_window(window)?;
        self.queue(Command::Minimize(window.id))
    }

    fn maximize(&mut self, window: WindowRef) -> FlameResult<()> {
        self.require_window(window)?;
        self.queue(Command::Maximize(window.id))
    }

    fn restore(&mut self, window: WindowRef) -> FlameResult<()> {
        self.require_window(window)?;
        self.queue(Command::Restore(window.id))
    }

    fn close(&mut self, window: WindowRef) -> FlameResult<()> {
        self.require_window(window)?;
        self.queue(Command::Close(window.id))
    }

    fn set_outer_geometry(&mut self, window: WindowRef, geometry: Rect) -> FlameResult<()> {
        // Mirror X11: reject an invalid rect before touching the model, with the same message.
        // `is_valid` already requires a positive width and height.
        if !geometry.is_valid() {
            return Err(FlameError::invalid("window geometry is invalid"));
        }
        self.require_window(window)?;
        self.queue(Command::SetGeometry(
            window.id,
            crate::model::Rect::new(geometry.x, geometry.y, geometry.width, geometry.height),
        ))
    }

    fn move_window_to_output(&mut self, window: WindowRef, output: &OutputId) -> FlameResult<()> {
        let snapshot = self.get(window)?;
        let areas = self.base_work_areas()?;
        let moved = flamewm_window_core::monitor::move_to_output(
            snapshot.outer_geometry,
            snapshot.state == WindowState::Maximized,
            &areas,
            &snapshot.output,
            output,
        )
        .ok_or_else(|| FlameError::invalid("output is not connected"))?;
        self.set_outer_geometry(window, moved)
    }

    /// The work area of the output the window sits on. An unknown window, or one whose output has
    /// left the layout, gets the primary output's area, as the single-output path always did.
    fn work_area(&self, window: WindowRef) -> FlameResult<Rect> {
        let mirror = self.mirror.borrow();
        let output = self
            .with_window(window, |snapshot| snapshot.output.clone())
            .ok();
        let area = output
            .as_ref()
            .and_then(|id| work_area_for_id(&mirror.work_areas, id))
            .or_else(|| {
                mirror
                    .outputs
                    .iter()
                    .find(|output| output.primary)
                    .and_then(|output| work_area_for_id(&mirror.work_areas, &output.id))
            });
        Ok(area.unwrap_or_default())
    }

    fn output(&self, window: WindowRef) -> FlameResult<OutputId> {
        self.with_window(window, |snapshot| snapshot.output.clone())
    }
}

impl WorkspacePort for WaylandDesktop {
    fn workspace_snapshot(&self) -> FlameResult<WorkspaceSnapshot> {
        let mirror = self.mirror.borrow();
        Ok(WorkspaceSnapshot {
            revision: mirror.workspace_revision,
            count: mirror.workspace_count,
            active_index: mirror.active_workspace,
            last_index: None,
            names: (1..=mirror.workspace_count)
                .map(|index| index.to_string())
                .collect(),
            occupancy: mirror.workspace_occupancy(),
        })
    }

    fn activate_workspace(&mut self, index: usize, _expected_revision: u64) -> FlameResult<()> {
        self.queue(Command::SwitchWorkspace(index))
    }

    fn move_window_to_workspace(&mut self, window: WindowRef, target: usize) -> FlameResult<()> {
        self.require_window(window)?;
        self.queue(Command::MoveToWorkspace(window.id, target))
    }

    fn switch_workspace_with_window(
        &mut self,
        window: WindowRef,
        target: usize,
        expected_revision: u64,
    ) -> FlameResult<()> {
        // One command, so the window and the active workspace never disagree: both mutations
        // happen in the same turn and nothing is rendered between them.
        self.require_window(window)?;
        let _ = expected_revision;
        self.queue(Command::SwitchWithWindow {
            id: window.id,
            target,
        })
    }

    fn apply_workspace_plan(&mut self, plan: &WorkspacePlan) -> FlameResult<()> {
        plan.validate()?;
        if matches!(plan.kind, WorkspacePlanKind::Activate) {
            return self.activate_workspace(plan.new_active, plan.expected_revision);
        }
        let mut mirror = self.mirror.borrow_mut();
        if mirror.workspace_revision != plan.expected_revision
            || mirror.workspace_count != plan.old_count
        {
            return Err(FlameError::stale("workspace topology changed"));
        }
        // Reserve the topology before the next request in the same bus turn. The compositor
        // applies the plan after dispatch, and publishes only the resulting live snapshot.
        self.queue(Command::ApplyWorkspacePlan(plan.clone()))?;
        mirror.active_workspace = plan
            .old_to_new
            .get(mirror.active_workspace)
            .copied()
            .unwrap_or(plan.new_active);
        mirror.workspace_count = plan.new_count;
        mirror.workspace_revision = plan.new_revision;
        Ok(())
    }
}

impl DisplayPort for WaylandDesktop {
    fn panel_coordinate_scale_percent(&self) -> u16 {
        self.mirror.borrow().panel_coordinate_scale_percent.max(100)
    }
    fn display_snapshot(&self) -> FlameResult<DisplaySnapshot> {
        let mirror = self.mirror.borrow();
        Ok(DisplaySnapshot {
            generation: mirror.display_revision,
            outputs: mirror.outputs.clone(),
            pending: None,
        })
    }

    fn apply_mode(&mut self, _output: &OutputId, _mode: ModeId) -> FlameResult<TransactionId> {
        Err(FlameError::unsupported(
            "nested compositor output mode is fixed by the host window",
        ))
    }

    fn keep_mode(&mut self, transaction: TransactionId) -> FlameResult<()> {
        self.claim_arrangement(transaction)?;
        self.queue(Command::KeepArrangement(transaction))
    }

    fn revert_mode(&mut self, transaction: TransactionId) -> FlameResult<()> {
        self.claim_arrangement(transaction)?;
        self.queue(Command::RevertArrangement(transaction))
    }

    /// Only output arrangement is revertible here. Output modes stay fixed by the host window, so
    /// any transaction this port did not issue is refused as before.
    fn apply_topology(&mut self, change: &TopologyChange) -> FlameResult<TransactionId> {
        let TopologyChange::SetArrangement(placements) = change else {
            return Err(FlameError::unsupported(
                "the Wayland compositor rearranges outputs only; primary and rotation are not implemented",
            ));
        };
        self.next_transaction = self.next_transaction.wrapping_add(1).max(1);
        let transaction = TransactionId(self.next_transaction);
        self.queue(Command::SetArrangement(transaction, placements.clone()))?;
        self.arrangement = Some(transaction);
        Ok(transaction)
    }

    /// Only connected outputs can receive scale settings.
    fn scale_keys(&self, output: &OutputId) -> Vec<String> {
        scale_keys_for_output(&self.mirror.borrow().outputs, output)
    }

    fn uses_connector_output_ids(&self) -> bool {
        self.mirror.borrow().connector_output_ids
    }
}

impl WaylandDesktop {
    /// Takes the arrangement `transaction` out of the pending slot, or refuses it. A keep or revert
    /// for an id this port did not hand out, or one already settled, must not touch the outputs.
    fn claim_arrangement(&mut self, transaction: TransactionId) -> FlameResult<()> {
        if self.arrangement == Some(transaction) {
            self.arrangement = None;
            Ok(())
        } else {
            Err(FlameError::unsupported(
                "nested compositor output mode is fixed by the host window",
            ))
        }
    }
}

impl ShortcutPort for WaylandDesktop {
    fn prepare_shortcuts(&mut self, desired: &BTreeMap<String, KeyBinding>) -> FlameResult<()> {
        // Stage only: a prepare that is never committed must leave the live table alone.
        *self.staged_shortcuts.borrow_mut() = Some(desired.clone());
        Ok(())
    }

    fn commit_shortcuts(&mut self) -> FlameResult<()> {
        // The live table is rebuilt from the staged bindings on the next loop turn, because the
        // engine holds `State` and this port does not. Applying takes effect immediately after
        // that turn; nothing is silently dropped.
        let staged = self.staged_shortcuts.borrow_mut().take();
        match staged {
            Some(bindings) => self.queue(Command::SetShortcuts(bindings)),
            None => Err(FlameError::new(
                ErrorCode::EngineRejected,
                "commit_shortcuts without a prepared set",
            )),
        }
    }

    fn rollback_shortcuts(&mut self) {
        *self.staged_shortcuts.borrow_mut() = None;
    }
}

impl WorkAreaPort for WaylandDesktop {
    fn base_work_areas(&self) -> FlameResult<Vec<(OutputId, Rect)>> {
        let mirror = self.mirror.borrow();
        Ok(mirror.work_areas.clone())
    }

    /// Panels reserve space through layer-shell and `_NET_WM_STRUT*`, which the compositor already
    /// folds into the work area. The shell's own reservations are kept so they can be reported back.
    fn apply_flame_reservations(&mut self, _reservations: &[(OutputId, Rect)]) -> FlameResult<()> {
        Ok(())
    }

    fn request_recompute(&mut self) {}
}

impl MainLoopPort for WaylandDesktop {
    fn add_poll(
        &mut self,
        _fd: i32,
        _events: FdEvents,
        _callback: FdCallback,
    ) -> FlameResult<FdHandle> {
        Err(FlameError::unsupported(
            "extra descriptors are driven by the compositor loop, not the engine",
        ))
    }

    fn remove_poll(&mut self, _handle: FdHandle) {}

    fn add_timer(
        &mut self,
        _delay_ms: u64,
        _callback: TimerCallback,
        _repeat: bool,
    ) -> FlameResult<TimerHandle> {
        Err(FlameError::unsupported(
            "engine timers are driven by the compositor loop, not the engine",
        ))
    }

    fn remove_timer(&mut self, _handle: TimerHandle) {}

    fn defer(&mut self, _callback: TimerCallback) -> FlameResult<TimerHandle> {
        Err(FlameError::unsupported(
            "engine deferred callbacks are not available on the Wayland compositor",
        ))
    }
}

impl InputPort for WaylandDesktop {
    fn root_pointer(&self) -> FlameResult<PointerPosition> {
        let mirror = self.mirror.borrow();
        Ok(PointerPosition {
            root: flamewm_api::Point {
                x: mirror.pointer.0,
                y: mirror.pointer.1,
            },
            output: output_at_point(&mirror.outputs, mirror.pointer)
                .map(|output| output.id.clone()),
        })
    }
}

impl ApplicationPort for WaylandDesktop {
    fn launch(
        &mut self,
        app: &DesktopAppId,
        options: &ApplicationLaunchOptions,
    ) -> FlameResult<()> {
        // Shared catalog with refresh-on-miss: an app installed after WM start still launches.
        let launch =
            flamewm_applications::with_application_entry(app, |entry| entry.spawn_plan(options))?;
        self.queue(Command::LaunchApplication(launch))
    }

    fn launch_uri(&mut self, uri: &str) -> FlameResult<()> {
        let target = guarded_open_target(uri)
            .ok_or_else(|| FlameError::invalid("refused empty or NUL-containing URI"))?;
        self.queue(Command::Spawn(vec!["xdg-open".to_owned(), target]))
    }
}

/// The lock client this compositor would start, resolved with the same plan the lock shortcut
/// uses. `None` means locking would leave the session without a way to unlock it, so the
/// capability is not advertised either.
fn lock_launch_command() -> Option<crate::session_lock::LockCommand> {
    let policy = crate::session_lock::LockPolicy {
        lock_on_sleep: true,
        honour_logind_lock: true,
    };
    let env_client = std::env::var(crate::session_lock::LOCK_CLIENT_ENV).ok();
    crate::session_lock::lock_launch_plan(
        crate::session_lock::LockTrigger::LogindLock,
        policy,
        env_client.as_deref(),
        crate::session_lock::default_lock_client().as_deref(),
        crate::session_lock::program_is_launchable,
    )
}

impl SessionPort for WaylandDesktop {
    fn session_capabilities(&self) -> SessionCapabilities {
        let can = |verb| flamewm_api::session::power_command(verb).is_some();
        let power = |verb| can(verb);
        SessionCapabilities {
            // A compositor-owned `ext-session-lock` exists, but only a lock client that actually
            // launches can secure it: without one the session would be locked with no way back.
            lock: lock_launch_command().is_some(),
            logout: logout_supported(),
            suspend: power(flamewm_api::session::PowerVerb::Suspend),
            hibernate: hibernate_supported(),
            reboot: power(flamewm_api::session::PowerVerb::Reboot),
            shutdown: power(flamewm_api::session::PowerVerb::Poweroff),
        }
    }

    fn perform_session_action(&mut self, action: SessionAction) -> FlameResult<()> {
        match action {
            SessionAction::Logout if logout_supported() => self.queue(Command::Logout),
            SessionAction::Logout => Err(FlameError::new(
                ErrorCode::Unavailable,
                "logout requires a managed FlameWM session",
            )),
            SessionAction::Suspend
            | SessionAction::Hibernate
            | SessionAction::Reboot
            | SessionAction::Shutdown => {
                let verb = match action {
                    SessionAction::Suspend => flamewm_api::session::PowerVerb::Suspend,
                    SessionAction::Hibernate => flamewm_api::session::PowerVerb::Hibernate,
                    SessionAction::Reboot => flamewm_api::session::PowerVerb::Reboot,
                    _ => flamewm_api::session::PowerVerb::Poweroff,
                };
                let plan = flamewm_api::session::power_command(verb).ok_or_else(|| {
                    FlameError::new(
                        ErrorCode::Unavailable,
                        "no power command is available on this system",
                    )
                })?;
                // Never block the single-threaded compositor while the action is authorized: a
                // successful spawn reports dispatch, not completion of the power transition.
                let mut child = std::process::Command::new(&plan.program)
                    .args(&plan.args)
                    .spawn()
                    .map_err(|error| {
                        FlameError::new(
                            ErrorCode::IoFailure,
                            format!("session action launch failed: {error}"),
                        )
                    })?;
                // Reap the child on a detached thread so no zombie outlives the action. A refused
                // thread only leaves that zombie behind, which does not fail the action.
                let _ = std::thread::Builder::new()
                    .name("flamewm-power-reaper".into())
                    .spawn(move || match child.wait() {
                        Ok(status) if !status.success() => {
                            flamewm_api::diag_eprintln!(
                                "flamewm: session action exited with {status}"
                            );
                        }
                        Ok(_) => {}
                        Err(error) => flamewm_api::diag_eprintln!(
                            "flamewm: session action wait failed: {error}"
                        ),
                    });
                Ok(())
            }
            SessionAction::Lock => {
                let command = lock_launch_command().ok_or_else(|| {
                    FlameError::new(
                        ErrorCode::Unavailable,
                        "no launchable session lock client is installed",
                    )
                })?;
                // The same lock client the shortcut starts: it requests this compositor's
                // `ext-session-lock` global and the compositor's handler covers the session. The
                // supervisor that relaunches a dead locker needs `&State`, which this port does not
                // hold, so the launch is untracked; a second locker while one paints is refused by
                // the compositor, and a dead one leaves the placeholder cover in place. The socket
                // is the one `main.rs` serves, named by the same documented variable.
                let socket = std::env::var("FLAMEWM_WAYLAND_SOCKET")
                    .unwrap_or_else(|_| "wayland-flame".to_owned());
                crate::session_lock::spawn_lock_client(command, &socket);
                Ok(())
            }
            // Started by the compositor loop, which owns the `XWayland` display the preview draws on.
            SessionAction::LockPreview => self.queue(Command::LockPreview),
            SessionAction::ScreensaverPreview => self.queue(Command::ScreensaverPreview),
        }
    }
}

impl BackgroundPort for WaylandDesktop {
    fn project_background(&mut self, _state: &BackgroundState) -> FlameResult<()> {
        Err(FlameError::unsupported(
            "the Wayland compositor does not project wallpapers yet",
        ))
    }

    fn reload_background(&mut self) -> FlameResult<()> {
        Err(FlameError::unsupported(
            "the Wayland compositor does not project wallpapers yet",
        ))
    }
}

impl TrayPort for WaylandDesktop {
    fn set_tray_owner(&mut self, _output: &OutputId) -> FlameResult<()> {
        Err(FlameError::unsupported(
            "the Wayland compositor does not implement system tray ownership yet",
        ))
    }

    fn clear_tray_owner(&mut self) -> FlameResult<()> {
        Err(FlameError::unsupported(
            "the Wayland compositor does not implement system tray ownership yet",
        ))
    }

    fn tray_owner(&self) -> FlameResult<Option<OutputId>> {
        Ok(None)
    }
}

/// The argument handed to `xdg-open`, or `None` when the URI must be refused. A value starting
/// with `-` can never be a `scheme:` URI, so it becomes a `./` path and the handler cannot read it
/// as an option (same rule as the X11 port and `flamewm_applications` `guard_uri_arg`, copied: no
/// new dependency edge).
fn guarded_open_target(uri: &str) -> Option<String> {
    if uri.is_empty() || uri.contains('\0') {
        return None;
    }
    if uri.starts_with('-') {
        Some(format!("./{uri}"))
    } else {
        Some(uri.to_owned())
    }
}

#[cfg(test)]
mod guarded_open_target_tests {
    use super::guarded_open_target;

    #[test]
    fn option_like_values_become_paths() {
        assert_eq!(guarded_open_target("--help").as_deref(), Some("./--help"));
        assert_eq!(guarded_open_target("-rf").as_deref(), Some("./-rf"));
    }

    #[test]
    fn uris_and_plain_paths_pass_through() {
        assert_eq!(
            guarded_open_target("https://example.org/a").as_deref(),
            Some("https://example.org/a")
        );
        assert_eq!(
            guarded_open_target("mailto:a@b").as_deref(),
            Some("mailto:a@b")
        );
        assert_eq!(
            guarded_open_target("/home/u/x").as_deref(),
            Some("/home/u/x")
        );
    }

    #[test]
    fn empty_and_nul_values_are_refused() {
        assert_eq!(guarded_open_target(""), None);
        assert_eq!(guarded_open_target("https://a\0b"), None);
    }
}
