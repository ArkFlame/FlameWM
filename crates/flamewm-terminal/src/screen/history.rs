//! Scrollback line storage. A history line keeps its characters as UTF-8 text plus one run per stretch of equal
//! style, which is far smaller than a `Cell` per column for ordinary output. A one-style line stores no run list at
//! all; lines whose style changes too often to pay for the runs stay as plain cells. Every form round-trips exactly.
#![cfg_attr(test, allow(dangling_pointers_from_temporaries))] // the strings move into the pool, not dropped
use std::borrow::Cow;
use std::mem::size_of;

use super::cell::{Cell, Color, Line, attr};

/// `len` consecutive cells that share one style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StyleRun {
    len: u32,
    fg: Color,
    bg: Color,
    attrs: u16,
}

#[derive(Debug)]
pub(super) enum History {
    Plain(Line),
    /// One style across the line: shell and build output, where a `runs` list would be pure overhead.
    Uniform {
        text: String,
        fg: Color,
        bg: Color,
        attrs: u16,
    },
    Packed {
        text: String,
        runs: Vec<StyleRun>,
    },
}

/// Bytes charged by a packed form: UTF-8 text plus one `StyleRun` per style stretch. Both admission
/// checks in `pack` use this one model, so the scrollback byte budget cannot make a decision that the
/// ledger then reports differently.
fn packed_cost(text_len: usize, runs: usize) -> usize {
    text_len + runs * size_of::<StyleRun>()
}

/// Fixed RAM every retained line holds beyond its buffers: its slot in the scrollback ring (`History`) and roughly one
/// allocator header for its heap buffer. Short lines are mostly this overhead, so the ledger counts it; without it a
/// long scrollback of short lines holds far more memory than the budget reports. It is charged on top of the form's
/// cost and does not enter `pack_in`'s choice of form, which compares the buffers alone.
const LINE_OVERHEAD: usize = size_of::<History>() + 16;

/// Upper bound on each kind of retained buffer. Past it an evicted buffer is freed, so an idle pool holds at most
/// this many of each kind.
const FREE_LIMIT: usize = 64;

/// A pooled buffer is reused only when its capacity covers the request without more than double it, so a tiny
/// request never keeps a huge buffer alive. A reused buffer keeps its capacity and `charged_bytes` charges that
/// capacity; trimming it with `shrink_to` would cost an allocator call on every reuse of the capture path.
fn fits(capacity: usize, need: usize) -> bool {
    capacity >= need && capacity <= need.saturating_mul(2).max(16)
}

/// Buffers of evicted scrollback lines, kept for the next capture. A full scrollback evicts one line per captured
/// line, so reusing those buffers makes steady-state output allocate no line storage. Each kind is capped at
/// `FREE_LIMIT`.
#[derive(Debug, Default)]
pub(super) struct FreeList {
    texts: Vec<String>,
    runs: Vec<Vec<StyleRun>>,
    cells: Vec<Line>,
}

impl FreeList {
    /// Takes back the buffers of an evicted line. The line itself is consumed and its non-reused parts are dropped.
    pub(super) fn reclaim(&mut self, history: History) {
        match history {
            History::Plain(line) => {
                if self.cells.len() < FREE_LIMIT {
                    self.cells.push(line);
                }
            }
            History::Uniform { text, .. } => {
                if self.texts.len() < FREE_LIMIT {
                    self.texts.push(text);
                }
            }
            History::Packed { text, runs } => {
                if self.texts.len() < FREE_LIMIT {
                    self.texts.push(text);
                }
                if self.runs.len() < FREE_LIMIT {
                    self.runs.push(runs);
                }
            }
        }
    }

    /// An empty string with room for `need` bytes, reused when a pooled one fits.
    fn text(&mut self, need: usize) -> String {
        match take_fitting(&mut self.texts, need, std::string::String::capacity) {
            Some(mut text) => {
                text.clear();
                text
            }
            None => String::with_capacity(need),
        }
    }

    /// An empty run list with room for `need` runs, reused when a pooled one fits.
    fn runs(&mut self, need: usize) -> Vec<StyleRun> {
        match take_fitting(&mut self.runs, need, std::vec::Vec::capacity) {
            Some(mut runs) => {
                runs.clear();
                runs
            }
            None => Vec::with_capacity(need),
        }
    }

    /// An empty cell line with room for `need` cells, reused when a pooled one fits.
    fn cells(&mut self, need: usize) -> Line {
        match take_fitting(&mut self.cells, need, std::vec::Vec::capacity) {
            Some(mut cells) => {
                cells.clear();
                cells
            }
            None => Vec::with_capacity(need),
        }
    }
}

