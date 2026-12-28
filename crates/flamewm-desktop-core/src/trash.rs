use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use chrono::{DateTime, Local};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use rustix::io::Errno;

use crate::atomic_file::io_error;

/// Serializes Trash mutations within this process. A move writes its `.trashinfo` before the item
/// reaches `files/`, so an empty that runs between those two steps lists `files/` before the item
/// arrives and `info/` after its record appears: it deletes the record and strands the item in
/// `files/` with no way to list or restore it. Explorer runs trash moves, empties and restores on
/// separate worker threads, so all of them take this lock.
static TRASH_ORDER: Mutex<()> = Mutex::new(());

/// Takes the process-wide Trash order lock. `move_to_trash` and `empty_base` take it internally;
/// callers outside this module (Explorer's restore) take it around their own Trash mutation. The
/// guard is not reentrant, so never call a locking function while holding it. Hold it only for
/// filesystem work, never on a UI turn.
pub fn lock_trash_order() -> MutexGuard<'static, ()> {
    TRASH_ORDER.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashScope {
    Home,
    TopDirectory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashLocation {
    pub scope: TrashScope,
    pub top_directory: Option<PathBuf>,
    pub base: PathBuf,
}

impl TrashLocation {
    #[must_use]
    pub fn files_dir(&self) -> PathBuf {
        self.base.join("files")
    }

    #[must_use]
    pub fn info_dir(&self) -> PathBuf {
        self.base.join("info")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashedItem {
    pub original: PathBuf,
    pub stored: PathBuf,
    pub info: PathBuf,
}

pub struct Trash;

impl Trash {
    /// Select a Freedesktop-compliant location. Files on the home filesystem use
    /// `$XDG_DATA_HOME/Trash`; other files use the mount top-directory trash when possible.
    pub fn location_for(
        path: &Path,
        home: &Path,
        xdg_data_home: &Path,
        uid: u32,
    ) -> FlameResult<TrashLocation> {
        let target_meta =
            fs::symlink_metadata(path).map_err(|error| io_error("stat target", error))?;
        let home_meta = fs::metadata(home).map_err(|error| io_error("stat home", error))?;
        if target_meta.dev() == home_meta.dev() {
            return Ok(TrashLocation {
                scope: TrashScope::Home,
                top_directory: None,
                base: xdg_data_home.join("Trash"),
            });
        }

        let top = filesystem_top(path, target_meta.dev())?;
        let base = top_directory_base(&top, uid);
        Ok(TrashLocation {
            scope: TrashScope::TopDirectory,
            top_directory: Some(top),
            base,
        })
    }

    pub fn move_to_trash(
        path: &Path,
        home: &Path,
        xdg_data_home: &Path,
        uid: u32,
    ) -> FlameResult<TrashedItem> {
        if !path.is_absolute() {
            return Err(FlameError::invalid("trash source path must be absolute"));
        }
        let _order = lock_trash_order();
        let location = Self::location_for(path, home, xdg_data_home, uid)?;
        ensure_location(&location)?;

        let original_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("item");
        let info_path_value = info_path_for(path, &location)?;
        let content = format!(
            "[Trash Info]\nPath={}\nDeletionDate={}\n",
            percent_encode_path(&info_path_value),
            deletion_date_local(SystemTime::now())
        );

        // `reserve_unique` atomically claims the `.trashinfo` name, so the file is already open.
        let (stored, info, mut info_file) = reserve_unique(&location, original_name)?;
        if let Err(error) = info_file
            .write_all(content.as_bytes())
            .and_then(|()| info_file.sync_all())
        {
            let _ = fs::remove_file(&info);
            return Err(io_error("write .trashinfo", error));
        }

        if let Err(error) = rename_no_replace(path, &stored) {
            let _ = fs::remove_file(&info);
            return Err(error);
        }
        Ok(TrashedItem {
            original: path.to_path_buf(),
            stored,
            info,
        })
    }

    pub fn empty(location: &TrashLocation) -> FlameResult<usize> {
        Self::empty_base(&location.base)
    }

    /// Removes every stored item and every `.trashinfo` of the trash base `base` (the folder holding
    /// `files/` and `info/`), including orphans and unreadable records that a listing cannot show.
    pub fn empty_base(base: &Path) -> FlameResult<usize> {
        let _order = lock_trash_order();
        let files_dir = base.join("files");
        let info_dir = base.join("info");
        // `read_dir` follows a symlinked `files`/`info`, and the loops below would then delete the
        // link target's contents. Refuse, as `ensure_private_dir` does for every other operation.
        for dir in [&files_dir, &info_dir] {
            match fs::symlink_metadata(dir) {
                Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                    return Err(FlameError::new(
                        ErrorCode::PermissionDenied,
                        "Trash path is not a safe directory",
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_error("stat Trash directory", error)),
            }
        }
        let mut removed = 0_usize;
        // An unreadable `files/` must stop here: the info records below are the only way to list or
        // restore what it holds, so deleting them first would orphan every stored file. Only a
        // missing directory means an empty Trash.
        let files = match fs::read_dir(&files_dir) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(io_error("read Trash files", error)),
        };
        if let Some(entries) = files {
            for entry in entries {
                let entry = entry.map_err(|error| io_error("read Trash file", error))?;
                // Owner-writable removal: a trashed folder can hold read-only folders (Go module cache,
                // copies from read-only media), and `remove_dir_all` cannot unlink their entries.
                // Symlinks are unlinked, never followed. An item restored between the listing and this
                // removal is already gone, which is the outcome an empty wants, so NotFound is not an error.
                match crate::paste::remove_scratch_tree(&entry.path()) {
                    Ok(()) => removed = removed.saturating_add(1),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(io_error("remove trashed item", error)),
                }
            }
        }
        if let Ok(entries) = fs::read_dir(&info_dir) {
            for entry in entries {
                let path = entry
                    .map_err(|error| io_error("read Trash info", error))?
                    .path();
                match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(io_error("remove Trash info", error)),
                }
            }
        }
        Ok(removed)
    }
}

#[must_use]
pub fn current_uid_from_proc(status: &str) -> Option<u32> {
    status.lines().find_map(|line| {
        let values = line.strip_prefix("Uid:")?;
        values.split_whitespace().next()?.parse().ok()
    })
}

fn filesystem_top(path: &Path, device: u64) -> FlameResult<PathBuf> {
    let mut current = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .ok_or_else(|| FlameError::invalid("trash source has no parent"))?
            .to_path_buf()
    };
    while let Some(parent) = current.parent() {
        if parent == current {
            break;
        }
        let parent_meta =
            fs::metadata(parent).map_err(|error| io_error("stat mount parent", error))?;
        if parent_meta.dev() != device {
            break;
        }
        current = parent.to_path_buf();
    }
    Ok(current)
}

/// Per-mount Trash base for files on the filesystem mounted at `top` (freedesktop Trash spec 1.0):
/// `top/.Trash/<uid>` when `top/.Trash` is a safe sticky directory, else `top/.Trash-<uid>`.
/// Records in such a base hold paths relative to `top`.
#[must_use]
pub fn top_directory_base(top: &Path, uid: u32) -> PathBuf {
    let shared = top.join(".Trash");
    let own = shared.join(uid.to_string());
    if is_valid_shared_trash(&shared) && owned_or_absent_dir(&own, uid) {
        own
    } else {
        top.join(format!(".Trash-{uid}"))
    }
}

/// True when `path` is a real folder owned by `uid`, or does not exist yet. A sticky shared `.Trash` lets
/// any user create `<uid>` folders in it, so one owned by someone else is never used as our Trash.
fn owned_or_absent_dir(path: &Path, uid: u32) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            metadata.is_dir() && !metadata.file_type().is_symlink() && metadata.uid() == uid
        }
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

