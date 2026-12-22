//! Safe persistence for the settings file.
//!
//! File IO only: the key tables and validation rules stay with `ProductSettings`. Every write goes
//! through the existing atomic writer (unique sibling temp, fsync, rename, fsync parent), so a
//! crash or a competing writer can never leave a partial settings file. A failed write never
//! propagates: the in-memory settings remain authoritative and the outcome carries the notice.
//! Printing is the caller's job, so the settings writer can report each distinct failure once.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use flamewm_api::safe_config::quarantine_before_save;

use super::{ConfigStore, ProductSettings};

/// Mode the atomic writer gives every settings file (`mode(0o600)` in `storage.rs`).
const SETTINGS_FILE_MODE: u32 = 0o600;

/// Outcome of a persistence attempt. `Degraded` carries the notice for the caller to report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PersistOutcome {
    Durable,
    Degraded(String),
}

/// Pure check that `path` can be handed to the atomic writer.
pub(crate) fn is_writable_target(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.file_name().is_some()
}

/// Pure sibling temp name used for a write attempt, mirroring the atomic writer's scheme.
#[allow(dead_code)] // clippy: no caller yet; the atomic writer does not call it
pub(crate) fn temp_name(path: &Path, pid: u32, sequence: u64) -> Option<PathBuf> {
    let file_name = path.file_name()?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut name = file_name.to_os_string();
    name.push(format!(".{pid}.{sequence}.tmp"));
    Some(parent.join(name))
}

/// True when `name` is a temp file left by a writer with this pid. Pure: no filesystem access.
pub(crate) fn is_own_temp(name: &std::ffi::OsStr, pid: u32) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    // Exact `<file>.<pid>.<sequence>.tmp` shape written by `temp_name`. Parsing it (instead of a
    // substring test) never matches an unrelated file that merely has `.tmp` and the pid inside.
    let Some(stem) = name.strip_suffix(".tmp") else {
        return false;
    };
    let Some((stem, sequence)) = stem.rsplit_once('.') else {
        return false;
    };
    if sequence.is_empty() || !sequence.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let Some((file, owner)) = stem.rsplit_once('.') else {
        return false;
    };
    !file.is_empty() && owner.parse::<u32>() == Ok(pid)
}

/// Build the single-line notice for a failed write. Pure: no printing, no IO.
pub(crate) fn degraded_notice(path: &Path, reason: &str) -> String {
    format!(
        "flamewm: could not persist settings {} ({}); keeping in-memory settings",
        path.display(),
        reason
    )
}

/// True when `path` already holds exactly `text` with the owned mode. A missing, unreadable,
/// symlinked, non-regular, wrong-length or wrong-mode file never matches, so the write repairs it.
pub(crate) fn already_persisted(path: &Path, text: &str) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file()
        || meta.len() != text.len() as u64
        || meta.permissions().mode() & 0o777 != SETTINGS_FILE_MODE
    {
        return false;
    }
    fs::read_to_string(path).is_ok_and(|current| current == text)
}

/// Persist `snapshot` atomically, degrading to in-memory settings on any failure.
///
/// Validation, an empty path and an unwritable config directory (including a read-only home) all
/// return [`PersistOutcome::Degraded`] with the notice; nothing is returned as an error that could
/// abort a settings transaction or shutdown. Concurrent writers are serialized by the atomic
/// rename: the last completed write wins and readers only ever see a whole file.
pub(crate) fn persist_settings(path: &Path, snapshot: &ProductSettings) -> PersistOutcome {
    if let Err(error) = snapshot.validate() {
        return PersistOutcome::Degraded(degraded_notice(path, &error.message));
    }
    if !is_writable_target(path) {
        return PersistOutcome::Degraded(degraded_notice(path, "no file path"));
    }
    let text = ConfigStore::serialize(snapshot);
    // The reader quarantines anything above the limit, so refuse to write such a file at all.
    if text.len() as u64 > flamewm_api::safe_config::MAX_CONFIG_BYTES {
        return PersistOutcome::Degraded(degraded_notice(
            path,
            "settings exceed the config size limit",
        ));
    }
    // Identical text already on disk: skip the write, fsync and rename.
    if already_persisted(path, &text) {
        return PersistOutcome::Durable;
    }
    // Bad bytes on disk (a hand edit or truncation since startup) are moved aside before the
    // replace, never overwritten. A blank file counts as bad, as it does at load time.
    let usable = |current: &str| {
        !current.trim().is_empty()
            && ConfigStore::default()
                .parse_snapshot_clamped(current)
                .is_ok()
    };
    if let Err(error) = quarantine_before_save(path, usable) {
        return PersistOutcome::Degraded(degraded_notice(path, &error.to_string()));
    }
    match crate::storage::write_atomic_text(path, &text) {
        Ok(()) => PersistOutcome::Durable,
        Err(error) => PersistOutcome::Degraded(degraded_notice(path, &error.to_string())),
    }
}