/// Removes the most recently pooled buffer that `fits` `need`, searching the whole pool. Buffers that do not fit stay
/// pooled for a later, differently sized request. The pool holds at most `FREE_LIMIT` entries, so the scan is short.
fn take_fitting<T>(pool: &mut Vec<T>, need: usize, capacity: impl Fn(&T) -> usize) -> Option<T> {
    let index = pool
        .iter()
        .rposition(|buffer| fits(capacity(buffer), need))?;
    Some(pool.swap_remove(index))
}

impl History {
    /// Packs `line` (already trimmed, see `history_len`) into the smaller of the three forms, drawing buffers from
    /// `free`. The form is decided from one counting pass before any buffer is taken, so each buffer is allocated
    /// (or reused) at its exact size.
    pub(super) fn pack_in(line: &[Cell], free: &mut FreeList) -> Self {
        let mut text_len: usize = 0;
        let mut groups: usize = 0;
        let mut style: Option<(Color, Color, u16)> = None;
        let mut marked = false;
        for cell in line {
            text_len += cell.ch.len_utf8();
            marked |= cell.mark != 0;
            let next = (cell.fg, cell.bg, cell.attrs);
            if style != Some(next) {
                groups += 1;
                style = Some(next);
            }
        }
        // A line with no cells or a single style packs as text alone; several styles add one run per group. The packed
        // forms keep only the chars, so a line carrying combining marks stays plain to keep them.
        let cost = packed_cost(text_len, groups.max(1));
        if marked || cost >= std::mem::size_of_val(line) {
            let mut cells = free.cells(line.len());
            cells.extend_from_slice(line);
            return Self::Plain(cells);
        }
        let mut text = free.text(text_len);
        // Every char is at least one byte, so equal counts mean all ASCII: the bytes are copied in one exact-size
        // pass that vectorizes, where `String::extend` branches on the UTF-8 width of each char.
        if text_len == line.len() {
            let mut bytes = text.into_bytes();
            bytes.extend(line.iter().map(|cell| cell.ch as u8));
            // Never fails: every byte is ASCII.
            text = String::from_utf8(bytes).unwrap_or_default();
        } else {
            text.extend(line.iter().map(|cell| cell.ch));
        }
        match style {
            Some(current) if groups == 1 => Self::Uniform {
                text,
                fg: current.0,
                bg: current.1,
                attrs: current.2,
            },
            _ => {
                let mut runs = free.runs(groups);
                for cell in line {
                    let next = (cell.fg, cell.bg, cell.attrs);
                    match runs.last_mut() {
                        Some(run) if (run.fg, run.bg, run.attrs) == next => run.len += 1,
                        _ => runs.push(StyleRun {
                            len: 1,
                            fg: next.0,
                            bg: next.1,
                            attrs: next.2,
                        }),
                    }
                }
                Self::Packed { text, runs }
            }
        }
    }

    /// `pack_in` with a throwaway pool, for tests that inspect the packed form directly.
    #[cfg(test)]
    pub(super) fn pack(line: &[Cell]) -> Self {
        Self::pack_in(line, &mut FreeList::default())
    }

    /// The text of a one-style line with no wide-glyph spacers and whether it soft-wraps: exactly one char per
    /// cell and no combining marks, so a copy can take it without decoding cells.
    pub(super) fn uniform_text(&self) -> Option<(&str, bool)> {
        match self {
            Self::Uniform { text, attrs, .. } if attrs & attr::SPACER == 0 => {
                Some((text, attrs & attr::WRAPPED != 0))
            }
            _ => None,
        }
    }

