//! Terminal state: primary and alternate grids, cursor and pen, scroll region, modes, tab stops, scrollback and
//! the replies the host owes the child (DSR, DA). Input arrives through the `Perform` trait from `parser`.
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::parser::Perform;

mod budget;
mod cell;
mod charset;
mod history;
mod marks;
mod modes;
mod sgr;

use self::budget::ScrollbackShare;
pub use self::budget::{ScrollbackBudget, TOTAL_BYTE_BUDGET};
pub use self::cell::{Cell, Color, Line, Pen, attr};
use self::cell::{blank_line, history_len};
pub use self::charset::char_width;
use self::charset::{dec_graphics, is_combining};
use self::history::History;
use self::marks::MarkTable;
pub use self::modes::{CursorShape, MouseMode};
use self::sgr::extended_color;

/// Longest window title kept from OSC 0/2; longer titles are cut on a character boundary.
const MAX_TITLE_CHARS: usize = 256;

/// Cells all REP sequences together may print per fed batch. One screenful per sequence is not enough:
/// a batch holds hundreds of them, and the dispatch budget only checks between batches.
const REP_BATCH_BUDGET: usize = 65536;

/// Longest a synchronized-output window (DEC private mode 2026) may hold the view. A program that never sends the
/// reset cannot freeze the pane past this; the held frame is then shown as it stands.
pub const SYNC_OUTPUT_TIMEOUT: Duration = Duration::from_millis(150);

/// Newest scrollback lines a width change rewraps. A drag resizes many times a second, so the cost of one change is
/// capped here; older lines keep their width until they return to the grid.
const REFLOW_HISTORY_LINES: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Saved {
    row: usize,
    col: usize,
    pen: Pen,
    g1_graphics: bool,
    use_g1: bool,
}

/// Live-grid rows changed since the last take, as one owned value. Test-only: the renderer uses `take_dirty_into`.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub enum Dirty {
    /// Every row may have changed (scroll, resize, mode switch, reset): rebuild the whole grid.
    All,
    /// Only these live-grid rows (ascending) were written.
    Rows(Vec<usize>),
}

#[derive(Debug)]
pub struct Screen {
    cols: usize,
    rows: usize,
    primary: Vec<Line>,
    alt: Vec<Line>,
    alt_active: bool,
    scrollback: VecDeque<History>,
    /// Buffers of evicted scrollback lines, reused by the next capture.
    history_free: history::FreeList,
    scrollback_limit: usize,
    /// Bytes the retained `scrollback` lines charge, kept in step by `push_history_into` and the paths that pull or
    /// clear lines.
    scrollback_bytes: usize,
    /// This screen's place in the shared scrollback budget. Its byte cap is its current fair share, and the share is
    /// given back when the screen drops.
    share: ScrollbackShare,
    row: usize,
    col: usize,
    wrap_next: bool,
    pen: Pen,
    saved: Option<Saved>,
    alt_saved: Option<Saved>,
    scroll_top: usize,
    scroll_bottom: usize,
    pub autowrap: bool,
    origin: bool,
    insert: bool,
    pub cursor_visible: bool,
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub bracketed_paste: bool,
    pub focus_events: bool,
    pub mouse: MouseMode,
    pub mouse_sgr: bool,
    tabs: Vec<bool>,
    /// Shape the program chose with DECSCUSR; `None` keeps the configured `cursor_style`.
    pub cursor_shape: Option<CursorShape>,
    g0_graphics: bool,
    g1_graphics: bool,
    use_g1: bool,
    pub title: Option<String>,
    /// Directory the shell reported with OSC 7 (`file://host/path`). The window title uses it over a `/proc` probe only
    /// when `cwd_remote` is set; a local report can be stale once a program in the shell changes directory silently.
    pub cwd: Option<std::path::PathBuf>,
    /// Whether the last OSC 7 named another host (an ssh session), where the report is the only view of the directory.
    pub cwd_remote: bool,
    replies: Vec<u8>,
    /// Live-grid rows written since the last `take_dirty`; `dirty_all` covers wholesale changes.
    dirty_rows: Vec<bool>,
    dirty_all: bool,
    /// Lines captured into scrollback since the last `take_scroll_shift`: every visible row moved up by this many,
    /// so a renderer reuses its previous rows instead of rebuilding them.
    scroll_shift: usize,
    /// Lines dropped from the front of a capped scrollback. Every absolute line index renumbers down by this much
    /// without `total_lines` changing, so a renderer must not trust an unchanged window index after it moves.
    scrollback_drops: u64,
    /// Bumped when the scrollback loses lines other than by a capped drop from its front: cleared, or pulled back into
    /// the live grid by a taller window. An absolute index can then name a different line with no drop to show it.
    scrollback_rewinds: u64,
    /// Last graphic character printed, the source for REP (`CSI b`).
    last_char: Option<char>,
    /// Cells REP (`CSI b`) may still print in the current parser batch; refilled by `begin_batch`.
    rep_budget: usize,
    /// Bumped by every change to cell content, scroll, resize or scrollback. Kept across `ESC c`, so it only grows.
    generation: u64,
    /// Combining sequences the cells' `mark` indexes name. Reset by `ESC c`; otherwise reclaimed by `rebuild_marks`.
    marks: MarkTable,
    /// When the open synchronized-output window (DEC private mode 2026) began; `None` while the mode is off. A window
    /// that ran past `SYNC_OUTPUT_TIMEOUT` stays here until the reset, so it cannot hold the view a second time.
    sync_since: Option<Instant>,
}

/// Most zero-width scalars one cell keeps. Further marks are dropped, which bounds what a Zalgo-style line can cost.
const MAX_MARKS_PER_CELL: usize = 8;

/// Whether column `c` has a default tab stop: every eighth column, excluding column 0.
fn default_tab(c: usize) -> bool {
    c % 8 == 0 && c != 0
}

fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(default_tab).collect()
}

impl Screen {
    /// A screen with a budget of its own: alone, it keeps up to `SCREEN_BYTE_BUDGET` of scrollback.
    #[must_use]
    pub fn new(cols: usize, rows: usize, scrollback_limit: usize) -> Self {
        Self::with_budget(
            cols,
            rows,
            scrollback_limit,
            &ScrollbackBudget::new(TOTAL_BYTE_BUDGET),
        )
    }

