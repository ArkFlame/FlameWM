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
    /// Mount top of a per-mount record: `original` lies under it, and restore must not leave it.
    pub top: Option<PathBuf>,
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
    // Relative paths are kept: a per-mount record (spec 1.0) stores its path relative to the mount top.
    let path = path.filter(|p| !p.is_empty() && !p.contains(&0))?;
    Some((PathBuf::from(std::ffi::OsString::from_vec(path)), date))
}

/// The `info` and `files` directories of a trash base. A symlinked or non-directory one is refused:
/// `read_dir` and the later removals would otherwise follow the link (the shared trash code refuses these too).
fn trash_dirs(base: &Path) -> io::Result<(PathBuf, PathBuf)> {
    // A per-mount base and the shared `.Trash` above it must be real folders: a symlink there would move
    // every later read, restore and removal to its target. The home base may legitimately be a link.
    if mount_top(base).is_some() {
        refuse_symlink(base)?;
        if let Some(shared) = base
            .parent()
            .filter(|shared| shared.file_name().is_some_and(|name| name == ".Trash"))
        {
            refuse_symlink(shared)?;
        }
    }
    let info_dir = base.join("info");
    let files_dir = base.join("files");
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
    Ok((info_dir, files_dir))
}

/// The mount top directory of a per-mount trash base (`<top>/.Trash-<uid>` or `<top>/.Trash/<uid>`).
/// `None` for the home Trash, whose records hold absolute paths.
fn mount_top(base: &Path) -> Option<&Path> {
    let name = base.file_name()?.to_str()?;
    if name.starts_with(".Trash-") {
        return base.parent();
    }
    let shared = base.parent()?;
    if shared.file_name()? == ".Trash" {
        shared.parent()
    } else {
        None
    }
}

fn refuse_symlink(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Trash path is a symbolic link",
        )),
        _ => Ok(()),
    }
}

/// Reads one `.trashinfo` file into an entry, or `None` when it is not a restorable record. A per-mount
/// `Path=` (spec 1.0) is relative to the mount top, which is joined on; an absolute one would point off the
/// volume and is refused. A home record must be absolute, as the spec requires.
fn read_entry(files_dir: &Path, top: Option<&Path>, info: PathBuf) -> Option<TrashEntry> {
    if info.extension().and_then(|e| e.to_str()) != Some("trashinfo") {
        return None;
    }
    let stem = PathBuf::from(info.file_stem()?);
    // `...trashinfo` has the stem `..`, which would point `stored` at the Trash base itself and
    // let empty/restore act on the whole folder. A stored name is one plain component.
    if stem.as_os_str() == "." || stem.as_os_str() == ".." {
        return None;
    }
    let stored = files_dir.join(&stem);
    // `symlink_metadata` so a dangling symlink counts as present.
    if stored.symlink_metadata().is_err() {
        return None;
    }
    // lstat, like the directory entry, but via `symlink_metadata` so a symlink fails `is_file()`: a
    // link to `/dev/zero` never ends and a pipe blocks, so only a regular file within the cap passes.
    let meta = fs::symlink_metadata(&info).ok()?;
    if !meta.is_file() || meta.len() > MAX_INFO_BYTES {
        return None;
    }
    let text = fs::read_to_string(&info).ok()?;
    let (original, deleted) = parse_trashinfo(&text)?;
    let original = match (top, original.is_absolute()) {
        (Some(top), false) => top.join(original),
        (Some(_), true) | (None, false) => return None,
        (None, true) => original,
    };
    Some(TrashEntry {
        stored,
        info,
        original,
        deleted,
        top: top.map(Path::to_path_buf),
    })
}

/// Newest deletion first (ties by name), then at most `cap` entries. The cap applies after the sort, so
/// the kept rows are the newest, not whichever the directory happened to list first.
fn newest_first(mut entries: Vec<TrashEntry>, cap: usize) -> Vec<TrashEntry> {
    // Cached key: `name()` allocates a String, so compute it once per entry, not per comparison.
    // `sort_by_cached_key` is stable, matching the former `sort_by` ordering.
    entries.sort_by_cached_key(|entry| (std::cmp::Reverse(entry.deleted.clone()), entry.name()));
    entries.truncate(cap);
    entries
}

