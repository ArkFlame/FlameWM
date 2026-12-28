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

use std::collections::hash_map::DefaultHasher;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, lchown};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{
    Access, AtFlags, CWD, Dir, FileType, Mode, OFlags, XattrFlags, access, fchmod, lgetxattr,
    lgetxattr_query, linkat, llistxattr, llistxattr_query, lsetxattr, open, openat, statat,
    unlinkat,
};
use rustix::io::Errno;
use rustix::path::Arg;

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

/// Same-device rename that never replaces an existing entry (`renameat2` with `NOREPLACE`, issued by
/// [`crate::file_actions::renameat_no_replace`]). A filesystem that rejects that flag (`EINVAL`,
/// `ENOTSUP`, `ENOSYS`) gets [`rename_by_claim`] instead.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    match crate::file_actions::renameat_no_replace(from, to) {
        Ok(()) => Ok(()),
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => rename_by_claim(from, to),
        Err(error) => Err(error.into()),
    }
}

/// Fallback for a filesystem without `NOREPLACE`. The name is claimed atomically before the source moves
/// onto it, so an existing entry is never replaced:
/// - a file, symlink or other non-folder: a hard link `to` (`linkat` without following symlinks, `EEXIST`
///   when taken), then `from` is unlinked; if that unlink fails the new name is removed again.
/// - a folder: an empty folder created at `to` (`mkdir`, `EEXIST` when taken), then `from` is renamed over
///   it, which only replaces an empty folder.
///
/// A filesystem that refuses the claim itself falls back to [`rename_after_absence_check`]. The source can
/// still be swapped between the claim and the removal; the destination cannot be overwritten silently.
fn rename_by_claim(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(from)?.is_dir() {
        return match fs::create_dir(to) {
            Ok(()) => fs::rename(from, to).inspect_err(|_| {
                let _ = fs::remove_dir(to);
            }),
            Err(error) if claim_refused(&error) => rename_after_absence_check(from, to),
            Err(error) => Err(error),
        };
    }
    match linkat(CWD, from, CWD, to, AtFlags::empty()).map_err(io::Error::from) {
        Ok(()) => {}
        Err(error) if claim_refused(&error) => return rename_after_absence_check(from, to),
        Err(error) => return Err(error),
    }
    fs::remove_file(from).inspect_err(|_| {
        let _ = fs::remove_file(to);
    })
}

