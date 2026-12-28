use super::*;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Reversible operations recorded after success. `id` is the identity of the object at `to`
/// (or `stored` for a trashed item). It is `None` when metadata could not be read, and undo and redo
/// then refuse to act on that entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undo {
    Moved { from: PathBuf, to: PathBuf, id: Option<FileId> },
    Created { path: PathBuf },
    Trashed { original: PathBuf, stored: PathBuf, info: PathBuf, id: Option<FileId> },
    /// A copy: undo trashes `to`; redo copies `from` to `to` again.
    Copied { from: PathBuf, to: PathBuf, id: Option<FileId> },
}

/// Bounded undo and redo stacks of operation groups. One user action (a batch, a trash, a rename) is
/// one group, so undo and redo reverse it as a whole. A new operation clears redo.
#[derive(Debug, Default)]
pub struct Journal { entries: Vec<Vec<Undo>>, redo: Vec<Vec<Undo>> }
impl Journal {
    /// Records one operation as a single group. An operation that changed nothing keeps the history as it was.
    pub fn record(&mut self, entries: impl IntoIterator<Item = Undo>) {
        let group: Vec<Undo> = entries.into_iter().collect();
        if group.is_empty() { return; }
        self.redo.clear();
        self.push_undo(group);
    }
    pub fn take_last(&mut self) -> Option<Vec<Undo>> { self.entries.pop() }
    /// Puts a group on the undo stack. Entries produced by a redo keep the redo stack.
    pub fn push_undo(&mut self, group: Vec<Undo>) {
        self.entries.push(group);
        let excess = self.entries.len().saturating_sub(MAX_UNDO);
        self.entries.drain(..excess);
    }
    pub fn push_redo(&mut self, group: Vec<Undo>) {
        self.redo.push(group);
        let excess = self.redo.len().saturating_sub(MAX_UNDO);
        self.redo.drain(..excess);
    }
    pub fn take_redo(&mut self) -> Option<Vec<Undo>> { self.redo.pop() }
    #[must_use] pub fn len(&self) -> usize { self.entries.len() }
    #[must_use] pub fn is_empty(&self) -> bool { self.entries.is_empty() }
}

/// Short noun phrase for status text, for example "move of report.pdf".
#[must_use] pub fn describe(entry: &Undo) -> String {
    // Borrowed lossy name: one formatting buffer instead of an owned String per name.
    fn name(path: &Path) -> std::borrow::Cow<'_, str> {
        path.file_name().unwrap_or_default().to_string_lossy()
    }
    match entry {
        Undo::Moved { to, .. } => format!("move of {}", name(to)),
        Undo::Created { path } => format!("new folder {}", name(path)),
        Undo::Trashed { original, .. } => format!("trash of {}", name(original)),
        Undo::Copied { to, .. } => format!("copy {}", name(to)),
    }
}

/// Status text for one journal group. A batch names its first item and its size.
#[must_use] pub fn describe_group(group: &[Undo]) -> String {
    match group {
        [] => "nothing".to_owned(),
        [only] => describe(only),
        [first, ..] => format!("{} ({} items)", describe(first), group.len()),
    }
}

pub fn journal() -> &'static Mutex<Journal> {
    static JOURNAL: OnceLock<Mutex<Journal>> = OnceLock::new();
    JOURNAL.get_or_init(|| Mutex::new(Journal::default()))
}

pub fn record(entries: impl IntoIterator<Item = Undo>) {
    if let Ok(mut journal) = journal().lock() { journal.record(entries); }
}

/// Reverse one journal entry. Every reversal refuses to overwrite. Returns the cleanup warning, if any.
pub fn undo(entry: &Undo) -> io::Result<Option<String>> {
    undo_with(entry, &mut |_| Err(io::Error::other("no Trash available"))).map(|(_, warning)| warning)
}

