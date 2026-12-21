//! Freedesktop.org Trash view model: list `info/*.trashinfo`, restore and empty.
//! Emptying reuses `flamewm_desktop_core::trash::Trash::empty`; this module owns listing and restore.
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};

pub const MAX_TRASH_ENTRIES: usize = 10_000;
const MAX_INFO_BYTES: u64 = 64 * 1024;
/// Bounded retries when a restore target appears between the name choice and the rename.
const RESTORE_ATTEMPTS: u32 = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashEntry {
    /// Stored file inside `files/`.
    pub stored: PathBuf,
    /// The `.trashinfo` file inside `info/`.
    pub info: PathBuf,
    /// Original absolute location recorded in the info file.
    pub original: PathBuf,
    /// Raw `DeletionDate=` value (local time, `YYYY-MM-DDThh:mm:ss`).
    pub deleted: String,
}

impl TrashEntry {
    #[must_use]
    pub fn name(&self) -> String {
        self.stored
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

/// Percent-decodes a `Path=` value. Returns `None` for malformed escapes or invalid UTF-8.
#[must_use]
#[cfg(test)]
pub fn percent_decode(raw: &str) -> Option<String> {
    String::from_utf8(flamewm_api::uri::percent_decode_bytes(raw.as_bytes())?).ok()
}

/// Parses the contents of a `.trashinfo` file into `(original path, deletion date)`.
#[must_use]
pub fn parse_trashinfo(text: &str) -> Option<(PathBuf, String)> {
    let mut in_section = false;
    let mut path = None;
    let mut date = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            if in_section {
                break;
            }
            in_section = line == "[Trash Info]";
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some(value) = line.strip_prefix("Path=") {
            // Byte-faithful: a name that is not UTF-8 (legacy Latin-1 archive) must stay listed and
            // restorable instead of vanishing from the Trash view.
            path = flamewm_api::uri::percent_decode_bytes(value.trim().as_bytes());
        } else if let Some(value) = line.strip_prefix("DeletionDate=") {
            date = value
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect();
        }
    }
    let path = path.filter(|p| !p.is_empty() && p.contains(&b'/') && !p.contains(&0))?;
    Some((PathBuf::from(std::ffi::OsString::from_vec(path)), date))
}

/// Lists trash entries for a trash base directory (the one containing `files/` and `info/`).
/// Entries whose info file is missing or unparseable are skipped; the result is capped.
pub fn list(base: &Path) -> io::Result<Vec<TrashEntry>> {
    let info_dir = base.join("info");
    let files_dir = base.join("files");
    // `read_dir` and the later removals follow a symlinked `info`/`files`, which would let Empty
    // Trash or Restore act on the link target; the shared trash code refuses these too.
    for dir in [&info_dir, &files_dir] {
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Trash path is not a safe directory",
                ));
            }
            _ => {}
        }
    }
    let mut entries = Vec::new();
    for item in fs::read_dir(&info_dir)? {
        let item = item?;
        let info = item.path();
        if info.extension().and_then(|e| e.to_str()) != Some("trashinfo") {
            continue;
        }
        let Some(stem) = info.file_stem().map(PathBuf::from) else {
            continue;
        };
        // `...trashinfo` has the stem `..`, which would point `stored` at the Trash base itself and
        // let empty/restore act on the whole folder. A stored name is one plain component.
        if stem.as_os_str() == "." || stem.as_os_str() == ".." {
            continue;
        }
        let stored = files_dir.join(&stem);
        if stored.symlink_metadata().is_err() {
            continue;
        }
        // lstat, like the directory entry, but via `symlink_metadata` so a symlink fails `is_file()`: a
        // link to `/dev/zero` never ends and a pipe blocks, so only a regular file within the cap passes.
        let Ok(meta) = fs::symlink_metadata(&info) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_INFO_BYTES {
            continue;
        }
        let Ok(text) = fs::read_to_string(&info) else {
            continue;
        };
        let Some((original, deleted)) = parse_trashinfo(&text) else {
            continue;
        };
        entries.push(TrashEntry {
            stored,
            info,
            original,
            deleted,
        });
        if entries.len() >= MAX_TRASH_ENTRIES {
            break;
        }
    }
    // Cached key: `name()` allocates a String, so compute it once per entry, not per comparison.
    // `sort_by_cached_key` is stable, matching the former `sort_by` ordering.
    entries.sort_by_cached_key(|entry| (std::cmp::Reverse(entry.deleted.clone()), entry.name()));
    Ok(entries)
}

