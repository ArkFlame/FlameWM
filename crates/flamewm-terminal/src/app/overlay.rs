//! Painted chrome over the grid: the shell ghost suggestion, the startup banner and the context menu.

use super::grid::overlay;
use super::layout::Axis;
use super::tabs::Rename;
use super::{App, View};
use crate::glyphs::blend;
use crate::screen::Line;
use crate::screen::char_width;
use crate::view::Row;
use crate::view::Run;
use crate::view::text_run;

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
    pub(super) fn ghost(&self) -> Option<&str> {
        let pane = self.focused_pane()?;
        if pane.view_offset != 0
            || !matches!(self.view, View::Terminal)
            || self.menu.is_some()
            || self.rename.is_some()
        {
            return None;
        }
        if !pane.input.is_ready() || !self.at_prompt() {
            return None;
        }
        // Borrowed: the ghost is computed on every frame, and a clone per frame would allocate for nothing.
        self.history.suggest(pane.input.as_str())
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
    pub(super) fn draw_find(&self, rows: &mut [Row], banner: usize) {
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
            let Some(row) = rows.get_mut(self.strip_rows() + banner + rect.y0 + (found.line - top))
            else {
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
            *row = overlaid;
        }
        let position = if search.matches.is_empty() {
            String::from("0/0")
        } else {
            format!("{}/{}", search.current + 1, search.matches.len())
        };
        let case = if search.match_case { "[Aa]" } else { "Aa" };
        let label = format!(" Find: {}  {position}  {case} ", search.query);
        if let Some(bar) = rows.first_mut() {
            *bar = Row::from(vec![text_run(
                0,
                &label,
                palette.foreground,
                Some(palette.selection),
                false,
            )]);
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