fn is_valid_shared_trash(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    metadata.is_dir()
        && !metadata.file_type().is_symlink()
        && metadata.permissions().mode() & 0o1000 != 0
}

fn ensure_location(location: &TrashLocation) -> FlameResult<()> {
    if let (TrashScope::TopDirectory, Some(top)) = (location.scope, &location.top_directory) {
        let shared = top.join(".Trash");
        if location.base == shared.join(location.base.file_name().unwrap_or_default())
            && !is_valid_shared_trash(&shared)
        {
            return Err(FlameError::new(
                ErrorCode::PermissionDenied,
                "shared .Trash is unsafe",
            ));
        }
    }
    ensure_private_dir(&location.base)?;
    ensure_private_dir(&location.files_dir())?;
    ensure_private_dir(&location.info_dir())?;
    Ok(())
}

fn ensure_private_dir(path: &Path) -> FlameResult<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(FlameError::new(
                    ErrorCode::PermissionDenied,
                    "Trash path is not a safe directory",
                ));
            }
            // Every move and empty runs this check: skip the chmod when the folder is already private.
            if metadata.permissions().mode() & 0o7777 == 0o700 {
                return Ok(());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(|error| io_error("create Trash directory", error))?;
        }
        Err(error) => return Err(io_error("stat Trash directory", error)),
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| io_error("chmod Trash directory", error))
}

