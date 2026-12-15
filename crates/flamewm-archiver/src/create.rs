//! Archive creation from files and directory trees.

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::error::{ArchiveError, Result};
use crate::format::Format;
use crate::progress::{CancelToken, Progress, Reporter, Summary};
use crate::writer::{Writer, unique_partial_path};

/// One item to store: where it lives on disk and the name it gets inside the archive.
#[derive(Clone, Debug)]
pub struct Source {
    pub disk: PathBuf,
    pub name: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub mode: u32,
}

/// Creates `out` from `inputs`. The format comes from the `out` file name.
///
/// Writes to a sibling `.partial` file and renames it into place only on success.
pub fn create(
    out: &Path,
    inputs: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    create_inner(out, inputs, None, cancel, sink)
}

/// Creates a password-protected zip whose file entries use AES-256. Only `.zip` names accept a password.
pub fn create_encrypted(
    out: &Path,
    inputs: &[PathBuf],
    password: &str,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    if password.is_empty() {
        return Err(ArchiveError::Unsupported("empty password".to_owned()));
    }
    create_inner(out, inputs, Some(password), cancel, sink)
}

fn create_inner(
    out: &Path,
    inputs: &[PathBuf],
    password: Option<&str>,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    let format = Format::detect(out)?;
    if format == Format::SevenZ && password.is_none() {
        return crate::sevenz::create(out, inputs, cancel, sink);
    }
    if password.is_some() && format != Format::Zip {
        return Err(ArchiveError::Unsupported(format!(
            "{}: only .zip archives take a password",
            out.display()
        )));
    }
    // Pass 1 (metadata only, no retained `Source` list): exact totals for the reporter,
    // plus one spool record per entry carrying the metadata `Walk` already stat-ed.
    // Pass 2 replays the spool instead of re-walking, so each entry is stat-ed (and
    // each directory read and sorted) once, while memory stays O(depth + widest
    // directory): the spool lives on disk next to the `.partial` archive. Totals can
    // no longer drift from the written entries under concurrent mutation; a file
    // deleted after pass 1 still fails at `File::open` in the write pass.
    let partial = unique_partial_path(out);
    // Unique per invocation: removal only clears a pid/sequence collision with a leftover
    // from a dead process, never a live peer's partial (mirrors `sevenz`).
    let _ = fs::remove_file(&partial);
    let spool = spool_path_for(&partial);
    // Removes the spool on every exit (success, error, and panic unwinding
    // through `count_and_spool`/`write_walk`, e.g. a writer panic in
    // `write_one`); the explicit removals below handle the normal paths.
    let _spool_guard = SpoolGuard(spool.clone());
    let totals = match count_and_spool(inputs, &spool) {
        Ok(totals) => totals,
        Err(err) => return Err(err),
    };
    let mut rep = Reporter::new(totals.bytes, totals.entries, cancel, sink);
    let mut summary = Summary {
        skipped: totals.skipped,
        ..Summary::default()
    };
    // Armed before the writer creates `.partial`; a panic in `write_walk`
    // (e.g. `writer.write` in `write_one`, or the progress sink) unwinds past
    // the manual removal in the `Err` arm below, so the guard removes the
    // orphaned partial on drop instead. Disarmed only after a successful
    // rename, when the partial path no longer belongs to this call.
    // Drop order on unwinding: `writer` is a local of `write_walk`, so it
    // (and the spool reader) drop before this caller-frame guard runs;
    // any inner flush-on-drop reaches the still-named `.partial`, which
    // the guard then unlinks. `Writer` itself has no `Drop` impl.
    let mut partial_guard = PartialGuard {
        path: partial.clone(),
        armed: true,
    };
    match write_walk(format, &partial, &spool, password, &mut rep, &mut summary) {
        Ok(()) => {
            let _ = fs::remove_file(&spool);
            // Last cancel point after the trailer: `finish` completed, but a cancel during
            // it is not re-checked inside the writer, and the archive must never publish
            // once cancelled. The partial is complete but unwanted here, so the armed
            // `PartialGuard` removes it on the error return, exactly like the `Err` arm.
            rep.check()?;
            // `write_walk` returns only after `Writer::finish` consumed the
            // writer (trailer written, inner file dropped/closed), but no
            // finish path `sync_all`s, so a crash could zero-fill a renamed
            // archive. Sync the closed `.partial` before rename (guards
            // above still clean it up if this or the rename fails), then
            // sync the parent directory after rename so the rename itself
            // is durable. Mirrors the repo atomic-publish precedent
            // (`flamewm-downloads-core::persist_notice`,
            // `flamewm-api::safe_config`): file sync is fatal, dir sync
            // is best-effort.
            File::open(&partial)?.sync_all()?;
            fs::rename(&partial, out)?;
            partial_guard.armed = false;
            if let Some(parent) = out.parent() {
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
            let _ = fs::remove_file(&spool);
            Err(err)
        }
    }
}

/// Walks `inputs` without following symlinks. Returns the sources and the skipped-entry count.
///
/// Kept for callers that need the slice (`edit`, `sevenz`); `create_inner` streams instead.
pub fn collect(inputs: &[PathBuf]) -> Result<(Vec<Source>, usize)> {
    let mut walk = Walk::new(inputs)?;
    let sources = walk.by_ref().collect::<Result<Vec<_>>>()?;
    Ok((sources, walk.skipped))
}

/// Exact per-kind totals from a metadata-only streaming walk; nothing per-file is retained.
///
/// Shared by `create_inner` (which reads only `bytes`/`entries`/`skipped`), `edit` (sizing
/// added inputs) and `sevenz` (creation totals) so every caller counts inputs with the same
/// [`Walk`] semantics as [`collect`]. `entries` counts all yielded dirs and files
/// (`entries == dirs + files`); `bytes` sums file sizes only.
pub(crate) struct InputTotals {
    pub(crate) bytes: u64,
    pub(crate) entries: usize,
    pub(crate) dirs: usize,
    pub(crate) files: usize,
    pub(crate) skipped: usize,
}

/// Counts `inputs` without retaining a `Vec<Source>`, using [`Walk`] directly: inputs in
/// declaration order, depth-first, children ascending, symlinks and special nodes counted as
/// skipped and never followed.
pub(crate) fn count_inputs(inputs: &[PathBuf]) -> Result<InputTotals> {
    let mut walk = Walk::new(inputs)?;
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

/// Removes the spool file on drop; a no-op (ignored error) when the spool
/// is already gone.
struct SpoolGuard(PathBuf);

impl Drop for SpoolGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Removes the `.partial` archive on drop while armed, so a panic unwinding
/// through `write_walk` cannot orphan it; disarmed after the successful
/// rename in `create_inner`. A no-op (ignored error) when already gone.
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

/// Spool path next to the `.partial` archive: `.{name}.partial.sources`.
fn spool_path_for(partial: &Path) -> PathBuf {
    let mut spool = partial.as_os_str().to_owned();
    spool.push(".sources");
    PathBuf::from(spool)
}

/// Counts `inputs` like [`count_inputs`] (same `Walk` order and skipped semantics)
/// while spooling each yielded `Source` to `spool_path`, so the write pass reuses
/// the metadata from this single stat per entry instead of re-walking. The spool
/// record is disk/name byte lengths, `is_dir`, size and mode (all little-endian),
/// then the disk and name path bytes. Any failure removes the spool.
fn count_and_spool(inputs: &[PathBuf], spool_path: &Path) -> Result<InputTotals> {
    let result = count_and_spool_inner(inputs, spool_path);
    if result.is_err() {
        let _ = fs::remove_file(spool_path);
    }
    result
}

fn count_and_spool_inner(inputs: &[PathBuf], spool_path: &Path) -> Result<InputTotals> {
    // `File::create` truncates any leftover spool from a killed/panicked run,
    // so a stale spool never blocks a retry to the same destination.
    let mut spool = BufWriter::new(File::create(spool_path)?);
    let mut walk = Walk::new(inputs)?;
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
        spool_write_source(&mut spool, &source)?;
    }
    totals.skipped = walk.skipped;
    spool.flush()?;
    Ok(totals)
}

fn spool_write_source(spool: &mut BufWriter<File>, source: &Source) -> Result<()> {
    let disk = source.disk.as_os_str().as_bytes();
    let name = source.name.as_os_str().as_bytes();
    let too_long = || ArchiveError::Unsupported("path too long to spool".to_owned());
    let disk_len = u32::try_from(disk.len()).map_err(|_| too_long())?;
    let name_len = u32::try_from(name.len()).map_err(|_| too_long())?;
    spool.write_all(&disk_len.to_le_bytes())?;
    spool.write_all(&name_len.to_le_bytes())?;
    spool.write_all(&[u8::from(source.is_dir)])?;
    spool.write_all(&source.size.to_le_bytes())?;
    spool.write_all(&source.mode.to_le_bytes())?;
    spool.write_all(disk)?;
    spool.write_all(name)?;
    Ok(())
}

/// Reads one spool record; `Ok(None)` is a clean end of spool at a record boundary.
fn spool_read_source(spool: &mut BufReader<File>) -> Result<Option<Source>> {
    let mut first = [0u8; 1];
    if spool.read(&mut first)? == 0 {
        return Ok(None);
    }
    let mut len_bytes = [0u8; 4];
    len_bytes[0] = first[0];
    spool.read_exact(&mut len_bytes[1..])?;
    let mut rest = [0u8; 17];
    spool.read_exact(&mut rest)?;
    let mut name_len_bytes = [0u8; 4];
    name_len_bytes.copy_from_slice(&rest[0..4]);
    let mut size_bytes = [0u8; 8];
    size_bytes.copy_from_slice(&rest[5..13]);
    let mut mode_bytes = [0u8; 4];
    mode_bytes.copy_from_slice(&rest[13..17]);
    let mut disk = vec![0u8; u32::from_le_bytes(len_bytes) as usize];
    spool.read_exact(&mut disk)?;
    let mut name = vec![0u8; u32::from_le_bytes(name_len_bytes) as usize];
    spool.read_exact(&mut name)?;
    Ok(Some(Source {
        disk: PathBuf::from(<std::ffi::OsString as OsStringExt>::from_vec(disk)),
        name: PathBuf::from(<std::ffi::OsString as OsStringExt>::from_vec(name)),
        is_dir: rest[4] != 0,
        size: u64::from_le_bytes(size_bytes),
        mode: u32::from_le_bytes(mode_bytes),
    }))
}

/// Streaming walk: yields one `Source` at a time in input order, depth-first, with each
/// directory's children in ascending name order. Only the stack (bounded by depth) and one
/// directory's sorted children (bounded by that directory's width) are retained.
///
/// Shared with `edit` and `sevenz` creation/edit paths so entry order and skipped-entry
/// counting for symlinks and special nodes stay identical to [`collect`].
pub(crate) struct Walk {
    stack: Vec<(PathBuf, PathBuf)>,
    pub(crate) skipped: usize,
}

impl Walk {
    pub(crate) fn new(inputs: &[PathBuf]) -> Result<Self> {
        let mut stack = Vec::with_capacity(inputs.len());
        for input in inputs {
            let name = input
                .file_name()
                .ok_or_else(|| ArchiveError::Unsupported(input.display().to_string()))?;
            stack.push((input.clone(), PathBuf::from(name)));
        }
        // LIFO stack: reverse so inputs pop in declaration order.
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
                // Reverse so children pop (and are written) in ascending name order.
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
            // Symlinks and special nodes are counted, never followed or stored.
            self.skipped += 1;
        }
        None
    }
}

