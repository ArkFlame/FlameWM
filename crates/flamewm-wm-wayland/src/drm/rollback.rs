//! Connector rollback policy for failed atomic commits.
//!
//! Pure state machine: no DRM handles, no I/O. The caller supplies the mode type `M`
//! (the DRM mode in production, any `Clone + PartialEq` value in tests) and keeps a
//! `Rollback<M>` per output.
//!
//! Ported from wlroots `backend/drm/atomic.c`:
//! - `drm_atomic_connector_apply_commit` promotes pending state only after the commit
//!   succeeded; `drm_atomic_connector_rollback_commit` discards it otherwise (lines 464-476).
//! - `rollback_blob` skips the destroy when the pending blob equals the current one
//!   (lines 320-326). The same idea here: a failed attempt that matches last-good reports
//!   no changed field, so nothing is re-applied.
//! - `atomic_device_commit` applies a `test_only` commit only through the rollback branch
//!   (lines 705-709), so a `TEST_ONLY` probe never promotes state.
//!
//! Smithay has the test-only step as well: `DrmSurface::test_state` issues an atomic commit
//! with `TEST_ONLY` (plus `ALLOW_MODESET` when a modeset is planned), see
//! `.vendor/smithay-master/src/backend/drm/surface/atomic.rs:694-736`, and
//! `DrmCompositor::test_state` restores the previous plane state when that test fails,
//! `.vendor/smithay-master/src/backend/drm/compositor/mod.rs:663-681`. This module is the
//! connector-level counterpart: `Attempt::test_first` says a `TEST_ONLY` probe is needed
//! before a modeset commit.
//!
//! Wiring into `drm/mod.rs` is a separate hunk; see `docs/fusion/hunks/drm-rollback.md`.

// Until the hunk in docs/fusion/hunks/drm-rollback.md lands, nothing calls into this
// module outside tests.
#![allow(dead_code)]

/// Connector state that a commit applies to the hardware.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConnectorState<M> {
    pub mode: M,
    pub vrr: bool,
    /// DPMS on (true) or off (false).
    pub powered: bool,
}

/// Which connector fields differ between two states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Changed {
    pub mode: bool,
    pub vrr: bool,
    pub powered: bool,
}

impl Changed {
    pub(crate) fn any(self) -> bool {
        self.mode || self.vrr || self.powered
    }
}

/// What the caller must send for a pending attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Attempt<M> {
    pub state: ConnectorState<M>,
    /// True when the mode differs from last-good, or nothing is known good yet. The caller
    /// sends a `TEST_ONLY | ALLOW_MODESET` commit first and only the real commit after it passes.
    pub test_first: bool,
}

/// Result of a failed commit: what the caller must re-apply to the surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Restore<M> {
    /// Last-good state to re-apply, or `None` when the attempt matched last-good (nothing
    /// diverged) or no good state exists yet (the caller must escalate, for example reset).
    pub to: Option<ConnectorState<M>>,
    /// The fields that diverged; the caller re-applies only these.
    pub changed: Changed,
}

/// Last-good and pending connector state for one output.
#[derive(Clone, Debug)]
pub(crate) struct Rollback<M> {
    last_good: Option<ConnectorState<M>>,
    pending: Option<ConnectorState<M>>,
}

fn diff<M: PartialEq>(a: &ConnectorState<M>, b: &ConnectorState<M>) -> Changed {
    Changed {
        mode: a.mode != b.mode,
        vrr: a.vrr != b.vrr,
        powered: a.powered != b.powered,
    }
}

impl<M: Clone + PartialEq> Rollback<M> {
    pub(crate) fn new() -> Self {
        Self {
            last_good: None,
            pending: None,
        }
    }

    /// The state the hardware last accepted, if any commit has succeeded.
    pub(crate) fn last_good(&self) -> Option<&ConnectorState<M>> {
        self.last_good.as_ref()
    }

    /// The attempt that is in flight (begun, not yet succeeded, failed or abandoned).
    pub(crate) fn pending(&self) -> Option<&ConnectorState<M>> {
        self.pending.as_ref()
    }

    /// Starts an attempt. Replaces any unresolved pending state.
    pub(crate) fn begin(&mut self, next: ConnectorState<M>) -> Attempt<M> {
        let test_first = match &self.last_good {
            Some(good) => good.mode != next.mode,
            None => true,
        };
        self.pending = Some(next.clone());
        Attempt {
            state: next,
            test_first,
        }
    }

    /// A `TEST_ONLY` probe failed. Hardware was never touched, so last-good stays as it is.
    pub(crate) fn test_failed(&mut self) {
        self.pending = None;
    }

    /// The real commit succeeded: promote pending to last-good. Returns `false` when there was
    /// no pending attempt, in which case nothing changes.
    pub(crate) fn commit_succeeded(&mut self) -> bool {
        match self.pending.take() {
            Some(next) => {
                self.last_good = Some(next);
                true
            }
            None => false,
        }
    }

    /// The real commit failed. The kernel applies atomic commits all or nothing, so hardware
    /// still runs last-good. The surface's own bookkeeping may have moved, so `Restore` says
    /// which fields to put back.
    pub(crate) fn commit_failed(&mut self) -> Restore<M> {
        let (good, attempted) = match (&self.last_good, self.pending.take()) {
            (Some(good), Some(attempted)) => (good, attempted),
            _ => {
                return Restore {
                    to: None,
                    changed: Changed::default(),
                };
            }
        };
        let changed = diff(good, &attempted);
        Restore {
            to: if changed.any() {
                Some(good.clone())
            } else {
                None
            },
            changed,
        }
    }

