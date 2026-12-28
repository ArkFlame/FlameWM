//! IPC and bus integration: control signals, job-view provider, status and network secret routing.

use super::*;

impl ShellLoop {
    /// J07: start the helper asynchronously after panel show. Spawn failure
    /// is nonfatal: the shell keeps running with in-process media only.
    pub(crate) fn start_helper_after_panel(&mut self) {
        if let Err(error) = self.quick_control.start_after_panel() {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: quick-control helper spawn failed (nonfatal): {error}"
            );
        }
    }

    pub(crate) fn start_job_view_provider(&mut self) -> Option<flamewm_dbus_reactor::BusWatch> {
        use flamewm_integrations_linux::job_view::KioJobViewProvider;
        let mut provider = match KioJobViewProvider::connect() {
            Ok(provider) => provider,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-shell: KIO job progress unavailable: {error}");
                return None;
            }
        };
        match provider.start() {
            Ok(true) => {
                let watch = provider.watch();
                self.job_view_provider = Some(provider);
                Some(watch)
            }
            Ok(false) => {
                // Keep the provider and its NameOwnerChanged watch: job_view retries takeover
                // when the current owner leaves, so a stale desktop is displaced on a FlameWM
                // session instead of leaving taskbar progress permanently empty.
                let watch = provider.watch();
                self.job_view_provider = Some(provider);
                Some(watch)
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: KIO job progress start failed: {error}"
                );
                None
            }
        }
    }

    /// Live descriptor state of the KIO job-view bus; `None` once the provider is gone.
    pub(crate) fn job_view_bus_state(&self) -> Option<flamewm_reactor::BusFdState> {
        self.job_view_provider
            .as_ref()
            .map(|provider| provider.watch().into())
    }

    pub(crate) fn job_view_ready(&mut self) {
        let Some(provider) = self.job_view_provider.as_mut() else {
            return;
        };
        if let Err(error) = provider.on_ready() {
            crate::log_limit::emit(
                "KIO job progress event failed",
                format_args!("flamewm-shell: KIO job progress event failed: {error}"),
            );
            self.job_view_provider = None;
            self.task_progress.clear();
            self.task_progress_pending = true;
            return;
        }
        if provider.take_changed() {
            self.refresh_task_progress();
        }
    }

    /// Unity `LauncherEntry` source. Same reactor-owned bus pump model as the KIO provider.
    pub(crate) fn start_launcher_entry_provider(
        &mut self,
    ) -> Option<flamewm_dbus_reactor::BusWatch> {
        use flamewm_integrations_linux::launcher_entry::LauncherEntryProvider;
        let mut provider = match LauncherEntryProvider::connect() {
            Ok(provider) => provider,
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: launcher progress unavailable: {error}"
                );
                return None;
            }
        };
        if let Err(error) = provider.start() {
            flamewm_api::diag_eprintln!("flamewm-shell: launcher progress start failed: {error}");
            return None;
        }
        let watch = provider.watch();
        self.launcher_entry_provider = Some(provider);
        Some(watch)
    }

    /// Live descriptor state of the Unity launcher bus; `None` once the provider is gone.
    pub(crate) fn launcher_entry_bus_state(&self) -> Option<flamewm_reactor::BusFdState> {
        self.launcher_entry_provider
            .as_ref()
            .map(|provider| provider.watch().into())
    }

    pub(crate) fn launcher_entry_ready(&mut self) {
        let Some(provider) = self.launcher_entry_provider.as_mut() else {
            return;
        };
        if let Err(error) = provider.on_ready() {
            crate::log_limit::emit(
                "launcher progress event failed",
                format_args!("flamewm-shell: launcher progress event failed: {error}"),
            );
            self.launcher_entry_provider = None;
            self.refresh_task_progress();
            return;
        }
        if provider.take_changed() {
            self.refresh_task_progress();
        }
    }

    /// Recomputes the mapped progress list from every source. A repaint is requested only when the
    /// mapped list differs, and the gate decides whether it may run now.
    pub(super) fn refresh_task_progress(&mut self) {
        let snapshot = self.shell.snapshot();
        let mut next = self
            .job_view_provider
            .as_ref()
            .map(|provider| provider.task_progress(&snapshot.panels))
            .unwrap_or_default();
        if let Some(provider) = self.launcher_entry_provider.as_ref() {
            for entry in provider.task_progress(&snapshot.panels, &snapshot.applications) {
                if !next.iter().any(|known| known.task_id == entry.task_id) {
                    next.push(entry);
                }
            }
        }
        if next != self.task_progress {
            self.task_progress = next;
            self.task_progress_pending = true;
        }
    }

    /// Consumes a pending progress repaint. Changes that arrive before the next repaint merge into
    /// that one repaint through the pending flag, so no timer holds a change back.
    pub(super) fn take_task_progress_due(&mut self) -> bool {
        std::mem::take(&mut self.task_progress_pending)
    }

    /// Late bus attach after a degraded start: panels and start get the bootstrap, then settings.
    pub(crate) fn apply_bus_bootstrap(
        &mut self,
        snapshot: ShellSnapshot,
        settings: Option<flamewm_api::settings::SettingsSnapshot>,
    ) {
        self.start_model = flamewm_shell::start::state(snapshot.applications.clone());
        self.start_model
            .set_favorites(flamewm_shell::settings_projection::start_favorites(
                settings.as_ref(),
            ));
        self.shell.apply_bootstrap(snapshot);
        if let Some(settings) = settings {
            self.apply_settings_snapshot(&settings);
        }
    }

    /// Applies a refetched bootstrap (see `control_actions::request_shell_refresh`). Only domains
    /// whose content changed are dirtied, so a refetch that finds nothing new costs no repaint.
    /// Start-menu state is left alone: rebuilding it would reset an open menu's query and view.
    pub(crate) fn apply_shell_refresh(&mut self, snapshot: ShellSnapshot) {
        self.shell.apply_bootstrap(snapshot);
    }

    /// Requests a bootstrap refetch; coalesces onto one in flight. Also called when the control
    /// service gains `BUS_NAME` (startup's signal source), since it needs the state it missed while
    /// the name was unowned.
    pub(crate) fn request_shell_refresh(&self) {
        flamewm_shell::control_actions::request_shell_refresh(self.dispatcher.as_ref());
    }

    /// Logs a pager click that produces no control request. An empty cache is a state gap, so it
    /// also triggers a refetch; an empty cell is the user's choice and only gets the log line.
    pub(crate) fn note_ignored_workspace_click(&self, action: &str) {
        if self.shell.snapshot().workspaces.is_some() {
            crate::log_limit::emit(
                "workspace click ignored",
                format_args!(
                    "flamewm-shell: workspace click {action} ignored: no workspace in that cell"
                ),
            );
        } else {
            crate::log_limit::emit(
                "workspace click ignored",
                format_args!(
                    "flamewm-shell: workspace click {action} ignored: cache empty, refetching"
                ),
            );
            self.request_shell_refresh();
        }
    }

    pub(crate) fn note_signal(&mut self, signal: &flamewm_control_wire::ControlSignal) {
        if let flamewm_control_wire::ControlSignal::SettingsSnapshotChanged { snapshot } = signal {
            self.apply_settings_snapshot(snapshot);
        }
        // A lock edge changes whether the panel clock may run. Reuse the game-mode rearm:
        // an invalidated settings key makes the next tick re-arm the clock once and
        // repaint it, so locking drops the seconds-mode deadline and unlocking restores
        // it with the current time instead of waiting for the next boundary.
        if matches!(
            signal,
            flamewm_control_wire::ControlSignal::SessionLocked
                | flamewm_control_wire::ControlSignal::SessionUnlocked
        ) {
            self.clock_settings_key = None;
        }
        // `CloseStart` (queued by the same signal) leaves quick-control popups mapped by design, so a
        // lock closes them here: no flyout may stay interactive over the locked session.
        if matches!(signal, flamewm_control_wire::ControlSignal::SessionLocked) {
            self.close_quick_control_nonfatal();
        }
        self.shell.mark_signal(signal);
    }

    /// J07 nonblocking submit: enqueue onto the mutation queue and return
    /// immediately. Full/closed queue is a nonfatal diagnostic.
    pub(crate) fn submit(&self, request: ControlRequest) {
        // Any settings write re-arms the one-shot duplicate reprojection, so a
        // rejected write's echo reprojects even at an unchanged cached value.
        if matches!(request, ControlRequest::ApplySettings(_)) {
            self.settings_duplicate_reprojected.set(false);
        }
        flamewm_shell::control_actions::enqueue_user_action(self.dispatcher.as_ref(), request);
    }

    pub(crate) fn network_secret_request(&self, submit: bool) -> Option<ControlRequest> {
        let snapshot = self.shell.snapshot();
        let secret = snapshot.system.network.pending_secret.as_ref()?;
        let action = if submit {
            flamewm_api::system::SystemAction::SubmitNetworkSecret {
                request_id: secret.request_id,
                generation: snapshot.system.network.generation,
                secret: self.network_secret.as_str().to_owned(),
            }
        } else {
            flamewm_api::system::SystemAction::CancelNetworkSecret {
                request_id: secret.request_id,
                generation: snapshot.system.network.generation,
            }
        };
        Some(ControlRequest::SystemAction {
            action,
            expected_revision: snapshot.system.revision,
        })
    }

    pub(crate) fn project_network_secret(
        &self,
        _runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        // J07: the secret editor lives in the helper process; the parent
        // keeps the masked-length-free no-op so keyboard paths stay total.
        Ok(())
    }

    pub(crate) fn clear_network_secret(
        &mut self,
        _runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        self.network_secret.clear();
        Ok(())
    }

    pub(crate) fn project_status_content(
        &mut self,
        runtime: &mut SurfaceRuntime,
        name: &str,
    ) -> Result<(), UiBackendError> {
        // Project-first: the measured open reads intrinsic size from the
        // already-projected document, so content must land before measure.
        // Only media and usage project in-process; helper kinds are unreachable
        // here (routed to the supervisor before this call).
        if name == "usage" {
            return self.project_usage_card(runtime, false);
        }
        let snapshot = self.shell.snapshot();
        if name == "media" {
            runtime.with_document(self.surfaces.media, |document| {
                projection::project_media(document, snapshot)
            })?;
        }
        Ok(())
    }
}