    /// A screen that shares `budget` with the other live screens. It joins at once, so every share the others hold
    /// shrinks by its portion; `App` trims them to it, and the screen gives its own share back when it drops.
    #[must_use]
    pub fn with_budget(
        cols: usize,
        rows: usize,
        scrollback_limit: usize,
        budget: &Arc<ScrollbackBudget>,
    ) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            primary: vec![blank_line(cols, Color::Default); rows],
            alt: vec![blank_line(cols, Color::Default); rows],
            alt_active: false,
            scrollback: VecDeque::new(),
            history_free: history::FreeList::default(),
            scrollback_limit,
            scrollback_bytes: 0,
            share: budget.join(),
            row: 0,
            col: 0,
            wrap_next: false,
            pen: Pen::default(),
            saved: None,
            alt_saved: None,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            autowrap: true,
            origin: false,
            insert: false,
            cursor_visible: true,
            app_cursor: false,
            app_keypad: false,
            bracketed_paste: false,
            focus_events: false,
            mouse: MouseMode::Off,
            mouse_sgr: false,
            tabs: default_tabs(cols),
            cursor_shape: None,
            g0_graphics: false,
            g1_graphics: false,
            use_g1: false,
            title: None,
            cwd: None,
            cwd_remote: false,
            replies: Vec::new(),
            dirty_rows: vec![false; rows],
            dirty_all: true,
            scroll_shift: 0,
            scrollback_drops: 0,
            scrollback_rewinds: 0,
            last_char: None,
            rep_budget: REP_BATCH_BUDGET,
            generation: 0,
            marks: MarkTable::default(),
            sync_since: None,
        }
    }

    /// Content generation: changes whenever cell text or attributes, scroll position, size or scrollback may have
    /// changed. Equal values mean the visible content is the same as when it was read.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn bump(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// When the open synchronized-output window stops holding the view, or `None` while mode 2026 is off. A deadline
    /// at or before `now` no longer holds; the caller decides, so the window is a pure function of its start.
    #[must_use]
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.sync_since
            .and_then(|since| since.checked_add(SYNC_OUTPUT_TIMEOUT))
    }

    #[must_use]
    pub fn cols(&self) -> usize {
        self.cols
    }

    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows
    }

    #[must_use]
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    #[must_use]
    pub fn alt_active(&self) -> bool {
        self.alt_active
    }

    fn grid(&self) -> &Vec<Line> {
        if self.alt_active {
            &self.alt
        } else {
            &self.primary
        }
    }

    /// One live-grid row, for cell writes that touch only that row.
    fn row_mut(&mut self, row: usize) -> &mut Line {
        self.dirty_rows[row] = true;
        self.bump();
        let grid = if self.alt_active {
            &mut self.alt
        } else {
            &mut self.primary
        };
        &mut grid[row]
    }

    /// Dirty-marked live rows not yet taken (benchmark probe).
    #[cfg(test)]
    #[must_use]
    pub fn pending_dirty_rows(&self) -> usize {
        self.dirty_rows.iter().filter(|dirty| **dirty).count()
    }

    /// Takes the rows changed since the last call, so a renderer rebuilds only those.
    #[cfg(test)]
    pub fn take_dirty(&mut self) -> Dirty {
        let mut rows = Vec::new();
        if self.take_dirty_into(&mut rows) {
            Dirty::All
        } else {
            Dirty::Rows(rows)
        }
    }

    /// Fills `out` with the live rows written since the last take, ascending, and returns whether every row may have
    /// changed. `out` is cleared first, so a renderer keeps one buffer and a frame allocates nothing for the list.
    pub fn take_dirty_into(&mut self, out: &mut Vec<usize>) -> bool {
        out.clear();
        let all = std::mem::take(&mut self.dirty_all);
        // Collect the per-row list even behind `All`: a scroll reuses the shifted rows, and the rows edited in the
        // same batch must still be rebuilt at their new positions. One pass both collects and clears the bitmap.
        drain_dirty(&mut self.dirty_rows, out);
        all
    }

    /// Lines captured into scrollback since the last take. The rows shown last frame moved up by this many, so only
    /// the rows the scroll exposed at the bottom are new; taking it resets the count.
    pub fn take_scroll_shift(&mut self) -> usize {
        std::mem::take(&mut self.scroll_shift)
    }

    fn mark_all(&mut self) {
        // A wholesale change (resize, mode switch, reset) may remap every line, so a pending scroll shift no longer
        // describes the visible rows.
        self.scroll_shift = 0;
        self.dirty_all = true;
        self.bump();
    }

    /// Visible row `row` of the live grid (not scrollback).
    #[must_use]
    pub fn line(&self, row: usize) -> &Line {
        &self.grid()[row]
    }

    /// Absolute line index: scrollback first, then the live grid. Alt screen has no scrollback.
    #[must_use]
    pub fn total_lines(&self) -> usize {
        self.scrollback_len() + self.rows
    }

    #[must_use]
    pub fn scrollback_len(&self) -> usize {
        if self.alt_active {
            0
        } else {
            self.scrollback.len()
        }
    }

    /// Removes saved primary-screen lines while retaining their reusable buffers.
    pub fn clear_scrollback(&mut self) {
        if self.scrollback.is_empty() {
            return;
        }
        while let Some(line) = self.scrollback.pop_front() {
            self.history_free.reclaim(line);
        }
        self.scrollback_bytes = 0;
        // Erasing the saved lines renumbers every absolute line, as ED 3 and a capped drop do; the counter must say so.
        self.scrollback_drops = self.scrollback_drops.saturating_add(1);
        self.scrollback_rewinds = self.scrollback_rewinds.saturating_add(1);
        // The erased lines can no longer name a mark, so the grids alone decide which entries survive.
        self.rebuild_marks();
        self.mark_all();
    }

    /// Reclaims mark-table entries that no line still names. Walks every cell that may carry a mark: both grids and
    /// the plain scrollback lines (packed lines never hold one).
    fn rebuild_marks(&mut self) {
        let cells = self
            .primary
            .iter_mut()
            .chain(self.alt.iter_mut())
            .flatten()
            .chain(
                self.scrollback
                    .iter_mut()
                    .filter_map(History::plain_cells_mut)
                    .flatten(),
            );
        self.marks.rebuild(cells);
    }

    /// How many lines a capped scrollback has dropped from its front. Absolute line indices move down by the
    /// increase, even though `total_lines` stays the same.
    #[must_use]
    pub fn scrollback_drops(&self) -> u64 {
        self.scrollback_drops
    }

    /// How many times the scrollback lost lines other than by a capped drop: cleared, or pulled back into the grid.
    #[must_use]
    pub fn scrollback_rewinds(&self) -> u64 {
        self.scrollback_rewinds
    }

    /// Test helper: appends one already-packed line with the same bound and rebuild token the producers use (see
    /// `push_history_into`, which the resize drain and live scroll call directly).
    #[cfg(test)]
    fn push_history(&mut self, history: History) {
        self.bump();
        Self::push_history_into(
            &mut self.scrollback,
            self.scrollback_limit,
            self.share.screen_cap(),
            &mut self.scrollback_bytes,
            &mut self.scrollback_drops,
            &mut self.history_free,
            history,
        );
    }

    /// Field-wise scrollback push, so a caller holding a borrow of a grid can still record history. An evicted line
    /// returns its buffers to `free` for the next capture. The ring is bounded by both the configured line limit and
    /// `byte_cap` (this screen's share of the budget), so wide lines cannot retain gigabytes.
    fn push_history_into(
        scrollback: &mut VecDeque<History>,
        limit: usize,
        byte_cap: usize,
        bytes: &mut usize,
        drops: &mut u64,
        free: &mut history::FreeList,
        history: History,
    ) {
        *bytes = bytes.saturating_add(history.charged_bytes());
        scrollback.push_back(history);
        Self::enforce_scrollback_bound(scrollback, limit, byte_cap, bytes, drops, free);
    }

    /// Evicts from the front until the ring satisfies both bounds, counting each evicted line as a drop. The newest
    /// line is always kept, even when it alone exceeds `byte_cap`. Every append and every trim goes through here, so
    /// the bound has one owner.
    fn enforce_scrollback_bound(
        scrollback: &mut VecDeque<History>,
        limit: usize,
        byte_cap: usize,
        bytes: &mut usize,
        drops: &mut u64,
        free: &mut history::FreeList,
    ) {
        loop {
            let over_limit = scrollback.len() > limit;
            let over_budget = *bytes > byte_cap && scrollback.len() > 1;
            if !over_limit && !over_budget {
                break;
            }
            let Some(evicted) = scrollback.pop_front() else {
                break;
            };
            *bytes = bytes.saturating_sub(evicted.charged_bytes());
            free.reclaim(evicted);
            *drops = drops.saturating_add(1);
        }
    }

    /// Trims retained scrollback to this screen's current share of the budget. A screen that joins lowers every
    /// other share, so the app calls this on each live screen then; this screen's own pushes keep it inside its share
    /// in between. Evicted lines are counted as drops, so selections and offsets re-sync exactly as after a capped push.
    pub fn trim_scrollback_to_budget(&mut self) {
        let before = self.scrollback.len();
        Self::enforce_scrollback_bound(
            &mut self.scrollback,
            self.scrollback_limit,
            self.share.screen_cap(),
            &mut self.scrollback_bytes,
            &mut self.scrollback_drops,
            &mut self.history_free,
        );
        if self.scrollback.len() != before {
            self.bump();
            self.mark_all();
        }
    }

    #[must_use]
    pub fn line_abs(&self, index: usize) -> Option<Cow<'_, Line>> {
        let history = self.scrollback_len();
        if index < history {
            self.scrollback.get(index).map(History::cells)
        } else {
            self.grid().get(index - history).map(Cow::Borrowed)
        }
    }

    /// The live-grid line at absolute `index`, borrowed without a decode. `None` for a scrollback line (decode it
    /// with `line_abs_into`) or an index past the grid, so a renderer can avoid both a copy and an allocation on the
    /// live view.
    #[must_use]
    pub fn live_line(&self, index: usize) -> Option<&Line> {
        let history = self.scrollback_len();
        if index < history {
            None
        } else {
            self.grid().get(index - history)
        }
    }

    /// Scrollback line `index` as text, when its stored form is one char per cell; see `History::uniform_text`.
    #[must_use]
    pub fn history_text(&self, index: usize) -> Option<(&str, bool)> {
        self.scrollback.get(index)?.uniform_text()
    }

    /// Writes absolute line `index` into `out`, which is cleared first; false when the index is out of range. A walk
    /// over the scrollback reuses one buffer instead of allocating a decoded line per entry.
    pub fn line_abs_into(&self, index: usize, out: &mut Line) -> bool {
        let history = self.scrollback_len();
        if index < history {
            match self.scrollback.get(index) {
                Some(line) => {
                    line.cells_into(out);
                    true
                }
                None => false,
            }
        } else {
            match self.grid().get(index - history) {
                Some(line) => {
                    out.clear();
                    out.extend_from_slice(line);
                    true
                }
                None => false,
            }
        }
    }

    /// Starts a parser batch: refills the REP budget.
    pub fn begin_batch(&mut self) {
        self.rep_budget = REP_BATCH_BUDGET;
    }

    /// Replies the host must write back to the child (cursor reports, device attributes).
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.replies)
    }

    fn reply(&mut self, text: &str) {
        self.replies.extend_from_slice(text.as_bytes());
    }

    /// Resize. A width change on the primary screen rewraps the text (see `reflow_primary`). A height-only change, or
    /// any change on the alternate screen: rows that fall off the top of a shrinking grid move into scrollback so the
    /// cursor stays on screen; growing pulls history back. Columns truncate or pad.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        // A repeated ConfigureNotify for the same size must not rebuild the dirty bitmap or force a full redraw.
        if cols == self.cols && rows == self.rows {
            return;
        }
        let cols_changed = cols != self.cols;
        // A width change on the primary screen rewraps its text: soft-wrapped rows join into logical lines and are
        // split again at the new width. The alternate screen is a full-screen program's canvas and is never rewrapped.
        if cols_changed && !self.alt_active && cols >= 2 {
            let wrap_next = self.reflow_primary(cols, rows);
            self.alt
                .resize_with(rows, || blank_line(cols, Color::Default));
            self.settle_resize(cols, rows, true, wrap_next);
            return;
        }
        // Width padding and truncation only when the column count moves. The alternate grid is blanked and sized on
        // activation (`switch_alt`), so an inactive one keeps its old width instead of paying the same per-line pass
        // on every ConfigureNotify; a height-only resize touches no line buffer at all.
        if cols_changed {
            let blank = Cell::blank(Color::Default);
            for line in &mut self.primary {
                resize_line(line, cols, blank);
            }
            if self.alt_active {
                for line in &mut self.alt {
                    resize_line(line, cols, blank);
                }
            }
        }
        match rows.cmp(&self.rows) {
            Ordering::Less => {
                let excess = self.rows - rows;
                // While the alternate screen is active `self.row` is the program's cursor, not the
                // primary screen's: the rows to push into scrollback follow the saved primary cursor,
                // and that saved row moves with them (it is restored on leaving the alternate screen).
                let anchor = if self.alt_active {
                    self.alt_saved.as_ref().map_or(0, |saved| saved.row)
                } else {
                    self.row
                };
                let shift = excess.min(anchor);
                if shift > 0 {
                    // One drain, packing each departing top line into scrollback as it leaves. The drain borrows only
                    // the primary grid, so the drops need no temporary list of removed lines.
                    for line in self.primary.drain(0..shift) {
                        let packed =
                            History::pack_in(&line[..history_len(&line)], &mut self.history_free);
                        Self::push_history_into(
                            &mut self.scrollback,
                            self.scrollback_limit,
                            self.share.screen_cap(),
                            &mut self.scrollback_bytes,
                            &mut self.scrollback_drops,
                            &mut self.history_free,
                            packed,
                        );
                    }
                    self.primary
                        .extend((0..shift).map(|_| blank_line(cols, Color::Default)));
                    if self.alt_active {
                        if let Some(saved) = self.alt_saved.as_mut() {
                            saved.row = saved.row.saturating_sub(shift);
                        }
                    } else {
                        self.row = self.row.saturating_sub(shift);
                        // The DECSC cursor sits on the same primary line, so it moves up with the content.
                        if let Some(saved) = self.saved.as_mut() {
                            saved.row = saved.row.saturating_sub(shift);
                        }
                    }
                }
            }
            Ordering::Greater => {
                let grow = rows - self.rows;
                // A pulled line keeps its soft-wrap mark through the width change, as a live row does.
                // One capacity for the whole batch: growing the window never reallocates the pull list per row.
                let mut pulled = Vec::with_capacity(grow);
                if !self.alt_active {
                    for _ in 0..grow {
                        let Some(history) = self.scrollback.pop_back() else {
                            break;
                        };
                        self.scrollback_bytes = self
                            .scrollback_bytes
                            .saturating_sub(history.charged_bytes());
                        let mut line = history.cells().into_owned();
                        resize_line(&mut line, cols, Cell::blank(Color::Default));
                        pulled.push(line);
                    }
                }
                if !pulled.is_empty() {
                    self.scrollback_rewinds = self.scrollback_rewinds.saturating_add(1);
                    // Pop from the back gave newest-first; restore chronological order for one front splice.
                    pulled.reverse();
                    let count = pulled.len();
                    self.primary.splice(0..0, pulled);
                    self.row += count;
                    if let Some(saved) = self.saved.as_mut() {
                        saved.row += count;
                    }
                }
                while self.primary.len() < rows {
                    self.primary.push(blank_line(cols, Color::Default));
                }
                while self.alt.len() < rows {
                    self.alt.push(blank_line(cols, Color::Default));
                }
            }
            Ordering::Equal => {}
        }
        self.settle_resize(cols, rows, cols_changed, false);
    }

    /// The last step of a resize, once the grids hold `rows` rows of `cols` columns: keeps the damage bitmap, the tab
    /// stops and the margins in step, and clamps the cursor. `wrap_next` is the cursor's pending-wrap state.
    fn settle_resize(&mut self, cols: usize, rows: usize, cols_changed: bool, wrap_next: bool) {
        self.primary.truncate(rows);
        self.alt.truncate(rows);
        self.cols = cols;
        self.rows = rows;
        // Reuse the damage bitmap: `take_dirty_into` clears it behind `All`, so only its capacity is carried over.
        self.dirty_rows.clear();
        self.dirty_rows.resize(rows, false);
        self.mark_all();
        // A width change keeps every stop the program set or cleared: the columns that survive keep their entry, and
        // only columns added by a widen take the default stop (`alacritty_terminal` `TabStops::resize`, xterm).
        if cols_changed {
            let kept = self.tabs.len();
            self.tabs.truncate(cols);
            self.tabs.extend((kept..cols).map(default_tab));
        }
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.row = self.row.min(rows - 1);
        self.col = self.col.min(cols - 1);
        self.wrap_next = wrap_next;
    }

    /// Rewraps the primary grid and its newest scrollback lines to `cols` columns and fits `rows` rows around the
    /// cursor, which keeps its place in the text. Only the primary screen gets here (`alt_active` is false) and the
    /// old width is still `self.cols`/`self.rows`; `settle_resize` installs the new size afterwards. Returns whether
    /// the cursor waits at the right margin.
    ///
    /// The scrollback lines rewrapped are the newest `REFLOW_HISTORY_LINES` (plus any rows a taller window pulls
    /// back); older lines keep their width and are fitted when they return to the grid, as before. The region starts
    /// at a logical-line boundary, so no line is split across the edge of the region.
    fn reflow_primary(&mut self, cols: usize, rows: usize) -> bool {
        let old_rows = self.rows;
        let grow = rows.saturating_sub(old_rows);
        let mut start = self
            .scrollback
            .len()
            .saturating_sub(REFLOW_HISTORY_LINES.max(grow));
        while start > 0 && self.scrollback[start - 1].is_wrapped() {
            start -= 1;
        }
        // Source rows in order: the rewrapped scrollback, then the grid rows that hold text, the cursor, or a
        // continuation. Rows below that are blank and become blank rows again.
        let mut sources: Vec<Line> = Vec::with_capacity(self.scrollback.len() - start + old_rows);
        for history in self.scrollback.drain(start..) {
            self.scrollback_bytes = self
                .scrollback_bytes
                .saturating_sub(history.charged_bytes());
            let mut line = Line::new();
            history.cells_into(&mut line);
            self.history_free.reclaim(history);
            sources.push(line);
        }
        let region = sources.len();
        let cursor_row = self.row.min(old_rows - 1);
        let saved = self.saved;
        let saved_row = saved.map(|saved| saved.row.min(old_rows - 1));
        let last_content = (0..old_rows)
            .rev()
            .find(|&row| content_len(&self.primary[row]) > 0)
            .unwrap_or(0);
        let mut keep = cursor_row.max(last_content).max(saved_row.unwrap_or(0));
        while keep + 1 < old_rows && is_wrapped_row(&self.primary[keep]) {
            keep += 1;
        }
        sources.extend(self.primary.drain(..=keep));
        let trail = old_rows - 1 - keep;

        // Where the cursor and the saved cursor sit among the sources, with the cell offset each has in its row.
        let cursor_src = region + cursor_row;
        let cursor_end = self.col + usize::from(self.wrap_next);
        let saved_src = saved_row.map(|row| region + row);
        let saved_col = saved.map_or(0, |saved| saved.col);

        let mut rewrapped: Vec<Line> = Vec::with_capacity(sources.len());
        let mut cursor_spot = None;
        let mut saved_spot = None;
        let mut first = 0;
        while first < sources.len() {
            // One logical line: the run of rows joined by the wrap mark, ending at the first row without it.
            let mut last = first;
            while last + 1 < sources.len() && is_wrapped_row(&sources[last]) {
                last += 1;
            }
            let mut cells: Line = Vec::new();
            let mut targets = [usize::MAX; 2];
            #[allow(clippy::needless_range_loop)]
            for row_index in first..=last {
                let row = &sources[row_index];
                let mut take = row.len();
                if row_index == last {
                    // The last row of a line keeps its text and whatever a cursor stands on, not its trailing blanks.
                    let mut need = 0;
                    if row_index == cursor_src {
                        need = cursor_end;
                    }
                    if saved_src == Some(row_index) {
                        need = need.max(saved_col);
                    }
                    take = content_len(row).max(need).min(row.len());
                }
                if row_index == cursor_src {
                    targets[0] = cells.len() + cursor_end;
                }
                if saved_src == Some(row_index) {
                    targets[1] = cells.len() + saved_col;
                }
                cells.extend_from_slice(&row[..take]);
            }
            let mut spots: [Option<Spot>; 2] = [None; 2];
            wrap_line(&cells, cols, &mut rewrapped, &targets, &mut spots);
            if targets[0] != usize::MAX {
                cursor_spot = spots[0];
            }
            if targets[1] != usize::MAX {
                saved_spot = spots[1];
            }
            first = last + 1;
        }
        let cursor = cursor_spot.unwrap_or(Spot {
            row: 0,
            col: 0,
            margin: false,
        });

        // The window keeps its bottom aligned to the text, as a plain height change does, but never pushes the
        // cursor off the top. Trailing blank rows count as rows of the window.
        let total = rewrapped.len() + trail;
        let top = total.saturating_sub(rows).min(cursor.row);
        let end = total.min(top + rows);
        let content = rewrapped.len();
        let mut window: Vec<Line> = Vec::with_capacity(rows);
        for (index, line) in rewrapped.into_iter().enumerate() {
            if index < top {
                let packed = History::pack_in(&line[..history_len(&line)], &mut self.history_free);
                Self::push_history_into(
                    &mut self.scrollback,
                    self.scrollback_limit,
                    self.share.screen_cap(),
                    &mut self.scrollback_bytes,
                    &mut self.scrollback_drops,
                    &mut self.history_free,
                    packed,
                );
            } else if index < end {
                window.push(line);
            }
        }
        window.extend((content..end).map(|_| blank_line(cols, Color::Default)));
        window.resize_with(rows, || blank_line(cols, Color::Default));
        if region > 0 {
            // The rewrapped lines replaced the old ones, so absolute scrollback indices may have moved.
            self.scrollback_rewinds = self.scrollback_rewinds.saturating_add(1);
        }
        self.primary = window;
        self.row = cursor.row - top;
        self.col = cursor.col.min(cols - 1);
        if let (Some(saved), Some(spot)) = (self.saved.as_mut(), saved_spot) {
            saved.row = spot.row.saturating_sub(top).min(rows - 1);
            saved.col = spot.col.min(cols - 1);
        }
        cursor.margin
    }

    fn blank(&self) -> Cell {
        Cell::blank(self.pen.bg)
    }

    fn full_region(&self) -> bool {
        self.scroll_top == 0 && self.scroll_bottom == self.rows - 1
    }

    fn scroll_up(&mut self, count: usize) {
        let capture = self.full_region() && !self.alt_active;
        self.scroll_up_region(count, capture);
    }

    /// Rotates the scroll region up. `capture` sends the departing top lines to scrollback; IL/DL pass `false`
    /// because deleting lines at row 0 of a full-height screen discards them, it does not scroll them off.
    fn scroll_up_region(&mut self, count: usize, capture: bool) {
        self.bump();
        let (top, bottom) = (self.scroll_top, self.scroll_bottom);
        let blank = self.blank();
        let moved = count.min(bottom - top + 1);
        // Rotate the region and blank the row that wrapped to the bottom in place: no per-line row allocation.
        // A captured line shifts the window a scrolled-back view shows; record how far so the renderer moves its
        // rows instead of rebuilding them.
        if capture {
            if !self.dirty_all || self.scroll_shift > 0 {
                self.scroll_shift = self.scroll_shift.saturating_add(moved);
            }
            self.dirty_all = true;
        } else {
            // Only the scrolled region changed; rows outside it (a status line, a fixed header) stay clean.
            self.dirty_rows[top..=bottom].fill(true);
        }
        let grid = if self.alt_active {
            &mut self.alt
        } else {
            &mut self.primary
        };
        for _ in 0..moved {
            let row = lift_top_line(&mut grid[top..=bottom]);
            if capture {
                // The damage bitmap follows the content: a row written before the scroll must be rebuilt where it
                // moved to. The row the scroll blanked is not marked here: `RunCache` rebuilds the rows a reused
                // window exposes itself, and leaving the bitmap free of that mark lets it tell a pure scroll from a
                // batch that also edited rows (which rebuilds instead of rotating).
                self.dirty_rows[top..=bottom].rotate_left(1);
            }
            let packed =
                capture.then(|| History::pack_in(&row[..history_len(row)], &mut self.history_free));
            row.fill(blank);
            if let Some(history) = packed {
                Self::push_history_into(
                    &mut self.scrollback,
                    self.scrollback_limit,
                    self.share.screen_cap(),
                    &mut self.scrollback_bytes,
                    &mut self.scrollback_drops,
                    &mut self.history_free,
                    history,
                );
            }
        }
    }

    fn scroll_down(&mut self, count: usize) {
        self.bump();
        let (top, bottom) = (self.scroll_top, self.scroll_bottom);
        let blank = self.blank();
        // Only the scrolled region changed, so narrow the damage instead of rebuilding the whole grid.
        self.dirty_rows[top..=bottom].fill(true);
        let grid = if self.alt_active {
            &mut self.alt
        } else {
            &mut self.primary
        };
        // Rotate in place and blank the row that wrapped to the top: no row removal, insertion or allocation.
        for _ in 0..count.min(bottom - top + 1) {
            grid[top..=bottom].rotate_right(1);
            let row = &mut grid[top];
            row.fill(blank);
        }
    }

    /// A line feed from the program: the row the cursor leaves really ends, so any soft-wrap mark on it is cleared.
    fn linefeed(&mut self) {
        self.set_wrap_mark(self.row, false);
        self.step_down();
    }

    /// Autowrap at the right margin: the row the cursor leaves continues on the next row, so it gets the soft-wrap mark.
    fn autowrap_linefeed(&mut self) {
        self.set_wrap_mark(self.row, true);
        self.step_down();
    }

    /// Topmost row CUU/CPL may reach from `row`: the region top when `row` is inside the region, else the screen top.
    fn up_floor(&self, row: usize) -> usize {
        if row >= self.scroll_top && row <= self.scroll_bottom {
            self.scroll_top
        } else {
            0
        }
    }

    /// Bottommost row CUD/CNL may reach from `row`: the region bottom when `row` is above it, else the screen bottom.
    fn down_ceiling(&self, row: usize) -> usize {
        if row <= self.scroll_bottom {
            self.scroll_bottom
        } else {
            self.rows - 1
        }
    }

    /// Moves the cursor down one row, scrolling the region when it is at the bottom.
    fn step_down(&mut self) {
        if self.row == self.scroll_bottom {
            self.scroll_up(1);
        } else if self.row + 1 < self.rows {
            self.row += 1;
        }
    }

    /// Sets or clears the soft-wrap mark on live row `row`, its last cell. A mark is not a content change, so the row
    /// is not marked dirty: the glyphs and attributes drawn stay the same.
    fn set_wrap_mark(&mut self, row: usize, on: bool) {
        let last = self.cols - 1;
        let grid = if self.alt_active {
            &mut self.alt
        } else {
            &mut self.primary
        };
        let cell = &mut grid[row][last];
        if on {
            cell.attrs |= attr::WRAPPED;
        } else {
            cell.attrs &= !attr::WRAPPED;
        }
    }

    fn reverse_index(&mut self) {
        if self.row == self.scroll_top {
            self.scroll_down(1);
        } else {
            self.row = self.row.saturating_sub(1);
        }
    }

    /// IL/DL: scrolls the region from `row` down (insert) or up (delete). Rows outside the scroll region are left alone.
    fn scroll_from(&mut self, row: usize, count: usize, down: bool) {
        if row < self.scroll_top || row > self.scroll_bottom {
            return;
        }
        let saved_top = self.scroll_top;
        self.scroll_top = row;
        if down {
            self.scroll_down(count);
        } else {
            self.scroll_up_region(count, false);
        }
        self.scroll_top = saved_top;
        self.col = 0;
        self.wrap_next = false;
    }

    fn set_cursor(&mut self, row: usize, col: usize) {
        let (top, bottom) = if self.origin {
            (self.scroll_top, self.scroll_bottom)
        } else {
            (0, self.rows - 1)
        };
        let row = if self.origin {
            (top + row).min(bottom)
        } else {
            row.min(bottom)
        };
        self.row = row;
        self.col = col.min(self.cols - 1);
        self.wrap_next = false;
    }

    fn erase_cells(&mut self, row: usize, from: usize, to: usize) {
        let blank = self.blank();
        let to = to.min(self.cols);
        let from = from.min(to);
        if self.grid()[row][from..to].iter().all(|cell| *cell == blank) {
            return;
        }
        let line = self.row_mut(row);
        line[from..to].fill(blank);
        // The erase cut the line at both ends: a wide glyph split there lost one of its two cells.
        repair_wide_at(line, from);
        repair_wide_at(line, to);
    }

    fn erase_lines(&mut self, from: usize, to: usize) {
        let blank = self.blank();
        for row in from..to.min(self.rows) {
            if self.grid()[row].iter().any(|cell| *cell != blank) {
                // Fill the kept line buffer instead of replacing it with a fresh allocation per erased row.
                self.row_mut(row).fill(blank);
            }
        }
    }

    /// Zero-width scalars attached to `cell`, in order. Empty for an ordinary cell (`mark` 0).
    #[must_use]
    pub fn combining_marks(&self, cell: &Cell) -> &[char] {
        self.marks.get(cell.mark)
    }

    /// Attaches a combining scalar to the cell it modifies: the cell before the cursor, or the last cell of a line
    /// waiting to wrap, with a WIDE lead taken in place of its SPACER. A line start has no base, so the scalar is
    /// dropped, as every zero-width scalar was before.
    fn attach_mark(&mut self, mark: char) {
        let row = self.row;
        let mut base = if self.wrap_next {
            self.col
        } else if self.col > 0 {
            self.col - 1
        } else {
            return;
        };
        if self.grid()[row][base].attrs & attr::SPACER != 0 && base > 0 {
            base -= 1;
        }
        // A full table is reclaimed before the base's index is read: a rebuild renumbers every index.
        if self.marks.wants_rebuild() {
            self.rebuild_marks();
        }
        // The extended sequence is built on the stack and looked up before anything is copied to the heap, so a scalar
        // whose sequence is already interned (the common case in Indic or Thai text) allocates nothing.
        let existing = self.combining_marks(&self.grid()[row][base]);
        let len = existing.len();
        if len >= MAX_MARKS_PER_CELL {
            return;
        }
        let mut seq = ['\0'; MAX_MARKS_PER_CELL];
        seq[..len].copy_from_slice(existing);
        seq[len] = mark;
        let Some(index) = self.marks.intern(&seq[..=len]) else {
            return;
        };
        self.row_mut(row)[base].mark = index;
    }

    fn put_char(&mut self, c: char) {
        // A wide glyph needs two cells, but a one-column grid has only one: clamp the width so the write stays
        // inside the line and the glyph is stored as a single cell without a WIDE/SPACER pair.
        let width = char_width(c).min(self.cols);
        if width == 0 {
            if is_combining(c) {
                self.attach_mark(c);
            }
            return;
        }
        if self.wrap_next && self.autowrap {
            self.col = 0;
            self.autowrap_linefeed();
            self.wrap_next = false;
        }
        if self.col + width > self.cols {
            if !self.autowrap {
                return;
            }
            self.col = 0;
            self.autowrap_linefeed();
        }
        let row = self.row;
        let col = self.col;
        let pen = self.pen;
        let cols = self.cols;
        if self.insert {
            let line = self.row_mut(row);
            line.truncate(cols - width);
            for _ in 0..width {
                line.insert(col, Cell::blank(pen.bg));
            }
            line.truncate(cols);
            // The shift cuts a pair in three places: the new gap at `col` can strand a lead before it, the old spacer
            // now sits just past the gap with a blank before it, and the right margin may have dropped a spacer.
            repair_wide_at(line, col);
            repair_wide_at(line, col + width);
            repair_wide_at(line, cols);
        }
        // Rewriting a cell with the same content changes nothing, so the row stays clean (an htop-style repaint writes
        // the same text every tick).
        let cell = Cell {
            ch: c,
            fg: pen.fg,
            bg: pen.bg,
            attrs: pen.attrs | if width == 2 { attr::WIDE } else { 0 },
            mark: 0,
        };
        let spacer = Cell {
            ch: ' ',
            fg: pen.fg,
            bg: pen.bg,
            attrs: attr::SPACER | pen.attrs,
            mark: 0,
        };
        let grid = self.grid();
        let unchanged =
            !self.insert && grid[row][col] == cell && (width == 1 || grid[row][col + 1] == spacer);
        if !unchanged {
            let line = self.row_mut(row);
            if line[col].attrs & attr::SPACER != 0 && col > 0 {
                line[col - 1] = Cell::blank(line[col - 1].bg);
            }
            if line[col].attrs & attr::WIDE != 0 && col + 1 < cols {
                line[col + 1] = Cell::blank(line[col + 1].bg);
            }
            // A wide glyph whose lead sits on the second cell of this write loses that lead, so its spacer is cut off.
            if width == 2 && line[col + 1].attrs & attr::WIDE != 0 && col + 2 < cols {
                line[col + 2] = Cell::blank(line[col + 2].bg);
            }
            line[col] = cell;
            if width == 2 {
                line[col + 1] = spacer;
            }
        }
        self.col += width;
        if self.col >= cols {
            self.col = cols - 1;
            self.wrap_next = self.autowrap;
        } else {
            self.wrap_next = false;
        }
    }

    fn next_tab(&self, col: usize) -> usize {
        (col + 1..self.cols)
            .find(|c| self.tabs[*c])
            .unwrap_or(self.cols - 1)
    }

    fn set_mode(&mut self, private: bool, code: u16, on: bool) {
        if !private {
            if code == 4 {
                self.insert = on;
            }
            return;
        }
        match code {
            1 => self.app_cursor = on,
            6 => {
                self.origin = on;
                self.set_cursor(0, 0);
            }
            7 => self.autowrap = on,
            25 => self.cursor_visible = on,
            1000 => self.mouse = if on { MouseMode::Press } else { MouseMode::Off },
            1002 => self.mouse = if on { MouseMode::Drag } else { MouseMode::Off },
            1003 => self.mouse = if on { MouseMode::Any } else { MouseMode::Off },
            1004 => self.focus_events = on,
            1006 => self.mouse_sgr = on,
            2004 => self.bracketed_paste = on,
            2026 => self.set_sync_output(on),
            47 | 1047 => self.switch_alt(on, false),
            1049 => self.switch_alt(on, true),
            _ => {}
        }
    }

    /// Opens or closes a synchronized-output window. An open window keeps its start: a repeated set does not extend it,
    /// so a program that sets the mode every frame and never resets it gets one bounded hold, not a hold per frame.
    fn set_sync_output(&mut self, on: bool) {
        self.sync_since = if on {
            self.sync_since.or_else(|| Some(Instant::now()))
        } else {
            None
        };
    }

    fn set_modes(&mut self, private: bool, params: &[Vec<u16>], on: bool) {
        for group in params {
            self.set_mode(private, group.first().copied().unwrap_or(0), on);
        }
    }

    fn switch_alt(&mut self, on: bool, save_cursor: bool) {
        if on == self.alt_active {
            return;
        }
        self.mark_all();
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        if on {
            // Always replace: a record left by an earlier entry (1049, then 47) must not survive.
            self.alt_saved = save_cursor.then(|| self.save_state());
            self.alt_active = true;
            // Blank the retained lines instead of reallocating the whole alternate grid on every switch.
            let blank = Cell::blank(Color::Default);
            for line in &mut self.alt {
                line.clear();
                line.resize(self.cols, blank);
            }
        } else {
            self.alt_active = false;
            let saved = self.alt_saved.take();
            if save_cursor && let Some(saved) = saved {
                self.restore_state(saved);
            }
        }
        self.wrap_next = false;
    }

    fn save_state(&self) -> Saved {
        Saved {
            row: self.row,
            col: self.col,
            pen: self.pen,
            g1_graphics: self.g1_graphics,
            use_g1: self.use_g1,
        }
    }

    fn restore_state(&mut self, saved: Saved) {
        self.row = saved.row.min(self.rows - 1);
        self.col = saved.col.min(self.cols - 1);
        self.pen = saved.pen;
        self.g1_graphics = saved.g1_graphics;
        self.use_g1 = saved.use_g1;
        self.wrap_next = false;
    }

    fn sgr(&mut self, params: &[Vec<u16>]) {
        if params.is_empty() {
            self.pen = Pen::default();
            return;
        }
        let mut index = 0;
        while index < params.len() {
            let group = &params[index];
            let code = group.first().copied().unwrap_or(0);
            match code {
                0 => self.pen = Pen::default(),
                1 => self.pen.attrs |= attr::BOLD,
                2 => self.pen.attrs |= attr::DIM,
                3 => self.pen.attrs |= attr::ITALIC,
                4 => {
                    let style = group.get(1).copied().unwrap_or(1);
                    if style == 0 {
                        self.pen.attrs &= !attr::UNDERLINE;
                    } else {
                        self.pen.attrs |= attr::UNDERLINE;
                    }
                }
                7 => self.pen.attrs |= attr::INVERSE,
                5 => self.pen.attrs |= attr::BLINK,
                8 => self.pen.attrs |= attr::HIDDEN,
                9 => self.pen.attrs |= attr::STRIKE,
                22 => self.pen.attrs &= !(attr::BOLD | attr::DIM),
                25 => self.pen.attrs &= !attr::BLINK,
                28 => self.pen.attrs &= !attr::HIDDEN,
                53 => self.pen.attrs |= attr::OVERLINE,
                55 => self.pen.attrs &= !attr::OVERLINE,
                23 => self.pen.attrs &= !attr::ITALIC,
                24 => self.pen.attrs &= !attr::UNDERLINE,
                27 => self.pen.attrs &= !attr::INVERSE,
                29 => self.pen.attrs &= !attr::STRIKE,
                30..=37 => self.pen.fg = Color::Indexed((code - 30) as u8),
                39 => self.pen.fg = Color::Default,
                40..=47 => self.pen.bg = Color::Indexed((code - 40) as u8),
                49 => self.pen.bg = Color::Default,
                90..=97 => self.pen.fg = Color::Indexed((code - 90 + 8) as u8),
                100..=107 => self.pen.bg = Color::Indexed((code - 100 + 8) as u8),
                // Underline colour (58) has no pen slot, but its operands must still be consumed: a semicolon-form
                // `58;2;r;g;b` otherwise applies `2` (dim) and any `0` channel (full reset) as SGR codes.
                38 | 48 | 58 => {
                    let (color, consumed) = extended_color(group, params, index);
                    match (code, color) {
                        (38, Some(color)) => self.pen.fg = color,
                        (48, Some(color)) => self.pen.bg = color,
                        _ => {}
                    }
                    index += consumed + 1;
                    continue;
                }
                _ => {}
            }
            index += 1;
        }
    }

    fn dsr_position(&self) -> String {
        let (row, col) = if self.origin {
            (self.row.saturating_sub(self.scroll_top), self.col)
        } else {
            (self.row, self.col)
        };
        format!("\x1b[{};{}R", row + 1, col + 1)
    }
}

