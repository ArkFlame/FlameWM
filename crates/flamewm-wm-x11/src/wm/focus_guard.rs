//! Basic focus-stealing prevention: a window the user did not ask for does not take focus right
//! after the user interacted with the WM. Pager and user activations always focus.

use std::time::{Duration, Instant};

/// How long after a button or WM key press an unrequested focus change is held back.
pub(super) const RECENT_INPUT: Duration = Duration::from_secs(2);

/// EWMH `_NET_ACTIVE_WINDOW` source indication: 2 is a pager (or user-driven) request.
pub(super) const SOURCE_PAGER: u32 = 2;

#[derive(Debug, Default)]
pub(super) struct FocusGuard {
    last_input: Option<Instant>,
    /// X server time of the last button or key event, on the same clock as `_NET_WM_USER_TIME`.
    last_input_x_time: Option<u32>,
    /// Newest X server time seen on any timed event. ICCCM asks for a real timestamp in
    /// `WM_TAKE_FOCUS` and `WM_DELETE_WINDOW`, not `CurrentTime` (`KWin` sends its `x11Time()`).
    last_server_time: Option<u32>,
}

impl FocusGuard {
    pub(super) fn note_user_activity(&mut self, now: Instant, x_time: u32) {
        self.last_input = Some(now);
        self.last_input_x_time = Some(x_time);
    }

    /// Records the server time of an event. `0` is `CurrentTime`, which no event carries, so it
    /// is ignored.
    pub(super) fn note_server_time(&mut self, time: u32) {
        if time != 0 {
            self.last_server_time = Some(time);
        }
    }

    pub(super) fn last_server_time(&self) -> Option<u32> {
        self.last_server_time
    }

    pub(super) fn recent_input(&self, now: Instant) -> bool {
        self.last_input
            .is_some_and(|at| now.saturating_duration_since(at) < RECENT_INPUT)
    }

    pub(super) fn last_input_x_time(&self) -> Option<u32> {
        self.last_input_x_time
    }
}

/// True when X server `time` is not older than `since` (no recorded input: always true). The
/// difference is taken modulo 2^32, so the server's wrapping clock compares correctly (`KWin`
/// `NET::timestampCompare`).
pub(super) fn time_not_before(time: u32, since: Option<u32>) -> bool {
    since.is_none_or(|since| time.wrapping_sub(since) < 0x8000_0000)
}

/// A newly mapped window may take focus unless the user just interacted, something else is
/// active, or the window is a transient of the active window (`owner_is_active`).
pub(super) fn map_may_take_focus(
    recent_input: bool,
    has_active: bool,
    owner_is_active: bool,
) -> bool {
    !recent_input || !has_active || owner_is_active
}

/// True when the window's `WM_TRANSIENT_FOR` owner is the currently active window. A transient
/// of some other window is not an owner-is-active match.
pub(super) fn is_transient_of_active<T: Copy + PartialEq>(
    transient_for: Option<T>,
    active: Option<T>,
) -> bool {
    matches!((transient_for, active), (Some(owner), Some(active)) if owner == active)
}

/// Whether `target` may be flagged `_NET_WM_STATE_DEMANDS_ATTENTION`. The active window is the one
/// the user is looking at, so it never gets the flag: nothing would clear it until a refocus.
pub(super) fn needs_attention<T: PartialEq>(target: T, active: Option<T>) -> bool {
    active != Some(target)
}

/// An explicit `_NET_ACTIVE_WINDOW` request is honoured after recent user input from a pager, or
/// when the requested window belongs to the active window's application (`same_application`): the
/// same application moves focus between its windows (`KWin` `X11Window::allowWindowActivation`, the
/// "belongs to active application" rule).
pub(super) fn active_request_may_focus(
    source: u32,
    recent_input: bool,
    same_application: bool,
) -> bool {
    source == SOURCE_PAGER || !recent_input || same_application
}

/// Two windows belong to one application when their `WM_CLASS` classes match. An empty class
/// identifies nothing, so it never matches.
pub(super) fn same_application(requested_class: &str, active_class: &str) -> bool {
    !active_class.is_empty() && requested_class == active_class
}

/// EWMH 1.5 `_NET_WM_USER_TIME` of 0: the client asks not to be focused when it is mapped
/// (icewm `wmclient.cc` honours the same convention).
pub(super) fn user_time_forbids_focus(user_time: Option<u32>) -> bool {
    user_time == Some(0)
}

