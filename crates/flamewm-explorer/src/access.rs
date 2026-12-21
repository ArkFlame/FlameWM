//! Permission diagnosis for the explorer. A failed open, delete or listing is turned into a plain
//! "Permission denied" model (who owns the entry, its mode, the likely reason and the fixes that
//! are safe to offer). The decisions are pure so they stay unit-testable; the few side effects
//! (chmod of our own entries, the polkit command line) are small and explicit.
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Why the access failed, in the words shown to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Another user owns the entry and its mode gives us no access.
    NotOwner,
    /// We own the entry but its mode blocks us (for example mode 000).
    OwnerBlocked,
    /// The filesystem is mounted read-only.
    ReadOnlyFilesystem,
    /// The error did not match a known case.
    Unknown,
}

/// What the user may ask for. `FixPermissions` and `TakeOwnership` never store a password:
/// the second one runs through polkit (`pkexec`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    FixPermissions,
    TakeOwnership,
    DeleteAsAdministrator,
}

impl Fix {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::FixPermissions => "Fix permissions",
            Self::TakeOwnership => "Take ownership",
            Self::DeleteAsAdministrator => "Delete as administrator",
        }
    }
}

/// The operation that failed; decides which fixes make sense.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Open,
    Delete,
}

/// Filesystem facts for one entry, read with `symlink_metadata`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub is_dir: bool,
}

/// The popup model: everything the acknowledge dialog shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnosis {
    pub path: PathBuf,
    pub title: &'static str,
    pub owner: String,
    pub mode: String,
    pub reason: Reason,
    pub message: String,
    pub fixes: Vec<Fix>,
}

/// True for errors that mean "you may not do this here" (the popup case).
#[must_use]
pub fn is_access_error(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
    )
}

/// `drwxr-xr-x` style rendering of the low nine mode bits plus the type flag.
#[must_use]
pub fn mode_string(mode: u32, is_dir: bool) -> String {
    let mut out = String::with_capacity(10);
    out.push(if is_dir { 'd' } else { '-' });
    for (bit, ch) in [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ] {
        out.push(if mode & bit != 0 { ch } else { '-' });
    }
    out
}

/// Decides the reason and fixes from the error kind, the entry facts and the current user.
/// `ErrorKind::ReadOnlyFilesystem` (`EROFS`) is reported as its own reason with no fix.
#[must_use]
pub fn diagnose(
    path: &Path,
    kind: ErrorKind,
    facts: Option<Facts>,
    current_uid: u32,
    owner_label: String,
    operation: Operation,
) -> Diagnosis {
    let mode = facts.map_or_else(|| String::from("?"), |f| mode_string(f.mode, f.is_dir));
    if kind == ErrorKind::ReadOnlyFilesystem {
        return Diagnosis {
            path: path.to_path_buf(),
            title: "Permission denied",
            owner: owner_label,
            mode,
            reason: Reason::ReadOnlyFilesystem,
            message: "This filesystem is mounted read-only, so nothing can be changed here.".into(),
            fixes: Vec::new(),
        };
    }
    let Some(f) = facts else {
        return Diagnosis {
            path: path.to_path_buf(),
            title: "Permission denied",
            owner: owner_label,
            mode,
            reason: Reason::Unknown,
            message: "The system refused access and the entry's details could not be read.".into(),
            fixes: Vec::new(),
        };
    };
    let owned = f.uid == current_uid;
    let mut fixes = Vec::new();
    let (reason, message) = if owned {
        // A folder we own with a mode that blocks listing or entering: our own chmod repairs it.
        fixes.push(Fix::FixPermissions);
        (
            Reason::OwnerBlocked,
            "You own this item, but its permissions block access. Fix permissions adds read, write and search for you.".to_owned(),
        )
    } else {
        fixes.push(Fix::TakeOwnership);
        (
            Reason::NotOwner,
            "You are not the owner of this item, and its permissions do not allow your access."
                .to_owned(),
        )
    };
    if operation == Operation::Delete && f.is_dir && !owned {
        fixes.push(Fix::DeleteAsAdministrator);
    }
    Diagnosis {
        path: path.to_path_buf(),
        title: "Permission denied",
        owner: owner_label,
        mode,
        reason,
        message,
        fixes,
    }
}

/// Reads the entry facts for `path` with `symlink_metadata`, bounded by the probe deadline (a hung
/// mount reads as missing). Missing and timed-out entries give `None`.
#[must_use]
pub fn facts_of(path: &Path) -> Option<Facts> {
    let meta = crate::probe::symlink_metadata(path).ok()?;
    Some(Facts {
        uid: meta.uid(),
        gid: meta.gid(),
        mode: meta.permissions().mode(),
        is_dir: meta.is_dir(),
    })
}

