//! Add and remove entries by rewriting the archive.
//!
//! Tar cannot be edited in place and zip re-indexing would need the same copy, so both edits
//! stream every kept entry into a sibling `.partial` file and rename it over the original only on
//! success. An added name replaces an existing entry of the same top-level name.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::create::{Walk, count_inputs};
use crate::error::{ArchiveError, Result};
use crate::format::Format;
use crate::progress::{CancelToken, Progress, Reporter, Summary};
use crate::safe_path::sanitize;
use crate::visit::{Entry, Kind, list, under_any, visit};
use crate::writer::{Writer, unique_partial_path};

/// Removes every entry equal to or under one of `names` (archive-relative paths).
pub fn remove(
    archive: &Path,
    names: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    rewrite(archive, names, &[], cancel, sink)
}

/// Adds `inputs` to the archive, replacing existing entries with the same top-level name.
pub fn add(
    archive: &Path,
    inputs: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    let replaced: Vec<PathBuf> = inputs
        .iter()
        .filter_map(|input| input.file_name().map(PathBuf::from))
        .collect();
    rewrite(archive, &replaced, inputs, cancel, sink)
}

fn rewrite(
    archive: &Path,
    removed: &[PathBuf],
    inputs: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    // Added inputs are sized first (as `collect` did) by a streaming metadata-only walk;
    // no `Vec<Source>` is retained. Pass 2 re-walks them in the same order.
    let added = count_inputs(inputs)?;
    let format = Format::detect(archive)?;

    // Pass 1: validate every existing name and size the job. Unsafe names abort before any write.
    // Non-7z formats stream through `visit` and keep only the totals, so sizing a rewrite never
    // materialises the whole listing; 7z keeps its bounded `list` (its pass 2 then fails in the
    // writer exactly as before, since 7z edits are unsupported).
    let mut entries_total = added.entries;
    let mut bytes_total = added.bytes;
    let skipped = added.skipped;
    let mut size_entry = |entry: &Entry| -> Result<()> {
        if cancel.is_cancelled() {
            return Err(ArchiveError::Cancelled);
        }
        let Some(rel) = sanitize(&entry.path)? else {
            return Ok(());
        };
        if is_kept(&rel, removed) && matches!(entry.kind, Kind::File | Kind::Dir) {
            entries_total += 1;
            if entry.kind == Kind::File {
                bytes_total += entry.size;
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
    let partial = unique_partial_path(archive);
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
    let mut summary = Summary {
        skipped,
        ..Summary::default()
    };
    match write_rewrite(
        format,
        archive,
        &partial,
        removed,
        inputs,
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
            match File::open(&partial)
                .and_then(|file| file.sync_all())
                .and_then(|()| fs::rename(&partial, archive))
            {
                Ok(()) => {
                    // Sync and rename both succeeded above; the partial path
                    // is now the archive, so the guard must not remove it.
                    partial_guard.armed = false;
                    if let Some(parent) = archive.parent() {
                        let parent = if parent.as_os_str().is_empty() {
                            Path::new(".")
                        } else {
                            parent
                        };
                        if let Ok(directory) = File::open(parent) {
                            let _ = directory.sync_all();
                        }
                    }
                    Ok(summary)
                }
                Err(err) => {
                    let _ = fs::remove_file(&partial);
                    Err(err.into())
                }
            }
        }
        Err(err) => {
            let _ = fs::remove_file(&partial);
            Err(err)
        }
    }
}

/// Removes the `.partial` archive on drop while armed; disarmed after the
/// successful rename in [`rewrite`]. Mirrors `create::PartialGuard`.
struct PartialGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for PartialGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn is_kept(rel: &Path, removed: &[PathBuf]) -> bool {
    !under_any(rel, removed)
}

fn write_rewrite(
    format: Format,
    archive: &Path,
    partial: &Path,
    removed: &[PathBuf],
    inputs: &[PathBuf],
    rep: &mut Reporter<'_>,
    summary: &mut Summary,
) -> Result<()> {
    let mut writer = Writer::create(format, partial, None)?;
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