/// Refuses to act on `path` unless it still holds the object recorded as `recorded`. A missing record
/// (the identity could not be read when the operation finished) refuses as well: an unknown object is
/// never acted on.
fn ensure_unchanged(path: &Path, recorded: Option<FileId>) -> io::Result<()> {
    if recorded.is_some_and(|recorded| FileId::of(path).is_some_and(|now| recorded.is_same_as(&now))) {
        return Ok(());
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Err(io::Error::other(format!(
        "{name} was changed or removed since the operation; left as it is"
    )))
}

/// Reverse one journal entry. `trash` moves a path to the Trash and returns the restorable entry (used for copies).
/// Returns the entry to keep on the redo stack, with the identity it now has, and the cleanup warning of a
/// reversed move: when the parked original could not be removed, it is still on disk and the warning names it.
pub fn undo_with(
    entry: &Undo,
    trash: &mut dyn FnMut(&Path) -> io::Result<Undo>,
) -> io::Result<(Undo, Option<String>)> {
    match entry {
        Undo::Moved { from, to, id } => {
            ensure_unchanged(to, *id)?;
            // A merged move empties and removes its source folder; put the folder back first.
            if let Some(parent) = from.parent() { let _ = fs::create_dir_all(parent); }
            // An undo of a cross-device move needs the copy-then-remove path; move_publish
            // stays a plain no-replace rename unless the rename reports EXDEV.
            let moved = move_publish(to, from, false, &CancellationToken::new(), &mut |_| {})?;
            let next = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(from) };
            Ok((next, moved.warning))
        }
        Undo::Created { path } => fs::remove_dir(path).map(|()| (entry.clone(), None)),
        Undo::Trashed { original, stored, info, id } => {
            // The trash entry must still be the item that was trashed, or the restore brings back another file.
            ensure_unchanged(stored, *id)?;
            // The original folder may be gone since the trash; put it back first.
            if let Some(parent) = original.parent() { let _ = fs::create_dir_all(parent); }
            rename_into(stored, original, false)?;
            let _ = fs::remove_file(info);
            Ok((entry.clone(), None))
        }
        Undo::Copied { to, id, .. } => {
            ensure_unchanged(to, *id)?;
            trash(to).map(|_| (entry.clone(), None))
        }
    }
}

/// Re-applies an undone entry. Returns the entry to keep on the undo stack (a trashed item gets a new Trash record)
/// and the cleanup warning of a re-applied move, as in [`undo_with`].
pub fn redo_with(
    entry: &Undo,
    trash: &mut dyn FnMut(&Path) -> io::Result<Undo>,
) -> io::Result<(Undo, Option<String>)> {
    match entry {
        Undo::Moved { from, to, id } => {
            ensure_unchanged(from, *id)?;
            // Same EXDEV fallback as undo: a redo may also cross devices.
            let moved = move_publish(from, to, false, &CancellationToken::new(), &mut |_| {})?;
            let next = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(to) };
            Ok((next, moved.warning))
        }
        Undo::Created { path } => fs::create_dir(path).map(|()| (entry.clone(), None)),
        Undo::Trashed { original, id, .. } => {
            ensure_unchanged(original, *id)?;
            trash(original).map(|next| (next, None))
        }
        Undo::Copied { from, to, .. } => {
            copy_publish(from, to, false, &CancellationToken::new(), &mut |_| {})?;
            Ok((Undo::Copied { from: from.clone(), to: to.clone(), id: FileId::of(to) }, None))
        }
    }
}

/// What happened when a journal group was reversed or re-applied.
#[derive(Debug)]
pub struct Applied {
    /// Entries that went through, as their counterpart for the other stack, in recorded order.
    pub done: Vec<Undo>,
    /// Entries that did not go through, in recorded order. They stay on the stack they came from.
    pub rest: Vec<Undo>,
    /// The refusal that stopped the group, if any. The entry that raised it is in `rest`.
    pub error: Option<io::Error>,
    /// Cleanup warnings of entries that went through, e.g. a parked original that could not be removed.
    pub warnings: Vec<String>,
}

/// Reverses (`undoing`) or re-applies a whole group. Undo runs newest-first and redo runs oldest-first,
/// so the group's order is kept in both directions. Stops at the first entry that refuses, which leaves
/// a partial batch exactly as far as it got.
pub fn apply_group(group: &[Undo], undoing: bool,
    trash: &mut dyn FnMut(&Path) -> io::Result<Undo>) -> Applied {
    let len = group.len();
    let mut applied = Vec::with_capacity(len);
    let mut error = None;
    let mut warnings = Vec::new();
    let mut reached = 0;
    while reached < len {
        let index = if undoing { len - 1 - reached } else { reached };
        let result = if undoing { undo_with(&group[index], trash) } else { redo_with(&group[index], trash) };
        match result {
            Ok((next, warning)) => {
                applied.push((index, next));
                warnings.extend(warning);
            }
            Err(refusal) => { error = Some(refusal); break; }
        }
        reached += 1;
    }
    applied.sort_unstable_by_key(|(index, _)| *index);
    let done = applied.into_iter().map(|(_, next)| next).collect();
    let rest = if undoing { group[..len - reached].to_vec() } else { group[reached..].to_vec() };
    Applied { done, rest, error, warnings }
}
