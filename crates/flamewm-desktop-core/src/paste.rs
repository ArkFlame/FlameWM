//! Copy or move of pasted files into a folder, with non-destructive name choice.
//!
//! Pure naming ([`paste_destination`]) is separate from the filesystem work ([`paste_into`]) so
//! collision rules are unit-tested without touching disk.
//!
//! A move is all or nothing from the user's view. A same-device move is one rename. A cross-device
//! move is refused before any byte is copied when the source could not be unlinked afterwards
//! ([`check_removable`]). Otherwise the copy goes under a hidden name, is verified, and is then
//! committed: the source is parked under a hidden name, the verified copy takes the final name,
//! and only then is the parked original deleted. A failure before the commit discards the copy
//! and leaves the source where it was.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{Access, CWD, RenameFlags, access, renameat_with};
use rustix::io::Errno;

/// Treat dangling symlinks as occupied entries too.
fn entry_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Name for a pasted entry inside `directory`. Keeps `name` when free; otherwise `stem (copy).ext`,
/// then `stem (copy N).ext` for N from 2. Never returns an existing entry.
#[must_use]
pub fn paste_destination(directory: &Path, name: &OsStr) -> PathBuf {
    let first = directory.join(name);
    if !entry_exists(&first) {
        return first;
    }
    // Split and rejoin raw bytes so a non-UTF-8 name keeps its exact bytes in the copy name.
    let bytes = name.as_bytes();
    let (stem, extension) = match bytes.iter().rposition(|&byte| byte == b'.') {
        Some(dot) if dot > 0 => bytes.split_at(dot),
        _ => (bytes, &[][..]),
    };
    let suffixed = |middle: &str| {
        directory.join(OsStr::from_bytes(
            &[stem, middle.as_bytes(), extension].concat(),
        ))
    };
    let candidate = suffixed(" (copy)");
    if !entry_exists(&candidate) {
        return candidate;
    }
    for number in 2_u32..=u32::MAX {
        let candidate = suffixed(&format!(" (copy {number})"));
        if !entry_exists(&candidate) {
            return candidate;
        }
    }
    suffixed(" (overflow)")
}

fn describe(path: &Path, error: &io::Error) -> String {
    format!("{}: {error}", path.display())
}

fn permission_denied(path: &Path) -> String {
    format!("{}: Permission denied", path.display())
}

/// Same-device rename that never replaces an existing entry (`renameat2` with `NOREPLACE`).
fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)
        .map_err(|error| io::Error::from_raw_os_error(error.raw_os_error()))
}

fn is_cross_device(error: &io::Error) -> bool {
    error.raw_os_error() == Some(Errno::XDEV.raw_os_error())
}

/// Refuses with `Permission denied` naming `directory` when it cannot take new entries.
///
/// # Errors
/// Returns the offending path and reason when `directory` is not writable and searchable.
pub fn check_writable_directory(directory: &Path) -> Result<(), String> {
    access(directory, Access::WRITE_OK | Access::EXEC_OK)
        .map_err(|error| describe(directory, &io::Error::from(error)))
}

/// Checks that `entry` (with metadata `meta`) can be unlinked from `parent`: write and search
/// permission on `parent`, and the sticky-bit rule when `parent` is sticky.
fn check_unlink(parent: &Path, entry: &Path, meta: &fs::Metadata) -> Result<(), String> {
    let parent_meta = fs::symlink_metadata(parent).map_err(|error| describe(parent, &error))?;
    if access(parent, Access::WRITE_OK | Access::EXEC_OK).is_err() {
        return Err(permission_denied(entry));
    }
    let sticky = parent_meta.mode() & 0o1000 != 0;
    let euid = rustix::process::geteuid().as_raw();
    if sticky && euid != 0 && euid != meta.uid() && euid != parent_meta.uid() {
        return Err(permission_denied(entry));
    }
    Ok(())
}

/// Verifies, without changing anything, that `path` and everything under it can be unlinked. Each
/// entry needs write and search permission on its parent folder (and the sticky rule), and each
/// folder must be readable. The error names the first entry that would be blocked.
///
/// # Errors
/// Returns `<path>: Permission denied` (or the OS error) for the blocked entry.
pub fn check_removable(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|error| describe(path, &error))?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        check_unlink(parent, path, &meta)?;
    }
    if meta.is_dir() {
        let entries = fs::read_dir(path).map_err(|error| describe(path, &error))?;
        for entry in entries {
            let entry = entry.map_err(|error| describe(path, &error))?;
            check_removable(&entry.path())?;
        }
    }
    Ok(())
}

