//! Add and remove entries by rewriting the archive.
//!
//! Tar cannot be edited in place and zip re-indexing would need the same copy, so both edits
//! stream every kept entry into a sibling `.partial` file and rename it over the original only on
//! success. An added name replaces an existing entry of the same top-level name.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};

use crate::create::{Walk, count_inputs, is_own_output};
use crate::error::{ArchiveError, Result};
use crate::format::Format;
use crate::progress::{CancelToken, Progress, Reporter, Summary};
use crate::safe_path::sanitize;
use crate::visit::{Entry, Kind, list, under_any, visit};
use crate::writer::{PartialGuard, Writer, sync_and_rename, unique_partial_path};

/// Removes every entry equal to or under one of `names` (archive-relative paths).
pub fn remove(
    archive: &Path,
    names: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    rewrite(archive, names, &[], Clash::Drop, cancel, sink)
}

/// Adds `inputs` to the archive. An existing entry under an input's top-level name is a clash:
/// with `replace` false the add is refused before any write, and with `replace` true the clashing
/// entries are dropped and counted in [`Summary::replaced`].
pub fn add(
    archive: &Path,
    inputs: &[PathBuf],
    replace: bool,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    let names: Vec<PathBuf> = inputs
        .iter()
        .filter_map(|input| input.file_name().map(PathBuf::from))
        .collect();
    let clash = if replace {
        Clash::Replace
    } else {
        Clash::Refuse
    };
    rewrite(archive, &names, inputs, clash, cancel, sink)
}

/// What an existing entry matching a name in `removed` means for one rewrite.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clash {
    /// `remove`: the named entries are dropped on request, nothing is counted.
    Drop,
    /// `add` without `replace`: a matching entry refuses the whole add.
    Refuse,
    /// `add` with `replace`: a matching entry is dropped and counted.
    Replace,
}

/// The file an edit rewrites. A symlinked archive resolves to its target, because the publish rename
/// would otherwise replace the link itself with a regular file. The partial then sits beside the
/// target, on its filesystem, and a dangling link fails here with nothing touched.
fn edit_target(archive: &Path) -> Result<PathBuf> {
    if fs::symlink_metadata(archive)?.file_type().is_symlink() {
        Ok(fs::canonicalize(archive)?)
    } else {
        Ok(archive.to_path_buf())
    }
}