/// Last resort when neither the flag nor a claim is available: the target is checked to be absent, then
/// renamed. Only a race between the check and the rename can replace it.
fn rename_after_absence_check(from: &Path, to: &Path) -> io::Result<()> {
    // Only a confirmed absence allows the plain rename: any other lstat failure is an error.
    match fs::symlink_metadata(to) {
        Ok(_) => return Err(io::Error::from_raw_os_error(Errno::EXIST.raw_os_error())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::rename(from, to)
}

/// Errors that mean the filesystem cannot make this kind of claim (no hard links, too many links, no
/// support for the call). A taken name (`EEXIST`) or a failed access is not one of these.
fn claim_refused(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|raw| {
        matches!(
            Errno::from_raw_os_error(raw),
            Errno::PERM | Errno::MLINK | Errno::NOTSUP | Errno::INVAL | Errno::NOSYS
        )
    })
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

/// Copies `source` (file, symlink or directory tree) to `destination`, which must not exist. A copy
/// for a move (`for_move`) is the one whose source is deleted afterwards, so it also keeps what a
/// rename would keep (owner, extended attributes, mtime, mode) and fsyncs what it writes.
fn copy_tree(source: &Path, destination: &Path, for_move: bool) -> Result<(), String> {
    let meta =
        fs::symlink_metadata(source).map_err(|error| format!("{}: {error}", source.display()))?;
    if meta.file_type().is_symlink() {
        let target =
            fs::read_link(source).map_err(|error| format!("{}: {error}", source.display()))?;
        std::os::unix::fs::symlink(target, destination)
            .map_err(|error| format!("{}: {error}", destination.display()))?;
        if for_move {
            keep_owner_and_xattrs(source, destination, &meta).map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir(destination)
            .map_err(|error| format!("{}: {error}", destination.display()))?;
        let entries =
            fs::read_dir(source).map_err(|error| format!("{}: {error}", source.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("{}: {error}", source.display()))?;
            let child = destination.join(entry.file_name());
            copy_tree(&entry.path(), &child, for_move)?;
        }
        return if for_move {
            finish_folder(source, destination, &meta)
        } else {
            Ok(())
        };
    }
    // Opening a FIFO with no writer blocks forever. Only regular files are copied; devices, sockets and
    // FIFOs are refused before any open. The open itself re-checks the file, because the path can be
    // swapped between this check and the open.
    if !meta.is_file() {
        return Err(format!("{}: special file not copied", source.display()));
    }
    copy_regular_file(source, destination, for_move)
}

/// Opens `source` for reading, and only if it is a regular file. `O_NOFOLLOW` refuses a symlink swapped in
/// after the type check, `O_NONBLOCK` stops a FIFO from waiting for a writer, and `O_NOCTTY` stops a
/// terminal from becoming the controlling one. The type is read from the open descriptor, so what is
/// checked is what gets read.
///
/// # Errors
/// Returns the open error, or `Unsupported` (`special file not copied`) when the source is not a regular file.
pub fn open_regular_source(source: &Path) -> io::Result<fs::File> {
    let input = fs::File::from(open(
        source,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !input.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "special file not copied",
        ));
    }
    Ok(input)
}

/// Copies a regular file. A plain copy keeps the mode, as `fs::copy` did. A move also gives the copy the
/// source's owner, extended attributes, mtime and mode, and flushes it. The output is created writable and
/// kept open, so a read-only source mode cannot block the copy or the metadata. Nothing is created unless
/// the source opens as a regular file.
fn copy_regular_file(source: &Path, destination: &Path, for_move: bool) -> Result<(), String> {
    let mut input = open_regular_source(source).map_err(|error| describe(source, &error))?;
    let meta = input.metadata().map_err(|error| describe(source, &error))?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|error| describe(destination, &error))?;
    io::copy(&mut input, &mut output).map_err(|error| describe(source, &error))?;
    if !for_move {
        return output
            .set_permissions(meta.permissions())
            .map_err(|error| describe(destination, &error));
    }
    keep_owner_and_xattrs(source, destination, &meta).map_err(|error| error.to_string())?;
    let modified = meta.modified().map_err(|error| describe(source, &error))?;
    output
        .set_modified(modified)
        .map_err(|error| describe(destination, &error))?;
    output
        .set_permissions(meta.permissions())
        .map_err(|error| describe(destination, &error))?;
    output
        .sync_all()
        .map_err(|error| describe(destination, &error))
}

/// Gives a copied folder its source's owner, extended attributes, mtime and mode, then flushes it. Runs
/// after the children are written: writing them changes the folder's mtime, and a read-only mode would
/// block them. The folder is opened before its mode is set, so it is still writable through the handle.
fn finish_folder(source: &Path, destination: &Path, meta: &fs::Metadata) -> Result<(), String> {
    let folder = fs::File::open(destination).map_err(|error| describe(destination, &error))?;
    keep_owner_and_xattrs(source, destination, meta).map_err(|error| error.to_string())?;
    let modified = meta.modified().map_err(|error| describe(source, &error))?;
    folder
        .set_modified(modified)
        .map_err(|error| describe(destination, &error))?;
    folder
        .set_permissions(meta.permissions())
        .map_err(|error| describe(destination, &error))?;
    folder
        .sync_all()
        .map_err(|error| describe(destination, &error))
}

/// What a cross-device move keeps and a copy would lose: the owner and every extended attribute (ACLs, file
/// capabilities, `SELinux` labels, user attributes). Never follows a symlink. A refusal is an error, so the
/// move keeps its source and nothing is reported as moved. A move that could not keep the owner would
/// silently change who may read or write the file afterwards, so it is refused rather than tolerated.
/// The owner goes first: a `chown` clears file capabilities, so the attributes must be written after it,
/// and the mode is set after both.
pub fn keep_owner_and_xattrs(from: &Path, to: &Path, meta: &fs::Metadata) -> io::Result<()> {
    lchown(to, Some(meta.uid()), Some(meta.gid())).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("{}: owner could not be kept: {error}", from.display()),
        )
    })?;
    copy_xattrs(from, to).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "{}: extended attributes could not be kept: {error}",
                from.display()
            ),
        )
    })
}

