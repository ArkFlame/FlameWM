//! Safe persistence for the settings file.
//!
//! File IO only: the key tables and validation rules stay with `ProductSettings`. Every write goes
//! through the existing atomic writer (unique sibling temp, fsync, rename, fsync parent), so a
//! crash or a competing writer can never leave a partial settings file. A failed write never
//! propagates: the in-memory settings remain authoritative and the outcome carries the notice.
//! Printing is the caller's job, so the settings writer can report each distinct failure once.
//!
//! Every save re-reads the file first. Keys this process did not change since its last sync take
//! the value on disk, so an edit another process made in the meantime survives (see
//! [`merge_settings_text`]). A file that exists but cannot be read is never overwritten.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::SystemTime;

use flamewm_api::safe_config::{ReadFailure, now_epoch_secs, quarantine, read_text};

use super::{ConfigStore, ProductSettings};

/// Mode the atomic writer gives every settings file (`mode(0o600)` in `storage.rs`).
const SETTINGS_FILE_MODE: u32 = 0o600;
/// The one key that is never merged by changed-key rules: the revision only moves forward.
const REVISION_KEY: &str = "revision";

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

/// The settings `current` holds, when it is usable: non-blank and accepted by the clamped reader,
/// the same test startup applies. A blank file counts as unusable, as it does at load time.
fn parse_usable(current: &str) -> Option<ProductSettings> {
    if current.trim().is_empty() {
        return None;
    }
    ConfigStore::default()
        .parse_snapshot_clamped(current)
        .ok()
        .map(|(snapshot, _)| snapshot)
}

/// `key=value` pairs of settings text in file order. Blank lines, comments and lines without `=`
/// are skipped; a leading byte-order mark is ignored, as the reader ignores it.
fn key_values(text: &str) -> Vec<(&str, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines()
        .filter_map(|raw| {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            line.split_once('=')
                .map(|(key, value)| (key.trim(), value.trim()))
        })
        .collect()
}

/// The larger of two revision values; `ours` when the disk value is missing or not a number.
fn newer_revision<'a>(ours: &'a str, disk: Option<&'a str>) -> &'a str {
    let Some(disk) = disk else {
        return ours;
    };
    match (ours.parse::<u64>(), disk.parse::<u64>()) {
        (Ok(ours_value), Ok(disk_value)) if disk_value > ours_value => disk,
        _ => ours,
    }
}

/// Three-way merge of one save at key level.
///
/// `base` is the text this process last synced with, `ours` the text it now wants written and
/// `disk` the file as it is now. A key in `dirty` (set or reset by this process since its last
/// successful write) takes what `ours` holds, absent or not, so an explicit reset of a default-valued
/// key is not undone by another process's write. A key that `ours` changed since `base` keeps its new
/// value, a key it left alone takes the value on disk, and a key this process removed stays removed.
/// A key only on disk (written by another process) is kept unless it is dirty. Unknown keys follow
/// the same rules. The revision never moves backwards.
pub(crate) fn merge_settings_text(
    base: &str,
    ours: &str,
    disk: &str,
    dirty: &BTreeSet<String>,
) -> String {
    let base_map: BTreeMap<&str, &str> = key_values(base).into_iter().collect();
    let ours_pairs = key_values(ours);
    let ours_map: BTreeMap<&str, &str> = ours_pairs.iter().copied().collect();
    let disk_pairs = key_values(disk);
    let disk_map: BTreeMap<&str, &str> = disk_pairs.iter().copied().collect();

    let mut merged: Vec<(&str, &str)> = Vec::with_capacity(ours_pairs.len() + disk_pairs.len());
    for &(key, value) in &ours_pairs {
        let disk_value = disk_map.get(key).copied();
        let chosen = if key == REVISION_KEY {
            Some(newer_revision(value, disk_value))
        } else if dirty.contains(key) || base_map.get(key) != Some(&value) {
            // Changed or reset by this process since the last sync.
            Some(value)
        } else {
            // Untouched here: keep what is on disk. Gone from disk means another process removed it.
            disk_value
        };
        if let Some(chosen) = chosen {
            merged.push((key, chosen));
        }
    }
    for &(key, value) in &disk_pairs {
        // Neither the base nor this snapshot knows the key: another process added it. A key that is
        // in the base but not in this snapshot was removed here, so it stays removed. A dirty key was
        // reset here, so the disk value does not come back either.
        if !base_map.contains_key(key) && !ours_map.contains_key(key) && !dirty.contains(key) {
            merged.push((key, value));
        }
    }

    let mut text = String::with_capacity(ours.len() + disk.len());
    for (key, value) in merged {
        let _ = writeln!(text, "{key}={value}");
    }
    text
}