    /// The line's cells, borrowed when stored plain and decoded otherwise.
    pub(super) fn cells(&self) -> Cow<'_, Line> {
        if let Self::Plain(line) = self {
            Cow::Borrowed(line)
        } else {
            let mut out = Line::new();
            self.cells_into(&mut out);
            Cow::Owned(out)
        }
    }

    /// The cells of a plain line, for remapping combining marks. Only plain lines can hold marks: `pack_in` keeps
    /// any line that carries one in this form.
    pub(super) fn plain_cells_mut(&mut self) -> Option<&mut [Cell]> {
        match self {
            Self::Plain(line) => Some(line.as_mut_slice()),
            _ => None,
        }
    }

    /// Whether the line's last cell carries the soft-wrap mark, so its text continues on the next line. Every form
    /// answers without a decode: a uniform line has one style, so its attributes are the last cell's too.
    pub(super) fn is_wrapped(&self) -> bool {
        let last = match self {
            Self::Plain(line) => line.last().map(|cell| cell.attrs),
            Self::Uniform { attrs, .. } => Some(*attrs),
            Self::Packed { runs, .. } => runs.last().map(|run| run.attrs),
        };
        last.is_some_and(|attrs| attrs & attr::WRAPPED != 0)
    }

    /// Bytes this retained line holds in scrollback RAM: the allocated capacity of each buffer, by stored form, plus
    /// `LINE_OVERHEAD`. Shares `packed_cost` with `pack`, and the byte budget evicts what this counts.
    pub(super) fn charged_bytes(&self) -> usize {
        LINE_OVERHEAD
            + match self {
                Self::Plain(line) => line.capacity() * size_of::<Cell>(),
                Self::Uniform { text, .. } => packed_cost(text.capacity(), 1),
                Self::Packed { text, runs } => packed_cost(text.capacity(), runs.capacity()),
            }
    }

    /// Writes the line's cells into `out`, which is cleared first. A scan over the scrollback reuses one buffer
    /// instead of allocating a decoded line per entry.
    pub(super) fn cells_into(&self, out: &mut Line) {
        out.clear();
        match self {
            Self::Plain(line) => out.extend_from_slice(line),
            Self::Uniform {
                text,
                fg,
                bg,
                attrs,
            } => {
                let cell = |ch| Cell {
                    ch,
                    fg: *fg,
                    bg: *bg,
                    attrs: *attrs,
                    mark: 0,
                };
                // ASCII bytes have a known length, so the line is sized once and written without per-cell checks.
                if text.is_ascii() {
                    out.extend(text.bytes().map(|byte| cell(char::from(byte))));
                } else {
                    out.extend(text.chars().map(cell));
                }
            }
            Self::Packed { text, runs } => {
                out.reserve(runs.iter().map(|run| run.len as usize).sum());
                let cell = |run: &StyleRun, ch| Cell {
                    ch,
                    fg: run.fg,
                    bg: run.bg,
                    attrs: run.attrs,
                    mark: 0,
                };
                if text.is_ascii() {
                    // One byte per cell: each run is a slice of the text. `pack_in` makes the run lengths add up to it.
                    let mut rest = text.as_bytes();
                    for run in runs {
                        let (part, tail) = rest.split_at(rest.len().min(run.len as usize));
                        out.extend(part.iter().map(|&byte| cell(run, char::from(byte))));
                        rest = tail;
                    }
                } else {
                    let mut chars = text.chars();
                    for run in runs {
                        for _ in 0..run.len {
                            out.push(cell(run, chars.next().unwrap_or(' ')));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::attr;
    use crate::screen::cell::history_len;

    fn cell(ch: char, fg: Color, attrs: u16) -> Cell {
        Cell {
            ch,
            fg,
            bg: Color::Default,
            attrs,
            mark: 0,
        }
    }

    #[test]
    fn uniform_text_stores_no_run_list_and_round_trips() {
        let line: Line = "hello wörld 世界"
            .chars()
            .map(|c| cell(c, Color::Default, 0))
            .collect();
        let history = History::pack(&line);
        assert!(matches!(history, History::Uniform { .. }));
        assert_eq!(*history.cells(), line);
    }

    #[test]
    fn wide_pair_inside_packed_line_round_trips() {
        let mut line: Line = (0..60).map(|_| cell('a', Color::Default, 0)).collect();
        line[10] = cell('世', Color::Rgb(1, 2, 3), attr::WIDE);
        line[11] = cell(' ', Color::Rgb(1, 2, 3), attr::SPACER);
        let history = History::pack(&line);
        assert!(matches!(history, History::Packed { .. }));
        assert_eq!(*history.cells(), line);
    }

    #[test]
    fn style_churn_falls_back_to_plain_cells() {
        let line: Line = (0..40)
            .map(|i| cell('x', Color::Indexed((i % 2) as u8), 0))
            .collect();
        let history = History::pack(&line);
        assert!(matches!(history, History::Plain(_)));
        assert_eq!(*history.cells(), line);
    }

    #[test]
    fn charged_bytes_uses_the_same_cost_model_as_pack() {
        // The account must charge exactly the cost `pack` compared against the plain-cell size.
        let charged = |history: &History| {
            LINE_OVERHEAD
                + match history {
                    History::Plain(line) => line.capacity() * size_of::<Cell>(),
                    History::Uniform { text, .. } => packed_cost(text.capacity(), 1),
                    History::Packed { text, runs } => packed_cost(text.capacity(), runs.capacity()),
                }
        };

        let uniform_line: Line = "abcdefgh"
            .chars()
            .map(|c| cell(c, Color::Default, 0))
            .collect();
        let uniform = History::pack(&uniform_line);
        assert!(matches!(uniform, History::Uniform { .. }));
        assert_eq!(uniform.charged_bytes(), charged(&uniform));
        assert!(uniform.charged_bytes() < std::mem::size_of_val(uniform_line.as_slice()));

        let mut two_style: Line = "abcdefgh"
            .chars()
            .map(|c| cell(c, Color::Default, 0))
            .collect();
        for c in &mut two_style[4..] {
            c.fg = Color::Indexed(1);
        }
        let packed = History::pack(&two_style);
        assert!(matches!(packed, History::Packed { .. }));
        assert_eq!(packed.charged_bytes(), charged(&packed));
        assert!(packed.charged_bytes() < std::mem::size_of_val(two_style.as_slice()));

        let churn: Line = (0..40)
            .map(|i| cell('x', Color::Indexed((i % 2) as u8), 0))
            .collect();
        let plain = History::pack(&churn);
        assert!(matches!(plain, History::Plain(_)));
        assert_eq!(plain.charged_bytes(), charged(&plain));
    }

    #[test]
    fn trimmed_blank_tail_is_not_charged_to_scrollback() {
        let full: Line = "ccc     "
            .chars()
            .map(|c| cell(c, Color::Default, 0))
            .collect();
        let kept = &full[..history_len(&full)];
        assert_eq!(kept.len(), 3);
        let history = History::pack(kept);
        assert!(matches!(history, History::Uniform { .. }));
        // Eight plain cells would cost more than the packed three-character line.
        assert!(history.charged_bytes() < std::mem::size_of_val(full.as_slice()));
        assert_eq!(history.cells().as_slice(), kept);
    }

    #[test]
    fn an_evicted_text_buffer_is_reused_by_the_next_pack() {
        let mut free = FreeList::default();
        let first: Line = "first line"
            .chars()
            .map(|c| cell(c, Color::Default, 0))
            .collect();
        let second: Line = "other text"
            .chars()
            .map(|c| cell(c, Color::Default, 0))
            .collect();
        let evicted = History::pack_in(&first, &mut free);
        let evicted_ptr = match &evicted {
            History::Uniform { text, .. } => text.as_ptr(),
            other => panic!("expected uniform, got {other:?}"),
        };
        free.reclaim(evicted);
        let reused = History::pack_in(&second, &mut free);
        match &reused {
            History::Uniform { text, .. } => {
                assert_eq!(text.as_ptr(), evicted_ptr, "the evicted buffer is reused");
            }
            other => panic!("expected uniform, got {other:?}"),
        }
        assert_eq!(*reused.cells(), second);
        assert!(free.texts.is_empty(), "the pooled buffer was taken");
    }

    #[test]
    fn a_reused_buffer_is_charged_at_the_capacity_it_holds() {
        // A pooled buffer may be up to double the request. Reusing it keeps that spare capacity, so the ledger must
        // charge the capacity, or the byte budget undercounts the RAM the scrollback really holds.
        let mut free = FreeList::default();
        let long: Line = "abcdefghij"
            .chars()
            .map(|c| cell(c, Color::Default, 0))
            .collect();
        let short: Line = "abcdef"
            .chars()
            .map(|c| cell(c, Color::Default, 0))
            .collect();
        let evicted = History::pack_in(&long, &mut free);
        free.reclaim(evicted);
        let reused = History::pack_in(&short, &mut free);
        match &reused {
            History::Uniform { text, .. } => {
                assert!(
                    text.capacity() > text.len(),
                    "the pooled buffer was reused, spare capacity and all"
                );
                assert_eq!(
                    reused.charged_bytes(),
                    LINE_OVERHEAD + packed_cost(text.capacity(), 1)
                );
            }
            other => panic!("expected uniform, got {other:?}"),
        }
        assert_eq!(*reused.cells(), short);
    }

    #[test]
    fn a_fitting_pool_entry_is_reused_past_entries_that_do_not_fit() {
        // Pool order is [80, 20, 300]. The 80-byte buffer does not fit a 20-byte request and the 20-byte one must
        // not be dropped to make room, so each request below takes its own buffer back.
        let mut free = FreeList::default();
        let eighty = String::with_capacity(80);
        let twenty = String::with_capacity(20);
        let three_hundred = String::with_capacity(300);
        let eighty_ptr = eighty.as_ptr();
        let twenty_ptr = twenty.as_ptr();
        let three_hundred_ptr = three_hundred.as_ptr();
        free.texts.extend([eighty, twenty, three_hundred]);
        assert_eq!(free.text(20).as_ptr(), twenty_ptr);
        assert_eq!(free.text(300).as_ptr(), three_hundred_ptr);
        assert_eq!(free.text(80).as_ptr(), eighty_ptr);
        assert!(
            free.texts.is_empty(),
            "all three pooled buffers were reused"
        );
    }

    #[test]
    fn the_free_list_holds_at_most_free_limit_buffers_per_kind() {
        let mut free = FreeList::default();
        let line: Line = "abcdefgh"
            .chars()
            .map(|c| cell(c, Color::Default, 0))
            .collect();
        for _ in 0..FREE_LIMIT * 3 {
            free.reclaim(History::pack(&line));
        }
        assert_eq!(free.texts.len(), FREE_LIMIT);
    }
}