/// Where a cursor lands after a rewrap: the row of the rewrapped rows, its column, and whether it waits at the right
/// margin for the next print (the pending-wrap state).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Spot {
    row: usize,
    col: usize,
    margin: bool,
}

/// Cells of `line` up to the last one that is not a default blank; 0 for a blank line.
fn content_len(line: &[Cell]) -> usize {
    let blank = Cell::blank(Color::Default);
    line.iter()
        .rposition(|cell| *cell != blank)
        .map_or(0, |last| last + 1)
}

/// Whether a row's text continues on the next row: the soft-wrap mark sits on its last cell.
fn is_wrapped_row(line: &[Cell]) -> bool {
    line.last()
        .is_some_and(|cell| cell.attrs & attr::WRAPPED != 0)
}

/// Sets every unresolved spot whose offset is at most `upto` to `spot`. Offsets are visited in order, so a spot takes
/// the first position whose cell index reaches it.
fn note_spots(targets: &[usize], spots: &mut [Option<Spot>], upto: usize, spot: Spot) {
    for (target, slot) in targets.iter().zip(spots.iter_mut()) {
        if slot.is_none() && *target <= upto {
            *slot = Some(spot);
        }
    }
}

/// Closes a full row: pads it to `width` and sets the wrap mark on its last cell, since the text goes on below.
fn close_row(row: &mut Line, width: usize) {
    row.resize(width, Cell::blank(Color::Default));
    if let Some(last) = row.last_mut() {
        last.attrs |= attr::WRAPPED;
    }
}