/// Copies every extended attribute of `from` onto `to`, never following a symlink. Shared with the explorer's
/// file-operation engine, which keeps the same attributes on a cross-device move.
pub fn copy_xattrs(from: &Path, to: &Path) -> io::Result<()> {
    let names_len = match llistxattr_query(from) {
        Ok(len) => len,
        // A filesystem without extended attributes has none to lose.
        Err(Errno::NOTSUP) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if names_len == 0 {
        return Ok(());
    }
    let mut names = vec![0_u8; names_len];
    let used = llistxattr(from, &mut names[..])?;
    for name in names[..used]
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let name = OsStr::from_bytes(name);
        let mut value = vec![0_u8; lgetxattr_query(from, name)?];
        let read = lgetxattr(from, name, &mut value[..])?;
        lsetxattr(to, name, &value[..read], XattrFlags::empty())?;
    }
    Ok(())
}

/// Flushes the directory entries of `path`'s parent, so a rename or create in it survives a power loss.
pub fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::File::open(parent)?.sync_all()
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
    let _ = remove_scratch_tree(path);
}

/// Removes a scratch tree this move created, including folders copied read-only, which would otherwise
/// refuse to lose their children. Symlinks are unlinked, never followed.
pub fn remove_scratch_tree(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return fs::remove_file(path);
    }
    let root = open_writable_folder(CWD, path)?;
    remove_folder_contents(root.as_fd())?;
    fs::remove_dir(path)
}

/// Opens the folder `path` under `dir` without following a symlink, then makes it owner-writable and
/// searchable. The mode is set through the open descriptor, so it applies to the folder that was opened.
fn open_writable_folder<Fd: AsFd, P: Arg>(dir: Fd, path: P) -> io::Result<OwnedFd> {
    let folder = openat(
        dir,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    fchmod(&folder, Mode::RWXU)?;
    Ok(folder)
}

/// Empties the open folder `folder` through its descriptor: every entry is looked up with `AT_SYMLINK_NOFOLLOW`
/// and unlinked relative to `folder`, and a subfolder is made writable, then emptied, then removed. Names are
/// read first, so no entry is removed while the folder is being listed. `.` and `..` are skipped.
fn remove_folder_contents(folder: BorrowedFd<'_>) -> io::Result<()> {
    let mut names = Vec::new();
    for entry in Dir::read_from(folder)? {
        let name = entry?.file_name().to_owned();
        if !matches!(name.to_bytes(), b"." | b"..") {
            names.push(name);
        }
    }
    for name in &names {
        let stat = statat(folder, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)?;
        if matches!(FileType::from_raw_mode(stat.st_mode), FileType::Directory) {
            let child = open_writable_folder(folder, name.as_c_str())?;
            remove_folder_contents(child.as_fd())?;
            unlinkat(folder, name.as_c_str(), AtFlags::REMOVEDIR)?;
        } else {
            unlinkat(folder, name.as_c_str(), AtFlags::empty())?;
        }
    }
    Ok(())
}

/// Item count, byte total and fingerprint of a tree, not following symlinks. The fingerprint is an
/// order-independent sum of per-entry hashes. It changes when any entry is rewritten, added, removed or
/// touched, so a tree that held still has the same fingerprint before and after it is copied or parked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeSnapshot {
    pub items: u64,
    pub bytes: u64,
    pub fingerprint: u64,
}

