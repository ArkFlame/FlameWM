//! Archive creation from files and directory trees.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::error::{ArchiveError, Result};
use crate::format::Format;
use crate::progress::{CancelToken, Progress, Reporter, Summary};
use crate::writer::{Writer, partial_path};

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
    // Pass 1 (metadata only, no retained `Source` list): exact totals for the reporter.
    // Pass 2 re-walks with `symlink_metadata` per entry; the extra stat per file buys
    // O(depth + widest directory) memory instead of O(tree) for large inputs.
    let totals = count(inputs)?;
    let mut rep = Reporter::new(totals.bytes, totals.entries, cancel, sink);
    let partial = partial_path(out);
    let mut summary = Summary {
        skipped: totals.skipped,
        ..Summary::default()
    };
    match write_walk(format, &partial, inputs, password, &mut rep, &mut summary) {
        Ok(()) => {
            fs::rename(&partial, out)?;
            Ok(summary)
        }
        Err(err) => {
            let _ = fs::remove_file(&partial);
            Err(err)
        }
    }
}

/// Exact totals from a metadata-only walk; nothing per-file is retained.
struct Totals {
    bytes: u64,
    entries: usize,
    skipped: usize,
}

fn count(inputs: &[PathBuf]) -> Result<Totals> {
    let walk = Walk::new(inputs)?;
    let (mut bytes, mut entries) = (0u64, 0usize);
    for source in walk.by_ref() {
        let source = source?;
        entries += 1;
        if !source.is_dir {
            bytes += source.size;
        }
    }
    Ok(Totals {
        bytes,
        entries,
        skipped: walk.skipped,
    })
}

/// Walks `inputs` without following symlinks. Returns the sources and the skipped-entry count.
///
/// Kept for callers that need the slice (`edit`, `sevenz`); `create_inner` streams instead.
pub fn collect(inputs: &[PathBuf]) -> Result<(Vec<Source>, usize)> {
    let walk = Walk::new(inputs)?;
    let sources = walk.by_ref().collect::<Result<Vec<_>>>()?;
    Ok((sources, walk.skipped))
}

/// Exact per-kind totals from a metadata-only streaming walk; nothing per-file is retained.
///
/// Shared by `edit` (sizing added inputs) and `sevenz` (creation totals) so every caller counts
/// inputs with the same [`Walk`] semantics as [`collect`].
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
    inputs: &[PathBuf],
    password: Option<&str>,
    rep: &mut Reporter<'_>,
    summary: &mut Summary,
) -> Result<()> {
    let mut writer = Writer::create(format, partial, password)?;
    let walk = Walk::new(inputs)?;
    for source in walk {
        write_one(&mut writer, &source?, rep, summary)?;
    }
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
