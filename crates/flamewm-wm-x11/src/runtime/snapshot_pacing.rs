//! Send pacing for the whole-snapshot signals the X11 runtime emits: the window list and the system
//! state. The rule is the shared `flamewm_api::snapshot_gate` interval, the same one the Wayland
//! session uses.
//!
//! Windows: a change inside the interval stays pending, and the first turn at or after the interval
//! end sends the cached list. `wake_in` tells the loop when that is, so an idle WM still wakes.
//!
//! System: every change observed in a turn coalesces into one dirty flag, sent at most once per
//! interval. A send whose revision equals the last one sent is dropped as a duplicate.

use flamewm_api::snapshot_gate;
use std::cell::Cell;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct SnapshotPacing {
    windows_pending: Cell<bool>,
    windows_emitted_at: Cell<Option<Instant>>,
    system_dirty: Cell<bool>,
    system_emitted_at: Cell<Option<Instant>>,
    system_sent_revision: Cell<Option<u64>>,
}

impl SnapshotPacing {
    /// Records a window-list change. The list is sent by `take_due_windows` once the interval allows.
    pub(super) fn note_windows_changed(&self) {
        self.windows_pending.set(true);
    }

    /// Records a system-state change. Any number of them in one turn produce one send.
    pub(super) fn note_system_changed(&self) {
        self.system_dirty.set(true);
    }

    /// `true` when a pending window list may be sent at `now`; claims the send when so.
    pub(super) fn take_due_windows(&self, now: Instant) -> bool {
        if !self.windows_pending.get() || !snapshot_gate::is_due(self.windows_emitted_at.get(), now)
        {
            return false;
        }
        self.windows_pending.set(false);
        self.windows_emitted_at.set(Some(now));
        true
    }

    /// `true` when a dirty system state with `revision` should be sent at `now`. A dirty flag inside
    /// the interval stays set. A revision already sent clears the flag without a send.
    pub(super) fn take_due_system(&self, now: Instant, revision: u64) -> bool {
        if !self.system_dirty.get() || !snapshot_gate::is_due(self.system_emitted_at.get(), now) {
            return false;
        }
        self.system_dirty.set(false);
        if self.system_sent_revision.get() == Some(revision) {
            return false;
        }
        self.system_emitted_at.set(Some(now));
        self.system_sent_revision.set(Some(revision));
        true
    }

    /// The time until the nearest held snapshot may go out; `None` when nothing is held.
    pub(super) fn wake_in(&self, now: Instant) -> Option<Duration> {
        let windows = self
            .windows_pending
            .get()
            .then(|| snapshot_gate::wait_until_due(self.windows_emitted_at.get(), now))
            .flatten();
        let system = self
            .system_dirty
            .get()
            .then(|| snapshot_gate::wait_until_due(self.system_emitted_at.get(), now))
            .flatten();
        windows.into_iter().chain(system).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_change_inside_the_interval_is_held_then_sent_once() {
        let pacing = SnapshotPacing::default();
        let t0 = Instant::now();
        pacing.note_windows_changed();
        assert!(pacing.take_due_windows(t0), "the first list is never held");
        pacing.note_windows_changed();
        let inside = t0 + Duration::from_millis(10);
        assert!(!pacing.take_due_windows(inside));
        assert_eq!(
            pacing.wake_in(inside),
            Some(
                snapshot_gate::SNAPSHOT_MIN_INTERVAL
                    .checked_sub(Duration::from_millis(10))
                    .unwrap()
            )
        );
        let due = t0 + snapshot_gate::SNAPSHOT_MIN_INTERVAL;
        assert!(pacing.take_due_windows(due));
        assert!(
            !pacing.take_due_windows(due),
            "a sent list is not sent again"
        );
        assert_eq!(pacing.wake_in(due), None);
    }

    #[test]
    fn system_changes_in_one_turn_coalesce_into_one_send() {
        let pacing = SnapshotPacing::default();
        let t0 = Instant::now();
        pacing.note_system_changed();
        pacing.note_system_changed();
        pacing.note_system_changed();
        assert!(pacing.take_due_system(t0, 4));
        assert!(!pacing.take_due_system(t0, 4));
    }

    #[test]
    fn system_send_inside_the_interval_is_held_until_it_ends() {
        let pacing = SnapshotPacing::default();
        let t0 = Instant::now();
        pacing.note_system_changed();
        assert!(pacing.take_due_system(t0, 1));
        pacing.note_system_changed();
        let inside = t0 + Duration::from_millis(1);
        assert!(!pacing.take_due_system(inside, 2));
        assert!(pacing.wake_in(inside).is_some());
        assert!(pacing.take_due_system(t0 + snapshot_gate::SNAPSHOT_MIN_INTERVAL, 2));
    }

    #[test]
    fn system_revision_already_sent_is_not_sent_again() {
        let pacing = SnapshotPacing::default();
        let t0 = Instant::now();
        pacing.note_system_changed();
        assert!(pacing.take_due_system(t0, 7));
        pacing.note_system_changed();
        let later = t0 + snapshot_gate::SNAPSHOT_MIN_INTERVAL;
        assert!(
            !pacing.take_due_system(later, 7),
            "same revision is a duplicate"
        );
        assert!(
            !pacing.system_dirty.get(),
            "the duplicate clears the dirty flag"
        );
        assert_eq!(pacing.wake_in(later), None);
    }
}
