//! Extraction with path-safety, selection and progress.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::error::{ArchiveError, Result};
use crate::format::Format;
use crate::progress::{CancelToken, Progress, Reporter, Summary, copy_tracked};
use crate::safe_path;
use crate::visit::{Entry, Kind, Listing, under_any, visit, visit_with_password};

/// Most entries one archive may list before extraction refuses it.
const MAX_ENTRIES: usize = 1_000_000;
/// Free space kept untouched on the destination filesystem while an archive expands.
const SPACE_RESERVE: u64 = 64 * 1024 * 1024;
/// Names tried for a temporary file beside one target before giving up.
const TEMP_ATTEMPTS: u32 = 64;

/// Extracts `archive` into `dest`. Encrypted zip entries need `extract_with_password`.
///
/// An empty `selection` extracts everything. A selected directory includes its contents.
/// Every listed entry name is validated before the first write. If the archive stays unchanged,
/// one unsafe name aborts with nothing written. Symlink, hard link and special entries are skipped.
/// Filesystem checks are not atomic with writes; do not extract into a tree that another process
/// can modify concurrently. Archive validation is also not atomic with a changing archive.
pub fn extract(
    archive: &Path,
    dest: &Path,
    selection: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    extract_planned(archive, dest, selection, None, None, cancel, sink)
}

/// Extracts `archive` using an already validated [`Listing`] for the planning pass.
///
/// When the archive still has the identity the listing was read from, the pre-scan is skipped:
/// the archive is read once for the listing and once for the data writes, instead of three
/// times. A changed archive falls back to the normal pre-scan, so extraction results are the
/// same. 7z is the documented exception: its tool re-lists internally, so `listing` is only
/// used to choose the destination by the caller.
pub fn extract_listed(
    archive: &Path,
    dest: &Path,
    selection: &[PathBuf],
    listing: &Listing,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    extract_planned(archive, dest, selection, None, Some(listing), cancel, sink)
}

/// Extracts `archive` like `extract`, unlocking encrypted zip entries with `password`.
///
/// A selected encrypted entry without a password fails before any write. An archive with more
/// than `MAX_ENTRIES` entries, or one whose expansion does not fit the destination's free space,
/// fails with an error instead of filling the disk.
pub fn extract_with_password(
    archive: &Path,
    dest: &Path,
    selection: &[PathBuf],
    password: Option<&str>,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    extract_planned(archive, dest, selection, password, None, cancel, sink)
}

