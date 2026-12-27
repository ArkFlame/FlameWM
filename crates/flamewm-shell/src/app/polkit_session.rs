//! Polkit prompt card: opens and closes it with the dialog, routes keys and buttons into the
//! dialog, and hands a submitted password to the answer path. The password leaves the dialog only
//! as a `Submission`, which the answer path wipes after the helper write.

use std::rc::Rc;

use flamewm_integrations_linux::polkit_agent::AuthOutcome;
use flamewm_shell::polkit_answer;
use flamewm_shell::polkit_dialog::DialogModel;
use flamewm_shell::projection;
use flamewm_ui_x11::{SurfaceRuntime, UiBackendError};

use super::ShellLoop;

impl ShellLoop {
    /// Opens the card while a prompt is active, closes it when none is, and projects the prompt.
    pub(crate) fn sync_polkit(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        let shared = Rc::clone(&self.polkit_dialog);
        let mut dialog = shared.borrow_mut();
        let Some(model) = dialog.active() else {
            dialog.mark_shown();
            return self
                .surfaces
                .close_polkit(runtime)
                .map_err(UiBackendError::Renderer);
        };
        self.surfaces
            .open_polkit(runtime)
            .map_err(UiBackendError::Renderer)?;
        let settings = self.settings_cache.as_ref();
        if let Some(settings) = settings {
            let percents = crate::entry::settings_projection::surface_backdrop_percents(settings);
            if let Err(error) = runtime.set_popup_backdrop(self.surfaces.polkit, Some(percents)) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: polkit backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        let drawn = runtime.with_document(self.surfaces.polkit, |document| {
            if let Some(settings) = settings {
                crate::entry::settings_projection::apply_surface_glass(
                    document, settings, "polkit",
                )?;
            }
            projection::project_polkit(document, model)
        });
        // Recorded only once the card holds the prompt: a failed draw must not let input through.
        if drawn.is_ok() {
            dialog.mark_shown();
        }
        drawn
    }

    /// Keyboard text while the card is open: Escape cancels, Enter submits, others edit the field.
    pub(crate) fn route_polkit_text(
        &mut self,
        runtime: &mut SurfaceRuntime,
        input: &str,
    ) -> Result<(), UiBackendError> {
        if !self.polkit_dialog.borrow().shows_active() {
            return self.sync_polkit(runtime);
        }
        match input {
            "\u{1b}" => self.cancel_polkit(runtime),
            "\n" => self.submit_polkit(runtime),
            "\u{8}" => {
                self.edit_polkit(DialogModel::backspace);
                self.sync_polkit(runtime)
            }
            text => {
                self.edit_polkit(|model| {
                    model.input(text);
                });
                self.sync_polkit(runtime)
            }
        }
    }

    /// Card controls. `text` carries the select or input payload. A control aimed at a prompt the
    /// card did not draw is refused: the card resyncs to the active prompt and nothing is applied.
    pub(crate) fn route_polkit_action(
        &mut self,
        runtime: &mut SurfaceRuntime,
        action: &str,
        text: Option<&str>,
    ) -> Result<(), UiBackendError> {
        if !self.polkit_dialog.borrow().shows_active() {
            return self.sync_polkit(runtime);
        }
        match action {
            "polkit.submit" => self.submit_polkit(runtime),
            "polkit.cancel" => self.cancel_polkit(runtime),
            "polkit.identity" => {
                if let Some(index) = text.and_then(|value| value.parse::<usize>().ok()) {
                    self.edit_polkit(|model| {
                        model.select(index);
                    });
                }
                self.sync_polkit(runtime)
            }
            action if action.starts_with("polkit.identity.") => {
                // Identity buttons carry their index in the action name: the UI text is the
                // account label, so it must never be parsed as a number.
                if let Some(index) = action
                    .strip_prefix("polkit.identity.")
                    .and_then(|value| value.parse::<usize>().ok())
                {
                    self.edit_polkit(|model| {
                        model.select(index);
                    });
                }
                self.sync_polkit(runtime)
            }
            "polkit.input" => self.route_polkit_text(runtime, text.unwrap_or_default()),
            _ => Ok(()),
        }
    }

    fn edit_polkit(&self, edit: impl FnOnce(&mut DialogModel)) {
        if let Some(model) = self.polkit_dialog.borrow_mut().active_mut() {
            edit(model);
        }
    }

    /// Cancel: the active prompt's pending call gets `Cancelled`, the next prompt then shows.
    fn cancel_polkit(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), UiBackendError> {
        if let Some(agent) = self.polkit_agent.clone() {
            polkit_answer::cancel_active(&agent, &self.polkit_dialog);
        }
        self.sync_polkit(runtime)
    }

    /// Submit: the helper gets the password. A start failure replies `Failed` at once.
    fn submit_polkit(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), UiBackendError> {
        let (Some(agent), Some(reactor)) = (self.polkit_agent.clone(), self.polkit_reactor.clone())
        else {
            return Ok(());
        };
        let dialog = Rc::clone(&self.polkit_dialog);
        let submission = dialog.borrow_mut().submit();
        if let Some(submission) = submission {
            let cookie = submission.cookie.clone();
            if let Err(error) =
                polkit_answer::start(&reactor, Rc::clone(&agent), Rc::clone(&dialog), submission)
            {
                flamewm_api::diag_eprintln!("flamewm-shell: polkit answer failed: {error}");
                polkit_answer::finish_and_dismiss(&agent, &dialog, &cookie, AuthOutcome::Failed);
            }
        }
        self.sync_polkit(runtime)
    }
}
