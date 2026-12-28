use super::*;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{BatchReport, destination_for, duplicate_destination, validate_transfer_destination};

/// Kind of the entry at a path, read without following symlinks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Missing,
    Dir,
    /// A regular file, a symlink or any other non-directory entry.
    Leaf,
}

/// What happens when a source entry meets an entry already at its destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Collision {
    /// Nothing is at the destination: publish with no-replace.
    Place,
    /// Directory onto directory: merge the children, whatever the policy.
    Merge,
    /// Publish under a fresh `name (n)` name.
    KeepBoth,
    /// Publish over an existing file or symlink (the Replace policy only).
    ReplaceFile,
    Skip,
    Cancel,
    /// Folder against file, or file against folder, under Replace: neither side is destroyed.
    TypeMismatch,
}

/// Pure decision for one source entry. Directory onto directory always merges;
/// the conflict policy only decides what happens to file-level collisions.
#[must_use]
pub fn plan_collision(source: EntryKind, dest: EntryKind, conflict: Conflict) -> Collision {
    use EntryKind::{Dir, Leaf, Missing};
    match (source, dest) {
        (Missing, _) | (_, Missing) => Collision::Place,
        (Dir, Dir) => Collision::Merge,
        (Leaf, Leaf) => match conflict {
            Conflict::Replace => Collision::ReplaceFile,
            Conflict::Skip => Collision::Skip,
            Conflict::Cancel => Collision::Cancel,
            Conflict::KeepBoth | Conflict::Duplicate => Collision::KeepBoth,
        },
        (Dir, Leaf) | (Leaf, Dir) => match conflict {
            Conflict::Skip => Collision::Skip,
            Conflict::Cancel => Collision::Cancel,
            Conflict::Replace => Collision::TypeMismatch,
            Conflict::KeepBoth | Conflict::Duplicate => Collision::KeepBoth,
        },
    }
}

/// Kind of the entry at `path`; a symlink is never a directory here, so it is never followed.
#[must_use]
pub fn entry_kind(path: &Path) -> EntryKind {
    match fs::symlink_metadata(path) {
        Err(_) => EntryKind::Missing,
        Ok(meta) if meta.is_dir() => EntryKind::Dir,
        Ok(_) => EntryKind::Leaf,
    }
}

fn type_mismatch(source: &Path, dest: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "{} and {} differ in type (file or folder); neither was replaced",
            source.display(),
            dest.display()
        ),
    )
}

/// Device number of the volume `path` lives on, read when a transfer starts. None when it cannot be read.
fn volume_of(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok().map(|m| m.dev())
}

/// False once `path` is no longer on `volume`. An unplugged removable destination is unmounted, and its
/// mount folder can remain on the root filesystem, so a write there would land on the wrong disk.
/// No baseline (`volume` None) means no check.
fn still_on_volume(path: &Path, volume: Option<u64>) -> bool {
    volume.is_none_or(|device| volume_of(path) == Some(device))
}

fn volume_gone(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "{} is no longer on the volume it was on when the transfer started; it may have been unplugged",
            path.display()
        ),
    )
}

