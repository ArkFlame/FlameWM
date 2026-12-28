use super::*;
use std::io;
use std::path::{Path, PathBuf};

use rustix::io::Errno;

use flamewm_desktop_core::paste::{check_removable, check_writable_directory, sync_parent, tree_snapshot};

/// An item that reached its destination. `warning` is set when a cleanup after the publish failed, and
/// names the source-side path that was left behind; the item still counts as moved.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub warning: Option<String>,
}

// Test seams, per thread: `FORCE_CROSS_DEVICE` takes the copy-then-remove path on one filesystem,
// `FAIL_REMOVE` makes every entry removal fail, `DISK_FULL_AFTER` makes a copy fail with ENOSPC once it
// would hold more bytes than the limit. Absent from release builds.
#[cfg(test)]
thread_local! {
    pub(super) static FORCE_CROSS_DEVICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static FAIL_REMOVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static DISK_FULL_AFTER: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn forced_cross_device() -> bool { FORCE_CROSS_DEVICE.with(std::cell::Cell::get) }
#[cfg(not(test))]
fn forced_cross_device() -> bool { false }

#[cfg(test)]
pub(super) fn removal_fails() -> bool { FAIL_REMOVE.with(std::cell::Cell::get) }
#[cfg(not(test))]
pub(super) fn removal_fails() -> bool { false }

/// The ENOSPC a copy gets when the bytes it has written would exceed the disk's room.
#[cfg(test)]
pub(super) fn disk_full(written_after: u64) -> Option<io::Error> {
    DISK_FULL_AFTER
        .with(std::cell::Cell::get)
        .filter(|limit| written_after > *limit)
        .map(|_| io::Error::from(Errno::NOSPC))
}
#[cfg(not(test))]
pub(super) fn disk_full(_written_after: u64) -> Option<io::Error> { None }

/// Same-filesystem rename is atomic. Cross-device moves copy, verify the copy
/// against the source manifest, publish it, and only then delete the source. An `Err` means the item is
/// still at `from` and no copy was kept. An `Ok` means a copy is at `to`; when `Moved::warning` is set, the
/// source may still be at `from` (the warning names where it is).
pub fn move_publish(from: &Path, to: &Path, replace: bool, cancel: &CancellationToken,
    sink: &mut impl TransferSink) -> io::Result<Moved> {
    // Canonical self-placement guard before any path, including the same-device rename: the kernel
    // refuses a rename into its own subtree too, but only as a bare EINVAL.
    reject_into_self(from, to)?;
    if forced_cross_device() {
        return cross_device_move(from, to, replace, cancel, sink);
    }
    match rename_into(from, to, replace) {
        Ok(()) => Ok(Moved::default()),
        Err(error) if error.raw_os_error() == Some(Errno::XDEV.raw_os_error()) => {
            cross_device_move(from, to, replace, cancel, sink)
        }
        Err(error) => Err(error),
    }
}

/// Cross-device move, reached through `move_publish` (which runs the self-placement guard first).
/// Refused before any copy when the source could not be unlinked afterwards.
/// Otherwise: copy under a staging name and verify it against the source, publish the copy, flush its
/// entry, set the source aside under a hidden name, flush that, re-check it and delete it. The source is
/// hidden only once a durable copy exists at `to`. A failure before the publish removes the copy and leaves
/// the source where it was. Once the copy is published, every later failure is a warning, and the source is
/// put back under its own name whenever it is no longer safe to delete.
pub(crate) fn cross_device_move(from: &Path, to: &Path, replace: bool, cancel: &CancellationToken,
    sink: &mut impl TransferSink) -> io::Result<Moved> {
    let refused = |message: String| io::Error::new(io::ErrorKind::PermissionDenied, message);
    if let Some(parent) = to.parent() {
        check_writable_directory(parent).map_err(refused)?;
    }
    check_removable(from).map_err(refused)?;
    let staging = staging_path(to);
    register_staging(&staging);
    let published = copy_and_verify(from, &staging, cancel, sink)
        .and_then(|before| publish(&staging, to, replace).map(|()| before));
    // A failed copy is removed before it is forgotten, so the window close never sees idle over a partial copy.
    if published.is_err() {
        let _ = discard_staging(&staging);
    }
    forget_staging(&staging);
    let before = published?;
    // The copy is at `to` from here on, so these are warnings: returning `Err` would hide the move from
    // the journal and the cut clipboard while the destination already holds it. The source is untouched
    // until the next step succeeds, so a failed flush leaves it visible under its own name.
    if let Err(error) = sync_parent(to) {
        return Ok(Moved { warning: Some(format!(
            "copied to {}, but it could not be flushed to disk ({error}); the original is still at {}",
            to.display(), from.display())) });
    }
    let parked = park_path(from);
    if let Err(error) = rename_into(from, &parked, false) {
        return Ok(Moved { warning: Some(format!(
            "copied to {}, but the original could not be set aside ({error}); it is still at {}",
            to.display(), from.display())) });
    }
    // The original is hidden now. Its park must reach the disk before the original is deleted, and it must
    // still match the tree that was verified: a process that held the source open can still have written to
    // it after the verification. The re-check ignores cancel, since a cancel must not strand a duplicate.
    let durable = sync_parent(from);
    let unchanged = parked_unchanged(tree_fingerprint(&parked, &CancellationToken::new()), before);
    match durable {
        Err(error) => Ok(Moved { warning: Some(restore_original(
            from, &parked, to, &format!("could not be flushed to disk ({error})"))) }),
        Ok(()) if !unchanged => Ok(Moved { warning: Some(restore_original(
            from, &parked, to, "changed or could not be re-checked after the copy")) }),
        Ok(()) => {
            let warning = purge_parked(&parked).err().map(|(kept, error)| format!(
                "moved to {}, but the original could not be removed; it is kept at {}: {error}",
                to.display(), kept.display()));
            Ok(Moved { warning })
        }
    }
}

/// Deletes a set-aside original that the copy at its destination was verified against. It is renamed to its
/// purge name before anything is deleted, so a crash part-way through leaves a purge that the next sweep finishes,
/// and never a partial tree that a sweep would restore as if it were whole. On failure, returns the path that still
/// holds what was not deleted.
fn purge_parked(parked: &Path) -> Result<(), (PathBuf, io::Error)> {
    let purge = purge_path(parked);
    if let Err(error) = rename_into(parked, &purge, false) {
        return Err((parked.to_path_buf(), error));
    }
    discard_staging(&purge).map_err(|error| (purge, error))
}

/// Puts a set-aside original back under its own name after a later step failed, so it is not left hidden.
/// When that restore fails too, the warning names the hidden path where the original is kept.
fn restore_original(from: &Path, parked: &Path, to: &Path, reason: &str) -> String {
    match rename_into(parked, from, false) {
        Ok(()) => format!("copied to {}, but the original {reason}; it is back at {}",
            to.display(), from.display()),
        Err(error) => format!("copied to {}, but the original {reason}; it is kept at {}: {error}",
            to.display(), parked.display()),
    }
}

/// Whether the parked original still matches `before`. A re-walk that did not finish (cancelled, or an
/// unreadable entry) proves nothing, so it counts as a change and the original is kept.
pub(super) fn parked_unchanged(after: io::Result<u64>, before: u64) -> bool {
    matches!(after, Ok(now) if now == before)
}

/// Order-independent fingerprint of every entry under `root` (path, size, mtime, inode, ctime, without following
/// symlinks). Two walks differ when any file was rewritten, added, removed or touched in between,
/// including nested ones that leave the root's own mtime alone. Unreadable entries are an error.
fn tree_fingerprint(root: &Path, cancel: &CancellationToken) -> io::Result<u64> {
    tree_snapshot(root, MAX_COUNT_ITEMS, &|| cancel.is_cancelled()).map(|totals| totals.fingerprint)
}

/// Copies `from` into `staging` and checks the copy's counts against a fresh walk of the source. The
/// source tree's fingerprint must also be unchanged, so a file rewritten, added or removed anywhere
/// in it while the copy ran refuses the move (the source is kept). Still not content identity: a
/// rewrite that also resets ctime (clock change) is not caught. Returns the verified fingerprint so
/// the caller can check the source again after parking it.
fn copy_and_verify(from: &Path, staging: &Path, cancel: &CancellationToken,
    sink: &mut impl TransferSink) -> io::Result<u64> {
    let before = tree_fingerprint(from, cancel)?;
    let copied = copy_tree(from, staging, cancel, sink, CopyKind::MoveSource)?;
    let want = count_tree(from, cancel)?;
    if want.errors != 0 || want != copied || tree_fingerprint(from, cancel)? != before {
        return Err(io::Error::other("copy verification failed; source kept"));
    }
    Ok(before)
}
