//! Launcher toggle, keyboard and pointer routing, and launch for the top-center
//! Launcher. Filtering and selection live in `flamewm_shell::launcher`; placement
//! and map/grab live in `runtime::launcher_surface`.

use super::*;
use flamewm_shell::launcher::{
    launcher_icon_device_px, launcher_move, parse_typed_key, LauncherMove,
};
use flamewm_shell_core::popup_session::{PopupKind, PopupTransition};
use flamewm_ui_document::UiDocumentAccess;

impl ShellLoop {
    /// Super+Space toggle. A second request while open closes it.
    pub(super) fn toggle_launcher(
        &mut self,
        runtime: &mut SurfaceRuntime,
        requested: Option<flamewm_api::OutputId>,
        interaction: Option<&flamewm_shell::runtime::InteractionContext>,
    ) -> Result<(), UiBackendError> {
        if self.surfaces.is_launcher_open() {
            return self.close_launcher(runtime);
        }
        let Some(target) = self.select_target_on(requested, interaction, true) else {
            return Ok(());
        };
        // F10: read current context generation; refuse when
        // edge/geometry is inconsistent.
        self.note_popup_generation("launcher");
        if self.refuse_popup_on_inconsistent_geometry().is_some() {
            return Ok(());
        }
        // The launcher owns the screen: Start, task menu, media and quick helpers close first.
        self.close_transients(runtime)?;
        self.close_quick_control_nonfatal();
        let Ok(transition) = self.popup_session.open(PopupKind::Launcher, target.clone()) else {
            return Ok(());
        };
        // The lease sequence is this session's generation: the activation guard records
        // it at open so a claim from another session cannot consume it.
        let generation = match &transition {
            PopupTransition::Keep => self
                .popup_session
                .active()
                .map_or(0, |lease| lease.sequence),
            PopupTransition::Open(lease) | PopupTransition::Close(lease) => lease.sequence,
            PopupTransition::Replace { next, .. } => next.sequence,
        };
        self.refresh_launcher_applications();
        self.launcher.open_at(&self.start_model, generation);
        // A press from a previous session never pairs with this open.
        self.launcher_press_generation = None;
        // Projection runs before the measured open so the placed size matches the rows shown.
        self.project_launcher(runtime, Some(&target.output))?;
        match self.surfaces.open_launcher_on(runtime, &target.output) {
            Ok(_) => {
                self.popup_session.commit(&transition);
                self.apply_launcher_backdrop(runtime);
            }
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-shell: launcher open refused: {error}");
            }
        }
        Ok(())
    }

    /// Launcher and Start open: list apps installed since the last read. Gated on XDG application dir
    /// mtimes (KDE kbuildsycoca precedent), so an unchanged set costs stat calls only. The inotify
    /// watch (`flamewm_applications::catalog_watch`) may already have published a newer snapshot;
    /// the revision check below picks that up.
    pub(super) fn refresh_launcher_applications(&mut self) {
        // Catalog discovery runs on a startup worker. Until it lands, the Start snapshot from the
        // session bus already lists the applications, so skip this open instead of parsing every
        // `.desktop` file on the UI thread.
        let Some(catalog) = flamewm_applications::ready_shared_application_catalog() else {
            return;
        };
        // The stat-gated rescan runs on the catalog worker, so the open never stats or waits on a
        // scan. The snapshot it publishes is picked up by the next open through the revision
        // check below. The inotify watch usually queues the same rescan before the open anyway.
        flamewm_applications::refresh_installed_applications_in_background();
        // Read the revision before the snapshot: a publish in between then records an older
        // revision, and the next open rebuilds rather than missing the change.
        let revision = catalog.revision();
        if !flamewm_applications::revision_refetch_needed(
            self.start_model.catalog_revision(),
            revision,
        ) {
            return;
        }
        let applications = flamewm_shell::start::with_settings_entry(catalog.current().all());
        self.start_model.replace_applications(applications);
        self.start_model.set_catalog_revision(revision);
    }

    /// Hides the launcher and releases its popup lease. A no-op when it is closed.
    pub(super) fn close_launcher(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        // The surface forgets it is open before `hide` runs, so a failed hide still leaves no
        // open launcher. Session and lease teardown must run either way: returning early here
        // would keep the Launcher lease active with no surface to close it.
        let hidden = self
            .surfaces
            .close_launcher(runtime)
            .map_err(UiBackendError::Renderer);
        self.end_launcher_session();
        self.release_popup_lease(PopupKind::Launcher);
        hidden
    }

    /// Single owner of Launcher session teardown. A press or queued activation
    /// from the closed session can never pair with the next open: the press
    /// generation is dropped and the activation guard disarmed.
    pub(super) fn end_launcher_session(&mut self) {
        self.launcher_press_generation = None;
        self.launcher.disarm_activation();
    }

    /// Ends the popup lease of `kind` when it is the active one; a no-op otherwise.
    pub(super) fn release_popup_lease(&mut self, kind: PopupKind) {
        if let Some(lease) = self
            .popup_session
            .active()
            .filter(|lease| lease.kind == kind)
            .cloned()
        {
            let transition = self.popup_session.close(lease.sequence);
            self.popup_session.commit(&transition);
        }
    }

    /// Text input while the launcher is open. Returns false when the launcher is closed,
    /// so the Start search path can handle the same event.
    pub(crate) fn route_launcher_text(
        &mut self,
        runtime: &mut SurfaceRuntime,
        input: &str,
    ) -> Result<bool, UiBackendError> {
        if !self.surfaces.is_launcher_open() {
            return Ok(false);
        }
        match input {
            "\u{8}" => {
                if self.launcher.backspace(&self.start_model) {
                    self.project_launcher(runtime, None)?;
                }
            }
            "\n" => self.launch_launcher_slot(runtime, self.launcher.selected())?,
            // An escape sequence or an embedded backspace is key traffic, not text: ignore it whole.
            value if value.contains(['\u{1b}', '\u{8}']) => {}
            value if !value.is_empty() => {
                let clean: String = value.chars().filter(|c| !c.is_control()).collect();
                if !clean.is_empty() && self.launcher.type_text(&self.start_model, &clean) {
                    self.project_launcher(runtime, None)?;
                }
            }
            _ => {}
        }
        Ok(true)
    }

    /// Typed keys while the launcher is open. Enter launches; Up/Down, Ctrl+J/K, Tab/Shift+Tab,
    /// Home/End and PageUp/PageDown move the selection; every other key is consumed without effect.
    pub(crate) fn route_launcher_key(
        &mut self,
        runtime: &mut SurfaceRuntime,
        payload: &str,
    ) -> Result<bool, UiBackendError> {
        if !self.surfaces.is_launcher_open() {
            return Ok(false);
        }
        let Some((modifiers, key)) = parse_typed_key(payload) else {
            return Ok(true);
        };
        if key == "Return" || key == "KP_Enter" {
            self.launch_launcher_slot(runtime, self.launcher.selected())?;
        } else if let Some(movement) = launcher_move(modifiers, key) {
            let before = self.launcher.view_marker();
            match movement {
                LauncherMove::By(delta) => self.launcher.move_by(delta),
                LauncherMove::To(index) => self.launcher.move_to(index),
            }
            // A move inside the visible window rewrites two rows, not all eight.
            let launcher = &self.launcher;
            let narrow = runtime.with_document(self.surfaces.launcher, |document| {
                launcher.project_move(document, before)
            })?;
            if !narrow {
                self.project_launcher(runtime, None)?;
            }
        }
        Ok(true)
    }

    /// Pointer hover over visible row `slot`: updates only its transient hover highlight.
    pub(crate) fn route_launcher_hover(
        &mut self,
        runtime: &mut SurfaceRuntime,
        slot: usize,
    ) -> Result<(), UiBackendError> {
        if !self.surfaces.is_launcher_open() || !self.launcher.hover_slot(slot) {
            return Ok(());
        }
        let launcher = &self.launcher;
        runtime.with_document(self.surfaces.launcher, |document| {
            launcher.project_hover(document)
        })
    }

    /// Pointer left the launcher rows: clear transient hover without clearing keyboard selection.
    pub(crate) fn route_launcher_leave(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        if !self.surfaces.is_launcher_open() || !self.launcher.clear_hover() {
            return Ok(());
        }
        let launcher = &self.launcher;
        runtime.with_document(self.surfaces.launcher, |document| {
            launcher.project_hover(document)
        })
    }

    /// Lease sequence of the active Launcher popup, or `None` when another popup (or
    /// nothing) owns the session. The lease sequence is the Launcher session generation.
    pub(crate) fn active_launcher_lease_sequence(&self) -> Option<u64> {
        self.popup_session
            .active()
            .filter(|lease| lease.kind == PopupKind::Launcher)
            .map(|lease| lease.sequence)
    }

    /// Launches the result at `index` (absolute index in the result list) and closes.
    pub(super) fn launch_launcher_slot(
        &mut self,
        runtime: &mut SurfaceRuntime,
        index: usize,
    ) -> Result<(), UiBackendError> {
        // The activation guard is keyed by the Launcher lease sequence recorded at
        // open, and a close disarms it: a queued row event from a closed session
        // cannot consume the next session's claim. Every caller goes through this
        // open check, not just the key/text routes.
        if !self.surfaces.is_launcher_open() {
            return Ok(());
        }
        let Some(application) = self.launcher.app_at(&self.start_model, index) else {
            return Ok(());
        };
        // The lease sequence is the session generation: a claim only succeeds while the
        // open session that armed it still owns the active Launcher lease.
        let Some(generation) = self.active_launcher_lease_sequence() else {
            return Ok(());
        };
        // One launch per open: a repeated activation (key repeat, Return plus a second route) is a no-op.
        if !self.launcher.claim_activation_at(generation) {
            return Ok(());
        }
        let (id, name) = (application.id.clone(), application.name.clone());
        self.launcher.note_launch(&self.start_model, &id);
        // Launch feedback and the mutation go through the same path as Start.
        flamewm_shell::control_actions::enqueue_start_launch(
            self.dispatcher.as_ref(),
            name,
            ControlRequest::LaunchApplication {
                app: id,
                options: flamewm_api::applications::ApplicationLaunchOptions::default(),
            },
        );
        self.close_launcher(runtime)
    }

    /// Pointer activation of a visible row (`launcher.app.N`, 1-based slot).
    pub(crate) fn click_launcher_row(
        &mut self,
        runtime: &mut SurfaceRuntime,
        slot: usize,
    ) -> Result<(), UiBackendError> {
        let index = self.launcher.window().start.saturating_add(slot);
        self.launch_launcher_slot(runtime, index)
    }

    /// Re-projects the rows, icons, highlight and query line into the launcher document.
    /// `output` is the output the launcher opens on, passed only by the toggle
    /// (which projects before `open_launcher_on` records it on the surfaces);
    /// re-projections while open pass `None` and reuse the size recorded then.
    pub(super) fn project_launcher(
        &mut self,
        runtime: &mut SurfaceRuntime,
        output: Option<&flamewm_api::OutputId>,
    ) -> Result<(), UiBackendError> {
        if let Some(output) = output {
            let scale_percent = self.surfaces.placement_for_output(output).map(|placement| {
                crate::runtime::x_px_scale_percent(placement.output.shell_scale_percent)
            });
            if let Some(scale_percent) = scale_percent {
                let icon_px =
                    launcher_icon_device_px(flamewm_shell::runtime::panel_ui_scale(scale_percent));
                self.launcher.set_icon_device_px(icon_px);
            }
        }
        let icon_px = self.launcher.icon_device_px();
        self.ensure_loader();
        let loader = self.icon_loader.as_mut();
        let launcher = &self.launcher;
        let model = &self.start_model;
        // `surfacePaddingPx` is applied here, before the measured open, so the placed size matches.
        let padding = self
            .settings_cache
            .as_ref()
            .and_then(flamewm_api::settings::surface_padding_override);
        runtime.with_document(self.surfaces.launcher, |document| {
            document.surface_padding("launcher-popup", padding)?;
            launcher.project_at(document, model, loader, icon_px)
        })?;
        // Recorded on open too: the open path measures the popup itself.
        let reshaped = self.launcher.note_fit(padding);
        if output.is_none() && reshaped {
            if let Err(error) = self.surfaces.refit_launcher(runtime) {
                self.launcher.forget_fit();
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: launcher refit failed (nonfatal): {error}"
                );
            }
        }
        Ok(())
    }

    /// Installs the Launcher backdrop percents from settings, as the Start popup does.
    fn apply_launcher_backdrop(&mut self, runtime: &mut SurfaceRuntime) {
        let percents = self
            .settings_cache
            .as_ref()
            .map(crate::entry::settings_projection::surface_backdrop_percents);
        let Some(percents) = percents else {
            return;
        };
        let surface = self.surfaces.launcher;
        if let Err(error) = self.set_popup_backdrop_cached(runtime, surface, percents) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: launcher backdrop failed (nonfatal): {error:?}"
            );
        }
    }
}
