//! Frame gate shared by every rubber-band owner (desktop wallpaper and explorer).
//!
//! A band motion is applied at most once per [`MARQUEE_UPDATE_INTERVAL`]. A motion inside the
//! interval stays pending; the owner arms one trailing wake at [`RubberGate::next_due`] and applies
//! the newest pending point then. Release and cancel never wait on the gate.

use std::time::{Duration, Instant};

/// Minimum spacing between two band applies: one compositor frame.
pub const MARQUEE_UPDATE_INTERVAL: Duration = Duration::from_millis(16);

/// Leading-edge gate for a band apply. Starts open, so the first motion of a drag applies at once.
#[derive(Default, Clone, Copy, Debug)]
pub struct RubberGate {
    last_applied: Option<Instant>,
}

impl RubberGate {
    /// Whether an apply at `now` is allowed.
    #[must_use]
    pub fn due(&self, now: Instant) -> bool {
        self.last_applied
            .is_none_or(|last| now.saturating_duration_since(last) >= MARQUEE_UPDATE_INTERVAL)
    }

    /// When the gate next opens, so the owner can arm its trailing wake. `None` before any apply.
    #[must_use]
    pub fn next_due(&self) -> Option<Instant> {
        self.last_applied.map(|last| last + MARQUEE_UPDATE_INTERVAL)
    }

    /// Records an apply at `now`.
    pub fn mark(&mut self, now: Instant) {
        self.last_applied = Some(now);
    }
}

/// Takes the deferred point when the gate is due and records the apply. Otherwise the point stays
/// pending for the trailing wake. Nothing pending means nothing to take.
pub fn take_due_point<T>(
    pending: &mut Option<T>,
    gate: &mut RubberGate,
    now: Instant,
) -> Option<T> {
    if pending.is_none() || !gate.due(now) {
        return None;
    }
    let point = pending.take()?;
    gate.mark(now);
    Some(point)
}