/// Lists every restorable entry of a trash base (the directory containing `files/` and `info/`),
/// newest first, capped at `MAX_TRASH_ENTRIES`. Entries whose info file is missing or unparseable are skipped.
pub fn list(base: &Path) -> io::Result<Vec<TrashEntry>> {
    let (info_dir, files_dir) = trash_dirs(base)?;
    let top = mount_top(base);
    let mut entries = Vec::new();
    for item in fs::read_dir(&info_dir)? {
        let item = item?;
        if let Some(entry) = read_entry(&files_dir, top, item.path()) {
            entries.push(entry);
        }
    }
    Ok(newest_first(entries, MAX_TRASH_ENTRIES))
}

/// The entry whose stored item is `stored` (a direct child of `<base>/files/`), read from its own
/// `.trashinfo`. Restore uses this, so it never depends on which rows a listing kept.
pub fn entry_for_stored(base: &Path, stored: &Path) -> io::Result<Option<TrashEntry>> {
    let (info_dir, files_dir) = trash_dirs(base)?;
    let (Some(name), Some(parent)) = (stored.file_name(), stored.parent()) else {
        return Ok(None);
    };
    if parent != files_dir.as_path() {
        return Ok(None);
    }
    // The info name is the stored name plus `.trashinfo`, the inverse of `read_entry`'s stem.
    let mut info_name = name.to_os_string();
    info_name.push(".trashinfo");
    Ok(read_entry(
        &files_dir,
        mount_top(base),
        info_dir.join(info_name),
    ))
}

/// Trash base of the filesystem mounted at `top` for uid `uid`, when that base already holds a `files`
/// folder (so a sidebar row is shown only for a trash that exists). A symlinked base is never shown.
#[must_use]
pub fn mount_trash_base(top: &Path, uid: u32) -> Option<PathBuf> {
    let base = flamewm_desktop_core::trash::top_directory_base(top, uid);
    if fs::symlink_metadata(&base).ok()?.file_type().is_symlink() {
        return None;
    }
    let meta = fs::symlink_metadata(base.join("files")).ok()?;
    (meta.is_dir() && !meta.file_type().is_symlink()).then_some(base)
}

/// Refuses a trash base whose `info` or `files` folder, or (per-mount) the base itself, is unsafe to act on.
/// A missing folder is not an error: it is an empty Trash.
pub fn check_base(base: &Path) -> io::Result<()> {
    trash_dirs(base).map(|_| ())
}

