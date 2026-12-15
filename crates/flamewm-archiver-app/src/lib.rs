//! `FlameWM` archive manager: argument handling, entry presentation and the window.

pub mod window;

use std::path::{Path, PathBuf};

use flamewm_archiver::{ArchiveError, Entry, Format, Kind, list, visit};

/// What the binary was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Open an archive and show its entries.
    Open(PathBuf),
    /// Create `out` from `inputs` (`--create OUT PATH...`).
    Create { out: PathBuf, inputs: Vec<PathBuf> },
    /// No file argument (the menu launch, where the desktop entry's `%f` expands to nothing):
    /// open the window empty.
    Empty,
    /// Malformed arguments.
    Usage,
}

/// Parses argv (without the program name).
#[must_use]
pub fn parse_args(args: &[String]) -> Command {
    match args {
        [flag, out, inputs @ ..] if flag == "--create" && !inputs.is_empty() => Command::Create {
            out: PathBuf::from(out),
            inputs: inputs.iter().map(PathBuf::from).collect(),
        },
        [flag, ..] if flag == "--create" => Command::Usage,
        [path, ..] if !path.is_empty() => Command::Open(PathBuf::from(path)),
        [] => Command::Empty,
        _ => Command::Usage,
    }
}

/// One line per entry: kind, size, path. Directories show no size.
#[must_use]
pub fn format_entry(entry: &Entry) -> String {
    let kind = match entry.kind {
        Kind::File => "file",
        Kind::Dir => "dir ",
        Kind::Symlink => "link",
        Kind::Other => "other",
    };
    format!("{kind} {:>12}  {}", entry.size, entry.path.display())
}

/// Entries collected per batch: the window shows at most 12 rows, so this buffers about
/// twenty pages ahead while keeping a huge archive's listing out of memory.
pub const LISTING_BATCH: usize = 256;

/// Same ceiling `flamewm_archiver::list` enforces while counting a whole archive.
const MAX_LISTED_ENTRIES: usize = 1_000_000;

/// Internal stop signal for a batch scan that already has its entries; never reported.
const BATCH_COMPLETE: &str = "\0flamewm-archiver-batch-complete";

/// One streamed batch of `archive`: at most `limit` entries starting at `skip`, plus the
/// archive's total entry count. With `count_total` the scan walks the whole archive without
/// retaining entries past the batch; without it the scan stops as soon as the batch is full
/// and `total` echoes `skip` plus the batch size. The 7z core has no streaming reader, so
/// that format falls back to its bounded `list` and slices the result.
pub fn entry_batch(
    archive: &Path,
    skip: usize,
    limit: usize,
    count_total: bool,
) -> flamewm_archiver::Result<(Vec<Entry>, usize)> {
    if Format::detect(archive)? == Format::SevenZ {
        let all = list(archive)?;
        let total = all.len();
        let entries = all.into_iter().skip(skip).take(limit).collect();
        return Ok((entries, total));
    }
    let mut entries = Vec::new();
    let mut seen = 0_usize;
    let scanned = visit(archive, |entry, _| {
        seen += 1;
        if count_total && seen > MAX_LISTED_ENTRIES {
            return Err(ArchiveError::Unsupported(format!(
                "archive has more than {MAX_LISTED_ENTRIES} entries"
            )));
        }
        if seen > skip && entries.len() < limit {
            entries.push(entry);
        }
        if !count_total && entries.len() >= limit {
            return Err(ArchiveError::Unsupported(BATCH_COMPLETE.to_owned()));
        }
        Ok(())
    });
    if let Err(error) = &scanned
        && matches!(error, ArchiveError::Unsupported(text) if text == BATCH_COMPLETE)
    {
        let total = skip + entries.len();
        return Ok((entries, total));
    }
    scanned?;
    let total = if count_total {
        seen
    } else {
        skip + entries.len()
    };
    Ok((entries, total))
}

/// Internal stop signal when the batch sink reports it no longer wants entries.
const STREAM_STOP: &str = "\0flamewm-archiver-stream-stop";