/// Lays one logical line out at `width` columns, appending its rows to `out`. A double-width character never
/// straddles the margin: it moves whole to the next row and the margin cell stays blank, as the write path does.
/// `targets` are cell offsets into `cells` (`usize::MAX` for none); each one's position is written to the matching
/// entry of `spots`. A position at the end of a full row is the right margin, where the cursor waits to wrap.
fn wrap_line(
    cells: &[Cell],
    width: usize,
    out: &mut Vec<Line>,
    targets: &[usize],
    spots: &mut [Option<Spot>],
) {
    let mut row: Line = Vec::with_capacity(width);
    let mut index = 0;
    while index < cells.len() {
        let wide = width >= 2
            && cells[index].attrs & attr::WIDE != 0
            && cells
                .get(index + 1)
                .is_some_and(|next| next.attrs & attr::SPACER != 0);
        let unit = if wide { 2 } else { 1 };
        if row.len() + unit > width {
            close_row(&mut row, width);
            out.push(std::mem::replace(&mut row, Vec::with_capacity(width)));
        }
        note_spots(
            targets,
            spots,
            index,
            Spot {
                row: out.len(),
                col: row.len(),
                margin: false,
            },
        );
        for cell in &cells[index..index + unit] {
            // The wrap mark belongs to a row's last cell only; a moved cell must not carry it into the middle.
            row.push(Cell {
                attrs: cell.attrs & !attr::WRAPPED,
                ..*cell
            });
        }
        index += unit;
    }
    let margin = row.len() == width;
    let end = Spot {
        row: out.len(),
        col: if margin { width - 1 } else { row.len() },
        margin,
    };
    note_spots(targets, spots, cells.len(), end);
    row.resize(width, Cell::blank(Color::Default));
    out.push(row);
}