fn extract_planned(
    archive: &Path,
    dest: &Path,
    selection: &[PathBuf],
    password: Option<&str>,
    listing: Option<&Listing>,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    if Format::detect(archive)? == Format::SevenZ {
        if password.is_some() {
            return Err(ArchiveError::Unsupported(
                "passwords apply to zip only".to_owned(),
            ));
        }
        // `sevenz::extract_with` repeats this path's destination guard before any
        // write (`reject_symlinks(dest, "")` then `create_dir_all(dest)`, with its
        // own created-destination cleanup), so dispatching here skips neither check.
        return crate::sevenz::extract(archive, dest, selection, cancel, sink);
    }
    // Selected roots are compared against sanitised entry names, so they are sanitised the same
    // way: `./docs` and `docs` both match an entry stored as `./docs/a.txt`. A non-empty selection
    // that sanitises away entirely selects nothing, never everything.
    let roots = selection
        .iter()
        .map(|root| safe_path::sanitize(root))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let nothing_selected = roots.is_empty() && !selection.is_empty();

    // The identity is rechecked immediately before the entries are reused. This is not atomic
    // with the write pass, exactly like the existing pre-scan is not atomic with it: the write
    // pass still sanitises every name and budgets every byte as it goes.
    let (entries_total, bytes_total) = match listing.filter(|listing| listing.matches(archive)) {
        Some(listing) => {
            plan_listing(&listing.entries, &roots, nothing_selected, password, cancel)?
        }
        None => prescan(archive, &roots, nothing_selected, password, cancel)?,
    };

    // Only a destination this call creates is removed again when the job does not finish, so a
    // cancel never deletes a directory the user already had. Removal refuses a non-empty
    // directory (see `remove_created_dest`), so partial output can be left behind. Ancestors
    // that `create_dir_all` makes above `dest` stay: they are part of the caller-chosen target
    // path, and removing directories beyond `dest` could delete a path another process has
    // just created for its own use.
    let created = !dest.exists();
    let mut state = WriteState {
        ready_parent: None,
        space: SpaceBudget::unlimited(),
    };
    if !nothing_selected {
        safe_path::reject_symlinks(dest, Path::new(""))?;
        fs::create_dir_all(dest)?;
        state.space = SpaceBudget::new(available_bytes(dest)?);
    }
    let mut rep = Reporter::new(bytes_total, entries_total, cancel, sink);
    let mut summary = Summary::default();
    let outcome = visit_with_password(archive, password, |entry: Entry, data: &mut dyn Read| {
        rep.check()?;
        let Some(rel) = safe_path::sanitize(&entry.path)? else {
            return Ok(());
        };
        if !is_selected(&rel, &roots, nothing_selected) {
            return Ok(());
        }
        extract_one(dest, &rel, &entry, data, &mut rep, &mut summary, &mut state)?;
        rep.finish_entry();
        Ok(())
    });
    match outcome {
        Ok(()) => Ok(summary),
        Err(err) => {
            remove_created_dest(dest, created);
            Err(err)
        }
    }
}

/// Removes a destination only when this call created it and it is now empty.
/// `created` is snapshotted before `create_dir_all`, but a concurrent creator
/// can populate the destination in between (its `create_dir_all` still
/// succeeds), so `remove_dir_all` could delete foreign files. `remove_dir`
/// refuses a non-empty directory, leaving any partial output in place instead
/// of deleting files this call cannot prove are its own.
fn remove_created_dest(dest: &Path, created: bool) {
    if created {
        let _ = fs::remove_dir(dest);
    }
}

fn is_selected(rel: &Path, roots: &[PathBuf], nothing_selected: bool) -> bool {
    if nothing_selected {
        false
    } else {
        roots.is_empty() || under_any(rel, roots)
    }
}

/// Streams entries and discards their data: only the totals are kept, so a million-entry archive
/// costs O(1) memory here instead of a full `Vec<Entry>`. Every name is still validated (and an
/// encrypted selection still rejected) before any write.
fn prescan(
    archive: &Path,
    roots: &[PathBuf],
    nothing_selected: bool,
    password: Option<&str>,
    cancel: &CancelToken,
) -> Result<(usize, u64)> {
    let mut entries_total = 0usize;
    let mut bytes_total = 0u64;
    let mut listed = 0usize;
    visit(archive, |entry, _data| {
        if cancel.is_cancelled() {
            return Err(ArchiveError::Cancelled);
        }
        listed += 1;
        if listed > MAX_ENTRIES {
            return Err(ArchiveError::Unsupported(format!(
                "archive has more than {MAX_ENTRIES} entries"
            )));
        }
        let Some(rel) = safe_path::sanitize(&entry.path)? else {
            return Ok(());
        };
        if is_selected(&rel, roots, nothing_selected) {
            if entry.encrypted && password.is_none() {
                return Err(ArchiveError::PasswordRequired);
            }
            entries_total += 1;
            if entry.kind == Kind::File {
                bytes_total += entry.size;
            }
        }
        Ok(())
    })?;
    Ok((entries_total, bytes_total))
}

