//! Painted chrome over the grid: the shell ghost suggestion, the startup banner and the context menu.

use super::grid::overlay;
use super::layout::{Axis, Rect};
use super::tabs::Rename;
use super::{App, View};
use crate::glyphs::blend;
use crate::screen::Line;
use crate::screen::char_width;
use crate::search::Search;
use crate::view::Row;
use crate::view::Run;
use crate::view::text_run;
use std::cell::RefCell;
use std::sync::Arc;

/// Last find-bar label row and the inputs it was built from. The label is a pure function of these, so while they
/// hold, the same `Row` (same `Arc`) is handed to the projector, which then skips comparing the row's contents.
struct FindLabel {
    query: String,
    match_case: bool,
    matches: usize,
    current: usize,
    fg: u32,
    bg: u32,
    row: Row,
}

/// Every input the find-match paint reads apart from the query text. Equal inputs with the same base rows give the
/// same painted rows.
// The fields are read only through the derived `PartialEq`, which dead-code analysis ignores (same precedent as
// `suggest.rs`), so the lint would flag them although the cache depends on each one.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct FindInputs {
    session: u64,
    /// `Screen::generation` of the pane: bumped by every change to the cells, scroll, size or scrollback.
    generation: u64,
    match_case: bool,
    current: usize,
    matches: usize,
    top: usize,
    rect: Rect,
    banner: usize,
    strip: usize,
    /// Foreground, background, cursor and selection colours, in that order.
    colours: [u32; 4],
}

/// A grid row the find paint changed: its window row index, the row as it came into the paint (kept to compare by
/// allocation) and the row as it left the paint.
type Painted = (usize, Row, Row);

/// The find-match rows of the last paint with the inputs they came from.
struct FindHighlight {
    inputs: FindInputs,
    query: String,
    painted: Vec<Painted>,
}

thread_local! {
    static FIND_LABEL: RefCell<Option<FindLabel>> = const { RefCell::new(None) };
    static FIND_HIGHLIGHT: RefCell<Option<FindHighlight>> = const { RefCell::new(None) };
}

/// The find-bar label row. Rebuilt only when the query, case mode, match count, current index or colours change.
fn find_label_row(search: &Search, fg: u32, bg: u32) -> Row {
    FIND_LABEL.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(hit) = cache.as_ref().filter(|hit| {
            hit.match_case == search.match_case
                && hit.matches == search.matches.len()
                && hit.current == search.current
                && hit.fg == fg
                && hit.bg == bg
                && hit.query == search.query
        }) {
            return hit.row.clone();
        }
        let position = if search.matches.is_empty() {
            String::from("0/0")
        } else {
            format!("{}/{}", search.current + 1, search.matches.len())
        };
        let case = if search.match_case { "[Aa]" } else { "Aa" };
        let label = format!(" Find: {}  {position}  {case} ", search.query);
        let row: Row = Row::from(vec![text_run(0, &label, fg, Some(bg), false)]);
        *cache = Some(FindLabel {
            query: search.query.clone(),
            match_case: search.match_case,
            matches: search.matches.len(),
            current: search.current,
            fg,
            bg,
            row: row.clone(),
        });
        row
    })
}

/// The old in-window ASCII overlay is retired. Flamefetch renders on the PTY instead.
pub(super) const BANNER: [&str; 0] = [];
pub(super) const BANNER_ART_ROWS: usize = 0;

/// Right-click menu items, in display order. Indexes are matched in `menu_action`.
pub(super) const MENU: [&str; 8] = [
    "New Tab",
    "Close Tab",
    "Rename Tab",
    "Copy",
    "Paste",
    "Split Vertical",
    "Split Horizontal",
    "Close Pane",
];

/// Width of the context menu: its longest item plus a cell of padding on each side.
pub(super) fn menu_width() -> usize {
    MENU.iter()
        .map(|item| item.chars().count())
        .max()
        .unwrap_or(0)
        + 2
}

impl App {
    /// Suffix of the typed line that the most used command completes. Drawn only at the shell prompt, on the live
    /// grid, with no menu or rename open and the line exact with the cursor at its end.
    pub(super) fn ghost(&self) -> Option<String> {
        let pane = self.focused_pane()?;
        // Clamped like `top_line`: the alt screen has no scrollback, so a stale offset there is not a scrolled view.
        if pane.view_offset.min(pane.session.screen.scrollback_len()) != 0
            || !matches!(self.view, View::Terminal)
            || self.menu.is_some()
            || self.rename.is_some()
        {
            return None;
        }
        if !pane.input.is_ready() || !self.at_prompt() {
            return None;
        }
        // The cache answers a typed continuation of the shown suffix without recomputing; a full recompute only
        // runs when the input diverges or a new word starts.
        let mut completion = self.completion.borrow_mut();
        let suffix = completion.suffix(
            pane.session.id,
            pane.input.as_str(),
            || pane.session.working_directory(),
            &self.history,
        );
        (!suffix.is_empty()).then(|| suffix.to_owned())
    }