/// Pads or cuts `line` to `cols` cells and keeps its soft-wrap mark on the new last cell. The mark only means
/// something on the last cell, so a mark a shift left mid-line is cleared first and cannot become one later.
fn resize_line(line: &mut Line, cols: usize, blank: Cell) {
    let wrapped = line
        .last()
        .is_some_and(|cell| cell.attrs & attr::WRAPPED != 0);
    for cell in line.iter_mut() {
        cell.attrs &= !attr::WRAPPED;
    }
    line.resize(cols, blank);
    repair_wide_at(line, cols);
    if wrapped && let Some(last) = line.last_mut() {
        last.attrs |= attr::WRAPPED;
    }
}

/// Repairs a double-width pair cut at `boundary`, the seam between cells `boundary - 1` and `boundary`: a WIDE
/// lead whose SPACER is gone, or a SPACER whose lead is gone, becomes blank with its background kept, exactly as
/// the write paths blank the orphan half. Only the two cells the seam separates are read, so a line without a
/// wide glyph there is left untouched.
fn repair_wide_at(line: &mut Line, boundary: usize) {
    let boundary = boundary.min(line.len());
    let lead = boundary.saturating_sub(1);
    if boundary > 0
        && line[lead].attrs & attr::WIDE != 0
        && (boundary == line.len() || line[boundary].attrs & attr::SPACER == 0)
    {
        line[lead] = Cell::blank(line[lead].bg);
    }
    if boundary < line.len()
        && line[boundary].attrs & attr::SPACER != 0
        && (boundary == 0 || line[boundary - 1].attrs & attr::WIDE == 0)
    {
        line[boundary] = Cell::blank(line[boundary].bg);
    }
}

