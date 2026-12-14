//! Non-blocking render-fence readiness tracker (`RENDER_PATH_V2` S3).
//!
//! Pure: no DRM, calloop or smithay types. The loop owns the `sync_file` fd and the registration;
//! this module decides what each poll result and each vblank means for the frame in flight.
//!
//! Vocabulary, kept separate on purpose:
//! - `Late`: the fence did not signal within the bounded vblank retries. The frame is dropped, the
//!   previous image stays on screen, the device is healthy. Never a reset.
//! - `Errored`: the fence signaled with an error, or a poll returned an unexpected errno. This frame
//!   is dropped, the device is healthy. Never a reset.
//! - `Lost`: ioctl or poll evidence that the device is gone (ENODEV, ENXIO, EIO). The only outcome
//!   that bumps the generation, and so the only one a caller may answer with a reset.
//!
//! Tokens carry the generation they were issued in. A token from before a reset or cancel, or for
//! a frame that was superseded, is `Stale` and must not touch the output.

/// A vblank sequence number of one CRTC (the kernel's flip sequence).
pub(crate) type Vblank = u64;

/// Vblanks a late fence may wait past its target before the frame is dropped. Two extra vblanks
/// match the wait budget that the commit path already grants a slow GPU frame.
pub(crate) const DEFAULT_MAX_LATE_RETRIES: u32 = 2;

const EINTR: i32 = 4;
const EIO: i32 = 5;
const ENXIO: i32 = 6;
const EAGAIN: i32 = 11;
const ENODEV: i32 = 19;
const ESHUTDOWN: i32 = 108;

/// Identifies one tracked frame in one generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FenceToken {
    generation: u64,
    frame: u64,
}

impl FenceToken {
    #[cfg_attr(not(test), allow(dead_code))] // Read by diagnostics and tests only.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub(crate) fn frame(self) -> u64 {
        self.frame
    }
}

/// What one poll of the `sync_file` fd reported, already reduced to the four cases that matter.
#[cfg_attr(not(test), allow(dead_code))] // `DeviceLost` has no producer: calloop reports errors as `error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FencePoll {
    /// Readable: the fence has signaled.
    Signaled,
    /// Not readable and no error: a spurious wake, keep watching.
    Pending,
    /// The fence signaled with an error, or the poll failed for a non-device reason.
    Errored,
    /// The device is gone.
    DeviceLost,
}

/// Maps the calloop readiness flags (`readable`, `error`) to a poll result. calloop reports
/// POLLERR, POLLHUP and POLLNVAL through `error`, which is never device evidence on its own.
pub(crate) fn classify_readiness(readable: bool, error: bool) -> FencePoll {
    match (readable, error) {
        (_, true) => FencePoll::Errored,
        (true, false) => FencePoll::Signaled,
        (false, false) => FencePoll::Pending,
    }
}

/// Maps an errno from an export or poll call. Only device-gone errnos reset anything; interrupts
/// are retried as pending; every other errno drops this one frame.
#[cfg_attr(not(test), allow(dead_code))] // Export errors arrive as smithay errors, not errnos.
pub(crate) fn classify_errno(errno: i32) -> FencePoll {
    match errno {
        ENODEV | ENXIO | EIO | ESHUTDOWN => FencePoll::DeviceLost,
        EINTR | EAGAIN => FencePoll::Pending,
        _ => FencePoll::Errored,
    }
}

/// Whether `decision` ends the watch of the frame in flight. Only terminal outcomes remove the
/// source and repaint the output; `Wait`, `Retry` and the stale or idle answers keep the state.
/// `Late` is terminal too: `on_vblank` has already cleared the pending entry when it returns it,
/// so a caller that kept the source would leave an orphaned watch with no tracker entry behind.
pub(crate) fn is_terminal(decision: Decision) -> bool {
    matches!(
        decision,
        Decision::Present | Decision::Late | Decision::Errored | Decision::Lost
    )
}

/// What the caller must do after an event.
#[cfg_attr(not(test), allow(dead_code))] // `Retry`, `Late` and `Idle` come from the vblank-driven path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Fence signaled: the commit already references it, the flip happens on the target vblank.
    Present,
    /// Not ready and inside the retry budget: keep the watch.
    Wait,
    /// Missed the target vblank: keep the watch and move the target to `target`, which is always
    /// strictly after the vblank that was just reported.
    Retry { target: Vblank },
    /// Retries are used up: remove the watch, drop this frame, keep the previous image.
    Late,
    /// Fence error: remove the watch, drop this frame, no reset.
    Errored,
    /// Device evidence: remove the watch, bump the generation, the caller may reset.
    Lost,
    /// Token is from another generation, another frame, or nothing is tracked: ignore it.
    Stale,
    /// A vblank arrived with no frame in flight.
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    token: FenceToken,
    target: Vblank,
    retries: u32,
}