/// What a save does with the file, decided from the file's current state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SavePlan {
    /// Replace the file with `text`. `move_aside` first preserves unusable bytes under a
    /// `settings.corrupt-*` name, so a save never silently overwrites them.
    Write { text: String, move_aside: bool },
    /// The file exists but cannot be read because of an I/O error. Its bytes are unknown, so nothing
    /// is written.
    Refuse,
}

/// Decides the save from the disk read. Pure: no IO, so each branch is unit-testable.
pub(crate) fn plan_save(
    disk: Result<String, ReadFailure>,
    base: Option<&str>,
    ours: &str,
    dirty: &BTreeSet<String>,
) -> SavePlan {
    let moved_aside = || SavePlan::Write {
        text: ours.to_owned(),
        move_aside: true,
    };
    match disk {
        Err(ReadFailure::Io) => SavePlan::Refuse,
        Err(ReadFailure::NotFound) => SavePlan::Write {
            text: ours.to_owned(),
            move_aside: false,
        },
        // Unreadable entry, non-UTF-8 or oversized bytes: moved aside, not merged.
        Err(_) => moved_aside(),
        Ok(current) => match parse_usable(&current) {
            Some(on_disk) => SavePlan::Write {
                // Without a base there is no record of what this process last saw, so the snapshot
                // wins whole, as it always has. With one, the disk side is taken in canonical form:
                // only keys the serializer writes can come from disk, so a legacy key the reader
                // drops is not brought back by the merge.
                text: base.map_or_else(
                    || ours.to_owned(),
                    |base| {
                        merge_settings_text(base, ours, &ConfigStore::serialize(&on_disk), dirty)
                    },
                ),
                move_aside: false,
            },
            // Blank or unparsable bytes: moved aside, not merged.
            None => moved_aside(),
        },
    }
}

/// Persist `snapshot` atomically, degrading to in-memory settings on any failure.
///
/// `base` is the settings text this process last synced with, or `None` when it has none; `dirty` is
/// the keys it set or reset since then. See [`merge_settings_text`]. Validation, an empty path, an
/// unwritable config directory (including a read-only home) and a file that cannot be read all return
/// [`PersistOutcome::Degraded`] with the notice; nothing is returned as an error that could abort a
/// settings transaction or shutdown. Concurrent writers are serialized by the atomic rename: the last
/// completed write wins and readers only ever see a whole file.
pub(crate) fn persist_settings(
    path: &Path,
    snapshot: &ProductSettings,
    base: Option<&str>,
    dirty: &BTreeSet<String>,
) -> PersistOutcome {
    if let Err(error) = snapshot.validate() {
        return PersistOutcome::Degraded(degraded_notice(path, &error.message));
    }
    if !is_writable_target(path) {
        return PersistOutcome::Degraded(degraded_notice(path, "no file path"));
    }
    let ours = ConfigStore::serialize(snapshot);
    let (text, move_aside) = match plan_save(read_text(path), base, &ours, dirty) {
        SavePlan::Write { text, move_aside } => (text, move_aside),
        SavePlan::Refuse => {
            return PersistOutcome::Degraded(degraded_notice(
                path,
                "could not be read (I/O error); refusing to overwrite it",
            ));
        }
    };
    // A merged text is re-read through the clamped reader, so the file holds the canonical form that
    // startup reads back (out-of-range values clamped, canonical key order). A failed re-read refuses
    // the save rather than writing text that startup could not use.
    let text = if text == ours {
        text
    } else {
        match ConfigStore::default().parse_snapshot_clamped(&text) {
            Ok((merged, _)) => ConfigStore::serialize(&merged),
            Err(error) => {
                return PersistOutcome::Degraded(degraded_notice(path, &error.message));
            }
        }
    };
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
    if move_aside && let Err(error) = quarantine(path, now_epoch_secs()) {
        return PersistOutcome::Degraded(degraded_notice(path, &error.to_string()));
    }
    match crate::storage::write_atomic_text(path, &text) {
        Ok(()) => PersistOutcome::Durable,
        Err(error) => PersistOutcome::Degraded(degraded_notice(path, &error.to_string())),
    }
}

