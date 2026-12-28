use super::*;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;

use flamewm_desktop_core::paste::{
    keep_owner_and_xattrs, open_regular_source, remove_scratch_tree, rename_no_replace,
};

/// Renames `from` to `to`. Without `replace` the rename never replaces an existing entry, and a filesystem
/// that rejects `NOREPLACE` gets the shared check-then-rename fallback.
pub(crate) fn rename_into(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    if !replace {
        return rename_no_replace(from, to);
    }
    renameat_with(CWD, from, CWD, to, RenameFlags::empty())
        .map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))
}

/// Test seam: makes every flush of a copied file or folder fail, so the error path that reports a write the
/// disk refused can be exercised.
#[cfg(test)]
thread_local! {
    pub(super) static SYNC_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn sync_fails() -> bool {
    SYNC_FAILS.with(std::cell::Cell::get)
}
#[cfg(not(test))]
fn sync_fails() -> bool {
    false
}

/// Flushes a copied file to disk. This is where a write the disk refused surfaces, so the error is returned,
/// never dropped. A move deletes its source after this, and a plain copy must not report success for data that
/// never reached the disk.
fn sync_file(file: &fs::File) -> io::Result<()> {
    if sync_fails() {
        return Err(io::Error::other("injected flush failure"));
    }
    file.sync_all()
}

/// Flushes a copied folder. Some filesystems refuse to flush a directory; that is not a failed write.
fn sync_dir(dir: &fs::File) -> io::Result<()> {
    match sync_file(dir) {
        Err(error)
            if error.raw_os_error().is_some_and(|code| {
                code == Errno::INVAL.raw_os_error() || code == Errno::NOTSUP.raw_os_error()
            }) =>
        {
            Ok(())
        }
        other => other,
    }
}

/// Removes a staging entry this process created. A copy can leave folders that were already finished with a
/// read-only mode, and `remove_dir_all` cannot empty those, so the shared scratch removal makes each folder
/// owner-writable first. Symlinks are unlinked, never followed.
pub(super) fn discard_staging(path: &Path) -> io::Result<()> {
    if removal_fails() {
        return Err(io::Error::other("injected removal failure"));
    }
    remove_scratch_tree(path)
}

/// Copy chunk for the block device behind `dev`, resolved once per device from sysfs. A rotating
/// disk gains from larger sequential reads and writes; flash is saturated well below 1 MiB; an
/// unknown or virtual device keeps the smaller buffer so it never over-reads a short source.
pub(super) fn chunk_for_device(dev: u64) -> usize {
    static CACHE: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock()
        && let Some(&size) = map.get(&dev)
    {
        return size;
    }
    let size = match rotational(dev) {
        Some(true) => CHUNK_ROTATIONAL,
        Some(false) => CHUNK_SOLID,
        None => CHUNK_UNKNOWN,
    };
    if let Ok(mut map) = cache.lock() {
        map.insert(dev, size);
    }
    size
}

/// `Some` when sysfs reports the device's rotational flag. A partition has no queue of its own,
/// so the search walks up from the resolved block device to the disk that owns it.
fn rotational(dev: u64) -> Option<bool> {
    let link = format!(
        "/sys/dev/block/{}:{}",
        rustix::fs::major(dev),
        rustix::fs::minor(dev)
    );
    let resolved = fs::canonicalize(link).ok()?;
    let mut dir = Some(resolved.as_path());
    while let Some(current) = dir {
        if let Ok(text) = fs::read_to_string(current.join("queue/rotational")) {
            return Some(text.trim() == "1");
        }
        dir = current.parent();
    }
    None
}

/// Chunk for a copy from `from` into directory `to`: the larger of the two devices' sizes, so a
/// spinning destination still gets large writes and a spinning source gets large reads. Falls back
/// to a fixed 256 KiB when neither device can be identified.
pub(crate) fn copy_chunk(from: &Path, to: &Path) -> usize {
    let source = fs::symlink_metadata(from)
        .ok()
        .map(|m| chunk_for_device(m.dev()));
    let target = to
        .parent()
        .and_then(|parent| fs::symlink_metadata(parent).ok())
        .map(|m| chunk_for_device(m.dev()));
    source
        .iter()
        .chain(target.iter())
        .copied()
        .max()
        .unwrap_or(CHUNK_FALLBACK)
}

/// What a copy must keep. A plain copy keeps content, mode and mtime. A cross-device move deletes its
/// source afterwards, so its copy also keeps extended attributes and the owner, and every write is
/// synced before the source goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CopyKind {
    Plain,
    MoveSource,
}

/// Copies into a fresh staging entry. Symlinks are recreated, never followed.
/// Permissions are preserved; hardlinks become independent copies. The returned
/// totals describe exactly what was written, so a cross-device move can verify
/// the copy without walking the destination a second time.
pub(super) fn copy_tree(
    from: &Path,
    to: &Path,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
    kind: CopyKind,
) -> io::Result<Totals> {
    // One transfer buffer per top-level copy: a fresh zeroed `Vec` per file was the largest
    // allocation cost when copying trees of many small files. It is filled on first use, so a
    // directory-only copy allocates nothing. The size follows the block devices involved.
    let mut walk = CopyWalk {
        buffer: Vec::new(),
        chunk: copy_chunk(from, to),
        totals: Totals::default(),
        kind,
    };
    copy_tree_with(from, to, cancel, sink, &mut walk, 0)?;
    Ok(walk.totals)
}