/// Per-output tracker of the single frame whose fence is in flight.
#[derive(Debug)]
pub(crate) struct FenceTracker {
    generation: u64,
    max_late_retries: u32,
    /// Next watch identity. Tokens are unique per `begin` even inside one generation, so a
    /// readiness redelivered after a supersede (the loop re-delivers a borrowed-device wake
    /// on a timer) can never alias the watch that replaced it.
    next_frame: u64,
    pending: Option<Pending>,
}

impl FenceTracker {
    pub(crate) fn new(max_late_retries: u32) -> Self {
        Self {
            generation: 0,
            max_late_retries,
            next_frame: 1,
            pending: None,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))] // Test and diagnostic accessor.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// The target vblank of the frame in flight, if any.
    #[cfg_attr(not(test), allow(dead_code))] // Test accessor; production keys on the watch token.
    pub(crate) fn pending_target(&self) -> Option<Vblank> {
        self.pending.map(|pending| pending.target)
    }

    /// Starts tracking a frame, due on vblank `target`. A frame still in flight is superseded: its
    /// token becomes `Stale`, and its watch must be removed by the caller. The tracker assigns the
    /// watch identity itself (`_frame` is accepted for call-site compatibility and ignored): the
    /// production caller passes a placeholder, and a placeholder shared by two watches in one
    /// generation would let a stale callback present the superseding watch's held frame.
    pub(crate) fn begin(&mut self, _frame: u64, target: Vblank) -> FenceToken {
        let frame = self.next_frame;
        self.next_frame = self.next_frame.wrapping_add(1);
        if self.next_frame == 0 {
            self.next_frame = 1;
        }
        let token = FenceToken {
            generation: self.generation,
            frame,
        };
        self.pending = Some(Pending {
            token,
            target,
            retries: 0,
        });
        token
    }

    /// Drops everything in flight (modeset, reset, output removal). Every outstanding token is
    /// stale from here on.
    pub(crate) fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
    }

    /// Reports one poll result for `token`.
    pub(crate) fn on_fence_event(&mut self, token: FenceToken, poll: FencePoll) -> Decision {
        let Some(pending) = self.pending else {
            return Decision::Stale;
        };
        if pending.token != token || token.generation != self.generation {
            return Decision::Stale;
        }
        match poll {
            FencePoll::Pending => Decision::Wait,
            FencePoll::Signaled => {
                self.pending = None;
                Decision::Present
            }
            FencePoll::Errored => {
                self.pending = None;
                Decision::Errored
            }
            FencePoll::DeviceLost => {
                self.pending = None;
                self.generation = self.generation.wrapping_add(1);
                Decision::Lost
            }
        }
    }

    /// Reports a page-flip vblank with sequence `seq`. The frame is late only when the vblank is at
    /// or after its target, so a fence that signals before the target is never treated as late.
    /// Mode A commits only on `Present`, so no flip is in flight for a watched output and this is
    /// not driven by production code; it stays the tested model for a Mode B commit.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn on_vblank(&mut self, seq: Vblank) -> Decision {
        let Some(pending) = self.pending else {
            return Decision::Idle;
        };
        if seq < pending.target {
            return Decision::Wait;
        }
        if pending.retries < self.max_late_retries {
            let target = seq.saturating_add(1);
            self.pending = Some(Pending {
                target,
                retries: pending.retries + 1,
                ..pending
            });
            Decision::Retry { target }
        } else {
            self.pending = None;
            Decision::Late
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_flags_map_to_poll_results() {
        assert_eq!(classify_readiness(true, false), FencePoll::Signaled);
        assert_eq!(classify_readiness(false, false), FencePoll::Pending);
        assert_eq!(classify_readiness(false, true), FencePoll::Errored);
        // Readable and errored: the error wins, a failed fence is never presented.
        assert_eq!(classify_readiness(true, true), FencePoll::Errored);
    }

    #[test]
    fn only_device_gone_errnos_are_device_evidence() {
        for errno in [ENODEV, ENXIO, EIO, ESHUTDOWN] {
            assert_eq!(
                classify_errno(errno),
                FencePoll::DeviceLost,
                "errno {errno}"
            );
        }
        for errno in [EINTR, EAGAIN] {
            assert_eq!(classify_errno(errno), FencePoll::Pending, "errno {errno}");
        }
        for errno in [22, 12, 1] {
            assert_eq!(classify_errno(errno), FencePoll::Errored, "errno {errno}");
        }
    }

    #[test]
    fn only_terminal_outcomes_end_the_watch() {
        assert!(is_terminal(Decision::Present));
        assert!(is_terminal(Decision::Errored));
        assert!(is_terminal(Decision::Lost));
        assert!(!is_terminal(Decision::Wait));
        assert!(!is_terminal(Decision::Stale));
        assert!(!is_terminal(Decision::Retry { target: 2 }));
    }

    #[test]
    fn a_late_watch_event_after_begin_is_wait_not_repaint() {
        // A spurious readiness keeps the watch: Pending is swallowed by the source, and a
        // `Wait` decision from the tracker must never end it.
        let mut t = FenceTracker::new(DEFAULT_MAX_LATE_RETRIES);
        let token = t.begin(1, 1);
        let decision = t.on_fence_event(token, FencePoll::Pending);
        assert_eq!(decision, Decision::Wait);
        assert!(!is_terminal(decision));
        assert_eq!(
            t.on_fence_event(token, FencePoll::Signaled),
            Decision::Present
        );
    }

    #[test]
    fn signaled_on_time_presents_once() {
        let mut t = FenceTracker::new(DEFAULT_MAX_LATE_RETRIES);
        let token = t.begin(7, 100);
        assert_eq!(t.on_vblank(99), Decision::Wait);
        assert_eq!(
            t.on_fence_event(token, FencePoll::Signaled),
            Decision::Present
        );
        // A second report for the same token is stale; nothing is presented twice.
        assert_eq!(
            t.on_fence_event(token, FencePoll::Signaled),
            Decision::Stale
        );
        assert_eq!(t.on_vblank(100), Decision::Idle);
        assert_eq!(t.generation(), 0);
    }

    #[test]
    fn missed_target_retries_on_the_next_vblank_with_the_same_token() {
        let mut t = FenceTracker::new(2);
        let token = t.begin(1, 10);
        assert_eq!(t.on_vblank(10), Decision::Retry { target: 11 });
        assert_eq!(t.pending_target(), Some(11));
        // Fence readiness wakes the loop between vblanks: still the same frame, presented.
        assert_eq!(
            t.on_fence_event(token, FencePoll::Signaled),
            Decision::Present
        );
    }

    #[test]
    fn retry_target_is_always_after_the_reported_vblank() {
        let mut t = FenceTracker::new(5);
        let _ = t.begin(1, 10);
        let mut seq = 10;
        for _ in 0..5 {
            match t.on_vblank(seq) {
                Decision::Retry { target } => {
                    assert!(target > seq, "target {target} must follow vblank {seq}");
                    seq = target;
                }
                other => panic!("expected retry, got {other:?}"),
            }
        }
    }

    #[test]
    fn exhausted_retries_are_late_not_lost() {
        let mut t = FenceTracker::new(2);
        let token = t.begin(3, 20);
        assert_eq!(t.on_vblank(20), Decision::Retry { target: 21 });
        assert_eq!(t.on_vblank(21), Decision::Retry { target: 22 });
        assert_eq!(t.on_vblank(22), Decision::Late);
        assert_eq!(
            t.generation(),
            0,
            "a late fence must never bump the generation"
        );
        assert_eq!(t.pending_target(), None);
        // The watch is gone, but a readiness that raced in is ignored.
        assert_eq!(
            t.on_fence_event(token, FencePoll::Signaled),
            Decision::Stale
        );
    }

    #[test]
    fn zero_retries_drops_on_the_first_missed_vblank() {
        let mut t = FenceTracker::new(0);
        let _ = t.begin(1, 5);
        assert_eq!(t.on_vblank(5), Decision::Late);
    }

    #[test]
    fn fence_error_drops_the_frame_without_reset() {
        let mut t = FenceTracker::new(2);
        let token = t.begin(4, 30);
        assert_eq!(
            t.on_fence_event(token, FencePoll::Errored),
            Decision::Errored
        );
        assert_eq!(t.generation(), 0);
        let next = t.begin(5, 31);
        assert_eq!(
            t.on_fence_event(next, FencePoll::Signaled),
            Decision::Present
        );
    }

    #[test]
    fn device_evidence_is_the_only_reset_and_invalidates_old_tokens() {
        let mut t = FenceTracker::new(2);
        let token = t.begin(9, 40);
        assert_eq!(
            t.on_fence_event(token, FencePoll::DeviceLost),
            Decision::Lost
        );
        assert_eq!(t.generation(), 1);
        let fresh = t.begin(10, 41);
        assert_ne!(fresh, token);
        assert_eq!(
            t.on_fence_event(token, FencePoll::Signaled),
            Decision::Stale
        );
        assert_eq!(
            t.on_fence_event(fresh, FencePoll::Signaled),
            Decision::Present
        );
    }

    #[test]
    fn superseded_frame_is_stale() {
        let mut t = FenceTracker::new(2);
        let old = t.begin(1, 50);
        let new = t.begin(2, 51);
        assert_eq!(t.on_fence_event(old, FencePoll::Signaled), Decision::Stale);
        assert_eq!(
            t.on_fence_event(new, FencePoll::Signaled),
            Decision::Present
        );
    }

    #[test]
    fn cancel_makes_every_outstanding_token_stale() {
        let mut t = FenceTracker::new(2);
        let token = t.begin(1, 60);
        t.cancel();
        assert_eq!(t.generation(), 1);
        assert_eq!(
            t.on_fence_event(token, FencePoll::Signaled),
            Decision::Stale
        );
        assert_eq!(t.on_vblank(61), Decision::Idle);
    }

    #[test]
    fn spurious_wake_keeps_waiting() {
        let mut t = FenceTracker::new(2);
        let token = t.begin(1, 70);
        assert_eq!(t.on_fence_event(token, FencePoll::Pending), Decision::Wait);
        assert_eq!(t.pending_target(), Some(70));
    }
}
