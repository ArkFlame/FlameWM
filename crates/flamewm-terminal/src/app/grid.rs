//! Grid composition: pane rows composed into window rows, the grid frame, run overlays and the cursor shape.

use super::layout::Rect;
use super::{App, View};
use crate::glyphs::Arm;
use crate::screen::CursorShape;
use crate::settings::{Mode, SettingsView, Tab};
use crate::store::TerminalConfig;
use crate::themes::{Palette, Theme};
use crate::view::GridOptions;
use crate::view::Row;
use crate::view::Run;
use std::sync::Arc;

/// Settings body rows with every input `SettingsView::render` reads, so an unchanged view hands its rows out again.
pub(super) struct SettingsBody {
    cols: usize,
    rows: usize,
    themes_rev: u64,
    palette: Palette,
    config: TerminalConfig,
    /// Whether the font list was the full scan when the rows were built, as `SettingsView::render` reads it.
    fonts_ready: bool,
    tab: Tab,
    selected: usize,
    font_selected: usize,
    opacity_selected: usize,
    slot: usize,
    mode: Mode,
    edit: Option<Theme>,
    message: String,
    fonts: Vec<String>,
    lines: Vec<Row>,
}

impl SettingsBody {
    fn capture(
        view: &SettingsView,
        palette: &Palette,
        (cols, rows): (usize, usize),
        themes_rev: u64,
        config: &TerminalConfig,
        lines: Vec<Row>,
    ) -> Self {
        Self {
            cols,
            rows,
            themes_rev,
            palette: palette.clone(),
            config: config.clone(),
            fonts_ready: view.fonts_settled(),
            tab: view.tab,
            selected: view.selected,
            font_selected: view.font_selected,
            opacity_selected: view.opacity_selected,
            slot: view.slot,
            mode: view.mode.clone(),
            edit: view.edit.clone(),
            message: view.message.clone(),
            fonts: view.fonts.clone(),
            lines,
        }
    }

    fn is_current(
        &self,
        view: &SettingsView,
        palette: &Palette,
        (cols, rows): (usize, usize),
        themes_rev: u64,
        config: &TerminalConfig,
    ) -> bool {
        self.cols == cols
            && self.rows == rows
            && self.themes_rev == themes_rev
            && self.palette == *palette
            && self.config == *config
            && self.fonts_ready == view.fonts_settled()
            && self.tab == view.tab
            && self.selected == view.selected
            && self.font_selected == view.font_selected
            && self.opacity_selected == view.opacity_selected
            && self.slot == view.slot
            && self.mode == view.mode
            && self.edit == view.edit
            && self.message == view.message
            && self.fonts == view.fonts
    }
}

/// A pane's runs moved to its column, with the cells past its right edge dropped.
fn place_runs(line: &[Run], rect: Rect) -> impl Iterator<Item = Run> + '_ {
    line.iter()
        .filter(move |run| run.col < rect.cols)
        .map(move |run| {
            let mut run = if run.col.saturating_add(run.cells) > rect.cols {
                clip(run, 0, rect.cols - run.col)
            } else {
                run.clone()
            };
            run.col = run.col.saturating_add(rect.x0);
            run
        })
}

/// A grid row composed from the pane rows that cover it, kept with those inputs.
pub(super) struct GridRow {
    /// Each covering pane's row and rectangle, top to bottom in pane order.
    inputs: Vec<(Row, Rect)>,
    row: Row,
    /// Whether `inputs` differs from the previous frame, so `row` must be recomposed.
    changed: bool,
}

/// Whether two input lists compose to the same row: the same pane-row allocations at the same rectangles.
#[cfg(test)]
fn same_inputs(old: &[(Row, Rect)], new: &[(Row, Rect)]) -> bool {
    old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|((a, ra), (b, rb))| Arc::ptr_eq(a, b) && ra == rb)
}

fn compose_row(inputs: &[(Row, Rect)]) -> Row {
    // The common frame has one pane starting at column 0: when every run already fits, the row is the pane's row, so
    // hand out the shared allocation instead of cloning each run's text into a new one.
    if let [(line, rect)] = inputs
        && rect.x0 == 0
        && line
            .iter()
            .all(|run| run.col.saturating_add(run.cells) <= rect.cols)
    {
        return line.clone();
    }
    inputs
        .iter()
        .flat_map(|(line, rect)| place_runs(line, *rect))
        .collect()
}