fn rewrite(
    archive: &Path,
    removed: &[PathBuf],
    inputs: &[PathBuf],
    clash: Clash,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    let target = edit_target(archive)?;
    let archive = target.as_path();
    // The partial's name is fixed up front so both input walks can exclude it. Without that, an
    // added folder that holds the archive would pull the archive and its own partial into the
    // new archive.
    let partial = unique_partial_path(archive);
    let outputs = [archive, partial.as_path()];
    // Added inputs are sized first (as `collect` did) by a streaming metadata-only walk;
    // no `Vec<Source>` is retained. Pass 2 re-walks them in the same order.
    let added = count_inputs(inputs, &outputs)?;
    let format = Format::detect(archive)?;
    // The owner, group and mode the published archive must keep. Read before any write.
    let original = fs::metadata(archive)?;

    // Pass 1: validate every existing name and size the job. Unsafe names abort before any write.
    // Non-7z formats stream through `visit` and keep only the totals, so sizing a rewrite never
    // materialises the whole listing; 7z keeps its bounded `list` (its pass 2 then fails in the
    // writer exactly as before, since 7z edits are unsupported).
    let mut entries_total = added.entries;
    let mut bytes_total = added.bytes;
    let skipped = added.skipped;
    let mut replaced = 0_usize;
    let mut size_entry = |entry: &Entry| -> Result<()> {
        if cancel.is_cancelled() {
            return Err(ArchiveError::Cancelled);
        }
        let Some(rel) = sanitize(&entry.path)? else {
            return Ok(());
        };
        if !is_kept(&rel, removed) {
            match clash {
                Clash::Drop => {}
                Clash::Refuse => return Err(ArchiveError::AlreadyExists(rel)),
                Clash::Replace => replaced += 1,
            }
        }
        // Pass 2 cannot re-emit symlink or special members, so a rewrite that would keep one
        // must refuse here, before any `.partial` exists, instead of silently dropping it.
        if is_kept(&rel, removed) && matches!(entry.kind, Kind::Symlink | Kind::Other) {
            return Err(ArchiveError::Unsupported(
                "archive contains symlink or special entries and cannot be edited".to_owned(),
            ));
        }
        if is_kept(&rel, removed) && matches!(entry.kind, Kind::File | Kind::Dir) {
            entries_total += 1;
            if entry.kind == Kind::File {
                bytes_total = bytes_total.saturating_add(entry.size);
            }
        }
        Ok(())
    };
    if format == Format::SevenZ {
        for entry in list(archive)? {
            size_entry(&entry)?;
        }
    } else {
        visit(archive, |entry, _data| size_entry(&entry))?;
    }

    let mut rep = Reporter::new(bytes_total, entries_total, cancel, sink);
    // Armed before the writer creates `.partial` (mirrors `create_inner`): a
    // panic in `write_rewrite` (e.g. the progress sink) unwinds past the
    // manual removal in the `Err` arm below, so the guard removes the
    // orphaned partial on drop. Disarmed only after the successful rename.
    let mut partial_guard = PartialGuard {
        path: partial.clone(),
        armed: true,
    };
    // Unique per invocation: removal only clears a pid/sequence collision with a leftover
    // from a dead process, never a live peer's partial (mirrors `sevenz`).
    let _ = fs::remove_file(&partial);
    // Created here, so the owner, group and mode are set before any byte is written. The guard
    // above removes the partial if this fails.
    let file = create_partial(&partial, &original)?;
    let mut summary = Summary {
        skipped,
        replaced,
        ..Summary::default()
    };
    match write_rewrite(
        format,
        archive,
        file,
        removed,
        inputs,
        &outputs,
        &mut rep,
        &mut summary,
    ) {
        Ok(()) => {
            // Last cancel point after the trailer: `finish` completed, but a cancel during
            // it is not re-checked inside the writer, and the archive must never publish
            // once cancelled. The partial is complete but unwanted here, so the armed
            // `PartialGuard` removes it on the error return, exactly like the `Err` arm.
            rep.check()?;
            // `write_rewrite` returns only after `Writer::finish` consumed the
            // writer (trailer written, inner file dropped/closed), but no
            // finish path `sync_all`s, so a crash could zero-fill a renamed
            // archive. Sync the closed `.partial` before rename (fatal, with
            // the same `.partial` removal as the `Err` arm below), then sync
            // the parent directory after rename so the rename itself is
            // durable (best-effort). Mirrors `create_inner` in `create.rs`.
            match sync_and_rename(&partial, archive, true, cancel) {
                Ok(()) => {
                    // Sync and rename both succeeded above; the partial path
                    // is now the archive, so the guard must not remove it.
                    partial_guard.armed = false;
                    Ok(summary)
                }
                Err(err) => {
                    let _ = fs::remove_file(&partial);
                    Err(err)
                }
            }
        }
        Err(err) => {
            let _ = fs::remove_file(&partial);
            Err(err)
        }
    }
}

fn is_kept(rel: &Path, removed: &[PathBuf]) -> bool {
    !under_any(rel, removed)
}

/// Creates the `.partial` with the original's owner, group and mode. It is created with no mode
/// bits, so nobody can open it while the owner and group are set; the open handle stays writable.
/// The mode is applied last, so the partial never grants more than the original did. A non-root
/// caller may give a file away only to itself and only to a group it belongs to, so each part the
/// kernel refuses keeps the caller's own value instead.
fn create_partial(partial: &Path, original: &fs::Metadata) -> Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o0)
        .open(partial)?;
    let (uid, gid) = (original.uid(), original.gid());
    let (owner_kept, group_kept) = match fchown(&file, Some(uid), Some(gid)) {
        Ok(()) => (true, true),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let group_kept = match fchown(&file, None, Some(gid)) {
                Ok(()) => true,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => false,
                Err(error) => return Err(error.into()),
            };
            (file.metadata()?.uid() == uid, group_kept)
        }
        Err(error) => return Err(error.into()),
    };
    let mode = kept_mode(original.mode(), owner_kept, group_kept);
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    Ok(file)
}

/// The mode a partial takes: the original's, minus what a lost owner or group would make wrong.
/// Set-id bits go when either is lost, since they would run the file as its new owner. Group bits
/// go when the group is lost, since they would grant access to a group the original never had.
/// When the owner is lost, the caller becomes the owner and gets read on its own partial, so the
/// publish can reopen it to sync. The caller already read the original to edit it, so this grants
/// nothing new.
fn kept_mode(mode: u32, owner_kept: bool, group_kept: bool) -> u32 {
    let mut kept = mode & 0o7777;
    if !(owner_kept && group_kept) {
        kept &= !0o6000;
    }
    if !group_kept {
        kept &= !0o070;
    }
    if !owner_kept {
        kept |= 0o400;
    }
    kept
}

