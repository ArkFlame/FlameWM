//! Failure policy for lock-screen steps: keep the lock engaged and retry deferred steps next turn.

/// Runs one lock-screen step that must not end the loop. A failure is logged and reported
/// as `false`; the caller keeps its state and the grabs stay held.
pub(super) fn keep_lock_step(what: &str, step: impl FnOnce() -> Result<(), String>) -> bool {
    match step() {
        Ok(()) => true,
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-lock: {what}, keeping the lock engaged: {error}");
            false
        }
    }
}

/// Reports a teardown error that follows a successful unlock. The result is logged and dropped:
/// the caller must still return success so the supervisor does not relock the session.
pub(super) fn log_after_unlock(what: &str, result: Result<(), String>) {
    if let Err(error) = result {
        flamewm_api::diag_eprintln!("flamewm-lock: unlocked; ignoring {what} failure: {error}");
    }
}

/// Applies a deferred step. Success clears `pending`; a failure is logged and leaves it set
/// so a later turn retries. It never ends the loop or touches the grabs.
pub(super) fn settle(pending: &mut bool, what: &str, apply: impl FnOnce() -> Result<(), String>) {
    match apply() {
        Ok(()) => *pending = false,
        Err(error) => {
            *pending = true;
            flamewm_api::diag_eprintln!("flamewm-lock: {what}, retrying next turn: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teardown_error_after_unlock_is_swallowed() {
        // Returns unit: the caller's `Ok(())` is unconditional, so a teardown error can never fail run().
        log_after_unlock("destroy lock surfaces", Err("boom".to_string()));
        log_after_unlock("destroy lock surfaces", Ok(()));
    }

    #[test]
    fn settle_keeps_pending_until_success() {
        let mut pending = true;
        settle(&mut pending, "test", || Err("busy".to_string()));
        assert!(pending);
        settle(&mut pending, "test", || Ok(()));
        assert!(!pending);
    }
}
