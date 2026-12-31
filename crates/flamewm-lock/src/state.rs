//! Key-event reducer for the lock screen. Pure: no X, PAM, or global state. Every clock value
//! arrives as an argument, so the tests and the event loop drive it the same way.
use std::time::{Duration, Instant};

use crate::backoff::delay_after_failures;
use crate::pam::Outcome;
use crate::secret::PasswordBuffer;

/// Keys the lock screen reacts to; everything else is dropped by the X layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Backspace,
    /// Clears the typed password while input is accepted. During an attempt it does nothing until
    /// the attempt is [`Status::StillChecking`]; then it cancels the attempt, and no failure is
    /// counted. The lock drops that attempt's late verdict. `FlameGreet` drops a late wrong-password
    /// refusal but still exits 0 on a late success, because greetd has already started that session.
    Escape,
    Enter,
    /// F1..F4: keyboard access to the power row (1 = Sleep .. 4 = Other).
    Function(u8),
}

/// How long an attempt may run before the status says it is still checking and Escape cancels it.
pub const AUTH_STILL_CHECKING: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Authenticating,
    /// An attempt has run past [`AUTH_STILL_CHECKING`]. Escape cancels it; other input stays blocked.
    StillChecking,
    Failed,
    Unavailable,
    /// The password was right but the account needs a new one. Stays locked and is not counted
    /// as a failed attempt.
    Expired,
}

impl Status {
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::Idle => "",
            Self::Authenticating => "Authenticating\u{2026}",
            Self::StillChecking => "Still checking\u{2026} Esc to cancel",
            Self::Failed => "Authentication failed",
            Self::Unavailable => "Authentication unavailable",
            Self::Expired => "Password expired: change it at a console",
        }
    }
}

/// What the caller must do after a key was applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    /// The typed text or the status changed; repaint the lock.
    Edited,
    /// Enter on a non-empty buffer: call [`LockState::begin_authentication`].
    Submit,
}

#[derive(Default)]
pub struct LockState {
    password: PasswordBuffer,
    status: Status,
    failures: u32,
    locked_until: Option<Instant>,
    /// Id of the latest attempt. A verdict tagged with any other id is stale.
    attempt: u64,
    /// When the latest attempt began. `None` once it has ended or been cancelled.
    attempt_started: Option<Instant>,
}

impl LockState {
    #[must_use]
    pub fn password(&self) -> &PasswordBuffer {
        &self.password
    }

    #[must_use]
    pub fn status(&self) -> Status {
        self.status
    }

    /// Id of the latest attempt, used to tag its worker's verdict.
    #[must_use]
    pub fn attempt(&self) -> u64 {
        self.attempt
    }

    /// True while `attempt` is the running attempt. A cancelled or finished attempt is not current,
    /// so its verdict must be dropped.
    #[must_use]
    pub fn attempt_is_current(&self, attempt: u64) -> bool {
        attempt == self.attempt && self.attempt_started.is_some()
    }

    /// When the running attempt turns into [`Status::StillChecking`], if it has not yet.
    #[must_use]
    pub fn still_checking_deadline(&self) -> Option<Instant> {
        match (self.status, self.attempt_started) {
            (Status::Authenticating, Some(started)) => Some(started + AUTH_STILL_CHECKING),
            _ => None,
        }
    }

    /// True once the running attempt has reached its threshold but [`Self::tick`] has not applied it
    /// yet. The event loop uses it to run a full turn, so Escape can cancel a hung attempt.
    #[must_use]
    pub fn still_checking_due(&self, now: Instant) -> bool {
        self.still_checking_deadline()
            .is_some_and(|deadline| now >= deadline)
    }

    /// Moves the clock-driven status forward: an attempt that has run past the threshold becomes
    /// [`Status::StillChecking`]. Returns `true` when the status changed, so the caller repaints.
    pub fn tick(&mut self, now: Instant) -> bool {
        match self.still_checking_deadline() {
            Some(deadline) if now >= deadline => {
                self.status = Status::StillChecking;
                true
            }
            _ => false,
        }
    }