/// Hidden, unused name beside `path` for a copy or a parked source. Never returns an existing entry.
fn scratch_beside(path: &Path, tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().unwrap_or(OsStr::new("item"));
    loop {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut scratch = OsString::from(format!(".flamewm-{tag}-{}-{seq}-", std::process::id()));
        scratch.push(name);
        let candidate = path.with_file_name(scratch);
        if !entry_exists(&candidate) {
            return candidate;
        }
    }
}

/// Copies `source` (file, symlink or directory tree) to `destination`, which must not exist. With `sync`, every
/// copied file is fsynced (the cross-device move deletes its source after this returns).
fn copy_tree(source: &Path, destination: &Path, sync: bool) -> Result<(), String> {
    let meta =
        fs::symlink_metadata(source).map_err(|error| format!("{}: {error}", source.display()))?;
    if meta.file_type().is_symlink() {
        let target =
            fs::read_link(source).map_err(|error| format!("{}: {error}", source.display()))?;
        return std::os::unix::fs::symlink(target, destination)
            .map_err(|error| format!("{}: {error}", destination.display()));
    }
    if meta.is_dir() {
        fs::create_dir(destination)
            .map_err(|error| format!("{}: {error}", destination.display()))?;
        let entries =
            fs::read_dir(source).map_err(|error| format!("{}: {error}", source.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("{}: {error}", source.display()))?;
            copy_tree(&entry.path(), &destination.join(entry.file_name()), sync)?;
        }
        return Ok(());
    }
    // `fs::copy` opens the source, and opening a FIFO with no writer blocks forever. Only regular
    // files are copied; devices, sockets and FIFOs are refused before any open.
    if !meta.is_file() {
        return Err(format!("{}: special file not copied", source.display()));
    }
    fs::copy(source, destination).map_err(|error| format!("{}: {error}", source.display()))?;
    // A cross-device move unlinks the source next: the copy must be on disk before that.
    if sync {
        fs::File::open(destination)
            .and_then(|file| file.sync_all())
            .map_err(|error| format!("{}: {error}", destination.display()))?;
    }
    Ok(())
}

/// Removes a tree that this move created or parked. Symlinks are unlinked, never followed.
fn remove_tree(path: &Path) -> Result<(), String> {
    let meta =
        fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let result = if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    result.map_err(|error| format!("{}: {error}", path.display()))
}

/// Deletes a scratch entry this move created. Errors are ignored: the source is never touched here.
fn discard(path: &Path) {
    let _ = remove_tree(path);
}

/// Item and byte totals of a tree, not following symlinks. A copy must match its source exactly.
#[derive(Debug, PartialEq, Eq)]
struct Manifest {
    items: u64,
    bytes: u64,
}

fn manifest(path: &Path) -> Result<Manifest, String> {
    let mut totals = Manifest { items: 0, bytes: 0 };
    add_to_manifest(path, &mut totals)?;
    Ok(totals)
}

fn add_to_manifest(path: &Path, totals: &mut Manifest) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|error| describe(path, &error))?;
    totals.items += 1;
    if meta.is_dir() {
        let entries = fs::read_dir(path).map_err(|error| describe(path, &error))?;
        for entry in entries {
            let entry = entry.map_err(|error| describe(path, &error))?;
            add_to_manifest(&entry.path(), totals)?;
        }
    } else if meta.is_file() {
        totals.bytes += meta.len();
    }
    Ok(())
}

/// Pastes each source into `directory`. A move renames when possible and falls back to a verified
/// copy then removal across devices. Copying a folder into itself is refused. Returns one outcome
/// per source, holding the new path or the reason it failed.
#[must_use]
pub fn paste_into(
    directory: &Path,
    sources: &[PathBuf],
    move_it: bool,
) -> Vec<Result<PathBuf, String>> {
    sources
        .iter()
        .map(|source| paste_one(directory, source, move_it))
        .collect()
}

fn paste_one(directory: &Path, source: &Path, move_it: bool) -> Result<PathBuf, String> {
    paste_one_with(directory, source, move_it, &rename_no_replace)
}