/// `name:group` for the owner, or the numeric ids when the account names are not known.
#[must_use]
pub fn owner_label(uid: u32, gid: u32) -> String {
    let user = name_for_id("/etc/passwd", uid).unwrap_or_else(|| uid.to_string());
    let group = name_for_id("/etc/group", gid).unwrap_or_else(|| gid.to_string());
    format!("{user}:{group}")
}

/// Looks up the name of `id` in a passwd/group style file (`name:x:id:...`).
#[must_use]
pub fn name_for_id(file: &str, id: u32) -> Option<String> {
    let text = fs::read_to_string(file).ok()?;
    name_in_db(&text, id)
}

/// Pure part of `name_for_id`.
#[must_use]
pub fn name_in_db(text: &str, id: u32) -> Option<String> {
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _password = fields.next()?;
        let value: u32 = fields.next()?.parse().ok()?;
        (value == id && !name.is_empty()).then(|| name.to_owned())
    })
}

/// Real uid and gid of this process, from `/proc/self/status`.
#[must_use]
pub fn current_ids() -> (u32, u32) {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    (
        id_from_status(&status, "Uid:").unwrap_or(u32::MAX),
        id_from_status(&status, "Gid:").unwrap_or(u32::MAX),
    )
}

fn id_from_status(status: &str, key: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .and_then(|values| values.split_whitespace().next())
        .and_then(|value| value.parse().ok())
}

/// Builds the full popup model for a failed access to `path`.
#[must_use]
pub fn diagnose_path(path: &Path, kind: ErrorKind, operation: Operation) -> Diagnosis {
    let (uid, _) = current_ids();
    let facts = facts_of(path);
    let label = facts.map_or_else(String::new, |f| owner_label(f.uid, f.gid));
    diagnose(path, kind, facts, uid, label, operation)
}

/// Adds the owner's read, write and search bits to a directory the current user owns, then
/// does the same for each owned subdirectory, so a later `remove_dir_all` can walk the tree.
/// Entries owned by someone else are left alone. Errors are returned for the top entry only.
pub fn unlock_owned_tree(path: &Path) -> io::Result<()> {
    let (uid, _) = current_ids();
    unlock_tree(path, uid, true)
}

fn unlock_tree(path: &Path, uid: u32, top: bool) -> io::Result<()> {
    // Iterative: a deeply nested tree must not exhaust the stack.
    let mut pending = match unlock_entry(path, uid, top)? {
        Some(children) => children,
        None => return Ok(()),
    };
    while let Some(path) = pending.pop() {
        // Errors below the top entry are ignored, as the recursive version did.
        if let Ok(Some(children)) = unlock_entry(&path, uid, false) {
            pending.extend(children);
        }
    }
    Ok(())
}

/// Unlocks one owned entry and returns its subdirectories, still to visit.
fn unlock_entry(path: &Path, uid: u32, top: bool) -> io::Result<Option<Vec<PathBuf>>> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || meta.uid() != uid {
        return if top {
            Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "not owned by you",
            ))
        } else {
            Ok(None)
        };
    }
    let mode = meta.permissions().mode();
    if meta.is_dir() && mode & 0o700 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700))
            .or_else(|e| if top { Err(e) } else { Ok(()) })?;
    }
    Ok(meta
        .is_dir()
        .then(|| fs::read_dir(path))
        .and_then(Result::ok)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect()))
}

/// Command line for a polkit fix. The path is an argument, never a shell string.
#[must_use]
pub fn pkexec_args(fix: Fix, path: &Path, uid: u32, gid: u32) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec!["pkexec".into()];
    match fix {
        Fix::FixPermissions => {
            args.extend(["chmod", "-R", "u+rwX", "--"].map(Into::into));
        }
        Fix::TakeOwnership => {
            args.extend(["chown", "-R"].map(Into::into));
            args.push(format!("{uid}:{gid}").into());
            args.push("--".into());
        }
        Fix::DeleteAsAdministrator => {
            args.extend(["rm", "-rf", "--"].map(Into::into));
        }
    }
    args.push(path.as_os_str().to_owned());
    args
}

/// Runs a polkit fix and returns a status line. Blocking: call it off the UI thread.
pub fn run_pkexec(fix: Fix, path: &Path) -> Result<String, String> {
    let (uid, gid) = current_ids();
    let argv = pkexec_args(fix, path, uid, gid);
    let (program, rest) = argv.split_first().ok_or("empty command")?;
    let output = Command::new(program)
        .args(rest)
        // Keep the child's stdin as before: a text polkit agent, if one is in use, prompts there.
        .stdin(std::process::Stdio::inherit())
        .output()
        .map_err(|e| format!("{} could not start: {e}", fix.label()))?;
    if output.status.success() {
        Ok(format!("{} done: {}", fix.label(), path.display()))
    } else {
        Err(format!(
            "{} failed for {}: {}",
            fix.label(),
            path.display(),
            pkexec_failure(output.status.code(), &output.stderr)
        ))
    }
}