/// Real uid of this process, read from `/proc/self/status`.
#[must_use]
pub fn current_uid() -> Option<u32> {
    flamewm_desktop_core::trash::current_uid_from_proc(
        &fs::read_to_string("/proc/self/status").ok()?,
    )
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

/// A per-mount restore stays on its volume: a symbolic link among the existing folders between `top` and
/// the destination would steer the restore (and the `create_dir_all` that follows) to another place.
fn refuse_symlinked_parents(top: &Path, original: &Path) -> io::Result<()> {
    let Ok(relative) = original.strip_prefix(top) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Trash record leaves its mount",
        ));
    };
    let mut current = top.to_path_buf();
    for part in relative.parent().unwrap_or(Path::new("")).components() {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Trash record passes through a symbolic link",
                ));
            }
            Ok(_) => {}
            // The folders below a missing one are created as real folders.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    Ok(())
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
    if let Some(top) = &entry.top {
        if !entry.original.starts_with(top) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Trash record leaves its mount",
            ));
        }
        refuse_symlinked_parents(top, &entry.original)?;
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
        assert!(parse_trashinfo("[Trash Info]\nPath=\n").is_none());
        assert!(parse_trashinfo("Path=/x\n").is_none());
        let (relative, _) = parse_trashinfo("[Trash Info]\nPath=Docs/a.txt\n").unwrap();
        assert_eq!(relative, PathBuf::from("Docs/a.txt"));
    }

    #[test]
    fn cap_keeps_the_newest_entries_not_the_first_listed() {
        let entry = |name: &str, deleted: &str| TrashEntry {
            stored: PathBuf::from(format!("/t/files/{name}")),
            info: PathBuf::from(format!("/t/info/{name}.trashinfo")),
            original: PathBuf::from(format!("/home/u/{name}")),
            deleted: deleted.to_owned(),
            top: None,
        };
        // Listed oldest-first, as a directory might return them.
        let entries = vec![
            entry("old", "2026-01-01T00:00:00"),
            entry("new", "2026-12-01T00:00:00"),
            entry("mid", "2026-06-01T00:00:00"),
        ];
        let kept = newest_first(entries, 2);
        let names: Vec<String> = kept.iter().map(TrashEntry::name).collect();
        assert_eq!(names, ["new", "mid"]);
    }

    #[test]
    fn per_mount_record_resolves_relative_path_and_is_found_by_stored_name() {
        let root = std::env::temp_dir().join(format!("flamewm-trash-mount-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let top = root.join("usb");
        let base = top.join(".Trash-1000");
        fs::create_dir_all(base.join("files")).unwrap();
        fs::create_dir_all(base.join("info")).unwrap();
        fs::write(base.join("files/report.txt"), b"x").unwrap();
        fs::write(
            base.join("info/report.txt.trashinfo"),
            "[Trash Info]\nPath=Docs/report.txt\nDeletionDate=2026-10-21T09:00:00\n",
        )
        .unwrap();

        assert_eq!(mount_top(&base), Some(top.as_path()));
        let listed = list(&base).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].original, top.join("Docs/report.txt"));

        let found = entry_for_stored(&base, &base.join("files/report.txt"))
            .unwrap()
            .expect("record found by its stored name");
        assert_eq!(found.original, top.join("Docs/report.txt"));
        // Not a direct child of `files/`, or no record: nothing is found.
        assert!(
            entry_for_stored(&base, &base.join("info/report.txt.trashinfo"))
                .unwrap()
                .is_none()
        );
        assert!(
            entry_for_stored(&base, &base.join("files/missing.txt"))
                .unwrap()
                .is_none()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn per_mount_record_cannot_leave_its_volume() {
        let root =
            std::env::temp_dir().join(format!("flamewm-trash-escape-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let top = root.join("usb");
        let outside = root.join("outside");
        let base = top.join(".Trash-1000");
        fs::create_dir_all(base.join("files")).unwrap();
        fs::create_dir_all(base.join("info")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(base.join("files/a.txt"), b"x").unwrap();
        fs::write(base.join("files/b.txt"), b"y").unwrap();
        // An absolute record is refused at listing time; a relative one through a symlinked folder is refused at restore.
        fs::write(
            base.join("info/a.txt.trashinfo"),
            format!("[Trash Info]\nPath={}\n", outside.join("a.txt").display()),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, top.join("Docs")).unwrap();
        fs::write(
            base.join("info/b.txt.trashinfo"),
            "[Trash Info]\nPath=Docs/b.txt\n",
        )
        .unwrap();

        let listed = list(&base).unwrap();
        assert_eq!(listed.len(), 1, "absolute per-mount record is not listed");
        assert_eq!(listed[0].original, top.join("Docs/b.txt"));
        let err = restore(&listed[0]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(base.join("files/b.txt").exists());
        assert!(!outside.join("b.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn symlinked_per_mount_base_is_refused() {
        let root =
            std::env::temp_dir().join(format!("flamewm-trash-linkbase-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let top = root.join("usb");
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&top).unwrap();
        fs::create_dir_all(elsewhere.join("files")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, top.join(".Trash-1000")).unwrap();
        assert_eq!(mount_trash_base(&top, 1000), None);
        assert!(check_base(&top.join(".Trash-1000")).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mount_trash_base_needs_an_existing_files_folder() {
        let root = std::env::temp_dir().join(format!("flamewm-trash-base-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert_eq!(mount_trash_base(&root, 1000), None);
        fs::create_dir_all(root.join(".Trash-1000/files")).unwrap();
        assert_eq!(
            mount_trash_base(&root, 1000),
            Some(root.join(".Trash-1000"))
        );
        let _ = fs::remove_dir_all(&root);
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
            top: None,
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
            top: None,
        };
        assert_eq!(
            restore(&entry).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