/// Test seam: makes the batch flush fail, so the warning for a write the disk did not confirm can be exercised.
#[cfg(test)]
thread_local! {
    static FLUSH_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn flush_fails() -> bool {
    FLUSH_FAILS.with(std::cell::Cell::get)
}
#[cfg(not(test))]
fn flush_fails() -> bool {
    false
}

/// Writes everything on the filesystem that holds `directory` to disk: the file data, the folder entries and
/// the published names. One `syncfs` covers the whole batch instead of one flush per name.
fn flush_destination(directory: &Path) -> io::Result<()> {
    if flush_fails() {
        return Err(io::Error::other("injected flush failure"));
    }
    let handle = fs::File::open(directory)?;
    rustix::fs::syncfs(&handle).map_err(|error| io::Error::from_raw_os_error(error.raw_os_error()))
}

/// Runs once per batch, before the batch is reported done. A cross-device move already flushed each copy before
/// it deleted its source. A plain copy and a same-device move publish their names last, and those names are not
/// durable until this flush. A failure stays a warning, since the items are at their destination, and it says
/// the disk did not confirm them.
fn confirm_batch(directory: &Path, volume: Option<u64>, outcome: &mut BatchReport) {
    if outcome.completed == 0 {
        return;
    }
    if !still_on_volume(directory, volume) {
        outcome.warnings.push(format!(
            "writes to {} were not confirmed on disk: the drive was unplugged before the flush",
            directory.display()
        ));
        return;
    }
    if let Err(error) = flush_destination(directory) {
        outcome.warnings.push(format!(
            "writes to {} were not confirmed on disk ({error}); do not unplug it yet",
            directory.display()
        ));
    }
}

/// How a merge places children: a move or a copy, and the collision policy. `volume` is the device of the
/// folder the merge writes into, taken when `merge_directory` starts (see `still_on_volume`).
#[derive(Clone, Copy)]
struct MergeMode {
    move_it: bool,
    conflict: Conflict,
    volume: Option<u64>,
}

/// Merges the children of directory `from` into the existing directory `to`.
/// Per-child errors are recorded and the walk continues; cancellation stops it.
fn merge_children(
    from: &Path,
    to: &Path,
    mode: MergeMode,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
    report: &mut BatchReport,
    depth: usize,
) -> io::Result<()> {
    for child in fs::read_dir(from)? {
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        // Checked per child: a destination unplugged mid-merge must not receive the rest of the tree.
        if !still_on_volume(to, mode.volume) {
            return Err(volume_gone(to));
        }
        let source = match child {
            Ok(child) => child.path(),
            Err(error) => {
                report.record(from, Err(error));
                continue;
            }
        };
        if let Err(error) = merge_entry(&source, to, mode, cancel, sink, report, depth) {
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            report.record(&source, Err(error));
        }
    }
    Ok(())
}

/// Places one child of a merged folder into `into`, resolving its collision by `plan_collision`.
fn merge_entry(
    source: &Path,
    into: &Path,
    mode: MergeMode,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
    report: &mut BatchReport,
    depth: usize,
) -> io::Result<()> {
    let MergeMode {
        move_it, conflict, ..
    } = mode;
    let name = source
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source has no file name"))?;
    let mut dest = into.join(name);
    let mut replace = false;
    match plan_collision(entry_kind(source), entry_kind(&dest), conflict) {
        Collision::Merge => {
            return merge_directory(source, &dest, mode, cancel, sink, report, depth + 1);
        }
        Collision::Place => {}
        Collision::KeepBoth => dest = destination_for(source, into),
        Collision::ReplaceFile => replace = true,
        Collision::Skip => {
            report.skipped += 1;
            return Ok(());
        }
        Collision::Cancel => {
            cancel.cancel();
            return Err(cancelled());
        }
        Collision::TypeMismatch => return Err(type_mismatch(source, &dest)),
    }
    sink.entry(source);
    if move_it {
        report
            .warnings
            .extend(move_publish(source, &dest, replace, cancel, sink)?.warning);
    } else {
        copy_publish(source, &dest, replace, cancel, sink)?;
    }
    // A Replace destroyed the entry that was at `dest`; undoing would only empty the destination.
    if !replace {
        let id = FileId::of(&dest);
        report.undo.push(if move_it {
            Undo::Moved {
                from: source.to_path_buf(),
                to: dest,
                id,
            }
        } else {
            Undo::Copied {
                from: source.to_path_buf(),
                to: dest,
                id,
            }
        });
    }
    report.completed += 1;
    sink.item_done();
    Ok(())
}

/// A merge needs two separate trees. When one folder contains the other (the destination is an
/// ancestor of the source, or inside it), the children would be written into the tree they are
/// read from, and a Replace could overwrite a source child with a different one before it is read.
/// Canonical paths are compared so a symlinked ancestor cannot hide the overlap.
fn refuse_nested_merge(from: &Path, to: &Path) -> io::Result<()> {
    let real_from = fs::canonicalize(from)?;
    let real_to = fs::canonicalize(to)?;
    if real_to.starts_with(&real_from) || real_from.starts_with(&real_to) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cannot merge {} into {}: one folder contains the other",
                from.display(),
                to.display()
            ),
        ));
    }
    Ok(())
}

