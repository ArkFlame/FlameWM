//! Lock-loop input handling: screensaver wake, key and pointer submission, and power requests.

use super::*;

impl LockLoop {
    /// Records input for the screensaver. `true` when it woke the screen: the input
    /// of this turn is consumed and must not reach the password or the power row.
    pub(super) fn wake(&mut self, runtime: &mut SurfaceRuntime) -> bool {
        // Real input ends any DPMS retry backoff: the settle step of this same turn tries at once.
        // Reset before the saver check, since input on a visible screen returns early below.
        self.display_retry_last = None;
        let before = self.saver.phase();
        if !self.saver.input() {
            return false;
        }
        self.frame_pacer.set_running(false);
        self.frames = None;
        if before == Phase::RibbonsActive || before == Phase::DisplayOff {
            self.restore_background(runtime);
        }
        if before == Phase::DisplayOff {
            self.display_on_pending = true;
        }
        if before != Phase::Visible {
            // Showing the widgets again; the repaint this turn re-applies their content.
            self.ui_shown_wanted = true;
            self.ui_visibility_dirty = true;
            self.shown = None;
            self.shown_power = None;
        }
        true
    }

    pub(super) fn key(&mut self, key: Key, now: Instant) {
        match key {
            Key::Enter
                if enter_confirms_power(
                    self.power.view().confirm.is_some(),
                    self.state.password().is_empty(),
                ) =>
            {
                self.power_event(PowerEvent::Confirm);
            }
            Key::Function(number) => {
                if let Some(button) = usize::from(number)
                    .checked_sub(1)
                    .and_then(|i| POWER_ORDER.get(i))
                {
                    self.power_event(PowerEvent::Click(*button));
                }
            }
            _ => {
                if key == Key::Escape {
                    self.power_event(PowerEvent::Escape);
                }
                // Typing belongs to the password: an open power strip is dismissed, so the next Enter
                // can only submit. A strip left open would otherwise take the unlock Enter.
                if matches!(key, Key::Char(_)) && self.state.accepts_input(now) {
                    self.power_event(PowerEvent::Cancel);
                }
                if self.state.key(key, now) == Effect::Submit {
                    self.power_event(PowerEvent::Cancel);
                    self.submit();
                }
            }
        }
    }

    /// Feeds one event to the power reducer; a requested action runs on a worker thread.
    pub(super) fn power_event(&mut self, event: PowerEvent) {
        // Only a capability change or a reducer state change moves the power view. Escape on an
        // empty field, a tick with no expiry and a no-op click leave it alone: no revision bump,
        // no projection. The compare is allocation-free; the clone runs only on a real change.
        let capabilities = matches!(event, PowerEvent::Capabilities(_));
        let effect = self.power.handle(event);
        if capabilities || self.power.state() != &self.power_state_seen {
            self.power_state_seen = self.power.state().clone();
            self.power_revision += 1;
        }
        match effect {
            PowerEffect::None => {}
            PowerEffect::Perform(action) => {
                power::perform_on_worker(action, self.power_tx.clone(), self.waker.clone());
            }
            PowerEffect::FetchCapabilities => {
                power::fetch_capabilities_on_worker(self.power_tx.clone(), self.waker.clone());
            }
        }
    }

    pub(super) fn submit(&mut self) {
        // The slot is claimed before the password leaves the field. With every slot taken the typed
        // text stays where it is and nothing new is shown; the same submit works once a worker returns.
        let Some(slot) = pam::WorkerSlot::claim(&self.worker_slots) else {
            return;
        };
        let secret = self.state.begin_authentication(std::time::Instant::now());
        let attempt = self.state.attempt();
        let user = self.username.clone();
        let outcome_tx = self.outcome_tx.clone();
        let waker = self.waker.clone();
        let spawned = thread::Builder::new()
            .name("flamewm-lock-pam".to_string())
            .spawn(move || {
                // Only effective in unwinding builds (tests, debug). The release profile aborts on
                // panic, which ends the locker; the session stays locked (it needs an exit 0 to unlock).
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pam::authenticate(&user, secret.as_str())
                }))
                .unwrap_or(Outcome::Unavailable);
                // The slot goes back before the verdict is sent, so a verdict the loop has applied
                // always finds a free slot.
                drop(slot);
                drop(secret);
                // The receiver lives as long as the loop; a send error means it is gone.
                let _ = outcome_tx.send((attempt, outcome));
                // Apply the result at once instead of on the next idle tick.
                let _ = waker.wake();
            });
        if spawned.is_err() {
            pam::record_failure("pam", "cannot spawn the PAM authentication worker");
            let _ = self.outcome_tx.send((attempt, Outcome::Unavailable));
            let _ = self.waker.wake();
        }
    }
}

/// Keys that still reach the password when a dark panel wakes. Escape and the function keys stay
/// consumed: they drive the cancel path and the power row, which a blind keypress must not hit.
pub(super) fn reaches_password_after_wake(key: Key) -> bool {
    matches!(key, Key::Char(_) | Key::Backspace | Key::Enter)
}

/// Enter confirms an open power strip only while the password field is empty. With text typed, Enter
/// is the unlock, so a destructive confirm must never take it.
#[must_use]
fn enter_confirms_power(confirm_open: bool, password_empty: bool) -> bool {
    confirm_open && password_empty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_confirms_power_only_on_an_empty_field() {
        assert!(enter_confirms_power(true, true));
        assert!(!enter_confirms_power(true, false));
        assert!(!enter_confirms_power(false, true));
        assert!(!enter_confirms_power(false, false));
    }
}