/// Moves the live rows flagged in `bits` into `out`, ascending, and clears the flags.
#[inline]
pub(crate) fn drain_dirty(bits: &mut [bool], out: &mut Vec<usize>) {
    for (row, dirty) in bits.iter_mut().enumerate() {
        if *dirty {
            *dirty = false;
            out.push(row);
        }
    }
}

/// Rotates a non-empty scroll region up one line and returns the departing line, now at the bottom.
#[inline]
pub(crate) fn lift_top_line(region: &mut [Line]) -> &mut Line {
    region.rotate_left(1);
    let last = region.len() - 1;
    &mut region[last]
}

/// Whether writing `bytes` with `template`'s style would change any of `cells`.
#[inline]
pub(crate) fn run_differs(cells: &[Cell], bytes: &[u8], template: Cell) -> bool {
    cells.iter().zip(bytes).any(|(cell, &byte)| {
        *cell
            != Cell {
                ch: char::from(byte),
                ..template
            }
    })
}

/// Writes one ASCII byte per cell. Zipped slices: the range is checked once, not per cell.
#[inline]
pub(crate) fn fill_ascii(cells: &mut [Cell], bytes: &[u8], template: Cell) {
    for (cell, &byte) in cells.iter_mut().zip(bytes) {
        *cell = Cell {
            ch: char::from(byte),
            ..template
        };
    }
}

