use super::*;
use flamewm_api::session::PowerVerb;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Mutex;

pub(super) const SESSION_SUPERVISOR_PID: &str = "FLAMEWM_SESSION_SUPERVISOR_PID";
pub(super) const SESSION_LOGOUT_OWNER: &str = "FLAMEWM_SESSION_LOGOUT_OWNER";
pub(super) const SESSION_LOGOUT_MARKER: &str = "FLAMEWM_SESSION_LOGOUT_MARKER";

pub(super) static SESSION_LOGOUT_REQUESTED: AtomicBool = AtomicBool::new(false);
static SESSION_POWER_REQUEST: Mutex<Option<PowerVerb>> = Mutex::new(None);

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

/// Asks the WM loop to start a logout. The loop first asks the application windows to close and
/// may still cancel, so the wrapper's marker is written only by [`commit_session_logout`].
pub fn request_session_logout() {
    SESSION_LOGOUT_REQUESTED.store(true, Ordering::Release);
}

/// Records the requested logout for the session wrapper, once the exit is committed.
pub fn commit_session_logout() {
    record_logout_marker(std::env::var_os(SESSION_LOGOUT_MARKER).as_deref());
}

/// Asks the WM loop to run a power transition (`reboot` or `poweroff`) after the windows close.
/// The last request wins: a power request is a single pending action.
pub fn request_session_power(verb: PowerVerb) {
    *SESSION_POWER_REQUEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(verb);
}

/// Takes the pending power request, if any.
pub fn take_session_power_request() -> Option<PowerVerb> {
    SESSION_POWER_REQUEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

/// Record the requested logout for the session wrapper. Best effort: a missing or unwritable
/// marker never blocks the logout itself.
///
/// The wrapper's directory is private to this uid. The file is created exclusively (`O_CREAT|O_EXCL`,
/// which also refuses a symlink at the final path component) with mode 0600. An existing marker is
/// left as it is, which matches the wrapper's reader: it accepts only a regular file, not a symlink.
pub(super) fn record_logout_marker(marker: Option<&OsStr>) {
    let Some(marker) = marker.filter(|marker| !marker.is_empty()) else {
        return;
    };
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(marker)
        .and_then(|mut file| file.write_all(b"logout\n"));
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

    #[test]
    fn logout_marker_is_never_written_through_a_symlink() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-x11-logout-link-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target");
        let marker = dir.join("marker");
        std::fs::write(&target, b"keep\n").unwrap();
        std::os::unix::fs::symlink(&target, &marker).unwrap();
        record_logout_marker(Some(marker.as_os_str()));
        assert_eq!(std::fs::read(&target).unwrap(), b"keep\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod session_power_request_tests {
    use flamewm_api::session::PowerVerb;

    use super::{request_session_power, take_session_power_request};

    #[test]
    fn a_power_request_is_taken_once_and_the_last_one_wins() {
        let _ = take_session_power_request();
        assert_eq!(take_session_power_request(), None);
        request_session_power(PowerVerb::Reboot);
        request_session_power(PowerVerb::Poweroff);
        assert_eq!(take_session_power_request(), Some(PowerVerb::Poweroff));
        assert_eq!(take_session_power_request(), None);
    }
}