/// Replaces cells `[col, col + width)` of a row with `menu`, keeping the runs on either side. Borrows the row, so the
/// caller's runs are copied only into the result, not into a throwaway clone first.
pub(super) fn overlay(row: &[Run], col: usize, width: usize, menu: Run) -> Vec<Run> {
    if width == 0 {
        return row.to_vec();
    }
    let end = col.saturating_add(width);
    let (mut out, mut right) = (Vec::new(), Vec::new());
    for run in row {
        let run_end = run.col.saturating_add(run.cells);
        if run.col < col {
            out.push(clip(run, 0, col.min(run_end) - run.col));
        }
        if run_end > end {
            right.push(clip(run, end.max(run.col) - run.col, run.cells));
        }
    }
    out.push(menu);
    out.extend(right);
    out
}

/// The part of `run` between cells `from` and `to` (relative to the run). Text is cut by character, one per cell.
fn clip(run: &Run, from: usize, to: usize) -> Run {
    let text = run.text.chars().skip(from).take(to - from).collect();
    let shape = run.shape.map(|arm| Arm {
        x0: (arm.x0 - from as f32).max(0.0),
        x1: (arm.x1 - from as f32).min((to - from) as f32),
        ..arm
    });
    Run {
        col: run.col.saturating_add(from),
        cells: to - from,
        text,
        fg: run.fg,
        bg: run.bg,
        bold: run.bold,
        shape,
    }
}

impl App {
    /// Default cursor shape from the `cursor_style` setting; a program's DECSCUSR overrides it per pane.
    pub fn cursor_shape(&self) -> CursorShape {
        match self.config.cursor_style.as_str() {
            "underline" => CursorShape::Underline,
            "bar" => CursorShape::Bar,
            _ => CursorShape::Block,
        }
    }

    /// Grid rows of runs for the active view, with the tab bar as row 0. Every pane draws into its own rectangle, so
    /// a row holds the runs of all panes that share it, side by side and never overlapping.
    pub fn frame(&mut self) -> Vec<Row> {
        // The row list is reused across frames: the projector hands it back after writing the document, so a frame
        // allocates no container once the window has been drawn at this size.
        let mut rows = std::mem::take(&mut self.frame_rows);
        // A tab added or removed since the last frame may have changed the strip height: re-fit before drawing.
        self.sync_grid();
        // Row 0 is the tab bar, only when the strip shows. The cached row keeps its allocation until the bar's inputs
        // change, so the projector sees the same row and skips its comparison.
        rows.clear();
        if self.strip_rows() == 1 {
            rows.push(self.tab_bar_cached().row.clone());
        }
        self.poll_font_scan();
        match &self.view {
            View::Terminal => {
                // A closed settings view gives its rows back.
                self.settings_body = None;
                // The banner takes the top rows of the grid; the grid's bottom rows give way to it.
                let banner = self.banner_rows();
                rows.extend(self.banner_lines_for(banner).into_iter().map(Row::from));
                self.grid_frame(banner, &mut rows);
                self.draw_find(&mut rows, banner);
                if let Some(suffix) = self.ghost() {
                    self.draw_ghost(&mut rows, &suffix);
                }
                if let Some((row, col)) = self.menu {
                    self.draw_menu(&mut rows, row, col);
                }
            }
            View::Settings(settings) => {
                // The preview palette, or the window's, is borrowed for the render and the cache check.
                let palette = settings.preview().unwrap_or(&self.palette);
                let size = (self.cols, self.grid_rows);
                let current = self.settings_body.as_ref().is_some_and(|body| {
                    body.is_current(settings, palette, size, self.themes_rev, &self.config)
                });
                if !current {
                    let lines: Vec<Row> = settings
                        .render(
                            self.cols,
                            self.grid_rows,
                            &self.themes,
                            palette,
                            &self.config,
                        )
                        .into_iter()
                        .map(Row::from)
                        .collect();
                    self.settings_body = Some(SettingsBody::capture(
                        settings,
                        palette,
                        size,
                        self.themes_rev,
                        &self.config,
                        lines,
                    ));
                }
                if let Some(body) = &self.settings_body {
                    rows.extend(body.lines.iter().cloned());
                }
            }
        }
        rows
    }

