//! Per-user directories: creation with the right mode, and detection of entries another account owns
//! (a root-run first launch, a `sudo` installer writing under a home folder).
//!
//! Rules, following what KDE does with its own config and cache trees:
//! - the startup walk repairs only the mode of entries the current user owns (add `rwx` for the owner
//!   on a directory that blocks it), never the owner;
//! - an entry owned by another account is reported with the command the user runs themselves, and
//!   nothing in this module ever chowns or escalates privileges.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::paths::xdg_dir;
use crate::shell::single_quote;

/// Whether an entry belongs to the current account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ownership {
    Own,
    Foreign { uid: u32 },
}

/// Pure owner decision.
#[must_use]
pub const fn ownership(owner_uid: u32, current_uid: u32) -> Ownership {
    if owner_uid == current_uid {
        Ownership::Own
    } else {
        Ownership::Foreign { uid: owner_uid }
    }
}

/// Real uid of this process, read from `/proc/self/status`. `None` when it cannot be read.
#[must_use]
pub fn current_uid() -> Option<u32> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    uid_from_status(&status)
}

/// Pure parse of the `Uid:` line (real, effective, saved, filesystem uid; the first is real).
#[must_use]
pub fn uid_from_status(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|values| values.split_whitespace().next())
        .and_then(|value| value.parse().ok())
}

/// The mode the owner needs to list and write a directory it owns: `rwx` for the owner.
/// `None` when the owner already has those bits.
#[must_use]
pub const fn owner_repair(mode: u32) -> Option<u32> {
    if mode & 0o700 == 0o700 {
        None
    } else {
        Some(mode | 0o700)
    }
}

/// Login name for `uid` from `/etc/passwd`; `None` when it cannot be resolved.
#[must_use]
pub fn user_name_for_uid(uid: u32) -> Option<String> {
    let passwd = fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _password = fields.next()?;
        let parsed_uid = fields.next()?.parse::<u32>().ok()?;
        (parsed_uid == uid && !name.is_empty()).then(|| name.to_owned())
    })
}

/// The message for an entry another account owns. It names the owner and the command to run.
/// The chown target is the current login name, not `$USER`: sudo sets that variable to `root`.
#[must_use]
pub fn foreign_message(path: &Path, owner_uid: u32) -> String {
    let target = current_uid()
        .and_then(user_name_for_uid)
        .map_or_else(|| "\"$USER\"".to_owned(), |name| single_quote(&name));
    format!(
        "Permission denied: {} belongs to uid {owner_uid}, not you. Run `sudo chown -R {target} {}` to take it back.",
        path.display(),
        single_quote(&path.to_string_lossy())
    )
}

/// Result of the startup walk over the user's own flamewm trees.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TreeReport {
    /// Owner-blocked directories whose owner bits were repaired (the user's own entries only).
    pub repaired: Vec<PathBuf>,
    /// Entries another account owns; the user is shown the command to fix them.
    pub foreign: Vec<(PathBuf, u32)>,
}

/// The flamewm roots under the user's XDG config, cache, data and state directories.
#[must_use]
pub fn flamewm_user_roots() -> Vec<PathBuf> {
    [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_CACHE_HOME", ".cache"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
    ]
    .into_iter()
    .filter_map(|(var, relative)| xdg_dir(var, relative))
    .map(|base| base.join("flamewm"))
    .collect()
}

/// Walks `roots` for the current user (at most `max_depth` levels below each root, `max_entries`
/// entries in all). Owner-blocked directories the user owns get their owner bits repaired. Foreign
/// entries are reported and not descended into. Symlinks are never followed.
#[must_use]
pub fn check_user_trees(roots: &[PathBuf], max_depth: usize, max_entries: usize) -> TreeReport {
    // Without a known uid every entry would look foreign, so the user would be told to chown files
    // they own. Report nothing instead.
    let Some(uid) = current_uid() else {
        return TreeReport::default();
    };
    check_trees_for(roots, uid, max_depth, max_entries)
}

fn check_trees_for(
    roots: &[PathBuf],
    uid: u32,
    max_depth: usize,
    max_entries: usize,
) -> TreeReport {
    let mut report = TreeReport::default();
    let mut budget = max_entries;
    for root in roots {
        walk(root, uid, max_depth, &mut budget, &mut report);
    }
    report
}

fn walk(path: &Path, uid: u32, depth: usize, budget: &mut usize, report: &mut TreeReport) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    match ownership(meta.uid(), uid) {
        Ownership::Foreign { uid: owner } => {
            report.foreign.push((path.to_path_buf(), owner));
            return;
        }
        Ownership::Own => {}
    }
    if !meta.is_dir() {
        return;
    }
    if let Some(mode) = owner_repair(meta.permissions().mode())
        && fs::set_permissions(path, fs::Permissions::from_mode(mode)).is_ok()
    {
        report.repaired.push(path.to_path_buf());
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        walk(&entry.path(), uid, depth - 1, budget, report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flamewm-user-dirs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn ownership_is_own_only_for_the_same_uid() {
        assert_eq!(ownership(1000, 1000), Ownership::Own);
        assert_eq!(ownership(0, 1000), Ownership::Foreign { uid: 0 });
    }

    #[test]
    fn uid_is_the_first_field_of_the_status_line() {
        let status = "Name:\tflamewm\nUid:\t1000\t0\t1000\t1000\nGid:\t1000\n";
        assert_eq!(uid_from_status(status), Some(1000));
        assert_eq!(uid_from_status("Name:\tx\n"), None);
    }

    #[test]
    fn owner_repair_adds_rwx_only_when_missing() {
        assert_eq!(owner_repair(0o755), None);
        assert_eq!(owner_repair(0o500), Some(0o700));
        assert_eq!(owner_repair(0o000), Some(0o700));
    }

    #[test]
    fn shell_quote_survives_spaces_and_quotes() {
        assert_eq!(single_quote("/home/a b/it's"), "'/home/a b/it'\\''s'");
    }

    #[test]
    fn foreign_message_names_owner_and_a_chown_the_user_runs() {
        let text = foreign_message(Path::new("/home/u/.config/flamewm"), 0);
        assert!(text.starts_with("Permission denied: /home/u/.config/flamewm belongs to uid 0"));
        assert!(text.contains("sudo chown -R "));
        assert!(text.contains("'/home/u/.config/flamewm'"));
        match current_uid().and_then(user_name_for_uid) {
            Some(name) => {
                assert!(text.contains(&format!("sudo chown -R '{name}' ")));
                assert!(!text.contains("$USER"));
            }
            None => assert!(text.contains("sudo chown -R \"$USER\" ")),
        }
    }

    #[test]
    fn walk_repairs_own_blocked_directories_and_reports_foreign_entries() {
        let root = temp("walk");
        let blocked = root.join("blocked");
        fs::create_dir_all(&blocked).unwrap();
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o500)).unwrap();
        let uid = current_uid().unwrap_or(u32::MAX);
        let report = check_trees_for(std::slice::from_ref(&root), uid, 3, 100);
        assert!(report.repaired.contains(&blocked));
        assert_eq!(report.foreign, Vec::<(PathBuf, u32)>::new());
        let mode = fs::metadata(&blocked).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o700, 0o700);

        // With a uid that owns nothing here, every entry is reported as foreign and left alone.
        let other = uid.wrapping_add(1);
        let foreign = check_trees_for(std::slice::from_ref(&root), other, 3, 100);
        assert_eq!(foreign.foreign, vec![(root.clone(), uid)]);
        assert_eq!(foreign.repaired, Vec::<PathBuf>::new());
        fs::remove_dir_all(&root).unwrap();
    }
}