    /// Drops any pending attempt and returns the last-good state unconditionally, for the
    /// retry-exhaustion path that must return the surface to a known mode.
    pub(crate) fn abandon(&mut self) -> Option<ConnectorState<M>> {
        self.pending = None;
        self.last_good.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(mode: u32, vrr: bool, powered: bool) -> ConnectorState<u32> {
        ConnectorState { mode, vrr, powered }
    }

    fn on_mode(mode: u32) -> ConnectorState<u32> {
        state(mode, false, true)
    }

    #[test]
    fn first_attempt_needs_test_and_has_nothing_to_restore() {
        let mut rb = Rollback::new();
        let attempt = rb.begin(on_mode(1));
        assert!(attempt.test_first);
        assert_eq!(attempt.state, on_mode(1));
        let restore = rb.commit_failed();
        assert_eq!(restore.to, None);
        assert!(!restore.changed.any());
        assert!(rb.last_good().is_none());
    }

    #[test]
    fn success_promotes_pending_to_last_good() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        assert!(rb.commit_succeeded());
        assert_eq!(rb.last_good(), Some(&on_mode(1)));
        assert!(rb.pending().is_none());
    }

    #[test]
    fn same_mode_skips_test_commit() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        rb.commit_succeeded();
        let attempt = rb.begin(state(1, true, true));
        assert!(
            !attempt.test_first,
            "VRR-only change must not need a modeset probe"
        );
    }

    #[test]
    fn mode_change_needs_test_commit() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        rb.commit_succeeded();
        let attempt = rb.begin(on_mode(2));
        assert!(attempt.test_first);
    }

    #[test]
    fn failed_mode_change_restores_only_mode() {
        let mut rb = Rollback::new();
        rb.begin(state(1, true, true));
        rb.commit_succeeded();
        rb.begin(state(2, true, true));
        let restore = rb.commit_failed();
        assert_eq!(restore.to, Some(state(1, true, true)));
        assert_eq!(
            restore.changed,
            Changed {
                mode: true,
                vrr: false,
                powered: false
            }
        );
        assert!(rb.pending().is_none());
        assert_eq!(rb.last_good(), Some(&state(1, true, true)));
    }

    #[test]
    fn failed_vrr_change_restores_only_vrr() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        rb.commit_succeeded();
        rb.begin(state(1, true, true));
        let restore = rb.commit_failed();
        assert_eq!(restore.to, Some(on_mode(1)));
        assert!(restore.changed.vrr);
        assert!(!restore.changed.mode);
        assert!(!restore.changed.powered);
    }

    #[test]
    fn failed_power_change_restores_power() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        rb.commit_succeeded();
        rb.begin(state(1, false, false));
        let restore = rb.commit_failed();
        assert_eq!(restore.to, Some(on_mode(1)));
        assert!(restore.changed.powered);
        assert!(!restore.changed.vrr);
    }

    #[test]
    fn failed_attempt_equal_to_last_good_reapplies_nothing() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        rb.commit_succeeded();
        rb.begin(on_mode(1));
        let restore = rb.commit_failed();
        assert_eq!(restore.to, None);
        assert!(!restore.changed.any());
    }

    #[test]
    fn failed_commit_without_pending_is_a_no_op() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        rb.commit_succeeded();
        let restore = rb.commit_failed();
        assert_eq!(restore.to, None);
        assert_eq!(rb.last_good(), Some(&on_mode(1)));
    }

    #[test]
    fn test_probe_failure_keeps_last_good_and_skips_restore() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        rb.commit_succeeded();
        rb.begin(on_mode(2));
        rb.test_failed();
        assert!(rb.pending().is_none());
        assert_eq!(rb.last_good(), Some(&on_mode(1)));
        assert!(!rb.commit_succeeded(), "a dropped probe must not promote");
        assert_eq!(rb.last_good(), Some(&on_mode(1)));
    }

    #[test]
    fn success_without_pending_changes_nothing() {
        let mut rb: Rollback<u32> = Rollback::new();
        assert!(!rb.commit_succeeded());
        assert!(rb.last_good().is_none());
    }

    #[test]
    fn abandon_returns_last_good_and_clears_pending() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        rb.commit_succeeded();
        rb.begin(on_mode(2));
        assert_eq!(rb.abandon(), Some(on_mode(1)));
        assert!(rb.pending().is_none());
        assert_eq!(rb.abandon(), Some(on_mode(1)), "abandon is idempotent");
    }

    #[test]
    fn abandon_without_history_returns_none() {
        let mut rb: Rollback<u32> = Rollback::new();
        assert_eq!(rb.abandon(), None);
    }

    #[test]
    fn sequence_tracks_latest_success() {
        let mut rb = Rollback::new();
        rb.begin(on_mode(1));
        rb.commit_succeeded();
        rb.begin(on_mode(2));
        rb.commit_failed();
        rb.begin(on_mode(3));
        assert!(rb.commit_succeeded());
        assert_eq!(rb.last_good(), Some(&on_mode(3)));
        let attempt = rb.begin(on_mode(3));
        assert!(!attempt.test_first);
    }
}