    /// Input is ignored while an attempt runs and during a backoff delay.
    #[must_use]
    pub fn accepts_input(&self, now: Instant) -> bool {
        !matches!(self.status, Status::Authenticating | Status::StillChecking)
            && self.locked_until.is_none_or(|until| now >= until)
    }

    pub fn key(&mut self, key: Key, now: Instant) -> Effect {
        if self.status == Status::StillChecking && key == Key::Escape {
            self.cancel_authentication();
            return Effect::Edited;
        }
        if !self.accepts_input(now) {
            return Effect::None;
        }
        match key {
            Key::Char(character) => {
                let before = self.password.len();
                self.password.push(character);
                edited_if(self.password.len() != before)
            }
            Key::Backspace => {
                let had_text = !self.password.is_empty();
                self.password.backspace();
                edited_if(had_text)
            }
            Key::Escape => {
                let had_text = !self.password.is_empty();
                self.password.clear();
                edited_if(had_text)
            }
            Key::Enter if self.password.is_empty() => Effect::None,
            Key::Enter => Effect::Submit,
            Key::Function(_) => Effect::None,
        }
    }

    /// Moves the typed secret out for the PAM worker and starts an attempt at `now`. The buffer is
    /// empty afterwards.
    pub fn begin_authentication(&mut self, now: Instant) -> PasswordBuffer {
        self.status = Status::Authenticating;
        self.attempt = self.attempt.wrapping_add(1);
        self.attempt_started = Some(now);
        std::mem::take(&mut self.password)
    }

    /// Abandons the running attempt without a verdict. Its late verdict, if any, is stale and is
    /// dropped by the caller. No failure is counted and the lock stays on: the only unlock path is
    /// [`Self::finish`] with [`Outcome::Unlocked`].
    pub fn cancel_authentication(&mut self) {
        self.attempt = self.attempt.wrapping_add(1);
        self.attempt_started = None;
        self.status = Status::Idle;
    }

    /// Applies a PAM outcome. Returns `true` only for [`Outcome::Unlocked`], the single path that
    /// may release the lock. Callers drop a verdict first when [`Self::attempt_is_current`] is false.
    pub fn finish(&mut self, outcome: Outcome, now: Instant) -> bool {
        self.attempt_started = None;
        match outcome {
            Outcome::Unlocked => true,
            Outcome::Denied => {
                self.failures = self.failures.saturating_add(1);
                let delay = delay_after_failures(self.failures);
                self.locked_until = (!delay.is_zero()).then(|| now + delay);
                self.status = Status::Failed;
                false
            }
            Outcome::PasswordExpired => {
                // The password was accepted, so this is not a wrong guess: no counter, no delay.
                self.status = Status::Expired;
                false
            }
            Outcome::Unavailable => {
                self.status = Status::Unavailable;
                // A backend that keeps answering with a non-auth error (PAM_MAXTRIES, a flaky
                // module) must not be retryable at keystroke speed, so it walks the same
                // capped schedule as `Denied`; the first few attempts stay free.
                self.failures = self.failures.saturating_add(1);
                let delay = delay_after_failures(self.failures);
                self.locked_until = (!delay.is_zero()).then(|| now + delay);
                false
            }
        }
    }

    /// Charges a verdict whose attempt was cancelled or superseded. A wrong guess still counts
    /// toward the backoff, so cancelling cannot be used to skip the delay. The verdict never changes
    /// the status of the running attempt and never releases the lock.
    pub fn finish_abandoned(&mut self, outcome: Outcome, now: Instant) {
        if matches!(outcome, Outcome::Denied | Outcome::Unavailable) {
            self.failures = self.failures.saturating_add(1);
            let delay = delay_after_failures(self.failures);
            self.locked_until = (!delay.is_zero()).then(|| now + delay);
        }
    }
}