#[allow(clippy::too_many_arguments)]
fn write_rewrite(
    format: Format,
    archive: &Path,
    partial: File,
    removed: &[PathBuf],
    inputs: &[PathBuf],
    outputs: &[&Path],
    rep: &mut Reporter<'_>,
    summary: &mut Summary,
) -> Result<()> {
    let mut writer = Writer::from_file(format, partial, None)?;
    visit(archive, |entry: Entry, data: &mut dyn Read| {
        rep.check()?;
        let Some(rel) = sanitize(&entry.path)? else {
            return Ok(());
        };
        if !is_kept(&rel, removed) {
            return Ok(());
        }
        match entry.kind {
            Kind::Dir => {
                writer.add_dir(&rel, entry.mode.unwrap_or(0o755))?;
                summary.dirs += 1;
                rep.finish_entry();
            }
            Kind::File => {
                let mode = entry.mode.unwrap_or(0o644);
                writer.add_file(&rel, data, entry.size, mode, rep)?;
                summary.files += 1;
                summary.bytes += entry.size;
                rep.finish_entry();
            }
            Kind::Symlink | Kind::Other => summary.skipped += 1,
        }
        Ok(())
    })?;
    // Stream the added inputs one entry at a time (same walk as pass 1), never retaining them.
    for source in Walk::new(inputs)? {
        let source = source?;
        if !source.is_dir && is_own_output(&source.disk, outputs) {
            continue;
        }
        rep.check()?;
        if source.is_dir {
            writer.add_dir(&source.name, source.mode)?;
            summary.dirs += 1;
        } else {
            let mut file = File::open(&source.disk)?;
            writer.add_file(&source.name, &mut file, source.size, source.mode, rep)?;
            summary.files += 1;
            summary.bytes += source.size;
        }
        rep.finish_entry();
    }
    // Last cancel point before the trailer (mirrors `write_walk` in `create.rs`). The final
    // entry's `finish_entry` can emit a completion snapshot, so a sink (or another thread) may
    // cancel after the loop's last per-entry check; finalizing here would write the trailer and
    // let the caller publish an archive the user already cancelled. The caller's `PartialGuard`
    // removes the unfinalized partial on the error path.
    rep.check()?;
    writer.finish()
}

#[cfg(test)]
mod metadata_tests {
    use super::*;
    use crate::progress::{CancelToken, Progress};
    use crate::tests::{Scratch, make_zip};

    #[test]
    fn kept_mode_keeps_set_id_and_group_bits_when_owner_and_group_are_kept() {
        assert_eq!(kept_mode(0o104_750, true, true), 0o4750);
    }

    #[test]
    fn kept_mode_strips_set_id_when_only_the_owner_is_lost() {
        assert_eq!(kept_mode(0o4750, false, true), 0o750);
    }

    #[test]
    fn kept_mode_strips_set_id_and_group_bits_when_only_the_group_is_lost() {
        assert_eq!(kept_mode(0o6770, true, false), 0o700);
    }

    #[test]
    fn kept_mode_gives_a_lost_owner_read_on_its_own_partial() {
        // Group-readable, owned by someone else: the caller keeps group read and gains owner read.
        assert_eq!(kept_mode(0o4040, false, true), 0o440);
    }

    #[test]
    fn partial_takes_the_original_owner_group_and_mode() {
        let scratch = Scratch::new("edit-partial-meta");
        let original = scratch.path().join("orig.zip");
        fs::write(&original, b"x").expect("original");
        fs::set_permissions(&original, fs::Permissions::from_mode(0o640)).expect("chmod");
        let meta = fs::metadata(&original).expect("original metadata");
        let partial = scratch.path().join(".orig.zip.partial");
        let file = create_partial(&partial, &meta).expect("partial");
        let made = file.metadata().expect("partial metadata");
        assert_eq!(made.mode() & 0o7777, 0o640);
        assert_eq!((made.uid(), made.gid()), (meta.uid(), meta.gid()));
    }

    #[test]
    fn remove_publishes_the_archive_with_its_original_mode_and_owner() {
        let scratch = Scratch::new("edit-keeps-mode");
        let archive = scratch.path().join("keep.zip");
        make_zip(
            &archive,
            &[("keep.txt", Some(b"kept")), ("drop.txt", Some(b"dropped"))],
        );
        fs::set_permissions(&archive, fs::Permissions::from_mode(0o640)).expect("chmod");
        let before = fs::metadata(&archive).expect("before");
        let mut sink = |_: Progress| {};
        remove(
            &archive,
            &[PathBuf::from("drop.txt")],
            &CancelToken::new(),
            &mut sink,
        )
        .expect("remove");
        let after = fs::metadata(&archive).expect("after");
        assert_eq!(after.mode() & 0o7777, 0o640);
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
        // Only the published archive remains: the partial was renamed, not copied beside it.
        assert_eq!(fs::read_dir(scratch.path()).expect("dir").count(), 1);
    }
}
