//! Which files the explorer may offer to run, and the identity the Run prompt saw of one, so a run that
//! follows a prompt refuses a file that changed in between.
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use rustix::fs::{StatVfsMountFlags, statvfs};

/// The file a Run prompt was shown for: device, inode, size and modification time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunIdentity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
}

/// The identity of `path` when it is a regular file with at least one execute bit. Symlinks count as
/// their target, as `flamewm_api::paths::is_executable_file` decides. `None` for anything else.
#[must_use]
pub fn run_identity(path: &Path) -> Option<RunIdentity> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return None;
    }
    Some(RunIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
        size: meta.size(),
        mtime: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
    })
}

/// Whether a mount with these flags lets its programs run. A no-exec mount (`ST_NOEXEC`) refuses every
/// program, so offering to run a file there could only fail.
#[must_use]
pub fn mount_allows_exec(flags: StatVfsMountFlags) -> bool {
    !flags.contains(StatVfsMountFlags::NOEXEC)
}

/// [`mount_allows_exec`] for the mount that holds `path`. A path that cannot be inspected counts as
/// runnable: a refusal must not rest on a failed probe, and a failed spawn reports itself.
#[must_use]
pub fn path_allows_exec(path: &Path) -> bool {
    match statvfs(path) {
        Ok(vfs) => mount_allows_exec(vfs.f_flag),
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    /// A fresh scratch directory for one test, removed before it is reused.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-run-file-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    fn write_with_mode(path: &Path, body: &str, mode: u32) {
        fs::write(path, body).expect("write file");
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set mode");
    }

    #[test]
    fn a_regular_file_with_an_execute_bit_has_an_identity() {
        let dir = scratch("exec-bit");
        let script = dir.join("run.sh");
        write_with_mode(&script, "#!/bin/sh\nexit 0\n", 0o755);
        assert!(run_identity(&script).is_some());
        // Any one execute bit is enough; the owner-only bit is the common case.
        let owner_only = dir.join("owner.sh");
        write_with_mode(&owner_only, "#!/bin/sh\n", 0o600 | 0o100);
        assert!(run_identity(&owner_only).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_text_file_without_an_execute_bit_has_no_identity() {
        let dir = scratch("no-exec-bit");
        let notes = dir.join("notes.txt");
        write_with_mode(&notes, "#!/bin/sh\necho not run from a text file\n", 0o644);
        assert_eq!(run_identity(&notes), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_or_a_missing_path_has_no_identity() {
        let dir = scratch("dir-and-missing");
        // A directory can carry execute bits (search permission) and is still never a program.
        assert_eq!(run_identity(&dir), None);
        assert_eq!(run_identity(&dir.join("absent")), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_symlink_counts_as_its_target() {
        let dir = scratch("symlink");
        let target = dir.join("tool");
        write_with_mode(&target, "#!/bin/sh\n", 0o755);
        let link = dir.join("tool-link");
        symlink(&target, &link).expect("symlink");
        assert_eq!(run_identity(&link), run_identity(&target));
        assert!(run_identity(&link).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rewriting_the_file_changes_its_identity() {
        let dir = scratch("rewritten");
        let script = dir.join("run.sh");
        write_with_mode(&script, "#!/bin/sh\nexit 0\n", 0o755);
        let shown = run_identity(&script).expect("executable");
        // Same inode, different size: the prompt's identity no longer matches.
        fs::write(&script, "#!/bin/sh\nrm -rf $HOME\n").expect("rewrite");
        assert_ne!(run_identity(&script), Some(shown));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replacing_the_file_changes_its_identity() {
        let dir = scratch("replaced");
        let script = dir.join("run.sh");
        write_with_mode(&script, "#!/bin/sh\nexit 0\n", 0o755);
        let shown = run_identity(&script).expect("executable");
        // A new file under the same name has a new inode even when its bytes match.
        let replacement = dir.join("replacement");
        write_with_mode(&replacement, "#!/bin/sh\nexit 0\n", 0o755);
        fs::rename(&replacement, &script).expect("rename over");
        assert_ne!(run_identity(&script), Some(shown));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_no_exec_mount_refuses_programs_and_others_allow_them() {
        assert!(!mount_allows_exec(StatVfsMountFlags::NOEXEC));
        assert!(!mount_allows_exec(
            StatVfsMountFlags::NOEXEC | StatVfsMountFlags::NOSUID
        ));
        assert!(mount_allows_exec(StatVfsMountFlags::empty()));
        assert!(mount_allows_exec(StatVfsMountFlags::NOSUID));
    }

    #[test]
    fn a_path_that_cannot_be_inspected_is_treated_as_runnable() {
        assert!(path_allows_exec(Path::new(
            "/nonexistent/flamewm-run-file-probe"
        )));
    }
}