/// Same validation and totals as `prescan`, computed from a retained listing instead of a second
/// archive read. The listing is bounded by `visit::MAX_LISTED_ENTRIES`, which equals `MAX_ENTRIES`.
fn plan_listing(
    entries: &[Entry],
    roots: &[PathBuf],
    nothing_selected: bool,
    password: Option<&str>,
    cancel: &CancelToken,
) -> Result<(usize, u64)> {
    if entries.len() > MAX_ENTRIES {
        return Err(ArchiveError::Unsupported(format!(
            "archive has more than {MAX_ENTRIES} entries"
        )));
    }
    let mut entries_total = 0usize;
    let mut bytes_total = 0u64;
    for entry in entries {
        if cancel.is_cancelled() {
            return Err(ArchiveError::Cancelled);
        }
        let Some(rel) = safe_path::sanitize(&entry.path)? else {
            continue;
        };
        if is_selected(&rel, roots, nothing_selected) {
            if entry.encrypted && password.is_none() {
                return Err(ArchiveError::PasswordRequired);
            }
            entries_total += 1;
            if entry.kind == Kind::File {
                bytes_total += entry.size;
            }
        }
    }
    Ok((entries_total, bytes_total))
}

/// Per-extraction write state: the last parent prepared, and the free-space budget.
struct WriteState {
    /// Last relative parent directory whose safety was checked and that exists. Archives stream
    /// entries of one directory together, so this removes a per-entry symlink walk and
    /// `create_dir_all` for all but the first file of every directory.
    ready_parent: Option<PathBuf>,
    space: SpaceBudget,
}

/// Bytes the destination can still take. `available` is the free space when extraction started;
/// `written` counts every byte this extraction has written so far.
#[derive(Clone, Copy, Debug)]
struct SpaceBudget {
    available: u64,
    written: u64,
}

impl SpaceBudget {
    fn new(available: u64) -> Self {
        Self {
            available,
            written: 0,
        }
    }

    fn unlimited() -> Self {
        Self::new(u64::MAX)
    }

    fn headroom(&self) -> u64 {
        headroom(self.written, self.available, SPACE_RESERVE)
    }
}

/// Bytes that may still be written: free space minus the reserve minus what is already written.
/// Saturates at zero, so a full or nearly full disk never underflows.
fn headroom(written: u64, available: u64, reserve: u64) -> u64 {
    available.saturating_sub(reserve).saturating_sub(written)
}

fn available_bytes(dest: &Path) -> io::Result<u64> {
    let stat = rustix::fs::statvfs(dest)?;
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

fn no_space() -> io::Error {
    io::Error::new(
        io::ErrorKind::StorageFull,
        "archive needs more space than the destination has free",
    )
}

/// Writes through the free-space budget, so an expanding entry stops at the limit mid-copy.
struct BudgetWriter<'a> {
    inner: &'a mut File,
    space: &'a mut SpaceBudget,
}

impl Write for BudgetWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self.space.headroom();
        if room == 0 && !buf.is_empty() {
            return Err(no_space());
        }
        let take = buf.len().min(usize::try_from(room).unwrap_or(usize::MAX));
        let n = self.inner.write(&buf[..take])?;
        self.space.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn extract_one(
    dest: &Path,
    rel: &Path,
    entry: &Entry,
    data: &mut dyn Read,
    rep: &mut Reporter<'_>,
    summary: &mut Summary,
    state: &mut WriteState,
) -> Result<()> {
    match entry.kind {
        Kind::Dir => {
            safe_path::reject_symlinks(dest, rel)?;
            fs::create_dir_all(dest.join(rel))?;
            // Entries that follow usually live in this freshly checked directory.
            state.ready_parent = Some(rel.to_path_buf());
            summary.dirs += 1;
        }
        Kind::File => {
            summary.bytes += write_file(dest, rel, data, entry.size, entry.mode, rep, state)?;
            summary.files += 1;
        }
        Kind::Symlink | Kind::Other => summary.skipped += 1,
    }
    Ok(())
}

