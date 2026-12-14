//! Add and remove entries by rewriting the archive.
//!
//! Tar cannot be edited in place and zip re-indexing would need the same copy, so both edits
//! stream every kept entry into a sibling `.partial` file and rename it over the original only on
//! success. An added name replaces an existing entry of the same top-level name.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::create::Source;
use crate::error::{ArchiveError, Result};
use crate::format::Format;
use crate::progress::{CancelToken, Progress, Reporter, Summary};
use crate::safe_path::sanitize;
use crate::visit::{Entry, Kind, list, under_any, visit};
use crate::writer::{Writer, partial_path};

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
    let partial = partial_path(archive);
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
            fs::rename(&partial, archive)?;
            Ok(summary)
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
    writer.finish()
}

/// Exact per-kind totals from a metadata-only streaming walk; nothing per-file is retained.
pub(crate) struct InputTotals {
    pub(crate) bytes: u64,
    pub(crate) entries: usize,
    pub(crate) dirs: usize,
    pub(crate) files: usize,
    pub(crate) skipped: usize,
}

/// Counts `inputs` without retaining a `Vec<Source>`. Errors and skipped symlinks/special
/// nodes match `create::collect` because the walk below mirrors `create::Walk` (which is
/// module-private there): inputs in declaration order, depth-first, children ascending.
pub(crate) fn count_inputs(inputs: &[PathBuf]) -> Result<InputTotals> {
    let walk = Walk::new(inputs)?;
    let mut totals = InputTotals {
        bytes: 0,
        entries: 0,
        dirs: 0,
        files: 0,
        skipped: 0,
    };
    for source in walk.by_ref() {
        let source = source?;
        totals.entries += 1;
        if source.is_dir {
            totals.dirs += 1;
        } else {
            totals.files += 1;
            totals.bytes += source.size;
        }
    }
    totals.skipped = walk.skipped;
    Ok(totals)
}

/// Streaming walk over `inputs`: one `Source` at a time, depth-first, children ascending by
/// name. Retains only the stack (bounded by depth) and one sorted directory (bounded by width).
struct Walk {
    stack: Vec<(PathBuf, PathBuf)>,
    skipped: usize,
}

impl Walk {
    fn new(inputs: &[PathBuf]) -> Result<Self> {
        let mut stack = Vec::with_capacity(inputs.len());
        for input in inputs {
            let name = input
                .file_name()
                .ok_or_else(|| ArchiveError::Unsupported(input.display().to_string()))?;
            stack.push((input.clone(), PathBuf::from(name)));
        }
        stack.reverse();
        Ok(Self { stack, skipped: 0 })
    }
}

impl Iterator for Walk {
    type Item = Result<Source>;

    fn next(&mut self) -> Option<Self::Item> {
        while let Some((disk, name)) = self.stack.pop() {
            let meta = match fs::symlink_metadata(&disk) {
                Ok(meta) => meta,
                Err(err) => return Some(Err(err.into())),
            };
            let file_type = meta.file_type();
            let mode = meta.permissions().mode();
            if file_type.is_dir() {
                let children = match fs::read_dir(&disk)
                    .and_then(|dir| dir.collect::<std::io::Result<Vec<_>>>())
                {
                    Ok(mut children) => {
                        children.sort_by_key(fs::DirEntry::file_name);
                        children
                    }
                    Err(err) => return Some(Err(err.into())),
                };
                for child in children.into_iter().rev() {
                    self.stack
                        .push((child.path(), name.join(child.file_name())));
                }
                return Some(Ok(Source {
                    disk,
                    name,
                    is_dir: true,
                    size: 0,
                    mode,
                }));
            }
            if file_type.is_file() {
                return Some(Ok(Source {
                    disk,
                    name,
                    is_dir: false,
                    size: meta.len(),
                    mode,
                }));
            }
            self.skipped += 1;
        }
        None
    }
}
