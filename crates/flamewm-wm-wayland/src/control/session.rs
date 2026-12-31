//! Logout and power capability checks for the session actions.

use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Whether this compositor may end the session itself.
///
/// Logout is only honest when the process chain is the one the session wrapper owns: the wrapper
/// started the compositor with `FLAMEWM_SESSION_LOGOUT_OWNER=1` and told it the wrapper's pid, and
/// the wrapper is still this process's parent. Anything else — a bare start, a reparented process,
/// an inherited variable — means there is no session to return, so the menu entry stays hidden
/// instead of offering an action that would do nothing.
pub(super) fn logout_supported() -> bool {
    managed_logout(
        std::env::var_os("FLAMEWM_SESSION_LOGOUT_OWNER").as_deref(),
        std::env::var_os("FLAMEWM_SESSION_SUPERVISOR_PID").as_deref(),
        rustix::process::getppid(),
    )
}

/// The wrapper claims ownership and names its own pid; that pid must be our parent.
pub(super) fn managed_logout(
    owner: Option<&std::ffi::OsStr>,
    supervisor: Option<&std::ffi::OsStr>,
    parent: Option<rustix::process::Pid>,
) -> bool {
    owner == Some(std::ffi::OsStr::new("1"))
        && supervisor
            .and_then(std::ffi::OsStr::to_str)
            .and_then(|pid| pid.parse::<i32>().ok())
            .and_then(rustix::process::Pid::from_raw)
            .is_some_and(|pid| Some(pid) == parent)
}

/// Environment variable naming the deliberate-logout marker. The session wrapper exports a fresh
/// path per session; writing the file lets the supervised chain tell a requested logout from a
/// crash instead of showing the recovery dialog.
pub(super) const LOGOUT_MARKER_ENV: &str = "FLAMEWM_SESSION_LOGOUT_MARKER";

/// Record a requested logout for the session wrapper. Best effort: a missing or unwritable marker
/// never blocks the logout itself.
pub(super) fn record_intentional_logout() {
    record_intentional_logout_at(std::env::var_os(LOGOUT_MARKER_ENV).as_deref());
}

/// Writes the marker the wrapper reads, under the wrapper's own directory rules: the marker's
/// directory must be private to this uid (see [`is_private_session_dir`]). The file is created
/// exclusively (`O_CREAT|O_EXCL`, which also refuses a symlink at the final path component) with
/// mode 0600. An existing file is left as it is, matching the X11 writer; the path is fresh per
/// session, so a stale file is never a new logout.
pub(super) fn record_intentional_logout_at(marker: Option<&std::ffi::OsStr>) {
    let Some(marker) = marker.filter(|marker| !marker.is_empty()) else {
        return;
    };
    let Some(dir) = Path::new(marker)
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
    else {
        return;
    };
    if !is_private_session_dir(dir) {
        return;
    }
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(marker)
        .and_then(|mut file| file.write_all(b"logout\n"));
}

/// The wrapper's directory test: an existing directory that is not a symlink, owned by the
/// effective uid, with no group or other permission bits. The wrapper only hands out such a
/// directory (its fallback is created 0700), so a marker outside one is refused rather than written.
fn is_private_session_dir(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|meta| {
        meta.file_type().is_dir()
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.permissions().mode().trailing_zeros() >= 6
    })
}

/// Hibernation needs a power command and a kernel that advertises disk sleep.
pub(super) fn hibernate_supported() -> bool {
    flamewm_api::session::power_command(flamewm_api::session::PowerVerb::Hibernate).is_some()
        && flamewm_api::session::hibernate_state_supported(
            &std::fs::read_to_string("/sys/power/state").unwrap_or_default(),
        )
}

#[cfg(test)]
mod logout_marker_tests {
    use std::ffi::OsStr;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use super::record_intentional_logout_at;

    /// A fresh directory under the temp dir with exactly the given mode (umask-independent).
    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-logout-marker-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir
    }

    fn set_dir_mode(dir: &Path, mode: u32) {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn requested_logout_writes_a_private_marker() {
        let dir = scratch_dir("write");
        let marker = dir.join("flamewm-logout-1");
        record_intentional_logout_at(Some(marker.as_os_str()));
        assert_eq!(std::fs::read(&marker).unwrap(), b"logout\n");
        let mode = std::fs::metadata(&marker).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_marker_is_left_as_it_is() {
        let dir = scratch_dir("stale");
        let marker = dir.join("flamewm-logout-1");
        std::fs::write(&marker, b"old\n").unwrap();
        record_intentional_logout_at(Some(marker.as_os_str()));
        assert_eq!(std::fs::read(&marker).unwrap(), b"old\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marker_is_never_written_through_a_symlink() {
        let dir = scratch_dir("symlink");
        let target = dir.join("target");
        let marker = dir.join("marker");
        std::fs::write(&target, b"keep\n").unwrap();
        std::os::unix::fs::symlink(&target, &marker).unwrap();
        record_intentional_logout_at(Some(marker.as_os_str()));
        assert_eq!(std::fs::read(&target).unwrap(), b"keep\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marker_is_refused_outside_a_private_directory() {
        let dir = scratch_dir("shared");
        set_dir_mode(&dir, 0o755);
        let marker = dir.join("flamewm-logout-1");
        record_intentional_logout_at(Some(marker.as_os_str()));
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_marker_named_writes_nothing() {
        record_intentional_logout_at(None);
        record_intentional_logout_at(Some(OsStr::new("")));
        // A bare name has an empty parent directory and must not land in the working directory.
        record_intentional_logout_at(Some(OsStr::new("flamewm-logout-bare")));
        assert!(!std::path::Path::new("flamewm-logout-bare").exists());
    }
}