/// One-line reason for a failed `pkexec` run. The helper's stderr is the only place the real cause
/// appears ("Request dismissed", "Not authorized", a missing agent), so it is kept with control
/// characters flattened and the text bounded. The exit code names the two documented cases: 126
/// when authorization was refused or cancelled, 127 when pkexec or the command could not run.
fn pkexec_failure(code: Option<i32>, stderr: &[u8]) -> String {
    // One pass: control characters and whitespace collapse to single spaces, capped at 240 chars.
    let lossy = String::from_utf8_lossy(stderr);
    let mut detail = String::with_capacity(240.min(lossy.len()));
    let mut count = 0usize;
    let mut pending_space = false;
    for c in lossy.chars() {
        if c.is_whitespace() || c.is_control() {
            pending_space = !detail.is_empty();
            continue;
        }
        if pending_space {
            if count == 240 {
                break;
            }
            detail.push(' ');
            count += 1;
            pending_space = false;
        }
        if count == 240 {
            break;
        }
        detail.push(c);
        count += 1;
    }
    let cause = match code {
        Some(126) => Some("authentication was cancelled or not permitted"),
        Some(127) => Some("pkexec or the command was not found"),
        _ => None,
    };
    match (cause, detail.is_empty()) {
        (Some(cause), true) => format!("{cause} (exit {code:?})"),
        (Some(cause), false) => format!("{cause} (exit {code:?}): {detail}"),
        (None, true) => format!("exit {code:?}"),
        (None, false) => format!("exit {code:?}: {detail}"),
    }
}

/// True when a folder's mode keeps the current user out (listing or entering it). Only the owner
/// bits are used for our own entries; for others the "other" bits decide, so group-only access
/// shows as locked (a known approximation: group membership is not resolved here).
#[must_use]
pub fn blocks_user(mode: u32, owner_uid: u32, current_uid: u32) -> bool {
    if owner_uid == current_uid {
        mode & 0o700 != 0o700
    } else {
        mode & 0o005 != 0o005
    }
}