/// Streams every entry of `archive` in one pass, handing `sink` bounded batches of at
/// most `limit` entries with the offset each batch starts at. Returns the total entry
/// count, known only once the pass reaches the end of the archive. This is the window's
/// listing path: a compressed tar is decoded through exactly once instead of being
/// rescanned from the start for every load-more batch. `sink` returning `false` stops
/// the walk early (the receiver is gone). The 7z core has no streaming reader, so that
/// format falls back to its bounded `list`, chopped into the same batch sizes here.
pub fn stream_entry_batches<F: FnMut(usize, Vec<Entry>) -> bool>(
    archive: &Path,
    limit: usize,
    mut sink: F,
) -> flamewm_archiver::Result<usize> {
    let limit = limit.max(1);
    if Format::detect(archive)? == Format::SevenZ {
        let all = list(archive)?;
        let total = all.len();
        let mut offset = 0_usize;
        let mut iter = all.into_iter();
        loop {
            let batch: Vec<Entry> = iter.by_ref().take(limit).collect();
            if batch.is_empty() {
                break;
            }
            let len = batch.len();
            let cont = sink(offset, batch);
            offset += len;
            if !cont {
                break;
            }
        }
        return Ok(total);
    }
    let mut batch: Vec<Entry> = Vec::with_capacity(limit);
    let mut seen = 0_usize;
    let mut next_offset = 0_usize;
    let mut stopped = false;
    let scanned = visit(archive, |entry, _| {
        seen += 1;
        if seen > MAX_LISTED_ENTRIES {
            return Err(ArchiveError::Unsupported(format!(
                "archive has more than {MAX_LISTED_ENTRIES} entries"
            )));
        }
        batch.push(entry);
        if batch.len() >= limit {
            let taken = std::mem::take(&mut batch);
            let len = taken.len();
            let cont = sink(next_offset, taken);
            next_offset += len;
            if !cont {
                stopped = true;
                return Err(ArchiveError::Unsupported(STREAM_STOP.to_owned()));
            }
        }
        Ok(())
    });
    if stopped && matches!(&scanned, Err(ArchiveError::Unsupported(text)) if text == STREAM_STOP) {
        return Ok(seen);
    }
    scanned?;
    if !batch.is_empty() {
        let taken = std::mem::take(&mut batch);
        let len = taken.len();
        if !sink(next_offset, taken) {
            return Ok(seen);
        }
        next_offset += len;
    }
    debug_assert_eq!(next_offset, seen);
    Ok(seen)
}

/// Formatted lines for one streamed batch of `archive`; see [`entry_batch`].
pub fn listing_batch(
    archive: &Path,
    skip: usize,
    limit: usize,
    count_total: bool,
) -> flamewm_archiver::Result<(Vec<String>, usize)> {
    let (entries, total) = entry_batch(archive, skip, limit, count_total)?;
    Ok((entries.iter().map(format_entry).collect(), total))
}

/// The first [`LISTING_BATCH`] formatted lines of `archive`. Use [`listing_batch`] with
/// increasing `skip` values to page through the rest without collecting them all.
pub fn listing(archive: &Path) -> flamewm_archiver::Result<Vec<String>> {
    Ok(listing_batch(archive, 0, LISTING_BATCH, true)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_and_usage() {
        // Menu launch passes no file: the window opens empty instead of exiting with usage.
        assert_eq!(parse_args(&[]), Command::Empty);
        assert_eq!(parse_args(&[String::new()]), Command::Usage);
        assert_eq!(
            parse_args(&["a.zip".into()]),
            Command::Open(PathBuf::from("a.zip"))
        );
    }

    #[test]
    fn parses_create_with_inputs() {
        let args = ["--create".into(), "out.tar.gz".into(), "src".into()];
        assert_eq!(
            parse_args(&args),
            Command::Create {
                out: PathBuf::from("out.tar.gz"),
                inputs: vec![PathBuf::from("src")],
            }
        );
        assert_eq!(
            parse_args(&["--create".into(), "out.zip".into()]),
            Command::Usage
        );
    }

    #[test]
    fn formats_entry_kind_and_size() {
        let entry = Entry {
            path: PathBuf::from("docs/a.txt"),
            size: 42,
            kind: Kind::File,
            mode: None,
            encrypted: false,
        };
        assert_eq!(format_entry(&entry), "file           42  docs/a.txt");
    }
}
