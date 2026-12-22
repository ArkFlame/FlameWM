//! Combining-mark sequences. A cell's `mark` indexes this table, so ordinary cells never touch it. Entry 0 is the
//! empty sequence, which makes a zeroed `mark` mean none. Sequences are interned: one index per distinct sequence.
//!
//! Indices are `u16`, so the table holds at most `MAX_INDEX + 1` entries. Entries that no retained cell names (erased
//! scrollback, dropped lines, overwritten cells) stay until `rebuild` reclaims them.

use std::collections::HashMap;

use super::cell::Cell;

/// Largest index a cell's `mark` can hold.
const MAX_INDEX: usize = u16::MAX as usize;

#[derive(Debug)]
pub(super) struct MarkTable {
    entries: Vec<Vec<char>>,
    index: HashMap<Vec<char>, u16>,
    /// Set by a rebuild that left the table more than three quarters full. Automatic rebuilds then stop, so a long
    /// stream of distinct sequences cannot walk the whole grid for each new one; an explicit rebuild clears it.
    saturated: bool,
}

impl Default for MarkTable {
    fn default() -> Self {
        Self {
            entries: vec![Vec::new()],
            index: HashMap::new(),
            saturated: false,
        }
    }
}

impl MarkTable {
    /// The sequence a `mark` index names; empty for 0 or an index past the table.
    pub(super) fn get(&self, mark: u16) -> &[char] {
        match self.entries.get(usize::from(mark)) {
            Some(seq) => seq.as_slice(),
            None => &[],
        }
    }

    /// Index of an interned sequence, or `None` when the table has no index left for a new one.
    pub(super) fn intern(&mut self, seq: Vec<char>) -> Option<u16> {
        if let Some(&index) = self.index.get(&seq) {
            return Some(index);
        }
        let index = u16::try_from(self.entries.len()).ok()?;
        self.index.insert(seq.clone(), index);
        self.entries.push(seq);
        Some(index)
    }

    /// Whether the table is out of indices and a rebuild is worth running to free some.
    pub(super) fn wants_rebuild(&self) -> bool {
        self.entries.len() > MAX_INDEX && !self.saturated
    }

    /// Re-interns the sequences that `cells` still name and remaps each cell's index in place. Entries nothing names
    /// are dropped; a cell whose sequence no longer fits loses its marks.
    pub(super) fn rebuild<'a>(&mut self, cells: impl Iterator<Item = &'a mut Cell>) {
        if self.entries.len() <= 1 {
            return;
        }
        let old = std::mem::take(self);
        let mut remap: Vec<Option<u16>> = vec![None; old.entries.len()];
        for cell in cells {
            let old_index = usize::from(cell.mark);
            if old_index == 0 {
                continue;
            }
            let Some(slot) = remap.get_mut(old_index) else {
                cell.mark = 0;
                continue;
            };
            cell.mark = *slot.get_or_insert_with(|| {
                self.intern(old.entries[old_index].clone()).unwrap_or(0)
            });
        }
        self.saturated = self.entries.len() * 4 > MAX_INDEX * 3;
    }
}