/// Startup sweep of orphaned temp files for the settings file. Removes `settings.<pid>.<seq>.tmp`
/// only when that pid is dead and the file is at least ten minutes old; see
/// [`flamewm_api::safe_config::sweep_orphaned_temps`].
///
/// Called only at startup, before the settings writer thread starts. `self_pid` is never touched.
#[cfg_attr(test, allow(dead_code))] // the only caller (host.rs) is compiled out under `cfg(test)`
pub(crate) fn cleanup_own_temps(path: &Path, self_pid: u32) {
    // Best effort: the removed count is not needed at startup.
    let _removed =
        flamewm_api::safe_config::sweep_orphaned_temps(path, self_pid, SystemTime::now());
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
        assert_eq!(
            persist_settings(&path, &settings, None, &BTreeSet::new()),
            PersistOutcome::Durable
        );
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
        match persist_settings(path, &settings, None, &BTreeSet::new()) {
            PersistOutcome::Degraded(notice) => assert!(notice.contains("config size limit")),
            PersistOutcome::Durable => panic!("oversized settings must not be written"),
        }
    }

    #[test]
    fn merge_keeps_the_edit_another_process_made_to_an_untouched_key() {
        let base = "revision=1\na=1\nb=1\n";
        let ours = "revision=2\na=1\nb=2\n";
        let disk = "revision=1\na=9\nb=1\n";
        assert_eq!(
            merge_settings_text(base, ours, disk, &BTreeSet::new()),
            "revision=2\na=9\nb=2\n",
            "our change to b lands, the other process's change to a survives"
        );
    }

    #[test]
    fn merge_keeps_a_key_this_process_removed_removed() {
        let base = "revision=1\nx=1\n";
        let ours = "revision=2\n";
        let disk = "revision=1\nx=5\n";
        assert_eq!(
            merge_settings_text(base, ours, disk, &BTreeSet::new()),
            "revision=2\n"
        );
    }

    #[test]
    fn merge_keeps_a_key_another_process_added() {
        let base = "revision=1\n";
        let ours = "revision=2\n";
        let disk = "revision=1\nother=5\n";
        assert_eq!(
            merge_settings_text(base, ours, disk, &BTreeSet::new()),
            "revision=2\nother=5\n"
        );
    }

    #[test]
    fn merge_never_moves_the_revision_backwards() {
        assert_eq!(
            merge_settings_text(
                "revision=3\n",
                "revision=4\n",
                "revision=7\n",
                &BTreeSet::new()
            ),
            "revision=7\n"
        );
        assert_eq!(
            merge_settings_text(
                "revision=3\n",
                "revision=4\n",
                "revision=garbage\n",
                &BTreeSet::new()
            ),
            "revision=4\n"
        );
    }

    #[test]
    fn merge_ignores_comments_blank_lines_and_a_byte_order_mark() {
        let base = "\u{feff}revision=1\n# note\n\na=1\n";
        let ours = "revision=1\na=2\n";
        let disk = "# hand edit\nrevision=1\na=1\nb=3\n";
        assert_eq!(
            merge_settings_text(base, ours, disk, &BTreeSet::new()),
            "revision=1\na=2\nb=3\n"
        );
    }

    #[test]
    fn plan_refuses_a_file_that_cannot_be_read() {
        let ours = ConfigStore::serialize(&ProductSettings::default());
        assert_eq!(
            plan_save(
                Err(ReadFailure::Io),
                Some(ours.as_str()),
                &ours,
                &BTreeSet::new()
            ),
            SavePlan::Refuse
        );
        assert_eq!(
            plan_save(Err(ReadFailure::Io), None, &ours, &BTreeSet::new()),
            SavePlan::Refuse
        );
    }

    #[test]
    fn plan_writes_the_snapshot_when_no_file_exists() {
        let ours = ConfigStore::serialize(&ProductSettings::default());
        assert_eq!(
            plan_save(
                Err(ReadFailure::NotFound),
                Some(ours.as_str()),
                &ours,
                &BTreeSet::new()
            ),
            SavePlan::Write {
                text: ours.clone(),
                move_aside: false,
            }
        );
    }

    #[test]
    fn merge_does_not_bring_back_a_key_the_reader_drops() {
        let defaults = ConfigStore::serialize(&ProductSettings::default());
        // `ghostKey` is on disk only, and this process reset it: the reset must not be undone by the
        // disk copy. A key on disk that this process never touched is kept (see `merge_settings_text`).
        let disk = "revision=4\nghostKey=1\n";
        let dirty = BTreeSet::from(["ghostKey".to_owned()]);
        let text = match plan_save(
            Ok(disk.to_owned()),
            Some(defaults.as_str()),
            &defaults,
            &dirty,
        ) {
            SavePlan::Write {
                text,
                move_aside: false,
            } => text,
            other => panic!("expected a merged write, got {other:?}"),
        };
        assert!(
            !text.lines().any(|line| line.starts_with("ghostKey=")),
            "saved: {text}"
        );
    }

    #[test]
    fn plan_merges_a_usable_file_and_moves_unusable_bytes_aside() {
        let defaults = ProductSettings::default();
        let ours = ConfigStore::serialize(&defaults);
        let disk = ConfigStore::serialize(&defaults);
        assert_eq!(
            plan_save(
                Ok(disk.clone()),
                Some(ours.as_str()),
                &ours,
                &BTreeSet::new()
            ),
            SavePlan::Write {
                text: merge_settings_text(&ours, &ours, &disk, &BTreeSet::new()),
                move_aside: false,
            }
        );
        // With no base there is nothing to merge against: the snapshot is written whole.
        assert_eq!(
            plan_save(Ok(disk), None, &ours, &BTreeSet::new()),
            SavePlan::Write {
                text: ours.clone(),
                move_aside: false,
            }
        );
        for unusable in [
            Err(ReadFailure::NotUtf8),
            Err(ReadFailure::TooLarge),
            Err(ReadFailure::Unreadable),
            Ok("this line has no equals sign\n".to_owned()),
            Ok("   \n".to_owned()),
        ] {
            assert_eq!(
                plan_save(unusable, Some(ours.as_str()), &ours, &BTreeSet::new()),
                SavePlan::Write {
                    text: ours.clone(),
                    move_aside: true,
                }
            );
        }
    }

    #[test]
    fn merge_applies_an_explicit_reset_over_a_key_another_process_wrote() {
        // The key is default-valued here, so neither the base nor the serialized snapshot holds it.
        let base = "revision=1\n";
        let ours = "revision=2\n";
        let disk = "revision=1\nk=5\n";
        let dirty = BTreeSet::from(["k".to_owned()]);
        assert_eq!(
            merge_settings_text(base, ours, disk, &dirty),
            "revision=2\n"
        );
        assert_eq!(
            merge_settings_text(base, ours, disk, &BTreeSet::new()),
            "revision=2\nk=5\n",
            "without the dirty mark the other process's write survives"
        );
    }

    #[test]
    fn merge_keeps_the_revision_monotonic_when_a_reset_is_dirty() {
        let dirty = BTreeSet::from(["k".to_owned(), "revision".to_owned()]);
        assert_eq!(
            merge_settings_text("revision=3\n", "revision=4\n", "revision=7\nk=1\n", &dirty),
            "revision=7\n"
        );
    }

    #[test]
    fn save_applies_an_explicit_reset_when_another_process_wrote_the_key() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-persist-reset-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create fixture dir");
        let path = dir.join("settings");
        let settings = ProductSettings::default();
        let base = ConfigStore::serialize(&settings);
        fs::write(&path, format!("{base}custom.key=5\n")).expect("other process write");

        let dirty = BTreeSet::from(["custom.key".to_owned()]);
        assert_eq!(
            persist_settings(&path, &settings, Some(base.as_str()), &dirty),
            PersistOutcome::Durable
        );
        let saved = fs::read_to_string(&path).expect("settings");
        assert!(!saved.contains("custom.key="), "saved: {saved}");
        let _ = fs::remove_dir_all(&dir);
    }
}