/// Best-effort removal of temp files this process left behind after an interrupted write.
///
/// Called only at startup, before the settings writer thread starts, so it cannot race our own
/// in-flight temp. Other processes keep their own pid and are never touched.
#[allow(dead_code)] // clippy: startup caller not wired yet; see the note above
pub(crate) fn cleanup_own_temps(path: &Path, pid: u32) {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return;
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        if is_own_temp(&entry.file_name(), pid) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writable_target_requires_non_empty_path_with_file_name() {
        assert!(!is_writable_target(Path::new("")));
        assert!(!is_writable_target(Path::new("/")));
        assert!(is_writable_target(Path::new("settings")));
        assert!(is_writable_target(Path::new("/tmp/flamewm/settings")));
    }

    #[test]
    fn temp_name_is_a_sibling_with_pid_and_sequence() {
        let path = Path::new("/home/user/.config/flamewm/settings");
        assert_eq!(
            temp_name(path, 4242, 7),
            Some(PathBuf::from(
                "/home/user/.config/flamewm/settings.4242.7.tmp"
            ))
        );
    }

    #[test]
    fn temp_name_rejects_path_without_file_name() {
        assert_eq!(temp_name(Path::new(""), 1, 0), None);
        assert_eq!(temp_name(Path::new("/"), 1, 0), None);
    }

    #[test]
    fn own_temp_matches_only_this_pid() {
        assert!(is_own_temp(
            std::ffi::OsStr::new("settings.4242.7.tmp"),
            4242
        ));
        assert!(!is_own_temp(
            std::ffi::OsStr::new("settings.4243.7.tmp"),
            4242
        ));
        assert!(!is_own_temp(
            std::ffi::OsStr::new("settings.corrupt-1"),
            4242
        ));
    }

    #[test]
    fn degraded_notice_is_one_line_and_keeps_memory_authoritative() {
        let notice = degraded_notice(Path::new("settings"), "permission denied");
        assert!(!notice.contains('\n'));
        assert!(notice.starts_with("flamewm: could not persist settings "));
        assert!(notice.contains("permission denied"));
        assert!(notice.contains("keeping in-memory settings"));
    }

    #[test]
    fn persist_outcome_distinguishes_durable_from_degraded() {
        let degraded = PersistOutcome::Degraded("notice".to_owned());
        assert_ne!(PersistOutcome::Durable, degraded);
        assert_eq!(degraded, PersistOutcome::Degraded("notice".to_owned()));
    }

    #[test]
    fn save_quarantines_unparsable_bytes_instead_of_overwriting_them() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-persist-quarantine-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create fixture dir");
        let path = dir.join("settings");
        let hand_edit = "this line has no equals sign\n";
        fs::write(&path, hand_edit).expect("seed bad settings");

        let settings = ProductSettings::default();
        let text = ConfigStore::serialize(&settings);
        assert_eq!(persist_settings(&path, &settings), PersistOutcome::Durable);
        assert_eq!(fs::read_to_string(&path).expect("settings"), text);

        let preserved: Vec<String> = fs::read_dir(&dir)
            .expect("read fixture dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("settings.corrupt-")
            })
            .map(|entry| fs::read_to_string(entry.path()).expect("quarantine copy"))
            .collect();
        assert_eq!(preserved, vec![hand_edit.to_owned()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn already_persisted_matches_only_identical_contents() {
        let dir = std::env::temp_dir().join(format!("flamewm-persist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create fixture dir");
        let path = dir.join("settings");
        assert!(!already_persisted(&path, "a=1\n"));
        fs::write(&path, "a=1\n").expect("seed settings");
        // The owned mode is part of "already persisted" (V16-194), so the seed must carry it;
        // a umask-default 0644 file is correctly rewritten.
        fs::set_permissions(&path, fs::Permissions::from_mode(SETTINGS_FILE_MODE))
            .expect("owned mode");
        assert!(already_persisted(&path, "a=1\n"));
        assert!(!already_persisted(&path, "a=2\n"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn already_persisted_requires_owned_mode_length_and_regular_file() {
        let dir = std::env::temp_dir().join(format!("flamewm-persist-mode-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create fixture dir");
        let path = dir.join("settings");
        fs::write(&path, "a=1\n").expect("seed settings");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("owned mode");
        assert!(already_persisted(&path, "a=1\n"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).expect("wrong mode");
        assert!(!already_persisted(&path, "a=1\n"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("owned mode");
        assert!(!already_persisted(&path, "a=1\nb=2\n"));
        let link = dir.join("settings-link");
        std::os::unix::fs::symlink(&path, &link).expect("create symlink");
        assert!(!already_persisted(&link, "a=1\n"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_refuses_a_file_the_reader_would_quarantine() {
        // Every key is at the 64-byte cap, so each row is valid on its own, but together they
        // serialize past MAX_CONFIG_BYTES. The write must be refused before any file is created.
        let mut settings = ProductSettings::default();
        for i in 0..5000 {
            settings
                .per_output_scale
                .insert(format!("{i:05}{}", "y".repeat(59)), 100);
        }
        let path = Path::new("/nonexistent-flamewm-test-dir/settings");
        match persist_settings(path, &settings) {
            PersistOutcome::Degraded(notice) => assert!(notice.contains("config size limit")),
            PersistOutcome::Durable => panic!("oversized settings must not be written"),
        }
    }
}
