//! `FlameWM` archive manager: argument handling, entry presentation and the window.

pub mod window;

use std::path::{Path, PathBuf};

use flamewm_archiver::{
    ArchiveError, CancelToken, Entry, Format, Kind, list, list_cancellable, visit,
    visit_cancellable,
};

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
    cancel: &CancelToken,
    limit: usize,
    sink: F,
) -> flamewm_archiver::Result<usize> {
    stream_entry_batches_from(archive, cancel, 0, limit, true, sink)
}

/// [`stream_entry_batches`] from entry `skip` on: `sink` receives offsets counted from the start of
/// the archive, and the returned total counts the whole archive. Either way the archive is walked
/// once, so resuming after a loaded prefix costs one walk instead of one walk per batch. `cap`
/// applies `MAX_LISTED_ENTRIES` to the walk; a resume past a failed pass runs without it. `cancel`
/// stops the walk (killing the 7z child, or stopping at the next entry or read) and the call then
/// returns `Cancelled`; batches already handed to `sink` are not retracted.
pub fn stream_entry_batches_from<F: FnMut(usize, Vec<Entry>) -> bool>(
    archive: &Path,
    cancel: &CancelToken,
    skip: usize,
    limit: usize,
    cap: bool,
    mut sink: F,
) -> flamewm_archiver::Result<usize> {
    let limit = limit.max(1);
    if Format::detect(archive)? == Format::SevenZ {
        let all = list_cancellable(archive, cancel)?;
        let total = all.len();
        let mut offset = skip;
        let mut iter = all.into_iter().skip(skip);
        loop {
            if cancel.is_cancelled() {
                return Err(ArchiveError::Cancelled);
            }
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
        return Ok(total.max(skip));
    }
    let mut batch: Vec<Entry> = Vec::with_capacity(limit);
    let mut seen = 0_usize;
    let mut next_offset = skip;
    let mut stopped = false;
    let scanned = visit_cancellable(archive, cancel, |entry, _| {
        seen += 1;
        if seen <= skip {
            return Ok(());
        }
        if cap && seen > MAX_LISTED_ENTRIES {
            return Err(ArchiveError::Unsupported(format!(
                "archive has more than {MAX_LISTED_ENTRIES} entries"
            )));
        }
        batch.push(entry);
        if batch.len() >= limit {
            // The next batch keeps its full capacity instead of regrowing from zero every time.
            let taken = std::mem::replace(&mut batch, Vec::with_capacity(limit));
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
    // `seen` counts the skipped prefix too, so `next_offset` ends at `seen` whenever the archive
    // reaches past `skip`; a shorter archive reports `skip`, as the per-batch scan did.
    let total = seen.max(skip);
    if stopped && matches!(&scanned, Err(ArchiveError::Unsupported(text)) if text == STREAM_STOP) {
        return Ok(total);
    }
    scanned?;
    if !batch.is_empty() {
        let taken = std::mem::take(&mut batch);
        let len = taken.len();
        if !sink(next_offset, taken) {
            return Ok(total);
        }
        next_offset += len;
    }
    debug_assert_eq!(next_offset, total);
    Ok(total)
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

    /// Writes an uncompressed tar of `count` empty files named `f00000`, `f00001`, ...
    fn write_tar(path: &Path, count: usize) {
        let mut bytes = Vec::new();
        for index in 0..count {
            let mut header = [0_u8; 512];
            let name = format!("f{index:05}");
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[100..107].copy_from_slice(b"0000644");
            header[108..115].copy_from_slice(b"0000000");
            header[116..123].copy_from_slice(b"0000000");
            header[124..135].copy_from_slice(b"00000000000");
            header[136..147].copy_from_slice(b"00000000000");
            header[148..156].copy_from_slice(b"        ");
            header[156] = b'0';
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
            header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
            bytes.extend_from_slice(&header);
        }
        bytes.extend_from_slice(&[0_u8; 1024]);
        std::fs::write(path, bytes).expect("write tar");
    }

    #[test]
    fn stream_batches_and_resume_share_offsets_and_total() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-archiver-app-batches-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let archive = dir.join("names.tar");
        write_tar(&archive, 600);

        // Full pass: batches of 256 at offsets 0, 256, 512, every entry once.
        let mut full: Vec<(usize, usize)> = Vec::new();
        let total = stream_entry_batches(&archive, &CancelToken::new(), 256, |offset, entries| {
            full.push((offset, entries.len()));
            true
        })
        .expect("full pass");
        assert_eq!(total, 600);
        assert_eq!(full, vec![(0, 256), (256, 256), (512, 88)]);

        // Resume from a loaded prefix of 300: one walk, absolute offsets, the same total.
        let mut resumed: Vec<(usize, Vec<PathBuf>)> = Vec::new();
        let total = stream_entry_batches_from(
            &archive,
            &CancelToken::new(),
            300,
            256,
            false,
            |offset, entries| {
                resumed.push((
                    offset,
                    entries.into_iter().map(|entry| entry.path).collect(),
                ));
                true
            },
        )
        .expect("resume");
        assert_eq!(total, 600);
        let shape: Vec<(usize, usize)> = resumed
            .iter()
            .map(|(offset, names)| (*offset, names.len()))
            .collect();
        assert_eq!(shape, vec![(300, 256), (556, 44)]);
        assert_eq!(resumed[0].1[0], PathBuf::from("f00300"));
        assert_eq!(resumed[1].1[0], PathBuf::from("f00556"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cancel raised while a batch is handed over stops the walk before the next entry: one batch
    /// arrives, and the call reports `Cancelled` rather than the total.
    #[test]
    fn cancel_during_a_batch_stops_the_walk() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-archiver-app-cancel-mid-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let archive = dir.join("cancel-mid.tar");
        write_tar(&archive, 600);

        let cancel = CancelToken::new();
        let mut batches = 0;
        let result = stream_entry_batches(&archive, &cancel, 256, |_, _| {
            batches += 1;
            cancel.cancel();
            true
        });
        assert!(
            matches!(result, Err(ArchiveError::Cancelled)),
            "got {result:?}"
        );
        assert_eq!(batches, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A token cancelled before the walk starts yields no batch at all.
    #[test]
    fn pre_cancelled_stream_sends_nothing() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-archiver-app-pre-cancel-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let archive = dir.join("pre-cancel.tar");
        write_tar(&archive, 10);

        let cancel = CancelToken::new();
        cancel.cancel();
        let mut batches = 0;
        let result = stream_entry_batches(&archive, &cancel, 256, |_, _| {
            batches += 1;
            true
        });
        assert!(
            matches!(result, Err(ArchiveError::Cancelled)),
            "got {result:?}"
        );
        assert_eq!(batches, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