/// `rename` performs the renames of a move. Production passes [`rename_no_replace`]; tests inject
/// results to drive the cross-device and removal-refused paths without a second filesystem.
fn paste_one_with(
    directory: &Path,
    source: &Path,
    move_it: bool,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> Result<PathBuf, String> {
    let name = source
        .file_name()
        .ok_or_else(|| format!("{}: no file name", source.display()))?;
    // Symlinks are moved or copied as links, so only a real folder can contain its destination.
    // A destination reached through a symlink (`~/Desktop/link -> ~/src/sub`) is inside the source
    // tree although its path is not, so compare the resolved locations as well.
    if fs::symlink_metadata(source).is_ok_and(|meta| meta.is_dir())
        && (directory.starts_with(source)
            || fs::canonicalize(directory).is_ok_and(|real| {
                fs::canonicalize(source).is_ok_and(|real_source| real.starts_with(real_source))
            }))
    {
        return Err(format!(
            "{}: cannot paste a folder into itself",
            source.display()
        ));
    }
    check_writable_directory(directory)?;
    let destination = paste_destination(directory, name);
    if !move_it {
        copy_then_publish(source, &destination)?;
        return Ok(destination);
    }
    match rename(source, &destination) {
        Ok(()) => Ok(destination),
        Err(error) if is_cross_device(&error) => {
            move_across_devices(rename, source, &destination)?;
            Ok(destination)
        }
        Err(error) => Err(describe(source, &error)),
    }
}

/// Copies `source` under a hidden name beside `destination`, then renames it into place. Nothing
/// half-written is ever left under the final name.
fn copy_then_publish(source: &Path, destination: &Path) -> Result<(), String> {
    let scratch = scratch_beside(destination, "paste");
    if let Err(error) = copy_tree(source, &scratch, false) {
        discard(&scratch);
        return Err(error);
    }
    rename_no_replace(&scratch, destination).map_err(|error| {
        discard(&scratch);
        describe(destination, &error)
    })
}

/// Cross-device move. Refuses before copying when the source could not be removed afterwards.
/// Otherwise: copy under a hidden name, verify, park the source (the point of no return for it),
/// publish the verified copy, then delete the parked original. A refusal or failure before the
/// publish puts everything back: the copy is discarded and the source is left in place.
fn move_across_devices(
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
    source: &Path,
    destination: &Path,
) -> Result<(), String> {
    let directory = destination.parent().unwrap_or(destination);
    check_writable_directory(directory)?;
    check_removable(source)?;

    let copy = scratch_beside(destination, "paste");
    if let Err(error) = copy_tree(source, &copy, true) {
        discard(&copy);
        return Err(error);
    }
    let verified = manifest(source).and_then(|want| manifest(&copy).map(|got| (want, got)));
    match verified {
        Ok((want, got)) if want == got => {}
        Ok(_) => {
            discard(&copy);
            return Err(format!(
                "{}: copy verification failed; source kept",
                source.display()
            ));
        }
        Err(error) => {
            discard(&copy);
            return Err(error);
        }
    }

    let parked = scratch_beside(source, "moving");
    if let Err(error) = rename(source, &parked) {
        discard(&copy);
        return Err(describe(source, &error));
    }
    if let Err(error) = rename(&copy, destination) {
        let restored = rename(&parked, source);
        discard(&copy);
        return Err(match restored {
            Ok(()) => describe(destination, &error),
            Err(restore) => format!(
                "{}: {error}; original kept at {}: {restore}",
                destination.display(),
                parked.display()
            ),
        });
    }
    // Committed: the copy now holds the content. Deleting the parked original is cleanup only.
    remove_tree(&parked).map_err(|error| {
        format!(
            "moved to {}, but the original could not be removed: {error}",
            destination.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flamewm-paste-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Root ignores directory permissions, so permission-denial tests cannot prove anything there.
    fn running_as_root() -> bool {
        rustix::process::geteuid().as_raw() == 0
    }

    /// Restores owner rights so a test's locked folder can be cleaned up.
    fn unlock(path: &Path) {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }

    fn cross_device() -> io::Error {
        io::Error::from_raw_os_error(Errno::XDEV.raw_os_error())
    }

    /// Stands in for every rename of a move, so the same-device attempt reports a cross-device move.
    fn always_cross_device(_from: &Path, _to: &Path) -> io::Result<()> {
        Err(cross_device())
    }

    /// First rename reports cross-device; the rest are real.
    fn cross_device_once() -> impl Fn(&Path, &Path) -> io::Result<()> {
        let calls = Cell::new(0_u32);
        move |from: &Path, to: &Path| {
            let call = calls.get();
            calls.set(call + 1);
            if call == 0 {
                Err(cross_device())
            } else {
                rename_no_replace(from, to)
            }
        }
    }

    /// Cross-device attempt, then the source cannot be parked (second rename refused), then real.
    fn cross_device_then_parking_refused() -> impl Fn(&Path, &Path) -> io::Result<()> {
        let calls = Cell::new(0_u32);
        move |from: &Path, to: &Path| {
            let call = calls.get();
            calls.set(call + 1);
            match call {
                0 => Err(cross_device()),
                1 => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
                _ => rename_no_replace(from, to),
            }
        }
    }

    fn only_entries_named(dir: &Path, prefix: &str) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
            .count()
    }

    #[test]
    fn free_name_is_kept_and_collisions_get_copy_suffix() {
        let dir = temp_dir("names");
        assert_eq!(
            paste_destination(&dir, OsStr::new("a.png")),
            dir.join("a.png")
        );
        fs::write(dir.join("a.png"), b"x").unwrap();
        assert_eq!(
            paste_destination(&dir, OsStr::new("a.png")),
            dir.join("a (copy).png")
        );
        fs::write(dir.join("a (copy).png"), b"x").unwrap();
        assert_eq!(
            paste_destination(&dir, OsStr::new("a.png")),
            dir.join("a (copy 2).png")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn extensionless_and_dotfile_names_keep_their_shape() {
        let dir = temp_dir("shape");
        fs::write(dir.join("Notes"), b"x").unwrap();
        fs::write(dir.join(".env"), b"x").unwrap();
        assert_eq!(
            paste_destination(&dir, OsStr::new("Notes")),
            dir.join("Notes (copy)")
        );
        assert_eq!(
            paste_destination(&dir, OsStr::new(".env")),
            dir.join(".env (copy)")
        );
        fs::write(dir.join("archive.tar.gz"), b"x").unwrap();
        assert_eq!(
            paste_destination(&dir, OsStr::new("archive.tar.gz")),
            dir.join("archive.tar (copy).gz")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn non_utf8_collision_keeps_exact_name_bytes() {
        let dir = temp_dir("raw");
        let name = OsStr::from_bytes(b"caf\xff.txt");
        if fs::write(dir.join(name), b"x").is_err() {
            fs::remove_dir_all(&dir).unwrap();
            return;
        }
        assert_eq!(
            paste_destination(&dir, name),
            dir.join(OsStr::from_bytes(b"caf\xff (copy).txt"))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copy_keeps_source_and_move_removes_it() {
        let root = temp_dir("ops");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(src.join("tree/inner")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("tree/inner/f.txt"), b"hello").unwrap();
        fs::write(src.join("solo.txt"), b"one").unwrap();

        let copied = paste_into(&dst, &[src.join("solo.txt"), src.join("tree")], false);
        assert!(copied.iter().all(Result::is_ok), "{copied:?}");
        assert!(src.join("solo.txt").exists());
        assert_eq!(fs::read(dst.join("tree/inner/f.txt")).unwrap(), b"hello");

        let moved = paste_into(&dst, &[src.join("solo.txt")], true);
        // `solo.txt` already sits in dst from the copy above, so the move lands on the suffixed name.
        assert_eq!(moved[0].as_ref().unwrap(), &dst.join("solo (copy).txt"));
        assert!(!src.join("solo.txt").exists());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn folder_cannot_be_pasted_into_itself() {
        let root = temp_dir("self");
        let folder = root.join("folder");
        fs::create_dir_all(folder.join("child")).unwrap();
        let outcome = paste_into(&folder.join("child"), std::slice::from_ref(&folder), false);
        assert!(outcome[0].is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn locked_source_folder_refuses_move_and_changes_nothing() {
        if running_as_root() {
            return;
        }
        let root = temp_dir("locked-src");
        let locked = root.join("src/locked");
        let dst = root.join("dst");
        fs::create_dir_all(&locked).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(locked.join("locked.txt"), b"keep").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();

        // Same device: the kernel refuses the rename because the source folder is read-only.
        let same_device = paste_into(&dst, &[locked.join("locked.txt")], true);
        assert!(same_device[0].as_ref().is_err(), "{same_device:?}");

        // Cross device: the precheck refuses before anything is copied.
        let fallback = paste_one_with(&dst, &locked.join("locked.txt"), true, &always_cross_device);
        let message = fallback.unwrap_err();
        assert!(message.contains("Permission denied"), "{message}");
        assert!(message.contains("locked.txt"), "{message}");
        assert_eq!(fs::read(locked.join("locked.txt")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 0);

        unlock(&locked);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn plain_move_renames_and_leaves_nothing_behind() {
        let root = temp_dir("plain-move");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), b"data").unwrap();

        let outcome = paste_into(&dst, &[src.join("a.txt")], true);
        assert_eq!(outcome[0].as_ref().unwrap(), &dst.join("a.txt"));
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"data");
        assert!(!src.join("a.txt").exists());
        assert_eq!(only_entries_named(&dst, ".flamewm-"), 0);
        assert_eq!(only_entries_named(&src, ".flamewm-"), 0);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cross_device_move_copies_verifies_and_removes_source() {
        let root = temp_dir("xdev-tree");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(src.join("tree/inner")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("tree/inner/f.txt"), b"hello").unwrap();
        std::os::unix::fs::symlink("inner/f.txt", src.join("tree/link")).unwrap();

        let rename = cross_device_once();
        let moved = paste_one_with(&dst, &src.join("tree"), true, &rename).unwrap();
        assert_eq!(moved, dst.join("tree"));
        assert_eq!(fs::read(dst.join("tree/inner/f.txt")).unwrap(), b"hello");
        assert_eq!(
            fs::read_link(dst.join("tree/link")).unwrap(),
            PathBuf::from("inner/f.txt")
        );
        assert!(!src.join("tree").exists());
        assert_eq!(only_entries_named(&dst, ".flamewm-"), 0);
        assert_eq!(only_entries_named(&src, ".flamewm-"), 0);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn refused_source_removal_after_copy_leaves_no_copy() {
        let root = temp_dir("xdev-refused");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("solo.txt"), b"one").unwrap();

        let rename = cross_device_then_parking_refused();
        let outcome = paste_one_with(&dst, &src.join("solo.txt"), true, &rename);
        assert!(outcome.is_err(), "{outcome:?}");
        assert_eq!(fs::read(src.join("solo.txt")).unwrap(), b"one");
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 0);
        assert_eq!(only_entries_named(&src, ".flamewm-"), 0);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn unremovable_child_blocks_folder_move_before_any_copy() {
        if running_as_root() {
            return;
        }
        let root = temp_dir("xdev-child");
        let src = root.join("src");
        let dst = root.join("dst");
        let locked = src.join("tree/locked");
        fs::create_dir_all(&locked).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("tree/open.txt"), b"open").unwrap();
        fs::write(locked.join("f.txt"), b"stuck").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();

        let rename = cross_device_once();
        let outcome = paste_one_with(&dst, &src.join("tree"), true, &rename);
        let message = outcome.unwrap_err();
        assert!(message.contains("locked/f.txt"), "{message}");
        assert!(message.contains("Permission denied"), "{message}");
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 0);
        assert_eq!(fs::read(locked.join("f.txt")).unwrap(), b"stuck");
        assert_eq!(fs::read(src.join("tree/open.txt")).unwrap(), b"open");

        unlock(&locked);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn copy_into_locked_destination_names_the_destination() {
        if running_as_root() {
            return;
        }
        let root = temp_dir("locked-dst");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), b"a").unwrap();
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o555)).unwrap();

        let message = paste_into(&dst, &[src.join("a.txt")], false)
            .remove(0)
            .unwrap_err();
        assert!(message.contains("Permission denied"), "{message}");
        assert!(message.contains(&dst.display().to_string()), "{message}");

        unlock(&dst);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn copy_refuses_a_fifo_inside_a_folder_without_blocking() {
        let root = temp_dir("fifo-copy");
        let source = root.join("folder");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("a.txt"), b"x").unwrap();
        let fifo = source.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());

        // A FIFO with no writer would block `fs::copy` forever: run the copy off-thread, with a timeout.
        let (sent, received) = std::sync::mpsc::channel();
        let (from, to) = (source.clone(), root.join("copy"));
        std::thread::spawn(move || {
            let _ = sent.send(copy_tree(&from, &to, false));
        });
        let outcome = received
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("copy_tree returned without blocking");
        let message = outcome.unwrap_err();
        assert_eq!(
            message,
            format!("{}: special file not copied", fifo.display())
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
