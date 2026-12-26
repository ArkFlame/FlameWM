//! Runs the managed confirmation window and returns its choice to the Settings owner.

use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use flamewm_api::TransactionId;

use crate::file_chooser::publish_background_completion;

/// Linux monotonic time is shared by the parent and the confirmation process.
pub(crate) fn confirmation_now_ms() -> u64 {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let seconds = u64::try_from(time.tv_sec).unwrap_or(0);
    let nanos = u64::try_from(time.tv_nsec).unwrap_or(0);
    seconds
        .saturating_mul(1_000)
        .saturating_add(nanos / 1_000_000)
}

pub(crate) fn confirmation_deadline() -> u64 {
    confirmation_now_ms().saturating_add(flamewm_api::display::DISPLAY_CONFIRM_TIMEOUT_MS)
}

pub(crate) struct DisplayPrompt {
    pub(crate) transaction: TransactionId,
    // Closing this pipe cancels an obsolete window, including when Settings exits.
    _cancel: ChildStdin,
    result: Receiver<Result<bool, String>>,
}

impl DisplayPrompt {
    pub(crate) fn start(transaction: TransactionId, deadline: u64) -> Result<Self, String> {
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let mut child = Command::new(executable)
            .arg("--display-confirmation")
            .arg(deadline.to_string())
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot open display confirmation: {error}"))?;
        let cancel = child
            .stdin
            .take()
            .ok_or("display confirmation has no cancellation pipe")?;
        let (sender, result) = mpsc::channel();
        thread::Builder::new()
            .name("display-confirmation-wait".into())
            .spawn(move || {
                let outcome = child
                    .wait()
                    .map_err(|error| error.to_string())
                    .and_then(|status| match status.code() {
                        Some(0) => Ok(true),
                        Some(1) => Ok(false),
                        _ => Err(format!("display confirmation window exited with {status}")),
                    });
                publish_background_completion(&sender, outcome);
            })
            .map_err(|error| format!("cannot wait for display confirmation: {error}"))?;
        Ok(Self {
            transaction,
            _cancel: cancel,
            result,
        })
    }

    pub(crate) fn poll(&self) -> Option<Result<bool, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("display confirmation stopped".into())),
        }
    }
}

impl<T: flamewm_settings_core::ControlTransport> crate::SettingsApplication<T> {
    pub(crate) fn show_display_prompt(&mut self, deadline: u64) -> Result<(), String> {
        let Some(transaction) = self.client.ui().pending_display_transaction else {
            return Ok(());
        };
        if self
            .display_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.transaction == transaction)
        {
            return Ok(());
        }
        self.display_prompt = None;
        // Unit tests use a scripted transport and must never open desktop windows.
        if cfg!(test) {
            return Ok(());
        }
        match DisplayPrompt::start(transaction, deadline) {
            Ok(prompt) => {
                self.display_prompt = Some(prompt);
                Ok(())
            }
            Err(error) => {
                self.resolve_display_prompt(transaction, false)?;
                Err(error)
            }
        }
    }

    pub(crate) fn poll_display_prompt(&mut self) -> Result<(), String> {
        let Some(prompt) = self.display_prompt.as_ref() else {
            return Ok(());
        };
        let transaction = prompt.transaction;
        let result = prompt.poll();
        if self.client.ui().pending_display_transaction != Some(transaction) {
            self.display_prompt = None;
            return Ok(());
        }
        let Some(result) = result else {
            return Ok(());
        };
        self.display_prompt = None;
        match result {
            Ok(keep) => self.resolve_display_prompt(transaction, keep),
            Err(error) => {
                self.resolve_display_prompt(transaction, false)?;
                Err(error)
            }
        }
    }

    pub(crate) fn resolve_display_prompt(
        &mut self,
        transaction: TransactionId,
        keep: bool,
    ) -> Result<(), String> {
        use crate::settings_jobs::JobFollow;
        use flamewm_settings_core::SettingsJob;
        let follow = if keep {
            JobFollow::KeepDisplay { persist: true }
        } else {
            JobFollow::DisplayReverted
        };
        self.submit_job(
            SettingsJob::ResolveDisplayConfirmation {
                transaction,
                keep,
                now_ms: crate::monotonic_now_ms(),
            },
            follow,
        )
    }
}