/// Merges directory `from` into the existing directory `to`. For a move, the
/// source folder is removed only after every child was handled; anything skipped
/// or failed stays in the source on purpose.
fn merge_directory(
    from: &Path,
    to: &Path,
    mode: MergeMode,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
    report: &mut BatchReport,
    depth: usize,
) -> io::Result<()> {
    // Same bound as the count pass and the copy walk: a merge recurses through nested
    // destination folders, so an arbitrarily deep tree must not overflow the stack.
    if depth > MAX_COUNT_DEPTH {
        return Err(io::Error::other("tree too large or too deep to transfer"));
    }
    // The folder this merge writes into may be a mount point of its own, so its device is the baseline here.
    let mode = MergeMode {
        volume: volume_of(to),
        ..mode
    };
    refuse_nested_merge(from, to)?;
    merge_children(from, to, mode, cancel, sink, report, depth)?;
    if mode.move_it && !report.cancelled {
        match fs::remove_dir(from) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// `Done` carries the journal entry and any cleanup warning of a moved item. `NoOp` is a move into the
/// folder the source already lives in: nothing changes, nothing is journaled and nothing is an error.
enum Step {
    Done(Option<Undo>, Option<String>),
    Skipped,
    Merged(BatchReport),
    NoOp,
}

/// Whether `source` already lives in `directory`. The parents are canonicalized, so a source reached through
/// a symlinked folder is the same case as one typed with its real path.
fn already_in_folder(source: &Path, directory: &Path) -> bool {
    let Some(parent) = source.parent() else {
        return false;
    };
    if parent == directory {
        return true;
    }
    match (fs::canonicalize(parent), fs::canonicalize(directory)) {
        (Ok(parent), Ok(directory)) => parent == directory,
        _ => false,
    }
}

fn transfer_one(
    source: &Path,
    directory: &Path,
    move_it: bool,
    conflict: Conflict,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
) -> io::Result<Step> {
    let in_folder = already_in_folder(source, directory);
    if move_it && in_folder {
        return Ok(Step::NoOp);
    }
    validate_transfer_destination(source, directory)?;
    let name = source
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source has no file name"))?;
    let mut dest = directory.join(name);
    let mut replace = false;
    let collision = if conflict == Conflict::Duplicate {
        dest = duplicate_destination(source, directory);
        Collision::Place
    } else if in_folder {
        // Copy into the folder it already lives in (also through a symlinked folder): never merge a folder into itself.
        match conflict {
            Conflict::KeepBoth => Collision::KeepBoth,
            Conflict::Skip => Collision::Skip,
            Conflict::Cancel => Collision::Cancel,
            Conflict::Replace | Conflict::Duplicate => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot overwrite source",
                ));
            }
        }
    } else {
        plan_collision(entry_kind(source), entry_kind(&dest), conflict)
    };
    match collision {
        Collision::Place => {}
        Collision::KeepBoth => dest = destination_for(source, directory),
        Collision::ReplaceFile => replace = true,
        Collision::Skip => return Ok(Step::Skipped),
        Collision::Cancel => {
            cancel.cancel();
            return Err(cancelled());
        }
        Collision::TypeMismatch => return Err(type_mismatch(source, &dest)),
        Collision::Merge => {
            let mut report = BatchReport::default();
            if let Err(error) = merge_directory(
                source,
                &dest,
                MergeMode {
                    move_it,
                    conflict,
                    volume: None,
                },
                cancel,
                sink,
                &mut report,
                0,
            ) {
                report.record(source, Err(error));
            }
            return Ok(Step::Merged(report));
        }
    }
    if dest == source {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot overwrite source",
        ));
    }
    sink.entry(source);
    let warning = if move_it {
        move_publish(source, &dest, replace, cancel, sink)?.warning
    } else {
        copy_publish(source, &dest, replace, cancel, sink)?;
        None
    };
    // A Replace destroyed the entry that was at `dest`, so reversing this step would only empty the
    // destination; a replaced transfer is not journaled.
    let undo = (!replace).then(|| {
        let id = FileId::of(&dest);
        if move_it {
            Undo::Moved {
                from: source.to_path_buf(),
                to: dest,
                id,
            }
        } else {
            Undo::Copied {
                from: source.to_path_buf(),
                to: dest,
                id,
            }
        }
    });
    Ok(Step::Done(undo, warning))
}

/// Transfers every source, continuing past per-item errors. A cancelled batch
/// stops before the next item and leaves no staging entries behind. Leftovers of dead
/// processes beside the sources and the destination are cleared first, once per batch.
pub fn transfer_batch_with(
    sources: &[PathBuf],
    directory: &Path,
    move_it: bool,
    conflict: Conflict,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
) -> BatchReport {
    let volume = volume_of(directory);
    let mut warnings = sweep_batch(sources, directory);
    let mut outcome = transfer_sources(sources, directory, volume, move_it, conflict, cancel, sink);
    confirm_batch(directory, volume, &mut outcome);
    warnings.append(&mut outcome.warnings);
    outcome.warnings = warnings;
    outcome
}