/// Walks `root` without recursion. Entries are hashed relative to `root`, so the same tree has the same
/// fingerprint after it is renamed; the root's own ctime (which a rename changes) is left out. `stopped`
/// is polled per entry and aborts with `Interrupted`. A tree over `max_items` entries is an error.
///
/// # Errors
/// Returns the first unreadable entry, a stop, or a tree larger than `max_items`.
pub fn tree_snapshot(
    root: &Path,
    max_items: u64,
    stopped: &dyn Fn() -> bool,
) -> io::Result<TreeSnapshot> {
    let mut totals = TreeSnapshot {
        items: 0,
        bytes: 0,
        fingerprint: 0,
    };
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        if stopped() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        totals.items += 1;
        if totals.items > max_items {
            return Err(io::Error::other("tree too large to verify"));
        }
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_file() {
            totals.bytes += meta.len();
        }
        let rel = path.strip_prefix(root).unwrap_or(path.as_path());
        let mut hasher = DefaultHasher::new();
        rel.hash(&mut hasher);
        meta.len().hash(&mut hasher);
        (meta.mtime(), meta.mtime_nsec()).hash(&mut hasher);
        meta.ino().hash(&mut hasher);
        if !rel.as_os_str().is_empty() {
            (meta.ctime(), meta.ctime_nsec()).hash(&mut hasher);
        }
        totals.fingerprint = totals.fingerprint.wrapping_add(hasher.finish());
        if meta.is_dir() {
            for child in fs::read_dir(&path)? {
                pending.push(child?.path());
            }
        }
    }
    Ok(totals)
}

/// Whole-tree snapshot for a move: no item cap, never stopped, and any error names the tree.
fn stamp_tree(path: &Path) -> Result<TreeSnapshot, String> {
    tree_snapshot(path, u64::MAX, &|| false).map_err(|error| describe(path, &error))
}

/// Pastes each source into `directory`. A move renames when possible and falls back to a verified
/// copy then removal across devices. Copying a folder into itself is refused. Returns one outcome
/// per source, holding the pasted item or the reason it failed.
#[must_use]
pub fn paste_into(
    directory: &Path,
    sources: &[PathBuf],
    move_it: bool,
) -> Vec<Result<Pasted, String>> {
    sources
        .iter()
        .map(|source| paste_one(directory, source, move_it))
        .collect()
}

/// A pasted item now at `destination`. `warning` is set when the item is in place but a cleanup after a
/// move failed; it names the leftover original. The paste still counts as done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pasted {
    pub destination: PathBuf,
    pub warning: Option<String>,
}

fn paste_one(directory: &Path, source: &Path, move_it: bool) -> Result<Pasted, String> {
    paste_one_with(directory, source, move_it, &rename_no_replace)
}