    /// Draws the suggestion after the cursor cell of the focused pane, 40% of the way from the foreground colour to
    /// the background.
    pub(super) fn draw_ghost(&self, rows: &mut [Row], suffix: &str) {
        let Some(pane) = self.focused_pane() else {
            return;
        };
        let Some(rect) = self.pane_rect(pane.session.id) else {
            return;
        };
        let (row, col) = pane.session.screen.cursor();
        let start = col + 1;
        let room = rect.cols.saturating_sub(start);
        let text: String = suffix
            .chars()
            .take_while(|&c| char_width(c) == 1)
            .take(room)
            .collect();
        if text.is_empty() {
            return;
        }
        let start = rect.x0 + start;
        let Some(line) = rows.get_mut(self.strip_rows() + self.banner_rows() + rect.y0 + row)
        else {
            return;
        };
        let fg = blend(self.palette.foreground, self.palette.background, 2, 5);
        let cells = text.chars().count();
        let overlaid = Row::from(overlay(
            line,
            start,
            cells,
            text_run(start, &text, fg, None, false),
        ));
        *line = overlaid;
    }

    /// The banner goes once the shell output scrolls or reaches the rows the banner covers.
    pub(super) fn update_banner(&mut self) {
        // Once the banner is gone nothing here can change it back, so an output batch costs one flag test. The
        // screen is read only while the banner is still up.
        if !self.banner {
            return;
        }
        let gone = match self.focused_pane() {
            Some(pane) => {
                let (cursor_row, _) = pane.session.screen.cursor();
                pane.session.screen.scrollback_len() > 0
                    || cursor_row + BANNER.len() >= self.grid_rows
            }
            None => false,
        };
        if gone {
            self.banner = false;
        }
    }

