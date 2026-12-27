//! Bluetooth pairing card: opens and closes it with the agent's queue, shows the oldest prompt or
//! the display notice, and routes keys and buttons into the card model. Escape rejects a prompt
//! (or dismisses a notice), Enter accepts, and an accepted PIN or passkey goes to the agent through
//! `BluetoothAgent::decide`.

use std::rc::Rc;

use flamewm_integrations_linux::bluetooth_agent::{Decision, PromptKind};
use flamewm_shell::bluetooth_dialog::{button_activation, PairingState, Shown};
use flamewm_shell::projection;
use flamewm_ui_x11::{SurfaceRuntime, UiBackendError};

use super::ShellLoop;

impl ShellLoop {
    /// Opens the card while the agent has a prompt or notice, closes it when none, and projects it.
    pub(crate) fn sync_bluetooth(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        let Some(agent) = self.bluetooth_agent.clone() else {
            return Ok(());
        };
        // The card shows the device's BlueZ name (address until it arrives); see `device_label`.
        let shown = {
            let mut agent = agent.borrow_mut();
            if let Err(error) = agent.expire_due() {
                flamewm_api::diag_eprintln!("flamewm-shell: bluetooth expiry failed: {error}");
            }
            let label =
                |kind: &PromptKind| kind.clone().with_device(agent.device_label(kind.device()));
            let prompt = agent.prompts().next().map(|(id, kind)| Shown::Prompt {
                id,
                kind: label(kind),
            });
            prompt.or_else(|| agent.notice().map(|kind| Shown::Notice(label(kind))))
        };
        let shared = Rc::clone(&self.bluetooth_dialog);
        let mut dialog = shared.borrow_mut();
        let shown = match shown {
            Some(shown) => shown,
            None if matches!(
                dialog.state(),
                PairingState::Requesting | PairingState::ConfirmPasskey(_) | PairingState::EnterPin
            ) =>
            {
                Shown::Cancelled
            }
            None => {
                dialog.follow(None);
                dialog.set_state(PairingState::Idle);
                return self
                    .surfaces
                    .close_bluetooth(runtime)
                    .map_err(UiBackendError::Renderer);
            }
        };
        let state = match &shown {
            Shown::Prompt {
                kind: PromptKind::Confirm { passkey, .. },
                ..
            } => PairingState::ConfirmPasskey(*passkey),
            Shown::Prompt {
                kind: PromptKind::PinCode { .. } | PromptKind::Passkey { .. },
                ..
            } => PairingState::EnterPin,
            Shown::Prompt { .. } => PairingState::Requesting,
            Shown::Notice(_) => PairingState::Idle,
            Shown::Cancelled => PairingState::Cancelled,
            Shown::Failed(reason) => PairingState::Failed(reason.clone()),
        };
        dialog.set_state(state);
        dialog.follow(match &shown {
            Shown::Prompt { id, .. } => Some(*id),
            Shown::Notice(_) | Shown::Cancelled | Shown::Failed(_) => None,
        });
        self.surfaces
            .open_bluetooth(runtime)
            .map_err(UiBackendError::Renderer)?;
        let settings = self.settings_cache.as_ref();
        if let Some(settings) = settings {
            let percents = crate::entry::settings_projection::surface_backdrop_percents(settings);
            if let Err(error) = runtime.set_popup_backdrop(self.surfaces.bluetooth, Some(percents))
            {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: bluetooth backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        runtime.with_document(self.surfaces.bluetooth, |document| {
            if let Some(settings) = settings {
                crate::entry::settings_projection::apply_surface_glass(
                    document,
                    settings,
                    "bluetooth",
                )?;
            }
            projection::project_bluetooth(document, &shown, &dialog)
        })
    }

    /// Keyboard text while the card is open: Escape rejects, Enter accepts, others edit the value.
    pub(crate) fn route_bluetooth_text(
        &mut self,
        runtime: &mut SurfaceRuntime,
        input: &str,
    ) -> Result<(), UiBackendError> {
        let focus = self.bluetooth_dialog.borrow().focus();
        if let Some(action) = button_activation(Some(input), focus) {
            return self.route_bluetooth_action(runtime, action);
        }
        match input {
            "\u{1b}" => self.bluetooth_reject(),
            "\n" => self.bluetooth_accept(),
            "\u{8}" => self.bluetooth_dialog.borrow_mut().backspace(),
            text => self.bluetooth_dialog.borrow_mut().input(text),
        }
        self.sync_bluetooth(runtime)
    }

    /// Card buttons: `bluetooth.accept` or `bluetooth.reject`.
    pub(crate) fn route_bluetooth_action(
        &mut self,
        runtime: &mut SurfaceRuntime,
        action: &str,
    ) -> Result<(), UiBackendError> {
        match action {
            "bluetooth.accept" => self.bluetooth_accept(),
            "bluetooth.reject" => self.bluetooth_reject(),
            "bluetooth.cancel" => self.bluetooth_reject(),
            _ => {}
        }
        self.sync_bluetooth(runtime)
    }

    /// The card's prompt gets `Reject`; with no prompt the notice is dismissed. A queue that moved
    /// on since the card was drawn gets nothing, and the card resyncs to its oldest prompt.
    fn bluetooth_reject(&self) {
        let Some(shared) = self.bluetooth_agent.clone() else {
            return;
        };
        let mut agent = shared.borrow_mut();
        let shown = self.bluetooth_dialog.borrow().shown_prompt();
        let queued = agent.prompts().next().map(|(id, _)| id);
        match (answer_target(shown, queued), queued) {
            (AnswerTarget::Prompt, Some(id)) => report(agent.decide(id, Decision::Reject)),
            (AnswerTarget::Notice, _) => agent.dismiss_notice(),
            _ => {
                self.bluetooth_dialog.borrow_mut().follow(None);
                return;
            }
        }
        if matches!(
            self.bluetooth_dialog.borrow().state(),
            PairingState::Cancelled
        ) {
            self.bluetooth_dialog
                .borrow_mut()
                .set_state(PairingState::Idle);
        }
    }

    /// The card's prompt gets its accept answer, with the typed value when it takes one. An invalid
    /// value keeps the prompt open with its reason. With no prompt the notice is dismissed. A queue
    /// that moved on since the card was drawn gets nothing, and the card resyncs.
    fn bluetooth_accept(&self) {
        let Some(shared) = self.bluetooth_agent.clone() else {
            return;
        };
        let mut agent = shared.borrow_mut();
        let shown = self.bluetooth_dialog.borrow().shown_prompt();
        let prompt = agent.prompts().next().map(|(id, kind)| (id, kind.clone()));
        match (
            answer_target(shown, prompt.as_ref().map(|(id, _)| *id)),
            prompt,
        ) {
            (AnswerTarget::Prompt, Some((id, kind))) => {
                let decision = self.bluetooth_dialog.borrow_mut().accept(&kind);
                if let Some(decision) = decision {
                    report(agent.decide(id, decision));
                    // The user's own answer is not a cancel: go idle so the next sync closes the
                    // card instead of reading the emptied queue as "Pairing was cancelled."
                    self.bluetooth_dialog
                        .borrow_mut()
                        .set_state(PairingState::Idle);
                }
            }
            (AnswerTarget::Notice, _) => {
                agent.dismiss_notice();
                if matches!(
                    self.bluetooth_dialog.borrow().state(),
                    PairingState::Cancelled | PairingState::Failed(_)
                ) {
                    self.bluetooth_dialog
                        .borrow_mut()
                        .set_state(PairingState::Idle);
                }
            }
            _ => self.bluetooth_dialog.borrow_mut().follow(None),
        }
    }
}

/// Where a card answer may go. The answer is applied only when the prompt the card drew is still
/// the oldest one queued; anything else is refused, so an answer never reaches a request the user
/// did not see.
#[derive(Debug, PartialEq, Eq)]
enum AnswerTarget {
    /// The card drew this prompt and it is still the oldest queued.
    Prompt,
    /// The card drew a notice (or nothing) and no prompt is queued.
    Notice,
    /// The queue changed since the card was drawn. Nothing is sent.
    Stale,
}

/// Pure: `shown` is the prompt the card drew, `queued` the oldest prompt in the agent queue now.
fn answer_target(shown: Option<u64>, queued: Option<u64>) -> AnswerTarget {
    match (shown, queued) {
        (Some(shown), Some(queued)) if shown == queued => AnswerTarget::Prompt,
        (None, None) => AnswerTarget::Notice,
        _ => AnswerTarget::Stale,
    }
}

fn report(result: Result<bool, flamewm_api::FlameError>) {
    if let Err(error) = result {
        flamewm_api::diag_eprintln!("flamewm-shell: bluetooth answer failed: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_goes_only_to_the_prompt_the_card_drew() {
        assert_eq!(answer_target(Some(7), Some(7)), AnswerTarget::Prompt);
        // A different device's prompt now heads the queue: the card's answer must not reach it.
        assert_eq!(answer_target(Some(7), Some(8)), AnswerTarget::Stale);
        // The prompt the card drew has left the queue (expired or cancelled).
        assert_eq!(answer_target(Some(7), None), AnswerTarget::Stale);
        // The card drew a notice and a prompt arrived since.
        assert_eq!(answer_target(None, Some(8)), AnswerTarget::Stale);
    }

    #[test]
    fn a_notice_is_answered_only_when_nothing_is_queued() {
        assert_eq!(answer_target(None, None), AnswerTarget::Notice);
    }
}
