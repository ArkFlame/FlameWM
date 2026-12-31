//! Close policy for a window the user asked to close.
//!
//! A responsive client is always asked to close with `WM_DELETE_WINDOW`, so an application with
//! unsaved data can show its own prompt. Only a client that missed its `_NET_WM_PING` can be
//! force-quit, and only by a second close within [`FORCE_QUIT_WINDOW`] of the first. The double
//! press is the confirmation: a stray press cannot lose work. `KWin` draws the same line: its
//! ping-timeout dialog kills a process only when the user picks Force Quit.

use std::time::{Duration, Instant};

/// How long after the first close on an unresponsive client a second close still force-quits it.
pub(crate) const FORCE_QUIT_WINDOW: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseDecision {
    /// The client answers its pings: ask it to close, with the usual close fade.
    SendDelete,
    /// The client missed its ping and no force-quit is armed: ask again and arm one. The window is
    /// not answering, so there is no afterimage to start.
    ArmForce,
    /// The client missed its ping and a force-quit was armed inside the window: kill it.
    ForceKill,
}

/// The decision for one close request. `unresponsive` is whether the client missed its ping,
/// `armed_at` when a force-quit was last armed for it, and `now` the time of this request.
#[must_use]
pub(crate) fn decide_close(
    unresponsive: bool,
    armed_at: Option<Instant>,
    now: Instant,
) -> CloseDecision {
    match (unresponsive, armed_at) {
        (false, _) => CloseDecision::SendDelete,
        (true, Some(armed)) if now.saturating_duration_since(armed) < FORCE_QUIT_WINDOW => {
            CloseDecision::ForceKill
        }
        (true, _) => CloseDecision::ArmForce,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responsive_client_is_only_asked_to_close() {
        let now = Instant::now();
        assert_eq!(decide_close(false, None, now), CloseDecision::SendDelete);
        // A stale armed time never force-quits a client that answers its pings.
        assert_eq!(
            decide_close(false, Some(now), now),
            CloseDecision::SendDelete
        );
    }

    #[test]
    fn first_close_of_an_unresponsive_client_arms_the_force_quit() {
        let now = Instant::now();
        assert_eq!(decide_close(true, None, now), CloseDecision::ArmForce);
    }

    #[test]
    fn second_close_inside_the_window_force_quits() {
        let armed = Instant::now();
        assert_eq!(
            decide_close(true, Some(armed), armed + Duration::from_secs(1)),
            CloseDecision::ForceKill
        );
        assert_eq!(
            decide_close(true, Some(armed), armed),
            CloseDecision::ForceKill
        );
    }

    #[test]
    fn the_window_is_five_seconds() {
        assert_eq!(FORCE_QUIT_WINDOW, Duration::from_secs(5));
    }

    #[test]
    fn a_press_just_inside_the_window_still_force_quits() {
        let armed = Instant::now();
        let edge = (armed + FORCE_QUIT_WINDOW)
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert_eq!(
            decide_close(true, Some(armed), edge),
            CloseDecision::ForceKill
        );
    }

    #[test]
    fn a_press_at_or_after_the_window_re_arms() {
        let armed = Instant::now();
        assert_eq!(
            decide_close(true, Some(armed), armed + FORCE_QUIT_WINDOW),
            CloseDecision::ArmForce
        );
        assert_eq!(
            decide_close(true, Some(armed), armed + Duration::from_secs(6)),
            CloseDecision::ArmForce
        );
    }
}