/// Clears leftovers of dead processes in the destination and in the folder of each source.
fn sweep_batch(sources: &[PathBuf], directory: &Path) -> Vec<String> {
    let mut dirs: HashSet<&Path> = HashSet::new();
    dirs.insert(directory);
    dirs.extend(sources.iter().filter_map(|source| source.parent()));
    dirs.into_iter().flat_map(sweep_dead_parts).collect()
}

/// The per-source loop of `transfer_batch_with`, without the leftover sweep.
fn transfer_sources(
    sources: &[PathBuf],
    directory: &Path,
    volume: Option<u64>,
    move_it: bool,
    conflict: Conflict,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
) -> BatchReport {
    let mut outcome = BatchReport::default();
    for (index, source) in sources.iter().enumerate() {
        if cancel.is_cancelled() {
            outcome.cancelled = true;
            outcome.unmoved.extend_from_slice(&sources[index..]);
            break;
        }
        // Stop at the first source once the destination volume is gone: the rest stay where they are.
        if !still_on_volume(directory, volume) {
            outcome.record(source, Err(volume_gone(directory)));
            outcome.unmoved.extend_from_slice(&sources[index..]);
            break;
        }
        match transfer_one(source, directory, move_it, conflict, cancel, sink) {
            Ok(Step::Done(undo, warning)) => {
                outcome.completed += 1;
                outcome.undo.extend(undo);
                outcome.warnings.extend(warning);
                sink.item_done();
            }
            Ok(Step::NoOp) => sink.item_done(),
            Ok(Step::Skipped) => {
                outcome.skipped += 1;
                outcome.unmoved.push(source.clone());
            }
            Ok(Step::Merged(report)) => {
                // A folder that kept anything (failed, skipped or cancelled inside) is still a source left behind.
                if report.failed > 0 || report.skipped > 0 || report.cancelled {
                    outcome.unmoved.push(source.clone());
                }
                outcome.append(report);
                if outcome.cancelled {
                    outcome.unmoved.extend_from_slice(&sources[index + 1..]);
                    break;
                }
                sink.item_done();
            }
            Err(error) => {
                if cancel.is_cancelled() {
                    outcome.cancelled = true;
                    outcome.unmoved.extend_from_slice(&sources[index..]);
                    break;
                }
                outcome.record(source, Err(error));
                outcome.unmoved.push(source.clone());
            }
        }
    }
    outcome
}

/// Drop policy: move within one filesystem, copy across devices, Ctrl forces copy.
pub fn transfer_drop_batch_with(
    sources: &[PathBuf],
    directory: &Path,
    force_copy: bool,
    cancel: &CancellationToken,
    sink: &mut impl TransferSink,
) -> BatchReport {
    use std::os::unix::fs::MetadataExt;
    let destination_device = volume_of(directory);
    let mut result = BatchReport {
        warnings: sweep_batch(sources, directory),
        ..BatchReport::default()
    };
    for source in sources {
        if cancel.is_cancelled() {
            result.cancelled = true;
            break;
        }
        let source_device = fs::symlink_metadata(source).ok().map(|m| m.dev());
        let should_move = source_device
            .zip(destination_device)
            .is_some_and(|(src, dst)| crate::drop_moves(force_copy, src, dst));
        result.append(transfer_sources(
            std::slice::from_ref(source),
            directory,
            destination_device,
            should_move,
            Conflict::KeepBoth,
            cancel,
            sink,
        ));
    }
    confirm_batch(directory, destination_device, &mut result);
    result
}