    /// Appends the pane grid below the banner to `rows`. A row is composed only when one of its pane rows is a new
    /// allocation or moved; otherwise the previous frame's row is handed out again.
    fn grid_frame(&mut self, banner: usize, rows: &mut Vec<Row>) {
        let height = self.grid_rows.saturating_sub(banner);
        let (cursor_shape, grid_rect) = (self.cursor_shape(), self.grid_rect());
        // Per-row input lists live across frames: the previous list is consumed in order while the new one is built,
        // so an unchanged row moves its handles instead of cloning and dropping them, and the lists keep their
        // capacity.
        let mut inputs = std::mem::take(&mut self.grid_inputs);
        let mut composed = std::mem::take(&mut self.grid_composed);
        if inputs.len() > height {
            inputs.truncate(height);
        }
        while inputs.len() < height {
            inputs.push(Vec::new());
        }
        if composed.len() > height {
            composed.truncate(height);
        }
        while composed.len() < height {
            composed.push(GridRow {
                inputs: Vec::new(),
                row: Row::from(Vec::new()),
                changed: false,
            });
        }
        // Reversed, the previous list pops from its first entry, so each new input is compared with the one it
        // replaces. The entry holds the scratch vector the new list is built into.
        for (entry, previous) in composed.iter_mut().zip(inputs.iter_mut()) {
            std::mem::swap(&mut entry.inputs, previous);
            previous.reverse();
            entry.inputs.clear();
        }
        let mut cache = std::mem::take(&mut self.pane_runs);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            let focused = tab.focused;
            for (id, rect) in tab.root.rects(grid_rect) {
                let Some(pane) = tab.root.pane_mut(id) else {
                    continue;
                };
                pane.sync_selection_with_scrollback();
                let options = GridOptions {
                    view_offset: pane.view_offset,
                    selection: pane.selection,
                    // The cursor belongs to the pane with the keyboard.
                    cursor: id == focused,
                    // A shape the program set with DECSCUSR wins over the configured default.
                    cursor_shape: pane.session.screen.cursor_shape.unwrap_or(cursor_shape),
                };
                let entry = cache.entry(id).or_default();
                for (offset, line) in entry
                    .update(&mut pane.session.screen, &self.palette, &options)
                    .iter()
                    .enumerate()
                    .take(rect.rows)
                {
                    let at = rect.y0 + offset;
                    let Some((grid, previous)) = composed.get_mut(at).zip(inputs.get_mut(at))
                    else {
                        continue;
                    };
                    let old = previous.pop();
                    let same = old
                        .as_ref()
                        .is_some_and(|(old, old_rect)| Arc::ptr_eq(old, line) && *old_rect == rect);
                    grid.changed |= !same;
                    // A matching input keeps the previous allocation: move it instead of cloning.
                    grid.inputs.push(match old {
                        Some(pair) if same => pair,
                        _ => (line.clone(), rect),
                    });
                }
            }
            // A pane in another tab keeps its baked rows: switching back reuses them instead of
            // rebuilding every row from an unchanged screen. Entries of panes that really left are
            // released by the close paths (`close_tab`, `remove_pane`), so this map stays bounded
            // by the open panes.
        }
        self.pane_runs = cache;
        // A row whose inputs are the same handles at the same rectangles keeps its composed row untouched. A
        // leftover previous input means the list shrank, which is a change too.
        for (entry, previous) in composed.iter_mut().zip(inputs.iter_mut()) {
            entry.changed |= !previous.is_empty();
            if entry.changed {
                let row = compose_row(&entry.inputs);
                entry.row = row;
                entry.changed = false;
            }
        }
        // Append into the caller's row buffer: the composed rows are handles to shared run slices, so this copies no
        // text and allocates no container.
        rows.extend(composed.iter().map(|entry| entry.row.clone()));
        self.grid_composed = composed;
        self.grid_inputs = inputs;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: usize, cols: usize) -> Rect {
        Rect {
            x0,
            y0: 0,
            cols,
            rows: 1,
        }
    }

    fn run(col: usize, text: &str) -> Run {
        Run {
            col,
            cells: text.chars().count(),
            text: text.to_owned(),
            fg: 0x00ff_ffff,
            bg: None,
            bold: false,
            shape: None,
        }
    }

    fn row(runs: Vec<Run>) -> Row {
        runs.into()
    }

    #[test]
    fn same_inputs_compares_allocation_rectangle_and_pane_count() {
        let line = row(vec![run(0, "ab")]);
        assert!(same_inputs(
            &[(line.clone(), rect(0, 4))],
            &[(line.clone(), rect(0, 4))]
        ));
        // A re-allocated row is a change even when its runs are value-equal: the
        // cache records that the pane rebuilt its line, so the row must recompose.
        let copy = row(vec![run(0, "ab")]);
        assert!(!same_inputs(
            &[(line.clone(), rect(0, 4))],
            &[(copy, rect(0, 4))]
        ));
        assert!(!same_inputs(
            &[(line.clone(), rect(0, 4))],
            &[(line.clone(), rect(1, 4))]
        ));
        assert!(!same_inputs(&[(line.clone(), rect(0, 4))], &[]));
    }

    #[test]
    fn compose_row_hands_out_the_single_pane_allocation_when_it_fits() {
        let line = row(vec![run(0, "ab"), run(2, "cd")]);
        let composed = compose_row(&[(line.clone(), rect(0, 8))]);
        assert!(
            Arc::ptr_eq(&composed, &line),
            "a lone pane that already fits keeps its shared row"
        );
        // A pane offset moves every run into the window's columns.
        let offset = compose_row(&[(line.clone(), rect(2, 8))]);
        assert!(!Arc::ptr_eq(&offset, &line));
        assert_eq!(
            offset.iter().map(|run| run.col).collect::<Vec<_>>(),
            vec![2, 4]
        );
        // A row wider than its pane is clipped to the pane.
        let clipped = compose_row(&[(line, rect(0, 3))]);
        assert_eq!(
            clipped.iter().map(|run| run.cells).sum::<usize>(),
            3,
            "cells past the pane's right edge are dropped"
        );
    }

    #[test]
    fn compose_row_places_panes_side_by_side_and_drops_runs_past_their_edge() {
        let left = row(vec![run(0, "abc")]);
        let right = row(vec![run(0, "xy"), run(2, "z")]);
        let composed = compose_row(&[(left, rect(0, 2)), (right, rect(2, 2))]);
        let cells: Vec<(usize, usize, &str)> = composed
            .iter()
            .map(|run| (run.col, run.cells, run.text.as_str()))
            .collect();
        // Left pane clips "abc" to two cells; the right pane starts at column 2
        // and its run that begins at its own right edge is dropped.
        assert_eq!(cells, vec![(0, 2, "ab"), (2, 2, "xy")]);
    }

    #[test]
    fn overlay_replaces_only_the_middle_and_clips_the_edges() {
        let line = row(vec![run(0, "abcdef")]);
        let menu = run(2, "XY");
        let out = overlay(&line, 2, 2, menu.clone());
        let texts: Vec<&str> = out.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(texts, vec!["ab", "XY", "ef"]);
        assert_eq!(
            out.iter().map(|run| run.col).collect::<Vec<_>>(),
            vec![0, 2, 4]
        );
        assert_eq!(out[1], menu);
    }

    #[test]
    fn clip_cuts_text_and_keeps_shapes_inside_the_new_run() {
        let mut boxed = run(0, "abcd");
        boxed.shape = Some(Arm {
            x0: 0.0,
            x1: 4.0,
            y0: 0.0,
            y1: 1.0,
        });
        let cut = clip(&boxed, 1, 3);
        assert_eq!((cut.col, cut.cells, cut.text.as_str()), (1, 2, "bc"));
        let shape = cut.shape.expect("a clipped block glyph keeps its shape");
        assert_eq!((shape.x0, shape.x1), (0.0, 2.0));
    }
}