/// State shared by every level of one `copy_tree` walk.
struct CopyWalk {
    buffer: Vec<u8>,
    chunk: usize,
    totals: Totals,
    kind: CopyKind,
}

fn copy_tree_with(
    from: &Path,
    to: &Path,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
    walk: &mut CopyWalk,
    depth: usize,
) -> io::Result<()> {
    // Same bound the counting pass applies: recursion depth stays bounded, so a hostile tree
    // cannot overflow the worker stack.
    if depth > MAX_COUNT_DEPTH {
        return Err(io::Error::other("tree too large or too deep to transfer"));
    }
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let meta = fs::symlink_metadata(from)?;
    walk.totals.items += 1;
    let keep = walk.kind == CopyKind::MoveSource;
    if meta.file_type().is_symlink() {
        symlink(fs::read_link(from)?, to)?;
        return if keep {
            keep_owner_and_xattrs(from, to, &meta)
        } else {
            Ok(())
        };
    }
    if meta.is_dir() {
        fs::create_dir(to)?;
        // Reuse one path buffer per side instead of `join`ing two fresh `PathBuf`s per child.
        let mut from_child = from.to_path_buf();
        let mut to_child = to.to_path_buf();
        for child in fs::read_dir(from)? {
            let child = child?;
            from_child.push(child.file_name());
            to_child.push(child.file_name());
            copy_tree_with(&from_child, &to_child, cancel, sink, walk, depth + 1)?;
            from_child.pop();
            to_child.pop();
        }
        // Children are written, so the directory mtime is final: restore the source one (best effort).
        // Every folder is flushed last, once its owner, attributes and mode are set, so the flush covers them.
        // The handle is opened while the mode still allows reading it.
        let dir = File::open(to)?;
        let _ = meta
            .modified()
            .and_then(|modified| dir.set_modified(modified));
        if keep {
            keep_owner_and_xattrs(from, to, &meta)?;
        }
        fs::set_permissions(to, meta.permissions())?;
        return sync_dir(&dir);
    }
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "not a regular file",
        ));
    }
    if walk.buffer.len() != walk.chunk {
        walk.buffer.resize(walk.chunk, 0);
    }
    // Opened without blocking or following links: a FIFO or symlink swapped in after the type check is refused.
    let mut input = open_regular_source(from)?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    let mut written = 0_u64;
    loop {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        // Like `io::copy`: a signal-interrupted read is retried rather than failing the copy.
        let len = match input.read(&mut walk.buffer[..]) {
            Ok(len) => len,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if len == 0 {
            break;
        }
        // A full disk refuses the write that does not fit: the copy fails and its staging entry is removed.
        if let Some(error) = disk_full(written + len as u64) {
            return Err(error);
        }
        output.write_all(&walk.buffer[..len])?;
        sink.bytes(len as u64);
        written += len as u64;
    }
    // Best effort: a copy keeps the source modification time like `cp -p` (sorting, backups, builds).
    if let Ok(modified) = meta.modified() {
        let _ = output.set_modified(modified);
    }
    if keep {
        keep_owner_and_xattrs(from, to, &meta)?;
    }
    // Through the open handle, not the path: the path could be swapped for a symlink after the create.
    output.set_permissions(meta.permissions())?;
    // Flushed for every copy, after owner, attributes and mode are set, so the flush covers them.
    sync_file(&output)?;
    walk.totals.bytes += written;
    Ok(())
}

/// Atomically publish a staging entry. `replace=false` uses renameat2(NOREPLACE)
/// so a path created after the existence check is never overwritten.
pub(super) fn publish(staging: &Path, to: &Path, replace: bool) -> io::Result<()> {
    rename_into(staging, to, replace)
}

/// Copy `from` to `to` through a unique same-directory staging entry.
/// Staging is removed on every failure or cancellation.
pub fn copy_publish(
    from: &Path,
    to: &Path,
    replace: bool,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
) -> io::Result<()> {
    copy_publish_counting(from, to, replace, cancel, sink).map(|_| ())
}

/// Refuses a directory copy or move whose destination lies inside the source, by path or through a
/// symlink alias: the walk would otherwise keep copying its own staging output.
pub(super) fn reject_into_self(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(from).is_ok_and(|m| m.is_dir()) {
        if to.starts_with(from) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot copy a directory into itself",
            ));
        }
        // Reject symlink aliases of descendants before creating output.
        if let (Ok(source), Some(parent)) = (fs::canonicalize(from), to.parent())
            && fs::canonicalize(parent).is_ok_and(|dp| dp.starts_with(&source))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot copy a directory into itself through a symlink",
            ));
        }
    }
    Ok(())
}

/// `copy_publish` that also returns what was written, for verification without a re-walk.
fn copy_publish_counting(
    from: &Path,
    to: &Path,
    replace: bool,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
) -> io::Result<Totals> {
    reject_into_self(from, to)?;
    let staging = staging_path(to);
    register_staging(&staging);
    let result = copy_tree(from, &staging, cancel, sink, CopyKind::Plain)
        .and_then(|totals| publish(&staging, to, replace).map(|()| totals));
    // Removed before it is forgotten: `await_staging_idle` must not report idle while a partial copy remains.
    if result.is_err() {
        let _ = discard_staging(&staging);
    }
    forget_staging(&staging);
    result
}