/// `rename` performs the renames of a move. Production passes [`rename_no_replace`]; tests inject
/// results to drive the cross-device and removal-refused paths without a second filesystem.
fn paste_one_with(
    directory: &Path,
    source: &Path,
    move_it: bool,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> Result<Pasted, String> {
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
    // A cut-and-paste into the folder the item already sits in would rename it to a `(copy)` name.
    // That is never what a move means, so it is refused before anything is touched.
    if move_it
        && source
            .parent()
            .is_some_and(|parent| same_directory(parent, directory))
    {
        return Err(format!("{}: already in this folder", source.display()));
    }
    check_writable_directory(directory)?;
    let destination = paste_destination(directory, name);
    if !move_it {
        copy_then_publish(source, &destination)?;
        return Ok(Pasted {
            destination,
            warning: None,
        });
    }
    match rename(source, &destination) {
        Ok(()) => Ok(Pasted {
            destination,
            warning: None,
        }),
        Err(error) if is_cross_device(&error) => {
            let warning = move_across_devices(rename, source, &destination)?;
            Ok(Pasted {
                destination,
                warning,
            })
        }
        Err(error) => Err(describe(source, &error)),
    }
}

/// Whether `a` and `b` name the same folder, through symlinks too. Falls back to the literal paths when
/// either cannot be resolved.
fn same_directory(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(real_a), Ok(real_b)) => real_a == real_b,
        _ => a == b,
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
/// Otherwise: fingerprint the source, copy under a hidden name, check the copy and that the source held
/// still, park the source (the point of no return for it), publish the copy, flush both parents, then
/// delete the parked original only if it still matches the fingerprint. A failure before the publish
/// puts everything back and is an error. After the publish the copy is at `destination`, so any later
/// problem is a warning (`Ok(Some(..))`) naming the destination and the parked original, which is kept.
fn move_across_devices(
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
    source: &Path,
    destination: &Path,
) -> Result<Option<String>, String> {
    let directory = destination.parent().unwrap_or(destination);
    check_writable_directory(directory)?;
    check_removable(source)?;

    // Writes to the source after this point are what the later checks must catch.
    let before = stamp_tree(source)?;
    let copy = scratch_beside(destination, "paste");
    if let Err(error) = copy_tree(source, &copy, true) {
        discard(&copy);
        return Err(error);
    }
    let verified = stamp_tree(source).and_then(|after| stamp_tree(&copy).map(|got| (after, got)));
    match verified {
        Ok((after, got))
            if after.fingerprint == before.fingerprint
                && after.items == got.items
                && after.bytes == got.bytes => {}
        Ok(_) => {
            discard(&copy);
            return Err(format!(
                "{}: changed or failed verification during the copy; source kept",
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
    // Committed: the copy is at `destination`, so the move cannot be undone. The parked original is deleted
    // only once both renames are on disk and it still matches the fingerprint, so no write made during the
    // move is lost. Anything left over is reported as a warning, not as a failed paste.
    let leftover = |reason: String| {
        format!(
            "moved to {}, but the original is still at {} ({reason})",
            destination.display(),
            parked.display()
        )
    };
    if let Err(error) = sync_parent(destination).and_then(|()| sync_parent(&parked)) {
        return Ok(Some(leftover(format!(
            "it could not be flushed to disk: {error}"
        ))));
    }
    match stamp_tree(&parked) {
        Ok(now) if now.fingerprint == before.fingerprint => {}
        Ok(_) => {
            return Ok(Some(leftover(
                "it changed during the move, so it was not deleted".to_owned(),
            )));
        }
        Err(error) => {
            return Ok(Some(leftover(format!(
                "it could not be re-checked: {error}"
            ))));
        }
    }
    Ok(remove_tree(&parked)
        .err()
        .map(|error| leftover(format!("it could not be removed: {error}"))))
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

    /// Permission bits of `path`, without the file type.
    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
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
        assert_eq!(
            moved[0].as_ref().unwrap().destination,
            dst.join("solo (copy).txt")
        );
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
        assert_eq!(outcome[0].as_ref().unwrap().destination, dst.join("a.txt"));
        assert_eq!(outcome[0].as_ref().unwrap().warning, None);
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
        // A move keeps what a rename keeps: mtime, modes and extended attributes (where supported).
        let stamp =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        let file = src.join("tree/inner/f.txt");
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        fs::set_permissions(src.join("tree/inner"), fs::Permissions::from_mode(0o750)).unwrap();
        let has_xattr =
            rustix::fs::lsetxattr(&file, "user.flamewm.test", b"kept", XattrFlags::empty()).is_ok();

        let rename = cross_device_once();
        let moved = paste_one_with(&dst, &src.join("tree"), true, &rename).unwrap();
        assert_eq!(moved.destination, dst.join("tree"));
        assert_eq!(moved.warning, None);
        assert_eq!(fs::read(dst.join("tree/inner/f.txt")).unwrap(), b"hello");
        let copied = dst.join("tree/inner/f.txt");
        assert_eq!(fs::metadata(&copied).unwrap().modified().unwrap(), stamp);
        assert_eq!(mode_of(&copied), 0o640);
        assert_eq!(mode_of(&dst.join("tree/inner")), 0o750);
        if has_xattr {
            let mut value = [0_u8; 8];
            let len = rustix::fs::lgetxattr(&copied, "user.flamewm.test", &mut value[..]).unwrap();
            assert_eq!(&value[..len], b"kept");
        }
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

    #[test]
    fn cut_paste_into_its_own_folder_is_refused_not_renamed() {
        let root = temp_dir("same-folder");
        let dir = root.join("dir");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), b"x").unwrap();

        let moved = paste_into(&dir, &[dir.join("a.txt")], true);
        let message = moved[0].as_ref().unwrap_err();
        assert!(message.contains("already in this folder"), "{message}");
        assert_eq!(fs::read(dir.join("a.txt")).unwrap(), b"x");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        // A copy into the same folder still takes a `(copy)` name.
        let copied = paste_into(&dir, &[dir.join("a.txt")], false);
        assert_eq!(
            copied[0].as_ref().unwrap().destination,
            dir.join("a (copy).txt")
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn late_write_to_parked_original_keeps_it_and_names_it() {
        let root = temp_dir("xdev-late-write");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("solo.txt"), b"one").unwrap();

        // Cross-device attempt; the park succeeds and a writer that still holds the source appends to it.
        let calls = Cell::new(0_u32);
        let rename = move |from: &Path, to: &Path| -> io::Result<()> {
            let call = calls.get();
            calls.set(call + 1);
            match call {
                0 => Err(cross_device()),
                1 => {
                    rename_no_replace(from, to)?;
                    fs::write(to, b"one, then a late write")
                }
                _ => rename_no_replace(from, to),
            }
        };
        // The move committed: the item is at `dst`, and the leftover original is a warning, not a failure.
        let pasted = paste_one_with(&dst, &src.join("solo.txt"), true, &rename).unwrap();
        assert_eq!(pasted.destination, dst.join("solo.txt"));
        let message = pasted
            .warning
            .expect("a leftover original is reported as a warning");
        assert!(message.contains("it changed during the move"), "{message}");

        let parked: Vec<PathBuf> = fs::read_dir(&src)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".flamewm-moving-")
            })
            .map(|entry| entry.path())
            .collect();
        assert_eq!(parked.len(), 1, "{message}");
        assert!(
            message.contains(&parked[0].display().to_string()),
            "{message}"
        );
        assert_eq!(fs::read(&parked[0]).unwrap(), b"one, then a late write");
        assert_eq!(fs::read(dst.join("solo.txt")).unwrap(), b"one");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn claim_fallback_moves_a_file_and_never_replaces_one() {
        let root = temp_dir("claim-file");
        fs::write(root.join("from.txt"), b"moved").unwrap();
        rename_by_claim(&root.join("from.txt"), &root.join("to.txt")).unwrap();
        assert!(fs::symlink_metadata(root.join("from.txt")).is_err());
        assert_eq!(fs::read(root.join("to.txt")).unwrap(), b"moved");

        fs::write(root.join("again.txt"), b"new").unwrap();
        let error = rename_by_claim(&root.join("again.txt"), &root.join("to.txt")).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(Errno::EXIST.raw_os_error()));
        assert_eq!(fs::read(root.join("to.txt")).unwrap(), b"moved");
        assert_eq!(fs::read(root.join("again.txt")).unwrap(), b"new");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn claim_fallback_moves_a_symlink_as_a_link_and_respects_dangling_names() {
        let root = temp_dir("claim-link");
        fs::write(root.join("target.txt"), b"data").unwrap();
        std::os::unix::fs::symlink("target.txt", root.join("link")).unwrap();
        rename_by_claim(&root.join("link"), &root.join("moved")).unwrap();
        assert!(fs::symlink_metadata(root.join("link")).is_err());
        assert_eq!(
            fs::read_link(root.join("moved")).unwrap(),
            Path::new("target.txt")
        );
        assert_eq!(fs::read(root.join("target.txt")).unwrap(), b"data");

        // A dangling symlink occupies its name, so it is not replaced.
        std::os::unix::fs::symlink("missing", root.join("dangling")).unwrap();
        std::os::unix::fs::symlink("target.txt", root.join("new-link")).unwrap();
        let error = rename_by_claim(&root.join("new-link"), &root.join("dangling")).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(Errno::EXIST.raw_os_error()));
        assert_eq!(
            fs::read_link(root.join("dangling")).unwrap(),
            Path::new("missing")
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn claim_fallback_moves_a_folder_and_never_replaces_an_empty_one() {
        let root = temp_dir("claim-dir");
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/a.txt"), b"a").unwrap();
        rename_by_claim(&root.join("src"), &root.join("dst")).unwrap();
        assert!(fs::symlink_metadata(root.join("src")).is_err());
        assert_eq!(fs::read(root.join("dst/a.txt")).unwrap(), b"a");

        // An existing empty folder is a taken name: the source must not be renamed over it.
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/b.txt"), b"b").unwrap();
        fs::create_dir(root.join("taken")).unwrap();
        let error = rename_by_claim(&root.join("src"), &root.join("taken")).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(Errno::EXIST.raw_os_error()));
        assert_eq!(fs::read(root.join("src/b.txt")).unwrap(), b"b");
        assert_eq!(fs::read_dir(root.join("taken")).unwrap().count(), 0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn claim_fallback_removes_its_new_name_when_the_source_cannot_be_unlinked() {
        if running_as_root() {
            return;
        }
        let root = temp_dir("claim-rollback");
        fs::create_dir(root.join("locked")).unwrap();
        fs::create_dir(root.join("dst")).unwrap();
        fs::write(root.join("locked/a.txt"), b"keep").unwrap();
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o555)).unwrap();

        // The link is made, the unlink of the source is refused, and the link is taken back.
        let result = rename_by_claim(&root.join("locked/a.txt"), &root.join("dst/a.txt"));
        unlock(&root.join("locked"));
        assert!(result.is_err());
        assert_eq!(fs::read(root.join("locked/a.txt")).unwrap(), b"keep");
        assert!(fs::symlink_metadata(root.join("dst/a.txt")).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn move_copy_refuses_a_symlink_and_a_fifo_without_creating_anything() {
        let root = temp_dir("open-nofollow");
        let target = root.join("target.txt");
        fs::write(&target, b"secret").unwrap();
        std::os::unix::fs::symlink(&target, root.join("link")).unwrap();
        let dest = root.join("copy.txt");
        assert!(copy_regular_file(&root.join("link"), &dest, true).is_err());
        assert!(fs::symlink_metadata(&dest).is_err());

        let fifo = root.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        // Run off-thread with a timeout: a blocking open would hang the test instead of failing it.
        let (sent, received) = std::sync::mpsc::channel();
        let (from, to) = (fifo.clone(), root.join("fifo-copy.txt"));
        std::thread::spawn(move || {
            let _ = sent.send(copy_regular_file(&from, &to, true));
        });
        let outcome = received
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("copy_regular_file returned without blocking");
        assert_eq!(
            outcome.unwrap_err(),
            format!("{}: special file not copied", fifo.display())
        );
        assert!(fs::symlink_metadata(root.join("fifo-copy.txt")).is_err());

        // A plain copy goes through the same open: a FIFO swapped in after the type check must not block it.
        let (sent, received) = std::sync::mpsc::channel();
        let (from, to) = (fifo.clone(), root.join("plain-fifo-copy.txt"));
        std::thread::spawn(move || {
            let _ = sent.send(copy_regular_file(&from, &to, false));
        });
        let outcome = received
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("plain copy_regular_file returned without blocking");
        assert_eq!(
            outcome.unwrap_err(),
            format!("{}: special file not copied", fifo.display())
        );
        assert!(fs::symlink_metadata(root.join("plain-fifo-copy.txt")).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn discard_empties_a_read_only_scratch_tree_without_following_links() {
        let root = temp_dir("discard");
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"keep").unwrap();

        // A copied read-only tree: two read-only folders, and a symlink out to `outside`.
        let scratch = root.join("scratch");
        fs::create_dir_all(scratch.join("ro/deeper")).unwrap();
        fs::write(scratch.join("ro/deeper/a.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, scratch.join("ro/to-outside")).unwrap();
        fs::set_permissions(scratch.join("ro/deeper"), fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(scratch.join("ro"), fs::Permissions::from_mode(0o555)).unwrap();

        discard(&scratch);
        unlock(&scratch.join("ro/deeper"));
        unlock(&scratch.join("ro"));
        assert!(fs::symlink_metadata(&scratch).is_err());
        assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
        fs::remove_dir_all(&root).unwrap();
    }
}