/// Makes sure `rel`'s parent exists under `dest` and holds no symlink, skipping the check when
/// this very parent was already prepared for the previous entry.
fn prepare_parent(dest: &Path, rel: &Path, ready_parent: &mut Option<PathBuf>) -> Result<()> {
    let parent = rel.parent().unwrap_or_else(|| Path::new(""));
    if ready_parent.as_deref() == Some(parent) {
        return Ok(());
    }
    // Checks `dest` and every existing component of the relative parent; the entry's own name is
    // checked below by `symlink_metadata`.
    safe_path::reject_symlinks(dest, parent)?;
    fs::create_dir_all(dest.join(parent))?;
    *ready_parent = Some(parent.to_path_buf());
    Ok(())
}

/// Creates a brand-new temporary file beside `target` (`.<name>.flamepart`). `create_new` never
/// opens an existing name, so a stale or planted temporary is never written through.
fn create_temp(target: &Path) -> io::Result<(PathBuf, File)> {
    let name = target
        .file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
    for attempt in 0..TEMP_ATTEMPTS {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!(".{attempt}")
        };
        let temp = target.with_file_name(format!(".{name}{suffix}.flamepart"));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free temporary name beside the target",
    ))
}

/// Removes the `.flamepart` temp on drop while armed, so a panic unwinding
/// through the copy (e.g. the caller's progress sink) cannot orphan it beside
/// the target; disarmed after the successful rename onto the target.
struct TempGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn write_file(
    dest: &Path,
    rel: &Path,
    data: &mut dyn Read,
    declared: u64,
    mode: Option<u32>,
    rep: &mut Reporter<'_>,
    state: &mut WriteState,
) -> Result<u64> {
    prepare_parent(dest, rel, &mut state.ready_parent)?;
    let target = dest.join(rel);
    // Do not replace a shared inode or open a device, FIFO, or other special node.
    // This check does not protect against concurrent replacement or hard-link creation.
    match fs::symlink_metadata(&target) {
        Ok(meta) if !meta.is_file() || meta.nlink() > 1 => {
            return Err(crate::error::ArchiveError::UnsafePath(rel.to_path_buf()));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    // Refuse up front when the declared size cannot fit; `BudgetWriter` enforces it mid-copy.
    if declared > state.space.headroom() {
        return Err(ArchiveError::Io(no_space()));
    }
    // The entry is written to a private temporary file and renamed over the target only once it
    // is complete. A cancel or failure therefore leaves an existing file of that name untouched.
    let (temp, mut out) = create_temp(&target)?;
    // Armed before the copy: a panic in `copy_tracked` (e.g. the progress
    // sink) unwinds past the manual removal below, so the guard removes the
    // orphaned temp on drop instead. Disarmed only after the rename, when
    // the temp path no longer belongs to this call.
    let mut temp_guard = TempGuard {
        path: temp.clone(),
        armed: true,
    };
    let copied = {
        let mut sink = BudgetWriter {
            inner: &mut out,
            space: &mut state.space,
        };
        copy_tracked(data, &mut sink, rep)
    };
    let finished = copied.and_then(|n| -> Result<u64> {
        // Permission bits only: setuid/setgid/sticky are never restored from an archive.
        if let Some(bits) = mode {
            out.set_permissions(fs::Permissions::from_mode(bits & 0o777))?;
        }
        fs::rename(&temp, &target)?;
        temp_guard.armed = false;
        Ok(n)
    });
    if finished.is_err() {
        // Only the temporary file goes; the target keeps whatever it held before.
        let _ = fs::remove_file(&temp);
    }
    finished
}

#[cfg(test)]
mod tests {
    use super::headroom;

    #[test]
    fn headroom_keeps_reserve_and_counts_written_bytes() {
        assert_eq!(headroom(0, 1000, 100), 900);
        assert_eq!(headroom(300, 1000, 100), 600);
        assert_eq!(headroom(950, 1000, 100), 0);
        assert_eq!(headroom(0, 50, 100), 0);
        assert_eq!(headroom(0, u64::MAX, 100), u64::MAX - 100);
    }
}