/// Claims a unique Trash name. The `.trashinfo` file is created with `create_new`
/// (atomic), and the stored name is checked with `symlink_metadata` so dangling
/// symlinks count as occupied. The returned file handle is the claimed info file.
fn reserve_unique(
    location: &TrashLocation,
    name: &str,
) -> FlameResult<(PathBuf, PathBuf, fs::File)> {
    for sequence in 0_u32..10_000 {
        let candidate = if sequence == 0 {
            name.to_owned()
        } else {
            format!("{name}.{sequence}")
        };
        let stored = location.files_dir().join(&candidate);
        let info = location.info_dir().join(format!("{candidate}.trashinfo"));
        let info_file = match OpenOptions::new().create_new(true).write(true).open(&info) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_error("create .trashinfo", error)),
        };
        if fs::symlink_metadata(&stored).is_ok() {
            drop(info_file);
            let _ = fs::remove_file(&info);
            continue;
        }
        return Ok((stored, info, info_file));
    }
    Err(FlameError::new(
        ErrorCode::Conflict,
        "unable to allocate unique Trash name",
    ))
}

/// Move `source` to `target` without replacing an existing entry (dangling symlinks included). The
/// no-replace rule and its fallback for filesystems that reject the flag are the shared helper's.
fn rename_no_replace(source: &Path, target: &Path) -> FlameResult<()> {
    crate::paste::rename_no_replace(source, target).map_err(|error| {
        if error.raw_os_error() == Some(Errno::EXIST.raw_os_error()) {
            FlameError::new(ErrorCode::Conflict, "Trash entry already exists")
        } else {
            io_error("move item into Trash", error)
        }
    })
}

fn info_path_for(path: &Path, location: &TrashLocation) -> FlameResult<PathBuf> {
    match location.scope {
        TrashScope::Home => Ok(path.to_path_buf()),
        TrashScope::TopDirectory => {
            let top = location.top_directory.as_ref().ok_or_else(|| {
                FlameError::new(ErrorCode::InternalFailure, "missing trash top directory")
            })?;
            path.strip_prefix(top).map(Path::to_path_buf).map_err(|_| {
                FlameError::new(
                    ErrorCode::InternalFailure,
                    "path not below trash top directory",
                )
            })
        }
    }
}

#[must_use]
pub fn percent_encode_path(path: &Path) -> String {
    flamewm_api::uri::percent_encode_path(path.as_os_str().as_encoded_bytes())
}

