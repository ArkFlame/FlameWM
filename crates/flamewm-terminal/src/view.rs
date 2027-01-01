//! Cell grid and settings text to per-row runs. A run is a span of cells that share colours and flags; the UI draws
//! each run as one absolutely positioned text node on a fixed cell pitch. Pure functions only, so the same code
//! is unit tested and drives the screen.
use std::sync::Arc;

use crate::glyphs::{Arm, Rects, blend, glyph_rects};
use crate::screen::{Cell, Color, CursorShape, Line, Screen, attr};
use crate::themes::Palette;

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// First cell column of the run.
    pub col: usize,
    /// Width in cells (a wide glyph counts as two).
    pub cells: usize,
    pub text: String,
    pub fg: u32,
    /// `None` draws no background, so the window surface shows through.
    pub bg: Option<u32>,
    pub bold: bool,
    /// Set for a box or block glyph: the run is one rectangle (in `fg`) instead of text. `col` and `cells` place it.
    pub shape: Option<Arm>,
}

/// One row of runs, shared: a cache hit clones the handle, not the runs.
pub type Row = Arc<[Run]>;

/// Inclusive selection in absolute line coordinates (scrollback first), normalised so `start <= end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: (usize, usize),
    pub end: (usize, usize),
}

impl Span {
    #[must_use]
    pub fn normalised(a: (usize, usize), b: (usize, usize)) -> Self {
        if a <= b {
            Self { start: a, end: b }
        } else {
            Self { start: b, end: a }
        }
    }

    fn contains(&self, row: usize, col: usize) -> bool {
        (row, col) >= self.start && (row, col) <= self.end
    }

