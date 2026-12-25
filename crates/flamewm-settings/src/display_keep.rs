//! "Keep these display settings?" state for display changes made from Settings.
//!
//! The WM owns the authoritative revert deadline (`DisplayCoordinator`, ticked by the WM loop), so a
//! dead Settings process reverts without help from this module. This state only decides what the
//! dialog shows and when Settings must ask for a revert itself. It never persists anything: the
//! caller saves a layout only when `keep` is sent and the WM confirms it.

use flamewm_api::TransactionId;

use super::*;

/// Confirmation window; matches `DISPLAY_CONFIRM_TIMEOUT_MS` in the platform crate.
pub(crate) const KEEP_COUNTDOWN_MS: u64 = 15_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum KeepDialog {
    #[default]
    Hidden,
    /// Visible with a countdown that started when this transaction first appeared.
    Counting {
        transaction: TransactionId,
        started_ms: u64,
    },
    /// Keep or Revert was sent; stay quiet until the snapshot drops the transaction.
    Resolving { transaction: TransactionId },
    /// The dialog could not be shown; the caller must revert this transaction.
    Failed { transaction: TransactionId },
}

impl KeepDialog {
    /// Frame projection of the authoritative pending transaction (`None` once the WM resolved it).
    pub(crate) fn observe(&mut self, pending: Option<TransactionId>, now_ms: u64) {
        *self = match (pending, *self) {
            (None, _) => Self::Hidden,
            // A failed revert waits for `take_failed`; a new transaction must not hide it.
            (Some(_), Self::Failed { transaction }) => Self::Failed { transaction },
            (Some(tx), Self::Resolving { transaction }) if tx == transaction => {
                Self::Resolving { transaction }
            }
            (
                Some(tx),
                Self::Counting {
                    transaction,
                    started_ms,
                },
            ) if tx == transaction => Self::Counting {
                transaction,
                started_ms,
            },
            (Some(transaction), _) => Self::Counting {
                transaction,
                started_ms: now_ms,
            },
        };
    }

    #[must_use]
    pub(crate) fn visible(&self) -> bool {
        matches!(self, Self::Counting { .. })
    }

    /// Whole seconds left, rounded up, saturating at zero. `None` when the dialog is not counting.
    #[must_use]
    pub(crate) fn remaining_secs(&self, now_ms: u64) -> Option<u64> {
        match *self {
            Self::Counting { started_ms, .. } => {
                let elapsed = now_ms.saturating_sub(started_ms);
                Some(KEEP_COUNTDOWN_MS.saturating_sub(elapsed).div_ceil(1_000))
            }
            _ => None,
        }
    }

    /// The user pressed Keep. Returns the transaction to keep, once.
    pub(crate) fn keep(&mut self) -> Option<TransactionId> {
        self.resolve()
    }

    /// The user pressed Revert. Returns the transaction to revert, once.
    pub(crate) fn revert(&mut self) -> Option<TransactionId> {
        self.resolve()
    }

    /// Records that the dialog could not be presented. The caller reverts via `take_failed`.
    pub(crate) fn show_failed(&mut self) {
        if let Some(transaction) = self.transaction() {
            *self = Self::Failed { transaction };
        }
    }

    /// Returns the transaction whose dialog failed, once, and moves to `Resolving`.
    pub(crate) fn take_failed(&mut self) -> Option<TransactionId> {
        match *self {
            Self::Failed { transaction } => {
                *self = Self::Resolving { transaction };
                Some(transaction)
            }
            _ => None,
        }
    }

    fn resolve(&mut self) -> Option<TransactionId> {
        match *self {
            Self::Counting { transaction, .. } => {
                *self = Self::Resolving { transaction };
                Some(transaction)
            }
            _ => None,
        }
    }

    fn transaction(&self) -> Option<TransactionId> {
        match *self {
            Self::Hidden => None,
            Self::Counting { transaction, .. }
            | Self::Resolving { transaction }
            | Self::Failed { transaction } => Some(transaction),
        }
    }
}

