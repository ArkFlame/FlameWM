//! Clipboard history popup: Super+Shift+V toggle, list/select/remove/clear over the control bus, the
//! keyboard walk, type-to-search and the row and "Clear all" buttons. The ring and the paste selection
//! live in the compositor; this module only lists them and enqueues the control calls on the
//! nonblocking mutation dispatcher.

use super::*;
use flamewm_shell::focus_keys::list_focus_after;
use flamewm_shell::launcher::parse_typed_key;
use flamewm_shell_core::popup_session::PopupKind;

impl ShellLoop {
    /// Super+Shift+V toggle. A second request while open closes it.
    pub(super) fn toggle_clipboard(
        &mut self,
        runtime: &mut SurfaceRuntime,
        requested: Option<flamewm_api::OutputId>,
        interaction: Option<&flamewm_shell::runtime::InteractionContext>,
    ) -> Result<(), UiBackendError> {
        if self.surfaces.is_clipboard_open() {
            return self.close_clipboard(runtime);
        }
        let Some(target) = self.select_control_target(requested, interaction) else {
            return Ok(());
        };
        // F10: read current context generation; refuse when
        // edge/geometry is inconsistent.
        self.note_popup_generation("clipboard");
        if self.refuse_popup_on_inconsistent_geometry().is_some() {
            return Ok(());
        }
        self.close_transients(runtime)?;
        self.close_quick_control_nonfatal();
        let Ok(transition) = self
            .popup_session
            .open(PopupKind::Clipboard, target.clone())
        else {
            return Ok(());
        };
        // Nonblocking: the history arrives through the mutation result drain and is applied on a
        // later tick, so opening Super+Shift+V never waits on a control bus round trip.
        // Each open starts with an empty search and no pending "Clear all" confirmation.
        self.clipboard.clear_query();
        self.clipboard.disarm_clear();
        let _ = flamewm_shell::control_actions::enqueue_clipboard_list(self.dispatcher.as_ref());
        self.project_clipboard(runtime)?;
        if let Some(settings) = self.settings_cache.as_ref() {
            let percents = crate::entry::settings_projection::surface_backdrop_percents(settings);
            if let Err(error) = runtime.set_popup_backdrop(self.surfaces.clipboard, Some(percents))
            {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: clipboard backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        match self.surfaces.open_clipboard_on(runtime, &target.output) {
            Ok(_) => {
                self.popup_session.commit(&transition);
            }
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-shell: clipboard history open refused: {error}"
            ),
        }
        Ok(())
    }

    /// Hides the clipboard popup and releases its lease. A no-op when it is closed.
    pub(super) fn close_clipboard(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        self.surfaces
            .close_clipboard(runtime)
            .map_err(UiBackendError::Renderer)?;
        self.release_popup_lease(PopupKind::Clipboard);
        Ok(())
    }

    /// Typed keys while the popup is open. Up/Down walk the list (`focus_keys`), Return pastes
    /// the selected entry and closes, Delete removes the selected entry only, Escape closes.
    /// "Clear all" is a separate button (see `click_clipboard_clear`). Returns false when the popup
    /// is closed so the next key route can handle the event.
    pub(crate) fn route_clipboard_key(
        &mut self,
        runtime: &mut SurfaceRuntime,
        payload: &str,
    ) -> Result<bool, UiBackendError> {
        if !self.surfaces.is_clipboard_open() {
            return Ok(false);
        }
        let Some((_, key)) = parse_typed_key(payload) else {
            return Ok(true);
        };
        // Any key other than a second "Clear all" press cancels a pending clear confirmation.
        self.clipboard.disarm_clear();
        match key {
            "Return" | "KP_Enter" => {
                if let Some(id) = self.clipboard.selected_id() {
                    flamewm_shell::control_actions::enqueue_user_action(
                        self.dispatcher.as_ref(),
                        ControlRequest::SelectClipboardHistory { id },
                    );
                    self.close_clipboard(runtime)?;
                }
            }
            "Delete" | "KP_Delete" => {
                if let Some(id) = self.clipboard.selected_id() {
                    self.remove_clipboard_entry(id);
                    self.project_clipboard(runtime)?;
                }
            }
            "Escape" => self.close_clipboard(runtime)?,
            "Page_Up" | "Page_Down" => {
                self.clipboard.page(key == "Page_Down");
                self.project_clipboard(runtime)?;
            }
            _ => {
                if let Some(next) =
                    list_focus_after(payload, self.clipboard.focus(), self.clipboard.count())
                {
                    self.clipboard.select(next);
                    self.project_clipboard(runtime)?;
                }
            }
        }
        Ok(true)
    }

    /// Re-projects the rows, selection and empty state into the clipboard document.
    fn project_clipboard(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), UiBackendError> {
        let list = &self.clipboard;
        let settings = self.settings_cache.as_ref();
        runtime.with_document(self.surfaces.clipboard, |document| {
            if let Some(settings) = settings {
                crate::entry::settings_projection::apply_surface_glass(
                    document,
                    settings,
                    "clipboard-popup",
                )?;
            }
            list.project(document)
        })
    }

    /// Applies clipboard history replies drained from the control mutation queue. A reply that
    /// arrives while the popup is open re-projects and redraws it; one that arrives after it
    /// closed only updates the model, which the next open re-requests anyway.
    pub(super) fn apply_clipboard_outcomes(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        let outcomes = flamewm_shell::control_actions::take_clipboard_list_outcomes();
        if outcomes.is_empty() {
            return Ok(());
        }
        let mut changed = false;
        for outcome in outcomes {
            match outcome {
                Ok(entries) => {
                    self.clipboard.replace(entries);
                    changed = true;
                }
                Err(error) => flamewm_api::diag_eprintln!(
                    "flamewm-shell: clipboard history unavailable: {error}"
                ),
            }
        }
        if changed && self.surfaces.is_clipboard_open() {
            self.project_clipboard(runtime)?;
            runtime.redraw(self.surfaces.clipboard)?;
        }
        Ok(())
    }

    /// Keyboard text while the popup is open. Printable text extends the search and Backspace shortens
    /// it; Escape, Return, Tab and other control text keep their own routes. Returns false when the
    /// popup is closed or the text is one of those keys, so the caller's route handles it.
    pub(crate) fn route_clipboard_text(
        &mut self,
        runtime: &mut SurfaceRuntime,
        input: &str,
    ) -> Result<bool, UiBackendError> {
        if !self.surfaces.is_clipboard_open() {
            return Ok(false);
        }
        match input {
            "\u{8}" => {
                self.clipboard.disarm_clear();
                if self.clipboard.backspace() {
                    self.project_clipboard(runtime)?;
                }
                Ok(true)
            }
            value if value.is_empty() || value.contains(['\u{1b}', '\u{8}', '\n', '\r', '\t']) => {
                Ok(false)
            }
            value => {
                self.clipboard.disarm_clear();
                if self.clipboard.type_text(value) {
                    self.project_clipboard(runtime)?;
                }
                Ok(true)
            }
        }
    }

    /// Removes one listed entry: the control call goes out and the row leaves the list at once. A list
    /// query still in flight is discarded so it cannot put the entry back.
    fn remove_clipboard_entry(&mut self, id: u64) {
        flamewm_shell::control_actions::discard_clipboard_lists();
        flamewm_shell::control_actions::enqueue_user_action(
            self.dispatcher.as_ref(),
            ControlRequest::RemoveClipboardHistory { id },
        );
        self.clipboard.remove(id);
    }

    /// A click on listed row `slot` (a visible row, zero-based): pastes that entry and closes, as Return does.
    pub(crate) fn click_clipboard_row(
        &mut self,
        runtime: &mut SurfaceRuntime,
        slot: usize,
    ) -> Result<(), UiBackendError> {
        if !self.surfaces.is_clipboard_open() {
            return Ok(());
        }
        self.clipboard.disarm_clear();
        let window = self.clipboard.window();
        let index = window.start.saturating_add(slot);
        if index >= window.end {
            return Ok(());
        }
        self.clipboard.select(index);
        if let Some(id) = self.clipboard.selected_id() {
            flamewm_shell::control_actions::enqueue_user_action(
                self.dispatcher.as_ref(),
                ControlRequest::SelectClipboardHistory { id },
            );
            self.close_clipboard(runtime)?;
        }
        Ok(())
    }

    /// A click on "Clear all". The first click arms the confirmation; the second clears the history.
    pub(crate) fn click_clipboard_clear(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        if !self.surfaces.is_clipboard_open() {
            return Ok(());
        }
        if self.clipboard.press_clear() {
            flamewm_shell::control_actions::discard_clipboard_lists();
            flamewm_shell::control_actions::enqueue_user_action(
                self.dispatcher.as_ref(),
                ControlRequest::ClearClipboardHistory,
            );
            self.clipboard.clear_all();
        }
        self.project_clipboard(runtime)
    }
}