/// Returns a destination path that does not exist, appending ` (restored N)` before the extension.
#[must_use]
pub fn unique_destination(original: &Path) -> PathBuf {
    // One lstat decides both questions: it succeeds for a live path and for a dangling
    // symlink (which `exists` misses), and fails exactly when nothing is there.
    if original.symlink_metadata().is_err() {
        return original.to_path_buf();
    }
    let parent = original.parent().unwrap_or(Path::new("/")).to_path_buf();
    // Built from the raw OsStr bytes: a lossy name would restore under a different file name.
    let stem = original.file_stem().unwrap_or_default();
    let ext = original
        .extension()
        .map(|e| {
            let mut dotted = OsString::from(".");
            dotted.push(e);
            dotted
        })
        .unwrap_or_default();
    let named = |tag: &str| {
        let mut name = stem.to_os_string();
        name.push(tag);
        name.push(&ext);
        parent.join(name)
    };
    for n in 1..=u32::MAX {
        let candidate = named(&format!(" (restored {n})"));
        if candidate.symlink_metadata().is_err() {
            return candidate;
        }
    }
    // Every numbered name exists (practically impossible). Return a
    // process-unique candidate instead of panicking; `restore` turns a
    // remaining collision into an ordinary `io::Error`.
    named(&format!(" (restored {})", std::process::id()))
}