/// Failures from the worker layer lose their `ErrorKind` when they are turned into status text,
/// so the text (`strerror`: "Permission denied", "Read-only file system") is the signal used.
#[must_use]
pub fn message_is_access_denied(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("permission denied") || lower.contains("read-only file system")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn facts(uid: u32, mode: u32, is_dir: bool) -> Facts {
        Facts {
            uid,
            gid: 1000,
            mode,
            is_dir,
        }
    }

    #[test]
    fn mode_string_renders_type_and_bits() {
        assert_eq!(mode_string(0o755, true), "drwxr-xr-x");
        assert_eq!(mode_string(0o000, true), "d---------");
        assert_eq!(mode_string(0o640, false), "-rw-r-----");
    }

    #[test]
    fn owned_blocked_folder_offers_fix_permissions_only() {
        let d = diagnose(
            Path::new("/x/New Folder"),
            ErrorKind::PermissionDenied,
            Some(facts(1000, 0o000, true)),
            1000,
            "linsaftw:linsaftw".into(),
            Operation::Delete,
        );
        assert_eq!(d.reason, Reason::OwnerBlocked);
        assert_eq!(d.fixes, vec![Fix::FixPermissions]);
        assert_eq!(d.mode, "d---------");
        assert_eq!(d.title, "Permission denied");
    }

    #[test]
    fn foreign_folder_offers_take_ownership_and_admin_delete() {
        let open = diagnose(
            Path::new("/x/root-made"),
            ErrorKind::PermissionDenied,
            Some(facts(0, 0o755, true)),
            1000,
            "root:root".into(),
            Operation::Open,
        );
        assert_eq!(open.reason, Reason::NotOwner);
        assert_eq!(open.fixes, vec![Fix::TakeOwnership]);
        let delete = diagnose(
            Path::new("/x/root-made"),
            ErrorKind::PermissionDenied,
            Some(facts(0, 0o755, true)),
            1000,
            "root:root".into(),
            Operation::Delete,
        );
        assert_eq!(
            delete.fixes,
            vec![Fix::TakeOwnership, Fix::DeleteAsAdministrator]
        );
        assert!(delete.owner == "root:root" && delete.mode == "drwxr-xr-x");
    }

    #[test]
    fn read_only_filesystem_offers_no_fix() {
        let d = diagnose(
            Path::new("/ro/x"),
            ErrorKind::ReadOnlyFilesystem,
            Some(facts(1000, 0o755, true)),
            1000,
            "linsaftw:linsaftw".into(),
            Operation::Open,
        );
        assert_eq!(d.reason, Reason::ReadOnlyFilesystem);
        assert_eq!(d.fixes.len(), 0);
        assert!(is_access_error(ErrorKind::ReadOnlyFilesystem));
        assert!(!is_access_error(ErrorKind::NotFound));
    }

    #[test]
    fn unknown_facts_still_produce_a_popup() {
        let d = diagnose(
            Path::new("/gone"),
            ErrorKind::PermissionDenied,
            None,
            1000,
            String::new(),
            Operation::Open,
        );
        assert_eq!(d.reason, Reason::Unknown);
        assert_eq!(d.fixes.len(), 0);
    }

    #[test]
    fn passwd_lookup_and_status_ids_parse() {
        let db = "root:x:0:0:root:/root:/bin/bash\nlinsaftw:x:1000:1000::/home/linsaftw:/bin/zsh\n";
        assert_eq!(name_in_db(db, 1000).as_deref(), Some("linsaftw"));
        assert_eq!(name_in_db(db, 4242), None);
        let status = "Name:\tx\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(id_from_status(status, "Uid:"), Some(1000));
        assert_eq!(id_from_status(status, "Gid:"), Some(1000));
    }

    #[test]
    fn pkexec_argv_keeps_the_path_as_one_argument() {
        let path = Path::new("/run/media/x/New Folder\u{a0}; rm");
        let args = pkexec_args(Fix::TakeOwnership, path, 1000, 1000);
        assert_eq!(args[0], "pkexec");
        assert_eq!(args[1], "chown");
        assert_eq!(args[3], "1000:1000");
        assert_eq!(args.last().unwrap(), path.as_os_str());
        let delete = pkexec_args(Fix::DeleteAsAdministrator, path, 1000, 1000);
        assert_eq!(delete[1].to_str(), Some("rm"));
        assert_eq!(delete[2].to_str(), Some("-rf"));
    }

    #[test]
    fn owner_can_unlock_and_remove_a_blocked_folder() {
        let root = std::env::temp_dir().join(format!("flamewm-access-{}", std::process::id()));
        let inner = root.join("New Folder");
        let child = inner.join("child");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("f.txt"), b"x").unwrap();
        fs::set_permissions(&child, fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(&inner, fs::Permissions::from_mode(0o000)).unwrap();
        // Before unlocking, listing the folder is refused, which is what the popup reports.
        assert!(is_access_error(fs::read_dir(&inner).err().unwrap().kind()));
        unlock_owned_tree(&inner).unwrap();
        assert!(fs::remove_dir_all(&root).is_ok());
        assert!(!root.exists());
    }

    #[test]
    fn diagnose_path_on_an_owned_blocked_folder_offers_fix() {
        let root = std::env::temp_dir().join(format!("flamewm-access-diag-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o000)).unwrap();
        let d = diagnose_path(&root, ErrorKind::PermissionDenied, Operation::Open);
        assert_eq!(d.reason, Reason::OwnerBlocked);
        assert_eq!(d.fixes, vec![Fix::FixPermissions]);
        unlock_owned_tree(&root).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_folder_that_cannot_be_searched_still_lists_every_name() {
        // Root ignores mode bits, so the refusal this test needs cannot happen there.
        if current_ids().0 == 0 {
            return;
        }
        let root = std::env::temp_dir().join(format!("flamewm-access-list-{}", std::process::id()));
        let outer = root.join("outer");
        fs::create_dir_all(outer.join("sub")).unwrap();
        fs::write(outer.join("a.txt"), b"x").unwrap();
        // Read without search: readdir works, but stat of each child is refused.
        fs::set_permissions(&outer, fs::Permissions::from_mode(0o400)).unwrap();
        let mut rows = Vec::new();
        let result = crate::list_directory_streamed(&outer, true, |batch| {
            rows.extend(batch);
            true
        });
        // The lock badge is a fill fact: the streamed rows are typed, then the fill stats each one.
        crate::fill_entry_facts_cancellable(&mut rows, || 0..0, |_| true, || false);
        let mut names: Vec<(String, bool, bool)> = rows
            .into_iter()
            .map(|entry| (entry.name, entry.directory, entry.locked))
            .collect();
        fs::set_permissions(&outer, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            result.is_ok(),
            "listing must not fail on one unsearchable folder: {result:?}"
        );
        names.sort();
        assert_eq!(
            names,
            vec![
                ("a.txt".to_owned(), false, false),
                ("sub".to_owned(), true, true),
            ]
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
