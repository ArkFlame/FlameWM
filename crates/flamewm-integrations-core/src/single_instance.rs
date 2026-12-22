//! Toggle-style single instance: a pid file names the open window of one program per session.
//! Launching again stops that process and exits, so the same shortcut opens and closes it.
//! Precedent: freedesktop/KDE `KDBusService` (one owner per app, later launches defer to it), reduced
//! to the pid-file form the shortcut toggle needs. A stale pid file (dead process, or a pid reused by
//! another program whose `comm` differs) is ignored.

use std::fs;
use std::io::{self, Read as _};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, Mode, OFlags, flock};
use rustix::process::{Pid, Signal, kill_process, test_kill_process};

/// Upper bound for a pid file read. A pid is at most a few bytes; anything longer is not ours.
const PID_FILE_READ_LIMIT: u64 = 64;

/// Reads at most `PID_FILE_READ_LIMIT` bytes of the pid file, so an oversized file is never read whole.
fn read_pid_file(path: &Path) -> std::io::Result<String> {
    let mut text = String::new();
    fs::File::open(path)?
        .take(PID_FILE_READ_LIMIT)
        .read_to_string(&mut text)?;
    Ok(text)
}

/// Result of claiming the session slot.
#[derive(Debug, PartialEq, Eq)]
pub enum Claim {
    /// This process owns the slot and should show its window.
    Owned,
    /// A previous window was open and has been stopped; this launch should exit.
    Toggled,
}

/// True when `pid` is alive and its `/proc/<pid>/comm` equals `comm` (the kernel-truncated name).
#[must_use]
pub fn is_live_program(pid: i32, proc_root: &Path, comm: &str) -> bool {
    if pid <= 0 {
        return false;
    }
    let Some(pid) = Pid::from_raw(pid) else {
        return false;
    };
    if test_kill_process(pid).is_err() {
        return false;
    }
    fs::read_to_string(proc_root.join(pid.as_raw_pid().to_string()).join("comm"))
        .is_ok_and(|text| text.trim_end() == comm)
}

/// Name of the lock file that serialises claims on `path` (`<path>.lock`, a sibling in the same directory).
fn claim_lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

/// Blocking exclusive `flock` on the claim's lock file, held until the returned descriptor drops.
/// `O_NOFOLLOW`: a symlink planted at the lock name is refused rather than locked through. Returns
/// `None` when the lock cannot be taken; the claim then runs unserialised, as it did before the lock.
fn lock_claim(path: &Path) -> Option<OwnedFd> {
    let fd = rustix::fs::open(
        claim_lock_path(path),
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .ok()?;
    flock(&fd, FlockOperation::LockExclusive).ok()?;
    Some(fd)
}

/// The pid recorded at `path` when that process is alive, runs `comm`, and is not `me`.
fn live_owner(path: &Path, proc_root: &Path, comm: &str, me: u32) -> Option<i32> {
    read_pid_file(path)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|&pid| pid > 0 && pid as u32 != me)
        .filter(|&pid| is_live_program(pid, proc_root, comm))
}

/// Creates the pid file exclusively. `Owned` is returned only when this call created it. A create
/// that loses to a live owner defers to that owner (`Toggled`), so two launches never open two windows.
fn record_owner(path: &Path, me: u32, proc_root: &Path, comm: &str) -> Claim {
    let create = || {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    };
    let mut created = create();
    if created
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::AlreadyExists)
    {
        if live_owner(path, proc_root, comm, me).is_some() {
            return Claim::Toggled;
        }
        // A stale file with no live owner (written by a launch that took no lock): replace it once.
        created = fs::remove_file(path).and_then(|()| create());
    }
    match created {
        Ok(mut file) => {
            use std::io::Write as _;
            let _ = file.write_all(format!("{me}\n").as_bytes());
            Claim::Owned
        }
        // The slot cannot be recorded (unwritable runtime dir, or a stale file this launch cannot
        // replace). Fail open and keep the window: exiting silently would be worse than a second window.
        Err(_) => Claim::Owned,
    }
}

/// Stops the open instance named by `path` if there is one, otherwise records this process as the open one.
#[must_use]
pub fn claim(path: &Path, proc_root: &Path, comm: &str) -> Claim {
    let me = std::process::id();
    // Held across the check, the stop and the create, so a second launch cannot see the slot free too.
    let _lock = lock_claim(path);
    if let Some(pid) = live_owner(path, proc_root, comm, me) {
        if let Some(pid) = Pid::from_raw(pid) {
            let _ = kill_process(pid, Signal::TERM);
        }
        let _ = fs::remove_file(path);
        return Claim::Toggled;
    }
    // Replace whatever sits at the path, then create it exclusively: `fs::write` would follow a
    // symlink planted at a predictable runtime-dir name and truncate its target.
    let _ = fs::remove_file(path);
    record_owner(path, me, proc_root, comm)
}

/// Removes the pid file when it still names this process.
pub fn release(path: &Path) {
    let me = std::process::id().to_string();
    if read_pid_file(path).is_ok_and(|text| text.trim() == me) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_or_foreign_pids_are_not_live() {
        let proc = std::env::temp_dir().join("single-instance-proc-test-none");
        assert!(!is_live_program(0, &proc, "x"));
        assert!(!is_live_program(-4, &proc, "x"));
        assert!(!is_live_program(i32::MAX, &proc, "x"));
    }

    #[test]
    fn claim_does_not_write_through_a_planted_symlink() {
        let dir =
            std::env::temp_dir().join(format!("single-instance-symlink-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let target = dir.join("victim");
        let lock = dir.join("lock");
        fs::write(&target, "keep").unwrap();
        let _ = fs::remove_file(&lock);
        std::os::unix::fs::symlink(&target, &lock).unwrap();
        assert_eq!(claim(&lock, &dir.join("no-proc"), "x"), Claim::Owned);
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lost_create_race_defers_to_live_owner() {
        let dir = std::env::temp_dir().join(format!("single-instance-race-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // The winner is this test process: live, and its fake `comm` matches. Nothing is signalled,
        // because the lost-race path never stops the owner.
        let winner = std::process::id();
        let proc_root = dir.join("proc");
        fs::create_dir_all(proc_root.join(winner.to_string())).unwrap();
        fs::write(proc_root.join(winner.to_string()).join("comm"), "winner\n").unwrap();
        let slot = dir.join("slot");
        fs::write(&slot, format!("{winner}\n")).unwrap();
        // `me` is a different launch than the winner; the create then fails with EEXIST.
        let me = winner.wrapping_add(1);
        assert_eq!(
            record_owner(&slot, me, &proc_root, "winner"),
            Claim::Toggled
        );
        assert_eq!(fs::read_to_string(&slot).unwrap(), format!("{winner}\n"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_over_a_stale_file_replaces_it_and_claims() {
        let dir =
            std::env::temp_dir().join(format!("single-instance-stale-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let slot = dir.join("slot");
        // A dead pid (no proc entry): the existing file is stale, so this launch must record itself.
        fs::write(&slot, format!("{}\n", i32::MAX)).unwrap();
        let me = std::process::id();
        assert_eq!(
            record_owner(&slot, me, &dir.join("no-proc"), "winner"),
            Claim::Owned
        );
        assert_eq!(fs::read_to_string(&slot).unwrap(), format!("{me}\n"));
        let _ = fs::remove_dir_all(&dir);
    }
}