/// Restores one entry to its original location (never overwriting) and removes its info file.
/// Returns the final destination. Cross-device restores fail with an error and leave the trash intact.
pub fn restore(entry: &TrashEntry) -> io::Result<PathBuf> {
    if !entry.original.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Trash record has no absolute original path",
        ));
    }
    // A `..` component or NUL in a `Path=` value must not steer the restore elsewhere.
    let escapes = entry
        .original
        .components()
        .any(|c| c == Component::ParentDir);
    if escapes || entry.original.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Trash record has an unsafe original path",
        ));
    }
    if let Some(parent) = entry.original.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut destination = unique_destination(&entry.original);
    // NOREPLACE closes the check-then-rename race: a name that appeared after `unique_destination`
    // is never overwritten. On EEXIST the next free numbered name is chosen and the rename retried,
    // up to a bounded number of attempts.
    let mut attempts = 0;
    loop {
        match crate::jobs::rename_into(&entry.stored, &destination, false) {
            Ok(()) => break,
            Err(err)
                if err.kind() == io::ErrorKind::AlreadyExists && attempts < RESTORE_ATTEMPTS =>
            {
                attempts += 1;
                destination = unique_destination(&entry.original);
            }
            // Filesystems without RENAME_NOREPLACE: fall back to the check-then-rename used before.
            // A hard link fails on an existing name instead of replacing it, so a file is
            // published without the check-then-rename race; directories cannot be linked and keep
            // the plain rename.
            Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
                match fs::hard_link(&entry.stored, &destination) {
                    Ok(()) => {
                        // The inode still lives at `stored`: drop the new name so a retry cannot restore a second copy.
                        if let Err(error) = fs::remove_file(&entry.stored) {
                            let _ = fs::remove_file(&destination);
                            return Err(error);
                        }
                        break;
                    }
                    Err(link) if link.kind() == io::ErrorKind::AlreadyExists => {
                        if attempts >= RESTORE_ATTEMPTS {
                            return Err(link);
                        }
                        attempts += 1;
                        destination = unique_destination(&entry.original);
                    }
                    Err(_) => {
                        // No hard links (FAT, some FUSE): the plain rename is all that is left, and it
                        // replaces a file, so re-check right before it and pick a new name if one appeared.
                        // A file created between this check and the rename is still replaced (residual race).
                        if destination.symlink_metadata().is_ok() {
                            if attempts >= RESTORE_ATTEMPTS {
                                return Err(io::Error::new(
                                    io::ErrorKind::AlreadyExists,
                                    "restore destination keeps appearing",
                                ));
                            }
                            attempts += 1;
                            destination = unique_destination(&entry.original);
                            continue;
                        }
                        fs::rename(&entry.stored, &destination)?;
                        break;
                    }
                }
            }
            Err(err) => return Err(err),
        }
    }
    // The item is already back in place, so a failed info removal must not report the restore as
    // failed: a retry would restore it a second time under a new name. `list` skips an info file whose
    // stored item is gone, so a leftover one is invisible.
    let _ = fs::remove_file(&entry.info);
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_base(tag: &str) -> PathBuf {
        let base =
            std::env::temp_dir().join(format!("flamewm-trash-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("files")).unwrap();
        fs::create_dir_all(base.join("info")).unwrap();
        base
    }

    #[test]
    fn parses_percent_encoded_paths_and_rejects_malformed() {
        assert_eq!(percent_decode("/a%20b/c%C3%A9").as_deref(), Some("/a b/cé"));
        assert_eq!(percent_decode("/bad%2"), None);
        let (path, date) = parse_trashinfo(
            "[Trash Info]\nPath=/home/u/a%20b.txt\nDeletionDate=2026-10-21T10:00:00\n",
        )
        .unwrap();
        assert_eq!(path, PathBuf::from("/home/u/a b.txt"));
        assert_eq!(date, "2026-10-21T10:00:00");
        assert!(parse_trashinfo("[Trash Info]\nPath=relative\n").is_none());
        assert!(parse_trashinfo("Path=/x\n").is_none());
    }

    #[test]
    fn restore_rejects_parent_components_before_creating_parents() {
        let base = temp_base("unsafe");
        let stored = base.join("files").join("x.txt");
        fs::write(&stored, b"trashed").unwrap();
        let entry = TrashEntry {
            stored: stored.clone(),
            info: base.join("info").join("x.trashinfo"),
            original: base.join("origin").join("..").join("escape").join("x.txt"),
            deleted: String::new(),
        };
        let err = restore(&entry).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(stored.exists());
        assert!(!base.join("origin").exists());
        assert!(!base.join("escape").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn noreplace_publish_refuses_an_existing_name() {
        let base = temp_base("noreplace");
        let stored = base.join("files").join("a.txt");
        fs::write(&stored, b"trashed").unwrap();
        let taken = base.join("taken.txt");
        fs::write(&taken, b"keep").unwrap();
        let err = crate::jobs::rename_into(&stored, &taken, false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&taken).unwrap(), b"keep");
        assert!(stored.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn lists_restores_without_overwriting_and_skips_orphans() {
        let base = temp_base("restore");
        let origin = base.join("origin");
        fs::create_dir_all(&origin).unwrap();
        let original = origin.join("note.txt");
        fs::write(base.join("files/note.txt"), b"trashed").unwrap();
        fs::write(
            base.join("info/note.txt.trashinfo"),
            format!(
                "[Trash Info]\nPath={}\nDeletionDate=2026-10-21T09:00:00\n",
                original.display()
            ),
        )
        .unwrap();
        fs::write(
            base.join("info/orphan.trashinfo"),
            "[Trash Info]\nPath=/x/y\n",
        )
        .unwrap();
        fs::write(&original, b"occupied").unwrap();

        let entries = list(&base).unwrap();
        assert_eq!(
            entries.len(),
            1,
            "orphan info without stored file must be skipped"
        );
        let restored = restore(&entries[0]).unwrap();
        assert_eq!(restored, origin.join("note (restored 1).txt"));
        assert_eq!(fs::read(&restored).unwrap(), b"trashed");
        assert_eq!(fs::read(&original).unwrap(), b"occupied");
        assert!(!base.join("info/note.txt.trashinfo").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn move_to_trash_then_restore_round_trips_through_xdg_layout() {
        let root =
            std::env::temp_dir().join(format!("flamewm-trash-roundtrip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let data = root.join("data");
        fs::create_dir_all(home.join("Docs")).unwrap();
        let file = home.join("Docs/report.txt");
        fs::write(&file, b"keep me").unwrap();
        let uid = fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| flamewm_desktop_core::trash::current_uid_from_proc(&s))
            .expect("uid");

        let item =
            flamewm_desktop_core::trash::Trash::move_to_trash(&file, &home, &data, uid).unwrap();
        assert!(!file.exists(), "source must leave its folder");
        assert!(item.stored.starts_with(data.join("Trash/files")));
        assert!(item.info.starts_with(data.join("Trash/info")));

        let base = data.join("Trash");
        let entries = list(&base).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].original, file);
        assert_eq!(fs::read(&entries[0].stored).unwrap(), b"keep me");

        let restored = restore(&entries[0]).unwrap();
        assert_eq!(restored, file);
        assert_eq!(fs::read(&file).unwrap(), b"keep me");
        assert_eq!(list(&base).unwrap().len(), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn relative_original_is_refused() {
        let entry = TrashEntry {
            stored: PathBuf::from("/nonexistent/files/a"),
            info: PathBuf::from("/nonexistent/info/a.trashinfo"),
            original: PathBuf::from("relative/a"),
            deleted: String::new(),
        };
        assert_eq!(
            restore(&entry).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
