use super::*;

pub(super) const SESSION_SUPERVISOR_PID: &str = "FLAMEWM_SESSION_SUPERVISOR_PID";
pub(super) const SESSION_LOGOUT_OWNER: &str = "FLAMEWM_SESSION_LOGOUT_OWNER";
pub(super) const SESSION_LOGOUT_MARKER: &str = "FLAMEWM_SESSION_LOGOUT_MARKER";

pub(super) static SESSION_LOGOUT_REQUESTED: AtomicBool = AtomicBool::new(false);

#[must_use]
pub fn session_logout_supported() -> bool {
    session_logout_owner_matches(
        std::env::var_os(SESSION_LOGOUT_OWNER).as_deref(),
        std::env::var_os(SESSION_SUPERVISOR_PID).as_deref(),
        rustix::process::getppid(),
    )
}

/// Hibernation needs systemctl and a kernel that advertises disk sleep.
#[must_use]
pub fn hibernate_supported() -> bool {
    flamewm_api::session::power_command(flamewm_api::session::PowerVerb::Hibernate).is_some()
        && flamewm_api::session::hibernate_state_supported(
            &std::fs::read_to_string("/sys/power/state").unwrap_or_default(),
        )
}

pub fn request_session_logout() {
    record_logout_marker(std::env::var_os(SESSION_LOGOUT_MARKER).as_deref());
    SESSION_LOGOUT_REQUESTED.store(true, Ordering::Release);
}

/// Record the requested logout for the session wrapper. Best effort: a missing or unwritable
/// marker never blocks the logout itself.
pub(super) fn record_logout_marker(marker: Option<&OsStr>) {
    let Some(marker) = marker.filter(|marker| !marker.is_empty()) else {
        return;
    };
    let _ = std::fs::write(marker, b"logout\n");
}

pub fn take_session_logout_request() -> bool {
    SESSION_LOGOUT_REQUESTED.swap(false, Ordering::AcqRel)
}

/// A request may arrive during a reactor turn before its next blocking wait.
#[must_use]
pub fn session_logout_requested() -> bool {
    SESSION_LOGOUT_REQUESTED.load(Ordering::Acquire)
}

pub(super) fn supervisor_pid_matches(
    value: Option<&OsStr>,
    parent: Option<rustix::process::Pid>,
) -> bool {
    let Some(value) = value.and_then(|value| value.to_str()) else {
        return false;
    };
    value
        .parse::<i32>()
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .is_some_and(|pid| Some(pid) == parent)
}

pub(super) fn session_logout_owner_matches(
    owner: Option<&OsStr>,
    supervisor: Option<&OsStr>,
    parent: Option<rustix::process::Pid>,
) -> bool {
    owner == Some(OsStr::new("1")) && supervisor_pid_matches(supervisor, parent)
}

#[cfg(test)]
mod session_logout_tests {
    use std::ffi::OsStr;

    use rustix::process::Pid;

    use super::{
        record_logout_marker, request_session_logout, session_logout_owner_matches,
        session_logout_requested, take_session_logout_request,
    };

    #[test]
    fn logout_requires_the_current_supervisor_process() {
        let supervisor = Pid::from_raw(1234).unwrap();
        assert!(session_logout_owner_matches(
            Some(OsStr::new("1")),
            Some(OsStr::new("1234")),
            Some(supervisor)
        ));
        assert!(!session_logout_owner_matches(
            None,
            Some(OsStr::new("1235")),
            Some(supervisor)
        ));
        assert!(!session_logout_owner_matches(
            Some(OsStr::new("1")),
            Some(OsStr::new("not-a-pid")),
            Some(supervisor)
        ));
        assert!(!session_logout_owner_matches(
            Some(OsStr::new("1")),
            Some(OsStr::new("1235")),
            Some(supervisor)
        ));
    }

    #[test]
    fn repeated_logout_requests_collapse_to_one_clean_exit_intent() {
        let _ = take_session_logout_request();
        assert!(!session_logout_requested());
        request_session_logout();
        request_session_logout();
        assert!(session_logout_requested());
        assert!(session_logout_requested());
        assert!(take_session_logout_request());
        assert!(!session_logout_requested());
        assert!(!take_session_logout_request());
    }

    #[test]
    fn requested_logout_writes_the_session_marker() {
        let marker = std::env::temp_dir().join(format!(
            "flamewm-x11-logout-marker-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_file(&marker);
        record_logout_marker(Some(marker.as_os_str()));
        assert_eq!(std::fs::read(&marker).unwrap(), b"logout\n");
        let _ = std::fs::remove_file(&marker);
        record_logout_marker(None);
        assert!(!marker.exists());
    }
}