fn write_walk(
    format: Format,
    partial: &Path,
    spool_path: &Path,
    password: Option<&str>,
    rep: &mut Reporter<'_>,
    summary: &mut Summary,
) -> Result<()> {
    let mut writer = Writer::create(format, partial, password)?;
    let mut spool = BufReader::new(File::open(spool_path)?);
    while let Some(source) = spool_read_source(&mut spool)? {
        write_one(&mut writer, &source, rep, summary)?;
    }
    // Last cancel point before the trailer. The final entry's `finish_entry` can emit a
    // completion snapshot, so a sink (or another thread) may cancel after the copy loop's
    // last per-chunk check; finalizing here would write the trailer and publish an archive
    // the user already cancelled. The caller's guard removes the unfinalized partial.
    rep.check()?;
    writer.finish()
}

/// Streams `sources` into an open writer. Shared by create and by the add step of an edit.
pub(crate) fn write_sources_into(
    writer: &mut Writer,
    sources: &[Source],
    rep: &mut Reporter<'_>,
    summary: &mut Summary,
) -> Result<()> {
    for source in sources {
        write_one(writer, source, rep, summary)?;
    }
    Ok(())
}

fn write_one(
    writer: &mut Writer,
    source: &Source,
    rep: &mut Reporter<'_>,
    summary: &mut Summary,
) -> Result<()> {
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
    Ok(())
}