/// Startup notification id (`_NET_STARTUP_ID`, `<launcher>-<pid>_TIME<ms>`): the millisecond
/// timestamp of the user action that launched the app. `None` when the id has no `_TIME` field.
pub(super) fn startup_id_time(startup_id: &str) -> Option<u32> {
    let (_, digits) = startup_id.rsplit_once("_TIME")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Full map-time focus decision. A `_NET_WM_USER_TIME` of 0 vetoes focus outright. A window
/// launched through startup notification is a user request and takes focus. A user time no older
/// than the last input is the user's own action (the client stamps the click that opened it), so
/// it takes focus even right after that input. Anything else falls back to `map_may_take_focus`.
pub(super) fn map_focus_allowed(
    recent_input: bool,
    has_active: bool,
    owner_is_active: bool,
    user_time: Option<u32>,
    startup_time: Option<u32>,
    last_input_x_time: Option<u32>,
) -> bool {
    if user_time_forbids_focus(user_time) {
        return false;
    }
    if startup_time.is_some() {
        return true;
    }
    if user_time.is_some_and(|time| time_not_before(time, last_input_x_time)) {
        return true;
    }
    map_may_take_focus(recent_input, has_active, owner_is_active)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_input_window_expires() {
        let t0 = Instant::now();
        let mut guard = FocusGuard::default();
        assert!(!guard.recent_input(t0));
        guard.note_user_activity(t0, 1000);
        assert!(guard.recent_input(t0 + RECENT_INPUT / 2));
        assert!(!guard.recent_input(t0 + RECENT_INPUT));
    }

    #[test]
    fn last_server_time_is_the_newest_nonzero_event_time() {
        let mut guard = FocusGuard::default();
        assert_eq!(guard.last_server_time(), None);
        guard.note_server_time(500);
        guard.note_server_time(0);
        assert_eq!(guard.last_server_time(), Some(500));
        guard.note_server_time(900);
        assert_eq!(guard.last_server_time(), Some(900));
    }

    #[test]
    fn new_map_does_not_steal_focus_after_recent_input() {
        assert!(!map_may_take_focus(true, true, false));
        assert!(map_may_take_focus(false, true, false));
        assert!(map_may_take_focus(true, false, false));
        assert!(map_may_take_focus(true, true, true));
    }

    #[test]
    fn active_window_never_needs_attention() {
        assert!(!needs_attention(7_u32, Some(7)));
        assert!(needs_attention(7_u32, Some(8)));
        assert!(needs_attention(7_u32, None));
    }

    #[test]
    fn transient_grant_needs_its_owner_to_be_the_active_window() {
        assert!(is_transient_of_active(Some(7_u32), Some(7)));
        assert!(!is_transient_of_active(Some(7_u32), Some(8)));
        assert!(!is_transient_of_active(Some(7_u32), None));
        assert!(!is_transient_of_active(None::<u32>, Some(7)));
        // A transient of a non-active window does not take focus after recent input.
        assert!(!map_focus_allowed(
            true,
            true,
            is_transient_of_active(Some(7_u32), Some(8)),
            None,
            None,
            None
        ));
    }

    #[test]
    fn app_activation_is_blocked_only_after_recent_input() {
        assert!(!active_request_may_focus(1, true, false));
        assert!(!active_request_may_focus(0, true, false));
        assert!(active_request_may_focus(SOURCE_PAGER, true, false));
        assert!(active_request_may_focus(1, false, false));
        // A request for a window of the active window's application is not blocked.
        assert!(active_request_may_focus(1, true, true));
    }

    #[test]
    fn same_application_compares_wm_class() {
        assert!(same_application("Firefox", "Firefox"));
        assert!(!same_application("Firefox", "Kate"));
        assert!(!same_application("", ""));
        assert!(!same_application("Firefox", ""));
    }

    #[test]
    fn user_time_zero_vetoes_map_focus_even_without_active_window() {
        assert!(user_time_forbids_focus(Some(0)));
        assert!(!user_time_forbids_focus(Some(1234)));
        assert!(!user_time_forbids_focus(None));
        // Veto beats every other grant: no active window, transient, or a startup launch.
        assert!(!map_focus_allowed(
            false,
            false,
            true,
            Some(0),
            Some(9),
            None
        ));
        assert!(!map_focus_allowed(false, false, false, Some(0), None, None));
    }

    #[test]
    fn nonzero_or_absent_user_time_keeps_default_rule() {
        assert!(map_focus_allowed(false, true, false, Some(500), None, None));
        assert!(!map_focus_allowed(true, true, false, None, None, None));
        assert!(map_focus_allowed(true, true, true, Some(500), None, None));
    }

    #[test]
    fn user_time_from_the_last_input_grants_focus_after_recent_input() {
        // The client stamped the click the WM saw at 1000: that click's own window may focus.
        assert!(map_focus_allowed(
            true,
            true,
            false,
            Some(1000),
            None,
            Some(1000)
        ));
        assert!(map_focus_allowed(
            true,
            true,
            false,
            Some(1500),
            None,
            Some(1000)
        ));
        // A stamp older than the last input is stale: the recent-input block still applies.
        assert!(!map_focus_allowed(
            true,
            true,
            false,
            Some(900),
            None,
            Some(1000)
        ));
        // Wrapping clock: a stamp just after the 2^32 wrap is newer than one just before it.
        assert!(time_not_before(3, Some(u32::MAX - 2)));
        assert!(!time_not_before(u32::MAX - 2, Some(3)));
    }

    #[test]
    fn startup_launch_grants_focus_after_recent_input() {
        assert_eq!(startup_id_time("firefox-4242_TIME98765"), Some(98_765));
        assert!(map_focus_allowed(
            true,
            true,
            false,
            None,
            Some(98_765),
            None
        ));
    }

    #[test]
    fn malformed_startup_id_has_no_time() {
        assert_eq!(startup_id_time("firefox-4242"), None);
        assert_eq!(startup_id_time("app_TIME"), None);
        assert_eq!(startup_id_time("app_TIMEx12"), None);
        assert_eq!(startup_id_time("app_TIME12x"), None);
        assert!(!map_focus_allowed(
            true,
            true,
            false,
            None,
            startup_id_time("app"),
            None
        ));
    }
}