fn edited_if(changed: bool) -> Effect {
    if changed {
        Effect::Edited
    } else {
        Effect::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_text(state: &mut LockState, text: &str, now: Instant) {
        for character in text.chars() {
            state.key(Key::Char(character), now);
        }
    }

    #[test]
    fn typing_appends_and_backspace_pops() {
        let now = Instant::now();
        let mut state = LockState::default();
        assert_eq!(state.key(Key::Char('a'), now), Effect::Edited);
        assert_eq!(state.key(Key::Char('\n'), now), Effect::None);
        type_text(&mut state, "bc", now);
        assert_eq!(state.password().len(), 3);
        assert_eq!(state.key(Key::Backspace, now), Effect::Edited);
        assert_eq!(state.password().as_str(), "ab");
        state.key(Key::Backspace, now);
        state.key(Key::Backspace, now);
        assert_eq!(state.key(Key::Backspace, now), Effect::None);
    }

    #[test]
    fn escape_clears_and_enter_needs_text() {
        let now = Instant::now();
        let mut state = LockState::default();
        assert_eq!(state.key(Key::Enter, now), Effect::None);
        type_text(&mut state, "secret", now);
        assert_eq!(state.key(Key::Escape, now), Effect::Edited);
        assert_eq!(state.password().len(), 0);
        assert_eq!(state.key(Key::Escape, now), Effect::None);
        type_text(&mut state, "x", now);
        assert_eq!(state.key(Key::Enter, now), Effect::Submit);
    }

    #[test]
    fn submit_moves_secret_out_and_blocks_input_while_authenticating() {
        let now = Instant::now();
        let mut state = LockState::default();
        type_text(&mut state, "pw", now);
        let secret = state.begin_authentication(now);
        assert_eq!(secret.as_str(), "pw");
        assert_eq!(state.password().len(), 0);
        assert_eq!(state.status(), Status::Authenticating);
        assert_eq!(state.key(Key::Char('z'), now), Effect::None);
        assert!(!state.accepts_input(now));
    }

    #[test]
    fn denial_backoff_ignores_input_until_delay_passes() {
        let now = Instant::now();
        let mut state = LockState::default();
        for _ in 0..2 {
            type_text(&mut state, "x", now);
            state.begin_authentication(now);
            assert!(!state.finish(Outcome::Denied, now));
        }
        // Third failure: 1 s backoff, input dropped.
        type_text(&mut state, "x", now);
        state.begin_authentication(now);
        assert!(!state.finish(Outcome::Denied, now));
        assert_eq!(state.status(), Status::Failed);
        assert_eq!(state.key(Key::Char('a'), now), Effect::None);
        let later = now + Duration::from_millis(1100);
        assert_eq!(state.key(Key::Char('a'), later), Effect::Edited);
        assert_eq!(state.password().as_str(), "a");
    }

    #[test]
    fn first_unavailable_sets_status_without_delay() {
        let now = Instant::now();
        let mut state = LockState::default();
        type_text(&mut state, "x", now);
        state.begin_authentication(now);
        assert!(!state.finish(Outcome::Unavailable, now));
        assert_eq!(state.status().text(), "Authentication unavailable");
        assert!(state.accepts_input(now));
    }

    #[test]
    fn repeated_unavailable_outcomes_back_off_like_denials() {
        let now = Instant::now();
        let mut state = LockState::default();
        for _ in 0..5 {
            type_text(&mut state, "x", now);
            state.begin_authentication(now);
            assert!(!state.finish(Outcome::Unavailable, now));
        }
        assert!(
            !state.accepts_input(now),
            "the fifth unavailable answer must wait"
        );
    }

    #[test]
    fn abandoned_wrong_guesses_still_charge_the_backoff() {
        let now = Instant::now();
        let mut state = LockState::default();
        for _ in 0..3 {
            state.begin_authentication(now);
            state.cancel_authentication();
            state.finish_abandoned(Outcome::Denied, now);
        }
        // The fourth failure, on the live attempt, is the first one that waits: 2 s.
        state.begin_authentication(now);
        assert!(!state.finish(Outcome::Denied, now));
        assert!(!state.accepts_input(now + Duration::from_secs(1)));
        assert!(state.accepts_input(now + Duration::from_secs(2)));
    }

    #[test]
    fn abandoned_verdicts_never_unlock_or_change_status() {
        let now = Instant::now();
        let mut state = LockState::default();
        state.begin_authentication(now);
        state.finish_abandoned(Outcome::Unlocked, now);
        state.finish_abandoned(Outcome::PasswordExpired, now);
        assert_eq!(state.status(), Status::Authenticating);
        assert!(!state.accepts_input(now));
    }

    #[test]
    fn only_an_unlocked_outcome_releases_the_lock() {
        let now = Instant::now();
        let mut state = LockState::default();
        for outcome in [
            Outcome::Denied,
            Outcome::Unavailable,
            Outcome::PasswordExpired,
        ] {
            assert!(!state.finish(outcome, now));
        }
        assert!(state.finish(Outcome::Unlocked, now));
    }

    #[test]
    fn expired_password_stays_locked_without_counting_a_failure() {
        let now = Instant::now();
        let mut state = LockState::default();
        type_text(&mut state, "x", now);
        state.begin_authentication(now);
        assert!(!state.finish(Outcome::PasswordExpired, now));
        assert_eq!(state.status(), Status::Expired);
        assert_eq!(
            state.status().text(),
            "Password expired: change it at a console"
        );
        assert_eq!(state.failures, 0);
        assert!(state.accepts_input(now));
    }

    #[test]
    fn an_attempt_becomes_still_checking_at_the_threshold_and_escape_cancels_it() {
        let now = Instant::now();
        let mut state = LockState::default();
        type_text(&mut state, "pw", now);
        state.begin_authentication(now);
        assert!(!state.tick(now + Duration::from_secs(1)));
        assert_eq!(state.status(), Status::Authenticating);

        let at_threshold = now + AUTH_STILL_CHECKING;
        assert!(state.tick(at_threshold));
        assert_eq!(state.status(), Status::StillChecking);
        assert_eq!(
            state.status().text(),
            "Still checking\u{2026} Esc to cancel"
        );
        assert_eq!(state.key(Key::Char('z'), at_threshold), Effect::None);
        assert_eq!(state.key(Key::Escape, at_threshold), Effect::Edited);
        assert_eq!(state.status(), Status::Idle);
        assert_eq!(state.failures, 0, "a cancelled attempt is not a failure");
        assert!(state.accepts_input(at_threshold));
    }

    #[test]
    fn still_checking_due_stays_true_until_tick_applies_the_threshold() {
        let now = Instant::now();
        let mut state = LockState::default();
        type_text(&mut state, "pw", now);
        state.begin_authentication(now);
        assert!(!state.still_checking_due(now + Duration::from_secs(1)));
        assert!(state.still_checking_due(now + AUTH_STILL_CHECKING));
        assert!(state.tick(now + AUTH_STILL_CHECKING));
        assert!(!state.still_checking_due(now + AUTH_STILL_CHECKING));
    }

    #[test]
    fn escape_before_the_threshold_does_not_cancel_an_attempt() {
        let now = Instant::now();
        let mut state = LockState::default();
        type_text(&mut state, "pw", now);
        state.begin_authentication(now);
        assert_eq!(state.key(Key::Escape, now), Effect::None);
        assert_eq!(state.status(), Status::Authenticating);
    }

    #[test]
    fn a_verdict_from_a_cancelled_attempt_is_not_current() {
        let now = Instant::now();
        let mut state = LockState::default();
        type_text(&mut state, "pw", now);
        state.begin_authentication(now);
        let stale = state.attempt();
        assert!(state.attempt_is_current(stale));
        state.cancel_authentication();
        assert!(!state.attempt_is_current(stale));

        type_text(&mut state, "pw", now);
        state.begin_authentication(now);
        let fresh = state.attempt();
        assert_ne!(stale, fresh);
        assert!(!state.attempt_is_current(stale));
        assert!(state.attempt_is_current(fresh));
    }
}
