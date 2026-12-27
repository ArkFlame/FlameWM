use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

/// Holds the single-instance lock for as long as the value lives.
#[derive(Debug)]
pub struct InstanceGuard {
    _file: File,
}

#[derive(Debug)]
pub enum Acquire {
    Acquired(InstanceGuard),
    AlreadyRunning,
}

/// Takes an exclusive, non-blocking `flock` on `path`. The kernel releases it
/// when the process exits, so a crashed lock screen never wedges the next one.
///
/// `O_NOFOLLOW`: a symlink planted at the lock name fails the open instead of locking its target.
/// Mode 0600 on create: the lock file is private to the session user.
pub fn acquire(path: &Path) -> io::Result<Acquire> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Acquire::Acquired(InstanceGuard { _file: file })),
        Err(Errno::WOULDBLOCK) => Ok(Acquire::AlreadyRunning),
        Err(error) => Err(io::Error::from(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_reports_already_running_until_first_drops() {
        let dir = std::env::temp_dir().join(format!("flamewm-lock-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("flamewm-lock.pid");

        let first = match acquire(&path).unwrap() {
            Acquire::Acquired(guard) => guard,
            Acquire::AlreadyRunning => panic!("first instance must acquire"),
        };
        assert!(matches!(acquire(&path).unwrap(), Acquire::AlreadyRunning));
        drop(first);
        assert!(matches!(acquire(&path).unwrap(), Acquire::Acquired(_)));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn symlink_at_lock_name_is_refused_and_its_target_is_not_created() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-lock-symlink-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target");
        let path = dir.join("flamewm-lock.pid");
        std::os::unix::fs::symlink(&target, &path).unwrap();

        assert!(acquire(&path).is_err());
        assert!(!target.exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