impl<T: ControlTransport> SettingsApplication<T> {
    /// Projects the Keep/Revert dialog from the pending transaction. A dialog that cannot be
    /// presented marks its transaction failed, so the next settings poll reverts it.
    pub(crate) fn sync_keep_dialog(
        &self,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let pending = self.client.ui().pending_display_transaction;
        let now = monotonic_now_ms();
        let mut dialog = self.keep_dialog.borrow_mut();
        dialog.observe(pending, now);
        let shown = dialog.visible();
        let note = dialog.remaining_secs(now).map(|secs| {
            format!(
                "Reverts automatically in {secs} seconds unless kept. Revert restores the previous display settings."
            )
        });
        let projected = document
            .visible("display-confirm", shown)
            .and_then(|()| match note {
                Some(text) => document.text("display-confirm-note", text),
                None => Ok(()),
            });
        if let Err(error) = projected {
            dialog.show_failed();
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TX: TransactionId = TransactionId(7);
    const OTHER: TransactionId = TransactionId(8);

    fn counting(started_ms: u64) -> KeepDialog {
        KeepDialog::Counting {
            transaction: TX,
            started_ms,
        }
    }

    #[test]
    fn pending_transaction_shows_full_countdown() {
        let mut dialog = KeepDialog::default();
        dialog.observe(Some(TX), 1_000);
        assert!(dialog.visible());
        assert_eq!(dialog.remaining_secs(1_000), Some(15));
    }

    #[test]
    fn countdown_rounds_up_and_saturates_at_zero() {
        let dialog = counting(0);
        assert_eq!(dialog.remaining_secs(1), Some(15));
        assert_eq!(dialog.remaining_secs(14_000), Some(1));
        assert_eq!(dialog.remaining_secs(14_001), Some(1));
        assert_eq!(dialog.remaining_secs(15_000), Some(0));
        assert_eq!(dialog.remaining_secs(99_000), Some(0));
    }

    #[test]
    fn repeated_frames_do_not_restart_the_countdown() {
        let mut dialog = KeepDialog::default();
        dialog.observe(Some(TX), 0);
        dialog.observe(Some(TX), 5_000);
        assert_eq!(dialog.remaining_secs(5_000), Some(10));
    }

    #[test]
    fn a_new_transaction_restarts_the_countdown() {
        let mut dialog = counting(0);
        dialog.observe(Some(OTHER), 9_000);
        assert_eq!(
            dialog,
            KeepDialog::Counting {
                transaction: OTHER,
                started_ms: 9_000
            }
        );
    }

    #[test]
    fn keep_resolves_once_and_hides_nothing_until_wm_confirms() {
        let mut dialog = counting(0);
        assert_eq!(dialog.keep(), Some(TX));
        assert!(!dialog.visible());
        assert_eq!(dialog.keep(), None);
        assert_eq!(dialog.revert(), None);
        // A frame that still sees the transaction must not re-open the dialog.
        dialog.observe(Some(TX), 20_000);
        assert_eq!(dialog, KeepDialog::Resolving { transaction: TX });
        dialog.observe(None, 20_100);
        assert_eq!(dialog, KeepDialog::Hidden);
    }

    #[test]
    fn revert_resolves_like_keep() {
        let mut dialog = counting(0);
        assert_eq!(dialog.revert(), Some(TX));
        assert_eq!(dialog, KeepDialog::Resolving { transaction: TX });
    }

    #[test]
    fn decisions_without_a_pending_transaction_do_nothing() {
        let mut dialog = KeepDialog::Hidden;
        assert_eq!(dialog.keep(), None);
        assert_eq!(dialog.revert(), None);
        assert_eq!(dialog.remaining_secs(0), None);
    }

    #[test]
    fn expiry_alone_does_not_close_the_dialog_before_the_wm_reports_it() {
        // The WM reverts at its own deadline; Settings only hides once the snapshot clears.
        let dialog = counting(0);
        assert!(dialog.visible());
        assert_eq!(dialog.remaining_secs(16_000), Some(0));
    }

    #[test]
    fn failed_presentation_reverts_exactly_once() {
        let mut dialog = counting(0);
        dialog.show_failed();
        assert_eq!(dialog.take_failed(), Some(TX));
        assert_eq!(dialog.take_failed(), None);
        assert_eq!(dialog, KeepDialog::Resolving { transaction: TX });
    }

    #[test]
    fn failed_presentation_survives_a_new_frame_until_taken() {
        let mut dialog = counting(0);
        dialog.show_failed();
        dialog.observe(Some(TX), 500);
        assert_eq!(dialog, KeepDialog::Failed { transaction: TX });
        dialog.observe(Some(OTHER), 600);
        assert_eq!(dialog.take_failed(), Some(TX));
    }

    #[test]
    fn show_failed_without_a_transaction_is_a_no_op() {
        let mut dialog = KeepDialog::Hidden;
        dialog.show_failed();
        assert_eq!(dialog, KeepDialog::Hidden);
        assert_eq!(dialog.take_failed(), None);
    }

    #[test]
    fn wm_resolution_clears_a_failed_dialog() {
        let mut dialog = counting(0);
        dialog.show_failed();
        dialog.observe(None, 100);
        assert_eq!(dialog, KeepDialog::Hidden);
        assert_eq!(dialog.take_failed(), None);
    }
}