impl Perform for Screen {
    fn print(&mut self, c: char) {
        let c = if (self.use_g1 && self.g1_graphics) || (!self.use_g1 && self.g0_graphics) {
            if ('\u{5f}'..='\u{7e}').contains(&c) {
                dec_graphics(c)
            } else {
                c
            }
        } else {
            c
        };
        self.put_char(c);
        self.last_char = Some(c);
    }

    fn print_ascii(&mut self, bytes: &[u8]) {
        // DEC graphics remaps printable ASCII to box glyphs, and insert mode shifts the rest of the line per
        // character: both keep the per-character path.
        if self.insert || (self.use_g1 && self.g1_graphics) || (!self.use_g1 && self.g0_graphics) {
            for &byte in bytes {
                self.print(char::from(byte));
            }
            return;
        }
        let mut rest = bytes;
        while !rest.is_empty() {
            // Same wrap rule as `put_char`, once per run instead of once per cell.
            if self.wrap_next && self.autowrap {
                self.col = 0;
                self.autowrap_linefeed();
                self.wrap_next = false;
            }
            let (row, col, cols, pen) = (self.row, self.col, self.cols, self.pen);
            let Some(free) = cols.checked_sub(col).filter(|free| *free > 0) else {
                // A cursor past the last column (it cannot normally happen) keeps the exact per-char behaviour.
                self.print(char::from(rest[0]));
                rest = &rest[1..];
                continue;
            };
            let take = rest.len().min(free);
            let template = Cell {
                ch: ' ',
                fg: pen.fg,
                bg: pen.bg,
                attrs: pen.attrs,
                mark: 0,
            };
            let (changed, left_spacer, right_wide) = {
                let grid = if self.alt_active {
                    &self.alt
                } else {
                    &self.primary
                };
                let line = &grid[row];
                let changed = run_differs(&line[col..col + take], &rest[..take], template);
                if changed {
                    // Overwriting the spacer (or the lead) of a wide glyph at either edge of the run leaves its
                    // partner behind, so blank it the way `put_char` does.
                    (
                        true,
                        col > 0 && line[col].attrs & attr::SPACER != 0,
                        col + take < cols && line[col + take - 1].attrs & attr::WIDE != 0,
                    )
                } else {
                    (false, false, false)
                }
            };
            if changed {
                // One dirty mark for the whole run, then a straight stretch of cells.
                let line = self.row_mut(row);
                if left_spacer {
                    line[col - 1] = Cell::blank(line[col - 1].bg);
                }
                fill_ascii(&mut line[col..col + take], &rest[..take], template);
                if right_wide {
                    line[col + take] = Cell::blank(line[col + take].bg);
                }
            }
            self.col = col + take;
            if self.col >= cols {
                self.col = cols - 1;
                self.wrap_next = self.autowrap;
            } else {
                self.wrap_next = false;
            }
            self.last_char = Some(char::from(rest[take - 1]));
            rest = &rest[take..];
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            // BEL (0x07) is consumed with no visible effect: no visual or audible bell.
            0x07 => {}
            0x08 => {
                self.col = self.col.saturating_sub(1);
                self.wrap_next = false;
            }
            0x09 => {
                self.col = self.next_tab(self.col);
                self.wrap_next = false;
            }
            0x0a..=0x0c => {
                self.linefeed();
                self.wrap_next = false;
            }
            0x0d => {
                self.col = 0;
                self.wrap_next = false;
            }
            0x0e => self.use_g1 = true,
            0x0f => self.use_g1 = false,
            _ => {}
        }
    }

    fn csi(&mut self, prefix: Option<u8>, params: &[Vec<u16>], intermediates: &[u8], action: u8) {
        let p = |i: usize| params.get(i).and_then(|g| g.first()).copied().unwrap_or(0) as usize;
        let n1 = |i: usize| p(i).max(1);
        let (row, col) = (self.row, self.col);
        match (prefix, intermediates, action) {
            (None, [], b'A') => {
                self.row = row.saturating_sub(n1(0)).max(self.up_floor(row));
                self.wrap_next = false;
            }
            (None, [], b'B' | b'e') => {
                self.row = (row + n1(0)).min(self.down_ceiling(row));
                self.wrap_next = false;
            }
            (None, [], b'C' | b'a') => {
                self.col = (col + n1(0)).min(self.cols - 1);
                self.wrap_next = false;
            }
            (None, [], b'D') => {
                self.col = col.saturating_sub(n1(0));
                self.wrap_next = false;
            }
            // CNL/CPL are CUD/CUU plus CR, so they stop at the scroll margins like CUD/CUU do.
            (None, [], b'E') => {
                self.row = (row + n1(0)).min(self.down_ceiling(row));
                self.col = 0;
                self.wrap_next = false;
            }
            (None, [], b'F') => {
                self.row = row.saturating_sub(n1(0)).max(self.up_floor(row));
                self.col = 0;
                self.wrap_next = false;
            }
            (None, [], b'G' | b'`') => {
                self.col = (n1(0) - 1).min(self.cols - 1);
                self.wrap_next = false;
            }
            (None, [], b'd') => self.set_cursor(n1(0) - 1, col),
            (None, [], b'H' | b'f') => self.set_cursor(n1(0) - 1, n1(1) - 1),
            (None, [], b'I') => {
                for _ in 0..n1(0).min(self.cols) {
                    self.col = self.next_tab(self.col);
                }
                self.wrap_next = false;
            }
            (None, [], b'Z') => {
                for _ in 0..n1(0).min(self.cols) {
                    self.col = (0..self.col).rev().find(|c| self.tabs[*c]).unwrap_or(0);
                }
                self.wrap_next = false;
            }
            // TBC: `CSI g` clears the stop at the cursor, `CSI 3 g` clears every stop. Other parameters are ignored.
            (None, [], b'g') => match p(0) {
                0 => self.tabs[col] = false,
                3 => self.tabs.fill(false),
                _ => {}
            },
            (None, [], b'J') => match p(0) {
                0 => {
                    self.erase_cells(row, col, self.cols);
                    self.erase_lines(row + 1, self.rows);
                }
                1 => {
                    self.erase_lines(0, row);
                    self.erase_cells(row, 0, col + 1);
                }
                2 => self.erase_lines(0, self.rows),
                // ED 3 erases only the saved lines (xterm: "Erase Saved Lines"); the visible screen stays.
                3 => self.clear_scrollback(),
                _ => {}
            },
            (None, [], b'K') => match p(0) {
                0 => self.erase_cells(row, col, self.cols),
                1 => self.erase_cells(row, 0, col + 1),
                2 => self.erase_cells(row, 0, self.cols),
                _ => {}
            },
            (None, [], b'X') => self.erase_cells(row, col, col + n1(0)),
            (None, [], b'b') => {
                if let Some(c) = self.last_char {
                    // One screenful is the most a repeat can visibly change; the parameter itself
                    // saturates at 65535, so an unclamped REP would scroll hundreds of lines
                    // (each pushing a history row) from ten input bytes.
                    let count = n1(0)
                        .min(self.cols.saturating_mul(self.rows))
                        .min(self.rep_budget);
                    self.rep_budget -= count;
                    for _ in 0..count {
                        self.put_char(c);
                    }
                }
            }
            (None, [], b'L') => self.scroll_from(row, n1(0), true),
            (None, [], b'M') => self.scroll_from(row, n1(0), false),
            (None, [], b'P') => {
                // Delete `count` cells at the cursor in one drain and pad the tail: the repeated `remove` shifted
                // the rest of the line once per deleted cell, so a full-width delete cost cols squared moves.
                let blank = self.blank();
                let cols = self.cols;
                let count = n1(0).min(cols - col);
                let line = self.row_mut(row);
                line.drain(col..col + count);
                line.resize(cols, blank);
                // Everything after the cursor moved left, so only the cut at the cursor can split a pair.
                repair_wide_at(line, col);
            }
            (None, [], b'@') => {
                // Insert `count` blanks at the cursor with one move: shift the kept tail right, then fill the gap.
                let blank = self.blank();
                let cols = self.cols;
                let count = n1(0).min(cols - col);
                let line = self.row_mut(row);
                line.copy_within(col..cols - count, col + count);
                line[col..col + count].fill(blank);
                // The shifted tail keeps its internal pairs; the two new cuts and the clipped right edge can split one.
                repair_wide_at(line, col);
                repair_wide_at(line, col + count);
                repair_wide_at(line, cols);
            }
            (None, [], b'S') => self.scroll_up(n1(0)),
            (None, [], b'T') => self.scroll_down(n1(0)),
            (None, [], b'c') if p(0) == 0 => self.reply("\x1b[?62;22c"),
            (Some(b'>'), [], b'c') => self.reply("\x1b[>1;10;0c"),
            (None, [], b'n') => match p(0) {
                5 => self.reply("\x1b[0n"),
                6 => {
                    let report = self.dsr_position();
                    self.reply(&report);
                }
                _ => {}
            },
            (None, [], b'm') => self.sgr(params),
            (None, [], b'r') => {
                let top = n1(0) - 1;
                // A bottom margin past the last row is clamped to it, not allowed to void the whole sequence.
                let bottom = if p(1) == 0 {
                    self.rows - 1
                } else {
                    (p(1) - 1).min(self.rows - 1)
                };
                if top < bottom {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                    self.set_cursor(0, 0);
                }
            }
            (None, [], b's') => self.saved = Some(self.save_state()),
            (None, [], b'u') => {
                if let Some(saved) = self.saved {
                    self.restore_state(saved);
                }
            }
            (None, [], b'h' | b'l') => self.set_modes(false, params, action == b'h'),
            (Some(b'?'), [], b'h' | b'l') => self.set_modes(true, params, action == b'h'),
            (None, [b' '], b'q') => {
                // Blink is not stored: the renderer draws a steady shape. 0 restores the configured default.
                self.cursor_shape = match p(0) {
                    0 => None,
                    1..=2 => Some(CursorShape::Block),
                    3 | 4 => Some(CursorShape::Underline),
                    5 | 6 => Some(CursorShape::Bar),
                    _ => return,
                };
            }
            _ => {}
        }
    }

    fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
        match (intermediates, final_byte) {
            ([], b'7') => self.saved = Some(self.save_state()),
            ([], b'8') => match self.saved {
                Some(saved) => self.restore_state(saved),
                None => self.set_cursor(0, 0),
            },
            ([], b'D') => {
                self.linefeed();
            }
            ([], b'E') => {
                self.col = 0;
                self.linefeed();
            }
            ([], b'M') => self.reverse_index(),
            ([], b'H') => self.tabs[self.col] = true,
            ([], b'c') => {
                let (cols, rows, limit) = (self.cols, self.rows, self.scrollback_limit);
                let title = self.title.take();
                let cwd = self.cwd.take();
                let cwd_remote = self.cwd_remote;
                let replies = std::mem::take(&mut self.replies);
                let rep_budget = self.rep_budget;
                let generation = self.generation;
                let drops = self.scrollback_drops;
                let rewinds = self.scrollback_rewinds;
                // The fresh screen joins the same shared budget. A new one would leave the app's count one short, and
                // every other screen's share would overshoot the total.
                let budget = self.share.budget();
                *self = Self::with_budget(cols, rows, limit, &budget);
                self.replies = replies;
                self.rep_budget = rep_budget;
                self.title = title;
                self.cwd = cwd;
                self.cwd_remote = cwd_remote;
                // The fresh screen starts at zero; keep the counters running so no earlier key can match again.
                self.generation = generation.wrapping_add(1);
                // Clearing scrollback renumbers every absolute line, exactly like a capped drop (ED 3 counts
                // one too), so the drop count keeps growing instead of jumping back to zero.
                self.scrollback_drops = drops.saturating_add(1);
                self.scrollback_rewinds = rewinds.saturating_add(1);
            }
            ([], b'=') => self.app_keypad = true,
            ([], b'>') => self.app_keypad = false,
            ([b'('], b'0') => self.g0_graphics = true,
            ([b'('], b'B') => self.g0_graphics = false,
            ([b')'], b'0') => self.g1_graphics = true,
            ([b')'], b'B') => self.g1_graphics = false,
            _ => {}
        }
    }

    fn osc(&mut self, segments: &[Vec<u8>]) {
        let Some(code) = segments.first() else { return };
        if matches!(code.as_slice(), b"0" | b"2") && segments.len() > 1 {
            // The parser splits every `;`, but a title is the whole remainder: `2;/src;git status`
            // is one title, not `/src`.
            let raw = segments[1..].join(&b';');
            self.title = Some(
                String::from_utf8_lossy(&raw)
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_TITLE_CHARS)
                    .collect(),
            );
        } else if code.as_slice() == b"7" && segments.len() > 1 {
            // Konsole/VTE: the shell announces its directory as a `file://host/path` URI. A malformed URI keeps the last good one.
            let uri = String::from_utf8_lossy(&segments[1..].join(&b';')).into_owned();
            if let Some(path) = osc7_path(&uri) {
                self.cwd = Some(path);
                self.cwd_remote = !osc7_host_is_local(&uri, local_hostname());
            }
        }
    }
}

/// Whether an OSC 7 URI names this machine: an empty host, `localhost`, or `local` (this machine's host name).
#[must_use]
pub(crate) fn osc7_host_is_local(uri: &str, local: &str) -> bool {
    let Some(rest) = uri.strip_prefix("file://") else {
        return true;
    };
    let host = rest.split('/').next().unwrap_or_default();
    host.is_empty()
        || host.eq_ignore_ascii_case("localhost")
        || (!local.is_empty() && host.eq_ignore_ascii_case(local))
}

/// This machine's host name, read once. Empty when `/proc` has none, so every named host then counts as remote,
/// which keeps the reported directory in use.
fn local_hostname() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|name| name.trim().to_owned())
            .unwrap_or_default()
    })
}

/// The directory an OSC 7 `file://host/path` URI names, percent-decoded. `None` for another scheme,
/// a missing path or a relative one.
#[must_use]
pub(crate) fn osc7_path(uri: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = uri.strip_prefix("file://")?;
    // The host ends at the first slash; an empty host (`file:///path`) is the usual form.
    let path = &rest[rest.find('/')?..];
    let bytes = percent_decode(path);
    Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(
        bytes,
    )))
}

/// Decodes `%XX` escapes; a malformed escape is kept as written.
fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(index + 1).and_then(|&b| hex(b)),
                bytes.get(index + 2).and_then(|&b| hex(b)),
            )
        {
            out.push(high * 16 + low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    out
}

#[cfg(test)]
mod osc7_tests {
    use super::osc7_path;
    use std::path::PathBuf;

    #[test]
    fn only_a_named_other_host_counts_as_remote() {
        use super::osc7_host_is_local;
        let local = "workstation";
        assert!(osc7_host_is_local("file:///data/person", local));
        assert!(osc7_host_is_local("file://localhost/data/person", local));
        assert!(osc7_host_is_local("file://Workstation/data/person", local));
        assert!(!osc7_host_is_local("file://server/data/person", local));
        assert!(!osc7_host_is_local("file://server/data/person", ""));
    }

    #[test]
    fn file_uri_with_empty_host_is_the_directory() {
        assert_eq!(
            osc7_path("file:///data/person/src"),
            Some(PathBuf::from("/data/person/src"))
        );
    }

    #[test]
    fn host_part_is_skipped() {
        assert_eq!(
            osc7_path("file://myhost/srv/share"),
            Some(PathBuf::from("/srv/share"))
        );
    }

    #[test]
    fn percent_escapes_are_decoded() {
        assert_eq!(
            osc7_path("file:///data/My%20Docs/a%2Fb"),
            Some(PathBuf::from("/data/My Docs/a/b"))
        );
    }

    #[test]
    fn malformed_escape_is_kept_as_written() {
        assert_eq!(
            osc7_path("file:///data/100%/x%zz"),
            Some(PathBuf::from("/data/100%/x%zz"))
        );
    }

    #[test]
    fn other_schemes_and_relative_paths_are_rejected() {
        assert_eq!(osc7_path("https://example.org/a"), None);
        assert_eq!(osc7_path("file://host"), None);
        assert_eq!(osc7_path("/data/person"), None);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod bench_history;
