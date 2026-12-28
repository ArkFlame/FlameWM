use super::*;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Counts items and bytes without following symlinks. Unreadable entries are
/// counted as errors; cancellation and size/depth guards abort the count.
pub fn count_tree(path: &Path, cancel: &CancellationToken) -> io::Result<Totals> {
    let meta = fs::symlink_metadata(path)?;
    let mut totals = Totals::default();
    count_meta(path, &meta, 0, cancel, &mut totals)?;
    Ok(totals)
}

fn count_into(path: &Path, depth: usize, cancel: &CancellationToken, totals: &mut Totals) -> io::Result<()> {
    let Ok(meta) = fs::symlink_metadata(path) else { totals.errors += 1; return Ok(()); };
    count_meta(path, &meta, depth, cancel, totals)
}

fn count_meta(path: &Path, meta: &fs::Metadata, depth: usize, cancel: &CancellationToken,
    totals: &mut Totals) -> io::Result<()> {
    if cancel.is_cancelled() { return Err(cancelled()); }
    if totals.items >= MAX_COUNT_ITEMS || depth > MAX_COUNT_DEPTH {
        return Err(io::Error::other("tree too large or too deep to transfer"));
    }
    totals.items += 1;
    if meta.file_type().is_symlink() { return Ok(()); }
    if meta.is_dir() {
        match fs::read_dir(path) {
            Ok(children) => {
                // One path buffer per level, reused across every child instead of a fresh PathBuf.
                let mut child_path = path.to_path_buf();
                for child in children {
                    match child {
                        Ok(child) => {
                            child_path.push(child.file_name());
                            count_into(&child_path, depth + 1, cancel, totals)?;
                            child_path.pop();
                        }
                        Err(_) => totals.errors += 1,
                    }
                }
            }
            Err(_) => totals.errors += 1,
        }
    } else if meta.is_file() {
        totals.bytes += meta.len();
    }
    Ok(())
}

/// Total of several top-level sources; a failed source counts as one error.
/// A multi-item selection is walked by up to four threads, so the pre-transfer
/// size pass (the progress total) no longer serialises a whole batch behind one
/// core's stat loop.
#[must_use] pub fn count_sources(sources: &[PathBuf], cancel: &CancellationToken) -> Totals {
    if sources.len() <= 1 {
        let mut sum = Totals::default();
        for source in sources {
            match count_tree(source, cancel) {
                Ok(t) => { sum.items += t.items; sum.bytes += t.bytes; sum.errors += t.errors; }
                Err(_) => sum.errors += 1,
            }
        }
        return sum;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = sources.len().min(4);
    let parts = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            handles.push(scope.spawn(|| {
                let mut local = Totals::default();
                loop {
                    if cancel.is_cancelled() { break; }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(source) = sources.get(index) else { break };
                    match count_tree(source, cancel) {
                        Ok(t) => { local.items += t.items; local.bytes += t.bytes; local.errors += t.errors; }
                        Err(_) => local.errors += 1,
                    }
                }
                local
            }));
        }
        handles
            .into_iter()
            // A panicked counter thread reports one error instead of silently dropping its share of the total.
            .map(|handle| handle.join().unwrap_or(Totals { errors: 1, ..Totals::default() }))
            .collect::<Vec<Totals>>()
    });
    let mut sum = Totals::default();
    for part in parts {
        sum.items += part.items;
        sum.bytes += part.bytes;
        sum.errors += part.errors;
    }
    sum
}

/// Whether a batch needs its byte total before it runs. A move whose sources all sit on the destination
/// device is one rename per top-level source, so no tree is read and the walk is skipped. A copy, a
/// cross-device move, a move onto a folder that already exists in the destination (a merge walks that
/// tree), or a source or destination that cannot be stat'ed still needs the count.
#[must_use] pub fn batch_needs_count(sources: &[PathBuf], directory: &Path, move_it: bool) -> bool {
    if !move_it { return true; }
    let Ok(destination) = fs::metadata(directory) else { return true };
    sources.iter().any(|source| {
        let merges = source.file_name().is_none_or(|name| {
            fs::symlink_metadata(directory.join(name)).is_ok_and(|meta| meta.is_dir())
        });
        merges || !fs::symlink_metadata(source).is_ok_and(|meta| meta.dev() == destination.dev())
    })
}