    /// Banner rows above the grid, only while the active tab holds one shell. Zero when the banner is gone or the
    /// window is too short to show it.
    pub(super) fn banner_rows(&self) -> usize {
        let single = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.root.is_single());
        if self.banner && single && self.grid_rows >= 2 * BANNER.len() {
            BANNER.len()
        } else {
            0
        }
    }

    /// Banner rows, or nothing when the banner is off.
    pub(super) fn banner_lines_for(&self, rows: usize) -> Vec<Vec<Run>> {
        // The common case (banner off, `rows == 0`) returns before any iterator or run is built.
        if rows == 0 {
            return Vec::new();
        }
        BANNER[..rows]
            .iter()
            .enumerate()
            .map(|(index, text)| {
                // Art rows are switched off (`BANNER_ART_ROWS == 0`); keep the toggle.
                #[allow(clippy::absurd_extreme_comparisons)]
                let art = index < BANNER_ART_ROWS;
                let colour = if art {
                    self.palette.cursor
                } else {
                    self.palette.foreground
                };
                vec![text_run(
                    0,
                    &text.chars().take(self.cols).collect::<String>(),
                    colour,
                    None,
                    art,
                )]
            })
            .collect()
    }

    /// Paints the find bar over the tab row and highlights every match on screen. The current match uses the
    /// cursor colour; the others use the selection colour. Runs on top of the cached grid rows.
    pub(super) fn draw_find(&mut self, rows: &mut [Row], banner: usize) {
        self.refresh_focused_search();
        let (Some(tab), Some(pane)) = (self.tabs.get(self.active), self.focused_pane()) else {
            return;
        };
        let Some(search) = pane.search.as_ref() else {
            return;
        };
        let Some((_, rect)) = tab
            .root
            .rects(self.grid_rect())
            .into_iter()
            .find(|(id, _)| *id == tab.focused)
        else {
            return;
        };
        let screen = &pane.session.screen;
        let top = screen
            .total_lines()
            .saturating_sub(screen.rows() + pane.view_offset.min(screen.scrollback_len()));
        let palette = &self.palette;
        let strip = self.strip_rows();
        let inputs = FindInputs {
            session: pane.session.id,
            generation: screen.generation(),
            match_case: search.match_case,
            current: search.current,
            matches: search.matches.len(),
            top,
            rect,
            banner,
            strip,
            colours: [
                palette.foreground,
                palette.background,
                palette.cursor,
                palette.selection,
            ],
        };
        // The last paint is reused when every input matches and each row it changed is still the same allocation
        // the paint started from. A ghost, selection or menu drawn into a row earlier in the frame changes that row
        // and so falls back to a full paint.
        let reused = FIND_HIGHLIGHT.with(|cache| {
            let cache = cache.borrow();
            let Some(hit) = cache
                .as_ref()
                .filter(|hit| hit.inputs == inputs && hit.query == search.query)
            else {
                return false;
            };
            let same_base = hit
                .painted
                .iter()
                .all(|(at, base, _)| rows.get(*at).is_some_and(|row| Arc::ptr_eq(row, base)));
            if same_base {
                for (at, _, painted) in &hit.painted {
                    rows[*at] = painted.clone();
                }
            }
            same_base
        });
        if !reused {
            let mut painted: Vec<Painted> = Vec::new();
            self.paint_matches(rows, banner, search, rect, screen, top, &mut painted);
            FIND_HIGHLIGHT.with(|cache| {
                *cache.borrow_mut() = Some(FindHighlight {
                    inputs,
                    query: search.query.clone(),
                    painted,
                });
            });
        }
        if let Some(bar) = rows.first_mut() {
            *bar = find_label_row(search, palette.foreground, palette.selection);
        }
    }

    /// Overlays the visible matches onto `rows`, recording each changed row in `painted`.
    #[allow(clippy::too_many_arguments)]
    fn paint_matches(
        &self,
        rows: &mut [Row],
        banner: usize,
        search: &Search,
        rect: Rect,
        screen: &crate::screen::Screen,
        top: usize,
        painted: &mut Vec<Painted>,
    ) {
        let palette = &self.palette;
        let end = top + rect.rows;
        // Matches are in reading order, so only the visible line window is walked: a long scrollback full of hits
        // does not cost a scan per frame.
        let first = search.matches.partition_point(|found| found.line < top);
        // One decoded-line buffer for every highlighted row: the paint decodes a scrollback line per visible hit
        // without allocating a fresh `Line` per hit.
        let mut decoded = Line::new();
        for (offset, found) in search.matches[first..].iter().enumerate() {
            if found.line >= end {
                break;
            }
            let index = first + offset;
            let at = self.strip_rows() + banner + rect.y0 + (found.line - top);
            let Some(row) = rows.get_mut(at) else {
                continue;
            };
            // A live row is borrowed; only a scrollback line is decoded into the reused buffer.
            let cells: &[crate::screen::Cell] = if let Some(line) = screen.live_line(found.line) {
                line
            } else {
                if !screen.line_abs_into(found.line, &mut decoded) {
                    continue;
                }
                decoded.as_slice()
            };
            if found.col + found.len > cells.len() {
                continue;
            }
            // One char per matched cell, the wide glyph's spacer cell skipped; the text is built once, straight
            // into the run, instead of a throwaway char table per hit.
            let text: String = cells[found.col..found.col + found.len]
                .iter()
                .filter(|cell| cell.attrs & crate::screen::attr::SPACER == 0)
                .map(|cell| cell.ch)
                .collect();
            let col = rect.x0 + found.col;
            let (fg, bg) = if index == search.current {
                (palette.background, palette.cursor)
            } else {
                (palette.foreground, palette.selection)
            };
            let run = text_run(col, &text, fg, Some(bg), false);
            let overlaid = Row::from(overlay(row, col, found.len, run));
            // Matches come in reading order, so a row's hits are consecutive: its entry keeps the row as the paint
            // found it and is refreshed with each further hit.
            match painted.last_mut() {
                Some(last) if last.0 == at => last.2 = overlaid.clone(),
                _ => painted.push((at, row.clone(), overlaid.clone())),
            }
            *row = overlaid;
        }
    }

    /// Paints the context menu over window rows starting at `row`, column `col`.
    pub(super) fn draw_menu(&self, rows: &mut [Row], row: usize, col: usize) {
        let width = menu_width();
        for (index, item) in MENU.iter().enumerate() {
            let Some(line) = rows.get_mut(row + index) else {
                break;
            };
            let label = format!(" {item:<w$} ", w = width - 2);
            let run = text_run(
                col,
                &label,
                self.palette.foreground,
                Some(self.palette.selection),
                false,
            );
            let overlaid = Row::from(overlay(line, col, width, run));
            *line = overlaid;
        }
    }

    pub(super) fn menu_action(&mut self, index: usize) {
        match index {
            0 => {
                let _ = self.open_tab_here();
            }
            1 => self.close_tab(self.active),
            2 => {
                self.rename = Some(Rename {
                    tab: self.active,
                    text: String::new(),
                });
            }
            3 => self.copy_to_clipboard(),
            4 => self.paste(),
            5 => {
                let _ = self.split_focused(Axis::Columns);
            }
            6 => {
                let _ = self.split_focused(Axis::Rows);
            }
            _ => self.close_pane(),
        }
    }
}