    fn columns(&self, row: usize, cols: usize) -> Option<(usize, usize)> {
        if row < self.start.0 || row > self.end.0 || cols == 0 {
            return None;
        }
        let start = if row == self.start.0 { self.start.1 } else { 0 };
        let end = if row == self.end.0 {
            self.end.1
        } else {
            cols - 1
        }
        .min(cols - 1);
        (start <= end).then_some((start, end))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GridOptions {
    /// Lines scrolled back from the live bottom; 0 shows the live grid.
    pub view_offset: usize,
    pub selection: Option<Span>,
    /// Draw the cursor when the terminal has focus and the child has not hidden it.
    pub cursor: bool,
    /// Block inverts the cell; underline and bar draw a thin glyph in the cursor colour instead.
    pub cursor_shape: CursorShape,
}

/// xterm 256-colour palette index to RGB (16 ANSI from the theme, then the 6x6x6 cube and the greyscale ramp).
#[must_use]
pub fn indexed_rgb(index: u8, palette: &Palette) -> u32 {
    const LEVELS: [u32; 6] = [0, 95, 135, 175, 215, 255];
    if index < 16 {
        return palette.ansi[index as usize];
    }
    if index >= 232 {
        let level = 8 + 10 * u32::from(index - 232);
        return (level << 16) | (level << 8) | level;
    }
    let cube = u32::from(index - 16);
    let (r, g, b) = (cube / 36, (cube / 6) % 6, cube % 6);
    (LEVELS[r as usize] << 16) | (LEVELS[g as usize] << 8) | LEVELS[b as usize]
}

fn resolve(color: Color, palette: &Palette, default: u32) -> u32 {
    match color {
        Color::Default => default,
        Color::Indexed(index) => indexed_rgb(index, palette),
        Color::Rgb(r, g, b) => (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
    }
}

/// Blends `fg` toward `bg` by half, the SGR "faint" rendering.
fn dimmed(fg: u32, bg: u32) -> u32 {
    blend(fg, bg, 1, 2)
}

/// Colours of one cell after SGR inverse, dim, selection and cursor are applied.
fn cell_colours(cell: &Cell, palette: &Palette, selected: bool, cursor: bool) -> (u32, u32) {
    let mut fg = resolve(cell.fg, palette, palette.foreground);
    let mut bg = resolve(cell.bg, palette, palette.background);
    let inverse = cell.attrs & attr::INVERSE != 0;
    if inverse {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.attrs & attr::DIM != 0 {
        fg = dimmed(fg, bg);
    }
    if cell.attrs & attr::HIDDEN != 0 {
        fg = bg;
    }
    if selected {
        bg = palette.selection;
        fg = palette.foreground;
    }
    if cursor {
        bg = palette.cursor;
        fg = palette.background;
    }
    (fg, bg)
}

/// Absolute index of the first visible line.
fn top_line(screen: &Screen, options: &GridOptions) -> usize {
    screen
        .total_lines()
        .saturating_sub(screen.rows() + options.view_offset.min(screen.scrollback_len()))
}

/// Whether the cursor is drawn: the live view only, and only while the child has not hidden it. The offset is clamped
/// to the scrollback, which is empty on the alt screen, so a stale offset kept from scrolling back does not hide the
/// cursor of a full-screen program.
fn cursor_drawn(screen: &Screen, options: &GridOptions) -> bool {
    options.cursor && options.view_offset.min(screen.scrollback_len()) == 0 && screen.cursor_visible
}

/// Rows of runs for the live grid or scrollback view. Adjacent cells with equal colours and weight merge.
#[must_use]
pub fn grid_runs(screen: &Screen, palette: &Palette, options: &GridOptions) -> Vec<Vec<Run>> {
    let top = top_line(screen, options);
    // One run buffer for the whole grid: each row reuses the previous row's run strings and only the baked copy
    // is allocated.
    let mut scratch = Vec::new();
    (0..screen.rows())
        .map(|row| {
            let n = row_runs(screen, palette, options, top, row, &mut scratch);
            scratch[..n].to_vec()
        })
        .collect()
}

/// Runs of visible row `row`, which shows line `top + row`, built into `runs`; returns the run count.
fn row_runs(
    screen: &Screen,
    palette: &Palette,
    options: &GridOptions,
    top: usize,
    row: usize,
    runs: &mut Vec<Run>,
) -> usize {
    let index = top + row;
    let Some(line) = screen.line_abs(index) else {
        return 0;
    };
    runs_for_line(&line, screen, palette, options, index, row, runs)
}

/// Runs of visible row `row` for an already decoded line `index`, built into the reused `runs`
/// buffer (see `RunCache`): a slot keeps its `String` capacity across rows, so only the baked copy
/// allocates. Returns the number of runs written to `runs[..n]`.
fn runs_for_line(
    line: &[Cell],
    screen: &Screen,
    palette: &Palette,
    options: &GridOptions,
    index: usize,
    row: usize,
    runs: &mut Vec<Run>,
) -> usize {
    let (cursor_row, cursor_col) = screen.cursor();
    let show_cursor = cursor_drawn(screen, options);
    let block = options.cursor_shape == CursorShape::Block;
    let mut n = 0;
    let mut col = 0;
    // Whether the previous cell's run carries combining marks. Such a run holds only its own cell, so the next cell
    // starts a fresh run: the grid splits runs by char index, and a mark is one char more than one cell.
    let mut prev_marked = false;
    // A scrollback line keeps the width it was captured at: after the window narrows it is wider than the pane, and
    // its cells past the pane edge must not be painted.
    let visible = line.len().min(screen.cols());
    while col < visible {
        let cell = &line[col];
        if cell.attrs & attr::SPACER != 0 {
            col += 1;
            continue;
        }
        let width = if cell.attrs & attr::WIDE != 0 { 2 } else { 1 };
        let selected = options
            .selection
            .is_some_and(|span| span.contains(index, col));
        let cursor = show_cursor && row == cursor_row && col == cursor_col;
        let (mut fg, bg) = cell_colours(cell, palette, selected, cursor && block);
        let mut ch = cell.ch;
        if cursor && !block {
            fg = palette.cursor;
            ch = if options.cursor_shape == CursorShape::Underline {
                '\u{2581}'
            } else {
                '\u{258f}'
            };
        }
        // Marks belong to the base glyph; a cursor bar stands in for the character, so it drops them.
        let marks: &[char] = if ch == cell.ch {
            screen.combining_marks(cell)
        } else {
            &[]
        };
        let bold = cell.attrs & attr::BOLD != 0;
        let bg_drawn = bg_visible(bg, palette);
        if let Some(rects) = glyph_rects(ch, fg, bg) {
            // The fill is a plain space: it may join the previous run only if that run carries no marks.
            let may_merge = !prev_marked;
            prev_marked = false;
            if bg_drawn.is_some() {
                push_text(
                    runs,
                    &mut n,
                    Text {
                        col,
                        cells: width,
                        ch: ' ',
                        fg,
                        bg: bg_drawn,
                        bold,
                        marks: &[],
                    },
                    may_merge,
                );
            }
            if !extend_bands(&mut runs[..n], col, &rects) {
                for &(arm, colour) in rects.as_slice() {
                    push_new_run(
                        runs,
                        &mut n,
                        Text {
                            col,
                            cells: width,
                            ch: '\u{a0}',
                            fg: colour,
                            bg: Some(colour),
                            bold,
                            marks: &[],
                        },
                        Some(arm),
                    );
                }
            }
        } else {
            push_text(
                runs,
                &mut n,
                Text {
                    col,
                    cells: width,
                    ch,
                    fg,
                    bg: bg_drawn,
                    bold,
                    marks,
                },
                !prev_marked,
            );
            prev_marked = !marks.is_empty();
        }
        col += width;
    }
    n
}

/// Grid runs of one pane, kept between frames. Only rows the screen marked dirty are rebuilt, plus the rows the
/// cursor or selection moved through. A changed palette, view offset, cursor shape, alternate-screen state or grid
/// size rebuilds every row.
#[derive(Default)]
pub struct RunCache {
    /// Palette, view offset, cursor shape and alternate-screen state the rows were baked for. An alternate-screen
    /// switch remaps every line to another grid, so it must not reuse rows even when the visible index did not move.
    key: Option<(Palette, usize, CursorShape, bool)>,
    cursor: Option<(usize, usize)>,
    selection: Option<Span>,
    rows: Vec<Row>,
    /// Absolute index of the first visible line last update, so a reported scroll shift can be trusted only when the
    /// window advanced by exactly that many lines (a scrollback drop keeps the index while the content moves).
    top: Option<usize>,
    /// Scrollback drops seen at the last update. A drop renumbers every absolute line, so a reused row would show
    /// the wrong line until a rebuild.
    drops: u64,
    /// Per-row epoch stamps, kept sized so an update marks rows without clearing the bitmap: a row is stale this
    /// frame when its stamp equals [`Self::epoch`].
    stale: Vec<u32>,
    /// Frame stamp compared against [`Self::stale`]. Never zero, so a freshly resized entry is never stale.
    epoch: u32,
    /// Live rows the screen reported changed, in one buffer reused across frames.
    changed: Vec<usize>,
    /// Row decode scratch: a scrollback line is turned back into cells into this buffer, so a rebuild frame only
    /// allocates the runs it keeps.
    decoded: Line,
    /// Row run scratch: each rebuilt row reuses the previous row's run slots and their `String` capacity. The baked
    /// row is a clone of those runs, so each kept run still allocates its text once more.
    row_runs: Vec<Run>,
    /// Rows rebuilt by the last `update`.
    pub rebuilt: usize,
}

impl RunCache {
    /// Current runs for `options`, equal to `grid_runs` on the same screen. Takes the screen's dirty rows. Rows that
    /// are not rebuilt keep their allocation, so callers can tell them apart with `Arc::ptr_eq`.
    pub fn update(
        &mut self,
        screen: &mut Screen,
        palette: &Palette,
        options: &GridOptions,
    ) -> &[Row] {
        let all_dirty = screen.take_dirty_into(&mut self.changed);
        let shift = screen.take_scroll_shift();
        let rows = screen.rows();
        let top = top_line(screen, options);
        let cursor = cursor_drawn(screen, options).then(|| screen.cursor());
        let key_matches = self.key.as_ref().is_some_and(|(kept, offset, shape, alt)| {
            kept == palette
                && *offset == options.view_offset
                && *shape == options.cursor_shape
                && *alt == screen.alt_active()
        });
        // A view offset change alone keeps every line's content: the rows are baked by absolute line index, so only
        // the rows the window slid past must be rebuilt. A capped scrollback that dropped lines renumbers those
        // indices, so that case still rebuilds.
        let offset_only = self.key.as_ref().is_some_and(|(kept, offset, shape, alt)| {
            kept == palette
                && *shape == options.cursor_shape
                && *alt == screen.alt_active()
                && *offset != options.view_offset
        });
        let drops = screen.scrollback_drops();
        // Reuse the scratch rows across frames: an update stamps rows instead of clearing the whole bitmap, so the
        // per-frame work is the marked rows, not the pane height.
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            // The stamp wrapped: retire every old stamp so no row aliases the new epoch.
            self.stale.fill(0);
            self.epoch = 1;
        }
        let epoch = self.epoch;
        let mut stale = std::mem::take(&mut self.stale);
        stale.resize(rows, 0);
        // Whether every row is stale this frame; a full rebuild needs no per-row stamps.
        let mut all_stale = false;
        // Whether the stale rows are a partial set; when they are, the changed rows, the cursor and the selection
        // are marked below and every other row is reused.
        let mut partial = true;
        // Lines a scroll let this update reuse from the previous frame, 0 when it rebuilt every row.
        let mut reused = 0;
        if !key_matches || self.rows.len() != rows {
            // A view offset change and a scroll can arrive in the same frame (the user scrolls while output
            // arrives). Both only move the window, so the net move `top - old` folds the offset delta and the
            // scroll shift together and the rows rotate by it when the windows still overlap. A shift of a full
            // screen or more keeps the full rebuild: the history-crossing rule below assumes the shift stayed
            // inside the window. A drop renumbers the lines, so it also keeps the full rebuild.
            let combined = offset_only
                && all_dirty
                && shift > 0
                && shift < rows
                && self.rows.len() == rows
                && self.drops == drops;
            if combined && let Some(old) = self.top {
                let moved = top.abs_diff(old);
                if moved < rows {
                    if top >= old {
                        self.rows.rotate_left(moved);
                        stale[rows - moved..].fill(epoch);
                        reused = moved;
                    } else {
                        self.rows.rotate_right(moved);
                        stale[..moved].fill(epoch);
                    }
                    // Same boundary as the scroll case: a line that was live last frame and is scrollback now
                    // decodes shorter, so exactly those reused rows are rebuilt too.
                    let history = screen.scrollback_len();
                    let old_history = history.saturating_sub(shift);
                    for (row, slot) in stale.iter_mut().enumerate() {
                        if *slot != epoch {
                            let index = top + row;
                            if index >= old_history && index < history {
                                *slot = epoch;
                            }
                        }
                    }
                } else {
                    all_stale = true;
                    partial = false;
                }
            } else if offset_only
                && !all_dirty
                && self.rows.len() == rows
                && self.drops == drops
                && let Some(old) = self.top
            {
                // The window slid by `top - old` lines; the runs of a row move with it and the rows the slide
                // exposed are the only ones rebuilt.
                if top >= old {
                    let moved = top - old;
                    if moved < rows {
                        self.rows.rotate_left(moved);
                        stale[rows - moved..].fill(epoch);
                        reused = moved;
                    } else {
                        all_stale = true;
                        partial = false;
                    }
                } else {
                    let moved = old - top;
                    if moved < rows {
                        self.rows.rotate_right(moved);
                        stale[..moved].fill(epoch);
                        reused = moved;
                    } else {
                        all_stale = true;
                        partial = false;
                    }
                }
            } else {
                all_stale = true;
                partial = false;
            }
        } else if all_dirty {
            // A captured scroll moved every visible row up by `shift`: the runs of a row are those of the row below
            // it, so rotate the handles and rebuild only the rows the scroll exposed at the bottom. Reuse needs the
            // absolute window to have advanced by exactly that many lines; a capped scrollback drops lines and keeps
            // the index, which renumbers the selection, so that case rebuilds. A reused row keeps its absolute line
            // index, but a line that was live last frame and is scrollback now decodes shorter (history drops
            // trailing default blanks), so exactly the rows that crossed that boundary are rebuilt too.
            // Rows edited in the same batch are not a reason to rebuild everything: `changed` already holds them at
            // their post-scroll positions (the damage bitmap rotates with the content), and the partial path below
            // marks exactly those rows, so output that writes and scrolls repaints the exposed and edited rows only.
            if shift > 0
                && shift < rows
                && self.drops == drops
                && self
                    .top
                    .is_some_and(|old| old.checked_add(shift) == Some(top))
            {
                self.rows.rotate_left(shift);
                stale[rows - shift..].fill(epoch);
                // Without a drop the scrollback grew by exactly `shift`, so the line at absolute index `index` was
                // live before when `index >= old_history` and is history now when `index < history`.
                let history = screen.scrollback_len();
                let old_history = history.saturating_sub(shift);
                for (row, slot) in stale[..rows - shift].iter_mut().enumerate() {
                    let index = top + row;
                    if index >= old_history && index < history {
                        *slot = epoch;
                    }
                }
                reused = shift;
            } else {
                all_stale = true;
                partial = false;
            }
        }
        if partial {
            for &live in &self.changed {
                mark_live(screen, top, live, &mut stale, epoch);
            }
            if cursor != self.cursor {
                for live in [self.cursor, cursor].into_iter().flatten() {
                    mark_live(screen, top, live.0, &mut stale, epoch);
                }
            } else if all_dirty {
                // The scroll moved the row under a stationary cursor, so its reused runs no longer show the cursor.
                if let Some((row, _)) = cursor {
                    mark_live(screen, top, row, &mut stale, epoch);
                }
            }
            if reused > 0 {
                // A reused row can still paint the cursor where it sat last frame: its old allocation moved up.
                if let Some((row, _)) = self.cursor
                    && row >= reused
                {
                    stale[row - reused] = epoch;
                }
            }
            if options.selection != self.selection {
                for (row, slot) in stale.iter_mut().enumerate() {
                    let index = top + row;
                    let old = self
                        .selection
                        .and_then(|span| span.columns(index, screen.cols()));
                    let new = options
                        .selection
                        .and_then(|span| span.columns(index, screen.cols()));
                    if old != new {
                        *slot = epoch;
                    }
                }
            }
        }
        if self.rows.len() != rows {
            self.rows = vec![Row::from(Vec::new()); rows];
        }
        if !key_matches {
            self.key = Some((
                palette.clone(),
                options.view_offset,
                options.cursor_shape,
                screen.alt_active(),
            ));
        }
        let mut rebuilt = 0;
        // One decoded-line buffer for the whole update: a scrollback view no longer allocates a `Line` per rebuilt
        // row on top of the runs it produces.
        let mut decoded = std::mem::take(&mut self.decoded);
        let mut runs = std::mem::take(&mut self.row_runs);
        for row in (0..rows).filter(|&row| all_stale || stale[row] == epoch) {
            rebuilt += 1;
            let index = top + row;
            // A live row is handed over borrowed; only a scrollback line is decoded, into the reused buffer.
            let line: &[Cell] = if let Some(line) = screen.live_line(index) {
                line
            } else {
                if !screen.line_abs_into(index, &mut decoded) {
                    self.rows[row] = Row::from(Vec::new());
                    continue;
                }
                &decoded
            };
            let n = runs_for_line(line, screen, palette, options, index, row, &mut runs);
            // A TUI redraw often erases and rewrites a line with what it already showed. Such a row keeps its
            // allocation, so nothing is cloned and later stages skip it on a pointer compare.
            if self.rows[row][..] != runs[..n] {
                // Cloned straight into the shared row: no intermediate `Vec` allocation and copy.
                self.rows[row] = Row::from(&runs[..n]);
            }
        }
        self.rebuilt = rebuilt;
        self.decoded = decoded;
        self.row_runs = runs;
        self.stale = stale;
        self.cursor = cursor;
        self.selection = options.selection;
        self.top = Some(top);
        self.drops = drops;
        &self.rows
    }
}

/// Marks the visible row that shows live-grid row `live`, when that row is on screen.
fn mark_live(screen: &Screen, top: usize, live: usize, stale: &mut [u32], epoch: u32) {
    if let Some(slot) = (screen.scrollback_len() + live)
        .checked_sub(top)
        .and_then(|row| stale.get_mut(row))
    {
        *slot = epoch;
    }
}

/// One text cell as a run, merged into the previous run when colours and weight match.
struct Text<'a> {
    col: usize,
    cells: usize,
    ch: char,
    fg: u32,
    bg: Option<u32>,
    bold: bool,
    /// Combining scalars of `ch`, drawn after it in the same run.
    marks: &'a [char],
}

/// Appends a text cell to the previous run when colours and weight match. `may_merge` is false after a run that
/// carries combining marks, and a cell with marks never merges, so such a run stays one cell wide.
fn push_text(runs: &mut Vec<Run>, n: &mut usize, cell: Text<'_>, may_merge: bool) {
    let mergeable = may_merge && cell.marks.is_empty() && *n > 0 && {
        let last = &runs[*n - 1];
        last.shape.is_none()
            && last.fg == cell.fg
            && last.bg == cell.bg
            && last.bold == cell.bold
            && last.col + last.cells == cell.col
    };
    if mergeable {
        let last = &mut runs[*n - 1];
        last.text.push(cell.ch);
        last.cells += cell.cells;
    } else {
        push_new_run(runs, n, cell, None);
    }
}

/// Writes one run at `runs[*n]`, reusing that slot's `String` capacity when the buffer already holds one from an
/// earlier row, then advances `n`.
fn push_new_run(runs: &mut Vec<Run>, n: &mut usize, cell: Text<'_>, shape: Option<Arm>) {
    let i = *n;
    if i < runs.len() {
        let mut text = std::mem::take(&mut runs[i].text);
        text.clear();
        text.push(cell.ch);
        text.extend(cell.marks.iter().copied());
        runs[i] = Run {
            col: cell.col,
            cells: cell.cells,
            text,
            fg: cell.fg,
            bg: cell.bg,
            bold: cell.bold,
            shape,
        };
    } else {
        let mut text = cell.ch.to_string();
        text.extend(cell.marks.iter().copied());
        runs.push(Run {
            col: cell.col,
            cells: cell.cells,
            text,
            fg: cell.fg,
            bg: cell.bg,
            bold: cell.bold,
            shape,
        });
    }
    *n = i + 1;
}

/// Grows the trailing band runs to cover one more cell when `rects` are full-width bands of the same colours. Returns
/// false when they do not line up, so the caller starts new runs.
fn extend_bands(runs: &mut [Run], col: usize, rects: &Rects) -> bool {
    let n = rects.len();
    if n == 0 || runs.len() < n {
        return false;
    }
    let start = runs.len() - n;
    let tail = &mut runs[start..];
    let fits = tail
        .iter()
        .zip(rects.as_slice())
        .all(|(run, (arm, colour))| {
            let full = |a: &Arm, cells: f32| a.x0 == 0.0 && a.x1 == cells;
            run.shape.is_some_and(|shape| {
                full(&shape, run.cells as f32) && shape.y0 == arm.y0 && shape.y1 == arm.y1
            }) && run.fg == *colour
                && run.col + run.cells == col
                && full(arm, 1.0)
        });
    if fits {
        for run in tail {
            run.cells += 1;
            if let Some(shape) = run.shape.as_mut() {
                shape.x1 = run.cells as f32;
            }
        }
    }
    fits
}

/// Background colour as drawn: the theme's default background is left undrawn so the window surface (and its
/// translucency) shows through.
fn bg_visible(bg: u32, palette: &Palette) -> Option<u32> {
    (bg != palette.background).then_some(bg)
}

/// Converts plain text into one run per line (settings, tab bar). Wide glyphs are not expected here.
#[must_use]
pub fn text_run(col: usize, text: &str, fg: u32, bg: Option<u32>, bold: bool) -> Run {
    Run {
        col,
        cells: text.chars().count(),
        text: text.to_owned(),
        fg,
        bg,
        bold,
        shape: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;
    use crate::themes::builtin_themes;

    fn palette() -> Palette {
        builtin_themes()[0].palette.clone()
    }

    fn feed(screen: &mut Screen, bytes: &[u8]) {
        Parser::new().advance(bytes, screen);
    }

    fn opts(cursor: bool) -> GridOptions {
        GridOptions {
            view_offset: 0,
            selection: None,
            cursor,
            cursor_shape: CursorShape::Block,
        }
    }

    #[test]
    fn indexed_palette_covers_ansi_cube_and_grey() {
        let p = palette();
        assert_eq!(indexed_rgb(1, &p), p.ansi[1]);
        assert_eq!(indexed_rgb(16, &p), 0x0000_0000);
        assert_eq!(indexed_rgb(231, &p), 0x00ff_ffff);
        assert_eq!(indexed_rgb(232, &p), 0x0008_0808);
        assert_eq!(indexed_rgb(196, &p), 0x00ff_0000);
    }

    #[test]
    fn equal_styled_cells_merge_into_one_run() {
        let p = palette();
        let mut screen = Screen::new(10, 1, 0);
        feed(&mut screen, b"abc\x1b[31mde\x1b[0m");
        let rows = grid_runs(&screen, &p, &opts(false));
        assert_eq!(rows[0].len(), 3, "typed text, red run, then the blank tail");
        assert_eq!(rows[0][0].text, "abc");
        assert_eq!(rows[0][0].bg, None, "default background draws nothing");
        assert_eq!(rows[0][1].text, "de");
        assert_eq!(rows[0][1].fg, p.ansi[1]);
        assert_eq!(rows[0][1].col, 3);
        assert_eq!(rows[0][2].col, 5);
    }

    #[test]
    fn inverse_and_cursor_swap_colours() {
        let p = palette();
        let mut screen = Screen::new(4, 1, 0);
        feed(&mut screen, b"\x1b[7mx\x1b[0m");
        let rows = grid_runs(&screen, &p, &opts(false));
        assert_eq!(rows[0][0].fg, p.background);
        assert_eq!(rows[0][0].bg, Some(p.foreground));
        let cursor_rows = grid_runs(&screen, &p, &opts(true));
        let cursor_run = cursor_rows[0]
            .iter()
            .find(|r| r.col == 1)
            .expect("cursor run after the typed glyph");
        assert_eq!(cursor_run.bg, Some(p.cursor));
    }

    #[test]
    fn selection_overrides_colours_and_scrollback_view_offsets_rows() {
        let p = palette();
        let mut screen = Screen::new(3, 2, 10);
        feed(&mut screen, b"aaa\r\nbbb\r\nccc");
        let span = Span::normalised((1, 0), (1, 1));
        let view = grid_runs(
            &screen,
            &p,
            &GridOptions {
                view_offset: 1,
                selection: Some(span),
                cursor: true,
                cursor_shape: CursorShape::Block,
            },
        );
        assert_eq!(view[0][0].text, "aaa");
        assert_eq!(view[1][0].text, "bb");
        assert_eq!(view[1][0].bg, Some(p.selection));
        assert_eq!(view[1][0].col, 0);
        assert_eq!(view[1][1].text, "b", "unselected tail splits off");
        assert_eq!(view[1][1].col, 2);
        assert_eq!(
            view[1].len(),
            2,
            "selected and unselected cells split into runs"
        );
    }

    #[test]
    fn wide_glyph_counts_two_cells_and_skips_spacer() {
        let p = palette();
        let mut screen = Screen::new(4, 1, 0);
        feed(&mut screen, "界x".as_bytes());
        let rows = grid_runs(&screen, &p, &opts(false));
        assert_eq!(
            rows[0][0].text, "界x ",
            "blank tail merges with the default-styled x"
        );
        assert_eq!(
            rows[0][0].cells, 4,
            "wide glyph takes two cells, spacer skipped"
        );
    }

    #[test]
    fn underline_and_bar_cursors_draw_a_glyph_in_the_cursor_colour() {
        let p = palette();
        let mut screen = Screen::new(4, 1, 0);
        feed(&mut screen, b"ab");
        for (shape, glyph) in [
            (CursorShape::Underline, '\u{2581}'),
            (CursorShape::Bar, '\u{258f}'),
        ] {
            let rows = grid_runs(
                &screen,
                &p,
                &GridOptions {
                    view_offset: 0,
                    selection: None,
                    cursor: true,
                    cursor_shape: shape,
                },
            );
            let cursor_run = rows[0]
                .iter()
                .find(|r| r.col == 2)
                .expect("cursor run at column 2");
            assert!(
                cursor_run.shape.is_some(),
                "{glyph} is drawn as a rectangle"
            );
            assert_eq!(cursor_run.fg, p.cursor);
            assert_eq!(cursor_run.bg, Some(p.cursor));
            assert_eq!(rows[0][0].text, "ab", "the typed text is untouched");
        }
    }

    #[test]
    fn dimmed_blends_toward_background() {
        assert_eq!(dimmed(0x00ff_ffff, 0x0000_0000), 0x007f_7f7f);
    }

    #[test]
    fn one_typed_char_rebuilds_exactly_one_row() {
        let p = palette();
        let mut screen = Screen::new(10, 4, 100);
        let mut cache = RunCache::default();
        let options = opts(true);
        feed(&mut screen, b"abc");
        cache.update(&mut screen, &p, &options);
        assert_eq!(cache.rebuilt, 4, "the first frame builds every row");
        feed(&mut screen, b"d");
        cache.update(&mut screen, &p, &options);
        assert_eq!(
            cache.rebuilt, 1,
            "the typed row only; the cursor moved within it"
        );
        cache.update(&mut screen, &p, &options);
        assert_eq!(cache.rebuilt, 0, "an unchanged screen rebuilds nothing");
    }

    /// A TUI spinner that rewrites a few cells of the bottom-left row every tick must touch only that row: one dirty
    /// mark, one rebuilt row and unchanged allocations for every other row.
    #[test]
    fn bottom_left_spinner_rebuilds_only_the_spinner_row() {
        let p = palette();
        let mut screen = Screen::new(20, 6, 100);
        let mut cache = RunCache::default();
        let options = opts(false);
        feed(
            &mut screen,
            b"header\r\nline1\r\nline2\r\nline3\r\nline4\r\nstatus",
        );
        let mut before: Vec<Row> = cache.update(&mut screen, &p, &options).to_vec();
        assert_eq!(cache.rebuilt, 6, "the first frame builds every row");
        let spinner = ['|', '/', '-', '\\'];
        for (tick, glyph) in spinner.iter().cycle().take(8).enumerate() {
            let seq = format!("\x1b[{};1H{glyph}", screen.rows());
            feed(&mut screen, seq.as_bytes());
            assert_eq!(
                screen.pending_dirty_rows(),
                1,
                "one row dirty per spinner tick"
            );
            let after = cache.update(&mut screen, &p, &options).to_vec();
            assert_eq!(cache.rebuilt, 1, "only the spinner row is re-projected");
            let bottom = screen.rows() - 1;
            for row in 0..bottom {
                assert!(
                    Arc::ptr_eq(&before[row], &after[row]),
                    "row {row} kept its allocation at tick {tick}"
                );
            }
            assert!(
                !Arc::ptr_eq(&before[bottom], &after[bottom]),
                "the spinner row is rebuilt"
            );
            before = after;
        }
    }

    #[test]
    fn rewriting_a_row_with_the_same_content_keeps_its_allocation() {
        let p = palette();
        let mut screen = Screen::new(20, 3, 100);
        let mut cache = RunCache::default();
        let options = opts(false);
        feed(&mut screen, b"status\r\nfooter");
        let before = cache.update(&mut screen, &p, &options).to_vec();
        feed(&mut screen, b"\x1b[1;1H\x1b[2Kstatus");
        let after = cache.update(&mut screen, &p, &options).to_vec();
        assert_eq!(cache.rebuilt, 1, "the written row is still checked");
        assert!(Arc::ptr_eq(&before[0], &after[0]));
    }

    /// Toggling the cursor on and off (blink) damages only the cursor's row, not the grid.
    #[test]
    fn cursor_blink_rebuilds_only_the_cursor_row() {
        let p = palette();
        let mut screen = Screen::new(20, 6, 100);
        let mut cache = RunCache::default();
        feed(&mut screen, b"a\r\nb\r\nc\r\nd\r\ne\r\nf");
        let mut options = opts(true);
        let before = cache.update(&mut screen, &p, &options).to_vec();
        assert_eq!(cache.rebuilt, 6);
        let mut shown = true;
        for _ in 0..4 {
            shown = !shown;
            options.cursor = shown;
            let after = cache.update(&mut screen, &p, &options).to_vec();
            assert_eq!(cache.rebuilt, 1, "blink only rebuilds the cursor row");
            for row in 0..5 {
                assert!(Arc::ptr_eq(&before[row], &after[row]));
            }
        }
    }

    #[test]
    fn cursor_movement_over_unchanged_spaces_rebuilds_its_row() {
        let p = palette();
        let mut screen = Screen::new(20, 6, 100);
        let mut cache = RunCache::default();
        let options = opts(true);
        let before = cache.update(&mut screen, &p, &options).to_vec();

        feed(&mut screen, b"   ");

        let after = cache.update(&mut screen, &p, &options).to_vec();
        assert_eq!(cache.rebuilt, 1);
        assert!(!Arc::ptr_eq(&before[0], &after[0]));
        assert!(Arc::ptr_eq(&before[1], &after[1]));
    }

    #[test]
    fn unchanged_rows_are_shared_allocations() {
        let p = palette();
        let mut screen = Screen::new(10, 4, 100);
        let mut cache = RunCache::default();
        let options = opts(true);
        feed(&mut screen, b"abc");
        let before: Vec<Row> = cache.update(&mut screen, &p, &options).to_vec();
        feed(&mut screen, b"d");
        let after = cache.update(&mut screen, &p, &options).to_vec();
        assert_eq!(cache.rebuilt, 1);
        let shared = (0..before.len())
            .filter(|&row| Arc::ptr_eq(&before[row], &after[row]))
            .count();
        assert_eq!(
            shared,
            before.len() - 1,
            "only the typed row is a new allocation"
        );
        assert!(
            !Arc::ptr_eq(&before[0], &after[0]),
            "row 0 holds the typed char and was rebuilt"
        );
    }

    #[test]
    fn a_scroll_reuses_the_shifted_rows_and_rebuilds_the_exposed_bottom() {
        let p = palette();
        let mut screen = Screen::new(5, 3, 100);
        let mut cache = RunCache::default();
        let options = opts(false);
        feed(&mut screen, b"1\r\n2\r\n3");
        let before: Vec<Row> = cache.update(&mut screen, &p, &options).to_vec();
        feed(&mut screen, b"\r\n");
        let after = cache.update(&mut screen, &p, &options).to_vec();
        assert_eq!(
            cache.rebuilt, 1,
            "only the blank row the scroll exposed is new"
        );
        assert!(
            Arc::ptr_eq(&before[1], &after[0]),
            "row 1 moved up to row 0"
        );
        assert!(
            Arc::ptr_eq(&before[2], &after[1]),
            "row 2 moved up to row 1"
        );
    }

    #[test]
    fn a_scroll_clears_the_cursor_row_it_reused() {
        let p = palette();
        let mut screen = Screen::new(5, 3, 100);
        let mut cache = RunCache::default();
        let options = opts(true);
        feed(&mut screen, b"1\r\n2\r\n3");
        cache.update(&mut screen, &p, &options);
        feed(&mut screen, b"\r\n");
        cache.update(&mut screen, &p, &options);
        assert_eq!(
            cache.rebuilt, 2,
            "the exposed bottom row and the reused row that painted the cursor"
        );
    }

    #[test]
    fn a_resize_still_rebuilds_every_row() {
        let p = palette();
        let mut screen = Screen::new(5, 3, 100);
        let mut cache = RunCache::default();
        let options = opts(true);
        feed(&mut screen, b"1\r\n2\r\n3");
        cache.update(&mut screen, &p, &options);
        screen.resize(6, 3);
        cache.update(&mut screen, &p, &options);
        assert_eq!(cache.rebuilt, 3, "a resize rebuilds every row");
    }

    #[test]
    fn bench_row_rebuilds_per_typed_char_and_scroll() {
        let p = palette();
        let mut screen = Screen::new(40, 8, 100);
        let mut cache = RunCache::default();
        let options = opts(true);
        feed(&mut screen, b"x");
        cache.update(&mut screen, &p, &options);
        let mut typed_rebuilds = 0;
        for _ in 0..20 {
            feed(&mut screen, b"a");
            cache.update(&mut screen, &p, &options);
            typed_rebuilds += cache.rebuilt;
        }
        for _ in 0..screen.rows() {
            feed(&mut screen, b"\r\n");
            cache.update(&mut screen, &p, &options);
        }
        feed(&mut screen, b"\r\n");
        cache.update(&mut screen, &p, &options);
        let scroll_rebuilds = cache.rebuilt;
        eprintln!(
            "BENCH terminal_typed_chars=20 terminal_typed_row_rebuilds={typed_rebuilds} terminal_scroll_row_rebuilds={scroll_rebuilds}"
        );
        assert_eq!(typed_rebuilds, 20, "one row per typed char");
        assert_eq!(
            scroll_rebuilds, 2,
            "a scroll rebuilds the exposed row and the reused row the cursor painted"
        );
    }

    #[test]
    fn extending_selection_rebuilds_only_changed_rows() {
        let p = palette();
        let mut screen = Screen::new(5, 4, 100);
        let mut cache = RunCache::default();
        let mut options = opts(false);
        options.selection = Some(Span::normalised((0, 1), (2, 1)));
        let before = cache.update(&mut screen, &p, &options).to_vec();
        options.selection = Some(Span::normalised((0, 1), (3, 1)));
        let after = cache.update(&mut screen, &p, &options).to_vec();
        assert_eq!(cache.rebuilt, 2);
        assert!(Arc::ptr_eq(&before[0], &after[0]));
        assert!(Arc::ptr_eq(&before[1], &after[1]));
        let cached: Vec<Vec<Run>> = after.iter().map(|row| row.to_vec()).collect();
        assert_eq!(cached, grid_runs(&screen, &p, &options));
    }

    #[test]
    fn a_view_offset_change_reuses_the_rows_between_the_windows() {
        let p = palette();
        let mut screen = Screen::new(5, 3, 100);
        feed(&mut screen, b"0\r\n1\r\n2\r\n3\r\n4\r\n5");
        assert!(
            screen.scrollback_len() >= 2,
            "the scrollback must hold the two lines the window slides over"
        );
        let mut cache = RunCache::default();
        let mut options = opts(false);
        options.view_offset = 1;
        let before: Vec<Row> = cache.update(&mut screen, &p, &options).to_vec();
        options.view_offset = 0;
        let after = cache.update(&mut screen, &p, &options).to_vec();
        assert_eq!(
            cache.rebuilt, 1,
            "only the row the window exposed at the bottom is new"
        );
        assert!(
            Arc::ptr_eq(&before[1], &after[0]),
            "row 1 moved up to row 0"
        );
        assert!(
            Arc::ptr_eq(&before[2], &after[1]),
            "row 2 moved up to row 1"
        );
        options.view_offset = 1;
        let back = cache.update(&mut screen, &p, &options).to_vec();
        assert_eq!(
            cache.rebuilt, 1,
            "only the row the window exposed at the top is new"
        );
        assert!(
            Arc::ptr_eq(&after[0], &back[1]),
            "row 0 moved down to row 1"
        );
    }

    #[test]
    fn a_scrollback_drop_forces_a_full_rebuild() {
        let p = palette();
        let mut screen = Screen::new(5, 3, 2);
        feed(&mut screen, b"0\r\n1\r\n2\r\n3\r\n4\r\n5");
        assert_eq!(screen.scrollback_len(), 2, "the capped scrollback is full");
        let mut cache = RunCache::default();
        let options = opts(false);
        cache.update(&mut screen, &p, &options);
        let drops = screen.scrollback_drops();
        feed(&mut screen, b"\r\n");
        assert!(
            screen.scrollback_drops() > drops,
            "the capped scrollback dropped a line"
        );
        cache.update(&mut screen, &p, &options);
        assert_eq!(
            cache.rebuilt, 3,
            "a drop renumbers every line, so every row is rebuilt"
        );
    }

    #[test]
    fn cached_runs_match_a_full_rebuild_over_random_updates() {
        let themes = builtin_themes();
        let fragments: &[&[u8]] = &[
            b"abc",
            "界x".as_bytes(),
            "e\u{301}".as_bytes(),
            b"\x1b[31mred\x1b[0m",
            b"\x1b[7mi\x1b[0m",
            b"\x1b[41mbg",
            b"\r\n",
            b"\n",
            b"\r",
            b"\x08",
            b"\t",
            b"\x1b[2K",
            b"\x1b[K",
            b"\x1b[1J",
            b"\x1b[2J",
            b"\x1b[3J",
            b"\x1b[3;2H",
            b"\x1b[L",
            b"\x1b[M",
            b"\x1b[P",
            b"\x1b[@",
            b"\x1b[S",
            b"\x1b[T",
            b"\x1b[2;4r",
            b"\x1b[r",
            b"\x1b[?1049h",
            b"\x1b[?1049l",
            b"\x1bM",
            b"\x1b[?25l\x1b[?25h",
            b"\x1b7x\x1b8",
            b"\x1b(0lqk\x1b(B",
        ];
        let mut rng: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = |bound: usize| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng % bound as u64) as usize
        };
        let mut screen = Screen::new(8, 4, 16);
        let mut parser = Parser::new();
        let mut cache = RunCache::default();
        let shapes = [CursorShape::Block, CursorShape::Underline, CursorShape::Bar];
        let (mut offset, mut selection, mut cursor, mut shape, mut theme) =
            (0, None, true, CursorShape::Block, 0);
        for _ in 0..3000 {
            match next(12) {
                0 => screen.resize(3 + next(7), 2 + next(5)),
                1 => offset = next(screen.scrollback_len() + 1),
                2 => {
                    selection = (next(2) == 0).then(|| {
                        let total = screen.total_lines();
                        Span::normalised((next(total), next(8)), (next(total), next(8)))
                    });
                }
                3 => cursor = !cursor,
                4 => shape = shapes[next(3)],
                5 => theme = next(themes.len()),
                _ => {
                    for _ in 0..=next(3) {
                        parser.advance(fragments[next(fragments.len())], &mut screen);
                    }
                }
            }
            let options = GridOptions {
                view_offset: offset,
                selection,
                cursor,
                cursor_shape: shape,
            };
            let palette = &themes[theme].palette;
            let cached: Vec<Vec<Run>> = cache
                .update(&mut screen, palette, &options)
                .iter()
                .map(|row| row.to_vec())
                .collect();
            assert_eq!(
                cached,
                grid_runs(&screen, palette, &options),
                "cache diverged from a full rebuild"
            );
            assert!(cache.rebuilt <= screen.rows());
        }
    }
}