#[cfg(test)]
mod volume_guard_tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flamewm-volume-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn a_folder_is_checked_against_the_volume_it_started_on() {
        let dir = scratch("basic");
        let volume = volume_of(&dir);
        assert!(volume.is_some(), "a readable folder has a volume");
        assert!(still_on_volume(&dir, volume));
        assert!(still_on_volume(&dir, None), "no baseline means no check");
        assert!(!still_on_volume(&dir, Some(u64::MAX)));
        assert!(
            !still_on_volume(&dir.join("vanished"), volume),
            "a missing folder is not on the volume"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_batch_writes_nothing_once_the_destination_volume_has_changed() {
        let dir = scratch("batch");
        let src = dir.join("src");
        let dest = dir.join("dest");
        fs::create_dir_all(&src).expect("create source");
        fs::create_dir_all(&dest).expect("create destination");
        let sources = vec![src.join("a.txt"), src.join("b.txt")];
        for source in &sources {
            fs::write(source, b"data").expect("write source");
        }
        let outcome = transfer_sources(
            &sources,
            &dest,
            Some(u64::MAX),
            false,
            Conflict::KeepBoth,
            &CancellationToken::new(),
            &mut |_| {},
        );
        assert_eq!(outcome.completed, 0);
        assert_eq!(outcome.unmoved, sources, "every source stays where it was");
        assert!(
            fs::read_dir(&dest)
                .expect("read destination")
                .next()
                .is_none(),
            "nothing may be written"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_merge_writes_nothing_once_the_destination_volume_has_changed() {
        let dir = scratch("merge");
        let src = dir.join("src").join("tree");
        let dest_tree = dir.join("dest").join("tree");
        fs::create_dir_all(&src).expect("create source tree");
        fs::create_dir_all(&dest_tree).expect("create destination tree");
        fs::write(src.join("x.txt"), b"x").expect("write child");
        let mut report = BatchReport::default();
        let result = merge_children(
            &src,
            &dest_tree,
            MergeMode {
                move_it: false,
                conflict: Conflict::KeepBoth,
                volume: Some(u64::MAX),
            },
            &CancellationToken::new(),
            &mut |_| {},
            &mut report,
            0,
        );
        assert!(result.is_err(), "the merge must stop at the first child");
        assert_eq!(report.completed, 0);
        assert!(
            fs::read_dir(&dest_tree)
                .expect("read destination tree")
                .next()
                .is_none()
        );
        assert!(src.join("x.txt").exists(), "the source child is untouched");
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod confirm_tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flamewm-confirm-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    fn one_file(dir: &Path) -> (PathBuf, PathBuf) {
        let src = dir.join("src");
        let dest = dir.join("dest");
        fs::create_dir_all(&src).expect("create source");
        fs::create_dir_all(&dest).expect("create destination");
        let source = src.join("a.txt");
        fs::write(&source, b"payload").expect("write source");
        (source, dest)
    }

    #[test]
    fn a_live_folder_flushes_and_a_missing_one_does_not() {
        let dir = scratch("flush");
        assert!(flush_destination(&dir).is_ok());
        assert!(flush_destination(&dir.join("missing")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_confirmed_copy_has_no_warning_and_an_unconfirmed_one_says_so() {
        let dir = scratch("copy");
        let (source, dest) = one_file(&dir);
        let sources = vec![source];
        let cancel = CancellationToken::new();
        let confirmed = transfer_batch_with(
            &sources,
            &dest,
            false,
            Conflict::KeepBoth,
            &cancel,
            &mut |_| {},
        );
        assert_eq!(confirmed.completed, 1);
        assert!(confirmed.warnings.is_empty(), "{:?}", confirmed.warnings);
        assert_eq!(
            fs::read(dest.join("a.txt")).expect("read copy"),
            b"payload".to_vec()
        );

        FLUSH_FAILS.with(|flag| flag.set(true));
        let unconfirmed = transfer_batch_with(
            &sources,
            &dest,
            false,
            Conflict::KeepBoth,
            &cancel,
            &mut |_| {},
        );
        FLUSH_FAILS.with(|flag| flag.set(false));
        assert_eq!(
            unconfirmed.completed, 1,
            "the copy is at its destination even when the flush fails"
        );
        assert_eq!(unconfirmed.warnings.len(), 1, "{:?}", unconfirmed.warnings);
        assert!(
            unconfirmed.warnings[0].contains("not confirmed on disk"),
            "{:?}",
            unconfirmed.warnings
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_confirmed_move_removes_the_source_only_after_the_batch_is_flushed() {
        let dir = scratch("move");
        let (source, dest) = one_file(&dir);
        let outcome = transfer_batch_with(
            std::slice::from_ref(&source),
            &dest,
            true,
            Conflict::KeepBoth,
            &CancellationToken::new(),
            &mut |_| {},
        );
        assert_eq!(outcome.completed, 1);
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert!(!source.exists(), "the moved source is gone");
        assert_eq!(
            fs::read(dest.join("a.txt")).expect("read moved file"),
            b"payload".to_vec()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_drop_copy_reports_an_unconfirmed_flush() {
        let dir = scratch("drop");
        let (source, dest) = one_file(&dir);
        FLUSH_FAILS.with(|flag| flag.set(true));
        let outcome = transfer_drop_batch_with(
            std::slice::from_ref(&source),
            &dest,
            true,
            &CancellationToken::new(),
            &mut |_| {},
        );
        FLUSH_FAILS.with(|flag| flag.set(false));
        assert_eq!(outcome.completed, 1);
        assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
        let _ = fs::remove_dir_all(&dir);
    }
}