/// `DeletionDate` value: local wall-clock time in `YYYY-MM-DDThh:mm:ss` with no offset suffix. The
/// freedesktop Trash spec (1.0) defines this key in local time, so file managers and `trash-list`
/// show the time the user saw when the item was trashed.
#[must_use]
pub fn deletion_date_local(time: SystemTime) -> String {
    DateTime::<Local>::from(time)
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomic_file::unique_test_root;

    #[test]
    fn trash_info_path_percent_encodes_spaces_without_shell_semantics() {
        assert_eq!(
            percent_encode_path(Path::new("/home/juan/My File.txt")),
            "/home/juan/My%20File.txt"
        );
    }

    #[test]
    fn deletion_date_is_local_wall_clock_without_offset() {
        use std::time::UNIX_EPOCH;
        let stamp = deletion_date_local(UNIX_EPOCH);
        assert_eq!(stamp.len(), 19, "no offset suffix: {stamp}");
        assert_eq!(
            stamp,
            DateTime::<Local>::from(UNIX_EPOCH)
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string()
        );
    }

    #[test]
    fn uid_parser_uses_real_uid_column() {
        assert_eq!(
            current_uid_from_proc("Name:\tx\nUid:\t1000\t1000\t1000\t1000\n"),
            Some(1000)
        );
    }

    /// Removes the fixture tree on drop so the test cleans up even on failure.
    struct TempTree(PathBuf);

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn unique_temp_root(label: &str) -> TempTree {
        let root = unique_test_root(&format!("flamewm-trash-{label}"));
        fs::create_dir_all(&root).unwrap();
        TempTree(root)
    }

    #[test]
    fn top_directory_base_prefers_a_safe_sticky_shared_trash() {
        use std::os::unix::fs::PermissionsExt;
        let tree = unique_temp_root("top-base");
        let top = &tree.0;
        // No `.Trash`: the per-mount `.Trash-<uid>` name.
        assert_eq!(top_directory_base(top, 1000), top.join(".Trash-1000"));
        // A sticky `.Trash` directory is used with the uid beneath it.
        fs::create_dir_all(top.join(".Trash")).unwrap();
        fs::set_permissions(top.join(".Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(
            top_directory_base(top, 1000),
            top.join(".Trash").join("1000")
        );
        // A non-sticky `.Trash` is unsafe: fall back to `.Trash-<uid>`.
        fs::set_permissions(top.join(".Trash"), fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(top_directory_base(top, 1000), top.join(".Trash-1000"));
    }

    #[test]
    fn trash_does_not_reuse_name_held_by_dangling_symlink() {
        let tree = unique_temp_root("dangling");
        let root = &tree.0;
        let home = root.join("home");
        let xdg = root.join("xdg");
        let work = root.join("home").join("work");
        let files = xdg.join("Trash").join("files");
        let info = xdg.join("Trash").join("info");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(&info).unwrap();

        // Dangling symlink already occupies the Trash name `foo`.
        std::os::unix::fs::symlink(root.join("missing-target"), files.join("foo")).unwrap();

        let source = work.join("foo");
        fs::write(&source, b"data").unwrap();

        let item = Trash::move_to_trash(&source, &home, &xdg, 1000).unwrap();

        assert_eq!(item.stored, files.join("foo.1"));
        assert!(
            fs::symlink_metadata(files.join("foo"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "pre-existing dangling symlink must survive the trash move"
        );
        assert_eq!(fs::read(files.join("foo.1")).unwrap(), b"data");
    }

    #[test]
    fn empty_removes_trashed_folder_holding_read_only_folders() {
        use std::os::unix::fs::PermissionsExt;
        let tree = unique_temp_root("empty-read-only");
        let base = tree.0.join("Trash");
        let files = base.join("files");
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(base.join("info")).unwrap();
        let folder = files.join("module-cache");
        let read_only = folder.join("pkg@v1");
        fs::create_dir_all(&read_only).unwrap();
        fs::write(read_only.join("main.go"), b"package main\n").unwrap();
        fs::set_permissions(&read_only, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();

        let result = Trash::empty_base(&base);
        // Restore the owner bits first so the fixture cleanup never depends on the outcome.
        let _ = fs::set_permissions(&folder, fs::Permissions::from_mode(0o755));
        let _ = fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755));
        assert_eq!(result.expect("empty Trash"), 1);
        assert!(!folder.exists(), "read-only trashed folder must be removed");
        assert_eq!(fs::read_dir(&files).unwrap().count(), 0);
    }

    #[test]
    fn move_and_empty_never_leave_a_stored_item_without_its_record() {
        let tree = unique_temp_root("order");
        let root = &tree.0;
        let home = root.join("home");
        let xdg = root.join("xdg");
        let work = home.join("work");
        let base = xdg.join("Trash");
        fs::create_dir_all(&work).unwrap();
        let uid = fs::metadata(&home).unwrap().uid();
        // Each round races one move against one empty. Without the shared lock the empty can list
        // `info/` after the record is written and `files/` before the item is renamed in, leaving an
        // orphan that survives the round. The race window is narrow, so this checks the invariant
        // over many rounds rather than proving the interleaving.
        for round in 0..300 {
            let source = work.join(format!("item-{round}"));
            fs::write(&source, b"x").unwrap();
            std::thread::scope(|scope| {
                scope.spawn(|| Trash::empty_base(&base).expect("empty Trash"));
                Trash::move_to_trash(&source, &home, &xdg, uid).expect("move to Trash");
            });
            for stored in fs::read_dir(base.join("files")).unwrap() {
                let name = stored.unwrap().file_name();
                let record = base
                    .join("info")
                    .join(format!("{}.trashinfo", name.to_string_lossy()));
                assert!(
                    record.exists(),
                    "orphaned stored item {name:?} in round {round}"
                );
            }
        }
    }
}
