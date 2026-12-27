//! Projects the frame (rows of runs) into the compiled UI document. The document has a fixed pool of run nodes per
//! row (see `pool.rs`); only rows whose runs changed are written, and unused slots are hidden.
use std::borrow::Cow;
use std::sync::Arc;

use flamewm_ui_x11::{UiColor, UiDocumentAccess};

use crate::app::App;
use crate::pool::{Pool, run_id_into};
use crate::view::{Row, Run};

/// Geometry, colours and weight last written to one pooled node. A run whose text changed but whose box and style
/// did not (a counter ticking, a log line scrolling) then writes only its text instead of every setter.
#[derive(Clone, Copy, Default)]
struct SlotState {
    /// False until the node has been written, so the first write sets every property.
    written: bool,
    /// Whether the node is shown. A hidden node keeps its written properties, so showing it again writes only what
    /// changed since it was hidden.
    visible: bool,
    pos: (f32, f32),
    size: (f32, f32),
    fg: u32,
    bg: Option<u32>,
    bold: bool,
}

#[derive(Default)]
pub struct UiCache {
    /// `None` until the row is first written, so the placeholder text of unused nodes is hidden on the first frame.
    rows: Vec<Option<Row>>,
    font: Option<(u16, String)>,
    surface: Option<(u32, u8)>,
    surface_stroke: Option<UiColor>,
    /// Per pooled slot: the last attributes written (indexed `row * pool.runs + slot`).
    slots: Vec<SlotState>,
    /// The row handed to rows past the frame's end, kept so a frame allocates no empty row.
    empty: Option<Row>,
    /// Reused no-break-space text buffer for one run, so a projected row allocates no string per run.
    text: String,
    /// A full walk is required when row-to-node mapping or all row content may have changed.
    full_projection: bool,
    /// Last frame layout and cell geometry, so moved rows are reprojected even with reused handles.
    layout: Option<(usize, usize, (f32, f32))>,
    /// Reused list of output rows whose handles or contents changed.
    dirty_rows: Vec<usize>,
}

/// Fits a row into the pool: when a row has more runs than slots, the tail merges into the last slot. Those cells
/// take the first merged run's colours, the one visible limit of the pooled layout. A row that already fits is
/// borrowed, not copied.
fn fit(runs: &[Run], slots: usize) -> Cow<'_, [Run]> {
    if runs.len() <= slots || slots == 0 {
        return Cow::Borrowed(runs);
    }
    let mut out = runs[..slots - 1].to_vec();
    let tail = &runs[slots - 1..];
    out.push(Run {
        col: tail[0].col,
        cells: tail.iter().map(|run| run.cells).sum(),
        text: tail.iter().map(|run| run.text.as_str()).collect(),
        fg: tail[0].fg,
        bg: tail[0].bg,
        bold: tail[0].bold,
        shape: None,
    });
    Cow::Owned(out)
}

/// Whether slot `slot` of a previous row equals slot `slot` of `fitted` (a row fitted by [`fit`]) without building
/// the previous row's merged tail. Only the last slot of an overflowing row is synthetic, and its cells take the
/// first merged run's style, so a later tail run changing colour still draws the same merged slot.
fn slot_matches(prev: &[Run], fitted: &[Run], slots: usize, slot: usize) -> bool {
    match fitted.get(slot) {
        Some(expected) => prev_slot_eq(prev, slots, slot, expected),
        // The fitted row has no such slot, so it matches only a previous row that already lacked it.
        None => prev.len() <= slots && prev.get(slot).is_none(),
    }
}

/// Compares one slot of `prev` under the same tail merge as [`fit`] against `expected`.
fn prev_slot_eq(prev: &[Run], slots: usize, slot: usize, expected: &Run) -> bool {
    if prev.len() <= slots || slot + 1 < slots {
        return prev.get(slot).is_some_and(|run| run == expected);
    }
    let head = &prev[slots - 1];
    head.col == expected.col
        && expected.cells == prev[slots - 1..].iter().map(|run| run.cells).sum::<usize>()
        && head.fg == expected.fg
        && head.bg == expected.bg
        && head.bold == expected.bold
        && expected.shape.is_none()
        && tail_text_eq(&prev[slots - 1..], &expected.text)
}

/// Whether slot `slot` of `prev` shows the same text as `expected` under the same tail merge as [`fit`]. Geometry and
/// style are ignored, so a colour-only change leaves the node's text untouched.
fn prev_slot_text_eq(prev: &[Run], slots: usize, slot: usize, expected: &Run) -> bool {
    if prev.len() <= slots || slot + 1 < slots {
        return prev.get(slot).is_some_and(|run| run.text == expected.text);
    }
    tail_text_eq(&prev[slots - 1..], &expected.text)
}

/// Whether the runs' texts, concatenated in order, spell `text`. Compares without allocating the joined string.
fn tail_text_eq(runs: &[Run], text: &str) -> bool {
    let mut rest = text;
    runs.iter()
        .all(|run| match rest.strip_prefix(run.text.as_str()) {
            Some(next) => {
                rest = next;
                true
            }
            None => false,
        })
        && rest.is_empty()
}

impl App {
    /// Writes the current frame to `doc`, touching only the nodes whose content changed.
    pub fn project(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        self.advance_scroll();
        self.project_surface(doc)?;
        self.project_font(doc)?;
        let frame = self.frame();
        let pool = self.pool();
        let cell = (self.cell_w, self.cell_h);
        let layout = (self.cols, self.grid_rows, cell);
        let written = self.ui.project_frame(doc, pool, cell, layout, &frame);
        // Give the row buffer back: the next frame clears and refills it instead of allocating a new one.
        self.frame_rows = frame;
        written
    }

    fn project_surface(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let surface = (self.palette.background, self.surface_alpha);
        if self.ui.surface == Some(surface) && self.ui.surface_stroke == Some(self.surface_stroke) {
            return Ok(());
        }
        let color = UiColor {
            a: self.surface_alpha,
            ..UiColor::from_rgb(self.palette.background, 255)
        };
        // The window's root node carries the surface fill (the explorer does the same with its root). The grid node is
        // transparent, so the translucent fill shows through it.
        doc.background("terminal", color)?;
        self.ui.surface_stroke = Some(self.surface_stroke);
        // No node backdrop: a root blur made every paint read back and re-blur the whole window. The window backdrop
        // already supplies the blurred desktop, and the translucent fill composites over it.
        self.ui.surface = Some(surface);
        Ok(())
    }

    fn project_font(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        // Compare in place: cloning the family before the check allocated a `String` on every frame.
        let unchanged = self.ui.font.as_ref().is_some_and(|(size, family)| {
            *size == self.config.font_size && family == &self.config.font_family
        });
        if unchanged {
            return Ok(());
        }
        let font = (self.config.font_size, self.config.font_family.clone());
        doc.font_family(font.1.clone())?;
        // The per-node font-size override is now written by `write_run` on a node's first visible write.
        // The compiled pool reserves up to 18,432 run slots (tier 2); setting the override on every slot at
        // startup made unused rows, including rows only reached by the settings/search/menu overlays, retain
        // document style state from launch. Nodes are hidden until that first write, so deferring the setter
        // is pixel-identical; clearing rows and slots below re-applies it to every shown node on a font change.
        self.ui.font = Some(font);
        self.ui.rows.clear();
        self.ui.full_projection = true;
        self.ui.layout = None;
        // The new font changes every box and the node's font size, so forget the written attributes too.
        self.ui.slots.fill(SlotState::default());
        Ok(())
    }
}

/// One run being written: its node `id`, the geometry source `run`, and its `row`. Grouped so
/// [`UiCache::write_run`] stays within the argument limit.
struct RunWrite<'a> {
    id: &'a str,
    run: &'a Run,
    row: usize,
    /// The node already shows `run.text`, so the text write is skipped.
    text_same: bool,
}

impl UiCache {
    /// Writes one frame, touching only the rows whose handle or contents changed since the last call. A row with the
    /// same allocation costs one pointer compare; a frame with no changed row writes nothing. `layout` is the grid
    /// size and cell geometry, and a change to it reprojects every row.
    pub fn project_frame(
        &mut self,
        doc: &mut impl UiDocumentAccess,
        pool: Pool,
        cell: (f32, f32),
        layout: (usize, usize, (f32, f32)),
        frame: &[Row],
    ) -> Result<(), String> {
        let full_projection = self.full_projection
            || self.rows.len() != pool.rows
            || self.slots.len() != pool.rows * pool.runs
            || self.layout != Some(layout);
        let mut dirty_rows = std::mem::take(&mut self.dirty_rows);
        dirty_rows.clear();
        if full_projection {
            dirty_rows.extend(0..pool.rows);
        } else {
            for (index, previous) in self.rows.iter().enumerate().take(pool.rows) {
                let changed = match (previous.as_ref(), frame.get(index)) {
                    (Some(previous), Some(row)) => {
                        !Arc::ptr_eq(previous, row) && previous[..] != row[..]
                    }
                    (Some(previous), None) => !previous.is_empty(),
                    (None, _) => true,
                };
                if changed {
                    dirty_rows.push(index);
                }
            }
        }
        let written = self.project_dirty_rows(doc, pool, cell, frame, &dirty_rows);
        self.dirty_rows = dirty_rows;
        if written.is_ok() {
            self.full_projection = false;
            self.layout = Some(layout);
        }
        written
    }

    /// Writes every pooled row; retained for direct projection callers.
    pub fn project_rows(
        &mut self,
        doc: &mut impl UiDocumentAccess,
        pool: Pool,
        cell: (f32, f32),
        frame: &[Row],
    ) -> Result<(), String> {
        self.full_projection = true;
        self.dirty_rows.clear();
        self.dirty_rows.extend(0..pool.rows);
        let rows = std::mem::take(&mut self.dirty_rows);
        let written = self.project_dirty_rows(doc, pool, cell, frame, &rows);
        self.dirty_rows = rows;
        if written.is_ok() {
            self.full_projection = false;
        }
        written
    }

    fn project_dirty_rows(
        &mut self,
        doc: &mut impl UiDocumentAccess,
        pool: Pool,
        cell: (f32, f32),
        frame: &[Row],
        dirty_rows: &[usize],
    ) -> Result<(), String> {
        let Some(slots) = pool.rows.checked_mul(pool.runs) else {
            return Err("terminal run pool dimensions overflow".into());
        };
        if pool.rows > 0 && pool.runs == 0 {
            return Err("terminal run pool has rows but no run slots".into());
        }
        if self.rows.len() != pool.rows {
            self.rows = vec![None; pool.rows];
            self.full_projection = true;
        }
        // A new pool means new nodes, whose written attributes are unknown.
        if self.slots.len() != slots {
            self.slots = vec![SlotState::default(); slots];
            self.full_projection = true;
        }
        let empty = self
            .empty
            .get_or_insert_with(|| Row::from(Vec::new()))
            .clone();
        // `project_font` records the active size before any rows are written. Direct callers (tests and the
        // projection bench) have no configured size, where 0 only feeds the counting recorder.
        let font_size = self.font.as_ref().map_or(0, |(size, _)| *size);
        for &row in dirty_rows {
            if row >= pool.rows {
                continue;
            }
            self.project_row(
                doc,
                pool,
                cell,
                font_size,
                row,
                frame.get(row).unwrap_or(&empty),
            )?;
        }
        Ok(())
    }

    /// Writes one row. A row with the same allocation as last frame, or the same runs in a new allocation, is
    /// skipped without copying its runs; only the handle is kept.
    fn project_row(
        &mut self,
        doc: &mut impl UiDocumentAccess,
        pool: Pool,
        cell: (f32, f32),
        font_size: u16,
        row: usize,
        runs: &Row,
    ) -> Result<(), String> {
        // Take the previous handle instead of cloning it: a row is stored back once per frame, so the frame holds
        // one refcount per row rather than two. A failed write leaves the slot empty and the next frame rewrites it.
        let previous = self.rows[row].take();
        if previous
            .as_ref()
            .is_some_and(|prev| Arc::ptr_eq(prev, runs))
        {
            self.rows[row] = previous;
            return Ok(());
        }
        if previous.as_deref().is_some_and(|prev| prev[..] == runs[..]) {
            self.rows[row] = Some(runs.clone());
            return Ok(());
        }
        let fitted = fit(runs, pool.runs);
        // `None` (never written) must write every slot, including the hidden ones. A row that was written
        // before only ever showed slots up to its previous or new run count; slots past both are already hidden,
        // so a rebuilt row with a few runs does not scan the whole pool.
        let prev_runs = previous.as_deref();
        let slot_count = match prev_runs {
            Some(prev) => prev.len().max(fitted.len()).min(pool.runs),
            None => pool.runs,
        };
        // One id buffer per row: a row formats an id per slot, not an allocation per slot.
        let mut id = String::new();
        let base = row * pool.runs;
        for slot in 0..slot_count {
            // Compare against the previous row under the same merge, without allocating its fitted form.
            if prev_runs.is_some_and(|prev| slot_matches(prev, &fitted, pool.runs, slot)) {
                continue;
            }
            run_id_into(&mut id, row, slot);
            if let Some(run) = fitted.get(slot) {
                // The node already shows this text when the previous row showed it in this slot and the node is shown.
                let text_same = self.slots[base + slot].visible
                    && prev_runs.is_some_and(|prev| prev_slot_text_eq(prev, pool.runs, slot, run));
                Self::write_run(
                    doc,
                    cell,
                    font_size,
                    RunWrite {
                        id: &id,
                        run,
                        row,
                        text_same,
                    },
                    &mut self.text,
                    &mut self.slots[base + slot],
                )?;
            } else {
                doc.visible(&id, false)?;
                // The node keeps its written properties, so showing it again writes only what changed.
                self.slots[base + slot].visible = false;
            }
        }
        self.rows[row] = Some(runs.clone());
        Ok(())
    }

    fn write_run(
        doc: &mut impl UiDocumentAccess,
        cell: (f32, f32),
        font_size: u16,
        target: RunWrite<'_>,
        text: &mut String,
        state: &mut SlotState,
    ) -> Result<(), String> {
        let RunWrite {
            id,
            run,
            row,
            text_same,
        } = target;
        if !text_same {
            // nowrap collapses ASCII spaces, so cells are written as no-break spaces to keep their width.
            text.clear();
            if run.text.as_bytes().contains(&b' ') {
                text.extend(
                    run.text
                        .chars()
                        .map(|c| if c == ' ' { '\u{a0}' } else { c }),
                );
            } else {
                // No space to convert: copy the bytes instead of decoding and re-encoding every character.
                text.push_str(&run.text);
            }
            doc.text_ref(id, text)?;
        }
        let (cell_w, cell_h) = cell;
        let (x, y, w, h) = match run.shape {
            Some(arm) => (
                (run.col as f32 + arm.x0) * cell_w,
                (row as f32 + arm.y0) * cell_h,
                (arm.x1 - arm.x0) * cell_w,
                (arm.y1 - arm.y0) * cell_h,
            ),
            None => (
                run.col as f32 * cell_w,
                row as f32 * cell_h,
                run.cells as f32 * cell_w,
                cell_h,
            ),
        };
        let weight = if run.bold { 700 } else { 400 };
        // A node that was never written needs every property.
        if !state.written {
            doc.position(id, x, y)?;
            doc.size(id, w, h)?;
            // Lazy font-size: only the nodes actually shown carry their own override. Hidden pool slots,
            // including rows reached only by the settings/search/menu overlays, never allocate one.
            doc.font_size(id, f32::from(font_size))?;
            doc.foreground(id, UiColor::from_rgb(run.fg, 255))?;
            match run.bg {
                Some(bg) => doc.background(id, UiColor::from_rgb(bg, 255))?,
                None => doc.background_clear(id)?,
            }
            doc.font_weight(id, weight)?;
            *state = SlotState {
                written: true,
                visible: true,
                pos: (x, y),
                size: (w, h),
                fg: run.fg,
                bg: run.bg,
                bold: run.bold,
            };
            return doc.visible(id, true);
        }
        // A hidden node keeps the properties it was last written with, so only its visibility is set here.
        if !state.visible {
            doc.visible(id, true)?;
            state.visible = true;
        }
        // A counter ticking or a log line scrolling keeps the box and style, so only the text above is written.
        if state.pos != (x, y) {
            doc.position(id, x, y)?;
            state.pos = (x, y);
        }
        if state.size != (w, h) {
            doc.size(id, w, h)?;
            state.size = (w, h);
        }
        if state.fg != run.fg {
            doc.foreground(id, UiColor::from_rgb(run.fg, 255))?;
            state.fg = run.fg;
        }
        if state.bg != run.bg {
            match run.bg {
                Some(bg) => doc.background(id, UiColor::from_rgb(bg, 255))?,
                None => doc.background_clear(id)?,
            }
            state.bg = run.bg;
        }
        if state.bold != run.bold {
            doc.font_weight(id, weight)?;
            state.bold = run.bold;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(col: usize, text: &str) -> Run {
        Run {
            col,
            cells: text.chars().count(),
            text: text.into(),
            fg: 0,
            bg: None,
            bold: false,
            shape: None,
        }
    }

    #[test]
    fn rows_within_the_pool_are_unchanged() {
        let runs = vec![run(0, "ab"), run(2, "cd")];
        assert_eq!(&*fit(&runs, crate::pool::TIERS[2].runs), runs.as_slice());
    }

    #[test]
    fn dense_tui_row_preserves_per_cell_colors_within_supported_width() {
        // OpenCode's dense coloured block art used to overflow the 64-node pool,
        // silently turning the tail into a single-colored text run.
        let runs: Vec<Run> = (0..120)
            .map(|i| Run {
                col: i,
                cells: 1,
                text: "█".into(),
                fg: i as u32,
                bg: None,
                bold: false,
                shape: None,
            })
            .collect();
        assert!(crate::pool::TIERS[2].runs >= 120);
        let fitted = fit(&runs, crate::pool::TIERS[2].runs);
        assert_eq!(&*fitted, runs.as_slice());
    }

    #[test]
    fn wide_block_rows_keep_every_shape_run_on_the_largest_tier() {
        // A 240-column window (wider than the old 192-run tier) alternating colour and box/block glyphs: each cell is a
        // rectangle, so the largest tier must hold every one of them without a merged text tail.
        use crate::glyphs::Arm;
        let runs: Vec<Run> = (0..240)
            .map(|i| Run {
                col: i,
                cells: 1,
                text: ["█", "▌", "▐"][i % 3].into(),
                fg: (i % 2) as u32,
                bg: None,
                bold: false,
                shape: Some(Arm {
                    x0: 0.0,
                    x1: 1.0,
                    y0: 0.0,
                    y1: 1.0,
                }),
            })
            .collect();
        let largest = crate::pool::TIERS[crate::pool::TIERS.len() - 1].runs;
        let fitted = fit(&runs, largest);
        assert_eq!(&*fitted, runs.as_slice());
    }

    #[test]
    fn overflowing_rows_merge_their_tail_without_losing_cells() {
        let runs: Vec<Run> = (0..5).map(|i| run(i, "x")).collect();
        let fitted = fit(&runs, 3);
        assert_eq!(fitted.len(), 3);
        assert_eq!(fitted[2].col, 2);
        assert_eq!(fitted[2].cells, 3);
        assert_eq!(fitted[2].text, "xxx");
    }

    #[test]
    fn overflowing_row_slots_compare_under_the_same_merge() {
        let prev: Vec<Run> = (0..5).map(|i| run(i, "x")).collect();
        let fitted = fit(&prev, 3);
        assert!((0..3).all(|slot| slot_matches(&prev, &fitted, 3, slot)));

        let mut text_changed = prev.clone();
        text_changed[4].text = "y".into();
        let fitted = fit(&text_changed, 3);
        assert!(slot_matches(&prev, &fitted, 3, 0));
        assert!(!slot_matches(&prev, &fitted, 3, 2), "merged text differs");

        let mut head_changed = prev.clone();
        head_changed[2].fg = 9;
        let fitted = fit(&head_changed, 3);
        assert!(!slot_matches(&prev, &fitted, 3, 2), "merged colour differs");

        // Only the first merged run's style reaches the merged slot, so a later run's colour cannot change it.
        let mut later_changed = prev.clone();
        later_changed[4].fg = 9;
        let fitted = fit(&later_changed, 3);
        assert!(slot_matches(&prev, &fitted, 3, 2));
    }

    #[test]
    fn slots_past_a_shorter_row_stay_hidden() {
        let prev: Vec<Run> = (0..2).map(|i| run(i, "x")).collect();
        let fitted = fit(&prev, 3);
        assert!(slot_matches(&prev, &fitted, 3, 0));
        // The previous row already lacked the slot, so re-hiding it would be another no-op write.
        assert!(slot_matches(&prev, &fitted, 3, 2));
    }
}

/// htop-like steady-state benchmark: per tick, counters for dirty rows, rebuilt rows, run texts built, projected
/// nodes (text writes), document setter calls and frames. Run with `--nocapture` to see the numbers.
#[cfg(test)]
mod bench {
    use flamewm_ui_core::style::UiLayer;
    use flamewm_ui_x11::{Overflow, RuntimeImage, UiColor, UiDocumentAccess};

    use super::*;
    use crate::parser::Parser;
    use crate::screen::{CursorShape, Screen};
    use crate::themes::builtin_themes;
    use crate::view::{GridOptions, RunCache};

    /// Counts every document setter call; `texts` counts node text writes (projected run nodes). The `*_by_id`
    /// maps keep the last value written per node, so a test can check what the document shows (a shadow document).
    #[derive(Default)]
    struct Recorder {
        calls: usize,
        texts: usize,
        text_by_id: std::collections::HashMap<String, String>,
        visible_by_id: std::collections::HashMap<String, bool>,
        pos_by_id: std::collections::HashMap<String, (f32, f32)>,
        fg_by_id: std::collections::HashMap<String, UiColor>,
    }

    impl Recorder {
        /// Zeroes the call counters before one frame, keeping the shadow state.
        fn reset_counts(&mut self) {
            self.calls = 0;
            self.texts = 0;
        }

        /// Checks that the shadow document shows exactly `frame` (up to the pool's slots): every run is a visible node
        /// with its text, column and colour, and every other slot of the pool is hidden.
        fn assert_shows(&self, frame: &[Row], pool: Pool, cell: (f32, f32)) {
            let mut id = String::new();
            for row in 0..pool.rows {
                let fitted = frame
                    .get(row)
                    .map_or(Cow::Owned(Vec::new()), |runs| fit(runs, pool.runs));
                for slot in 0..pool.runs {
                    run_id_into(&mut id, row, slot);
                    let shown = self.visible_by_id.get(&id).copied().unwrap_or(false);
                    match fitted.get(slot) {
                        Some(run) => {
                            assert!(shown, "row {row} slot {slot} must be visible");
                            let expected: String = run
                                .text
                                .chars()
                                .map(|c| if c == ' ' { '\u{a0}' } else { c })
                                .collect();
                            assert_eq!(
                                self.text_by_id.get(&id),
                                Some(&expected),
                                "row {row} slot {slot} text"
                            );
                            assert_eq!(
                                self.pos_by_id.get(&id).copied(),
                                Some((run.col as f32 * cell.0, row as f32 * cell.1)),
                                "row {row} slot {slot} position"
                            );
                            assert_eq!(
                                self.fg_by_id.get(&id).copied(),
                                Some(UiColor::from_rgb(run.fg, 255)),
                                "row {row} slot {slot} colour"
                            );
                        }
                        None => {
                            assert!(!shown, "row {row} slot {slot} must be hidden (stale cell)");
                        }
                    }
                }
            }
        }
    }

    impl UiDocumentAccess for Recorder {
        fn text(&mut self, id: &str, text: String) -> Result<(), String> {
            self.calls += 1;
            self.texts += 1;
            self.text_by_id.insert(id.to_owned(), text);
            Ok(())
        }
        fn image_rgb8(&mut self, _: &str, _: RuntimeImage) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn image_rgba8(&mut self, _: &str, _: RuntimeImage) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn visible(&mut self, id: &str, visible: bool) -> Result<(), String> {
            self.calls += 1;
            self.visible_by_id.insert(id.to_owned(), visible);
            Ok(())
        }
        fn toggle(&mut self, _: &str, _: &str, _: bool) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn position(&mut self, id: &str, x: f32, y: f32) -> Result<(), String> {
            self.calls += 1;
            self.pos_by_id.insert(id.to_owned(), (x, y));
            Ok(())
        }
        fn size(&mut self, _: &str, _: f32, _: f32) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn background(&mut self, _: &str, _: UiColor) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn border(&mut self, _: &str, _: UiColor) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn foreground(&mut self, id: &str, color: UiColor) -> Result<(), String> {
            self.calls += 1;
            self.fg_by_id.insert(id.to_owned(), color);
            Ok(())
        }
        fn background_clear(&mut self, _: &str) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn border_clear(&mut self, _: &str) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn foreground_clear(&mut self, _: &str) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn font_size(&mut self, _: &str, _: f32) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn font_weight(&mut self, _: &str, _: u16) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn overflow(&mut self, _: &str, _: Overflow, _: Overflow) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
        fn layer(&mut self, _: &str, _: UiLayer) -> Result<(), String> {
            self.calls += 1;
            Ok(())
        }
    }

    /// One htop-like tick: cursor home, then 40 coloured rows. Most cells repeat every tick; two CPU cells change.
    fn htop_tick(tick: usize) -> Vec<u8> {
        let mut out = b"\x1b[H".to_vec();
        for row in 0..40 {
            let cpu = if row == 3 || row == 17 {
                (tick * 7 + row) % 100
            } else {
                (row * 2) % 100
            };
            // Each line fits the 80-column screen so no text wraps into the next row.
            let line = format!(
                "\x1b[{};1H\x1b[1;32m{:>5} \x1b[0m\x1b[36mroot   \x1b[0m{:>3}% \x1b[33m||||||||||\x1b[0m htop-worker-{:02}  lorem ipsum dolor",
                row + 2,
                1000 + row,
                cpu,
                row,
            );
            out.extend(line.bytes());
        }
        out
    }

    /// A typed character overwrites one cell of one row: that row's single run is the only
    /// projected text node, and no other row is written.
    #[test]
    fn one_char_edit_projects_one_run_node() {
        let palette = builtin_themes()[0].palette.clone();
        let options = GridOptions {
            view_offset: 0,
            selection: None,
            cursor: false,
            cursor_shape: CursorShape::Block,
        };
        let mut screen = Screen::new(80, 42, 0);
        let mut parser = Parser::new();
        let mut cache = RunCache::default();
        let mut ui = UiCache::default();
        parser.advance(b"hello world\r\nsecond line", &mut screen);
        let rows = cache.update(&mut screen, &palette, &options).to_vec();
        ui.project_rows(
            &mut Recorder::default(),
            crate::pool::TIERS[2],
            (8.0, 16.0),
            &rows,
        )
        .expect("project");

        parser.advance(b"\x1b[1;3HX", &mut screen);
        let rows = cache.update(&mut screen, &palette, &options).to_vec();
        let mut doc = Recorder::default();
        ui.project_rows(&mut doc, crate::pool::TIERS[2], (8.0, 16.0), &rows)
            .expect("project");
        assert_eq!(doc.texts, 1, "one edited run projects one text node");
    }

    const WRITE_POOL: Pool = crate::pool::TIERS[1];
    const WRITE_CELL: (f32, f32) = (8.0, 16.0);

    /// A screen with its run cache and projected document, driven the way `App::project` drives them.
    struct Harness {
        palette: crate::themes::Palette,
        options: GridOptions,
        screen: Screen,
        parser: Parser,
        cache: RunCache,
        ui: UiCache,
        doc: Recorder,
        /// The frame rows of the last `frame` call, for checking what the document shows.
        last: Vec<Row>,
    }

    impl Harness {
        fn new(cols: usize, rows: usize) -> Self {
            Self {
                palette: builtin_themes()[0].palette.clone(),
                options: GridOptions {
                    view_offset: 0,
                    selection: None,
                    cursor: false,
                    cursor_shape: CursorShape::Block,
                },
                screen: Screen::new(cols, rows, 1000),
                parser: Parser::new(),
                cache: RunCache::default(),
                ui: UiCache::default(),
                doc: Recorder::default(),
                last: Vec::new(),
            }
        }

        fn feed(&mut self, bytes: &[u8]) {
            self.parser.advance(bytes, &mut self.screen);
        }

        /// Writes every row's static text, so each row is one run.
        fn fill_rows(&mut self) {
            let mut bytes = Vec::new();
            for row in 1..=self.screen.rows() {
                bytes.extend(format!("\x1b[{row};1Hstatic line {row:02} with some text").bytes());
            }
            self.feed(&bytes);
        }

        /// Projects the current screen as one frame. Returns the rows written, i.e. the changed rows.
        fn frame(&mut self) -> usize {
            self.doc.reset_counts();
            self.last = self
                .cache
                .update(&mut self.screen, &self.palette, &self.options)
                .to_vec();
            let layout = (self.screen.cols(), self.screen.rows(), WRITE_CELL);
            self.ui
                .project_frame(&mut self.doc, WRITE_POOL, WRITE_CELL, layout, &self.last)
                .expect("project");
            self.ui.dirty_rows.len()
        }

        /// The shadow document shows exactly the last frame: no stale text, position, colour or visibility.
        fn check(&self) {
            self.doc.assert_shows(&self.last, WRITE_POOL, WRITE_CELL);
        }
    }

    /// A TUI spinner rewriting one cell of the bottom-left corner of a static 120x40 screen: one row projected and one
    /// text write per tick, nothing else.
    #[test]
    fn spinner_cell_writes_one_text_node_per_tick() {
        const SPINNER: [char; 4] = ['|', '/', '-', '\\'];
        let mut h = Harness::new(120, 40);
        h.fill_rows();
        h.frame();
        h.check();
        for tick in 0..100 {
            let glyph = SPINNER[tick % 4];
            h.feed(format!("\x1b[40;1H{glyph}").as_bytes());
            assert_eq!(
                h.frame(),
                1,
                "tick {tick}: only the spinner row is projected"
            );
            assert_eq!(
                h.cache.rebuilt, 1,
                "tick {tick}: only the spinner row is rebuilt"
            );
            assert_eq!(
                (h.doc.calls, h.doc.texts),
                (1, 1),
                "tick {tick}: one text write and nothing else"
            );
        }
        h.check();
    }

    /// Rewriting cells with the glyphs they already hold, and a full repaint with identical text, writes nothing.
    #[test]
    fn same_glyph_rewrite_writes_nothing() {
        let mut h = Harness::new(120, 40);
        h.fill_rows();
        h.frame();
        h.feed(b"\x1b[40;1Hs");
        assert_eq!(h.frame(), 0, "a same-glyph write dirties no row");
        assert_eq!((h.doc.calls, h.cache.rebuilt), (0, 0));
        h.fill_rows();
        assert_eq!(h.frame(), 0, "an identical full repaint dirties no row");
        assert_eq!((h.doc.calls, h.cache.rebuilt), (0, 0));
        h.check();
    }

    /// A colour pulse on one cell writes only the foreground of its run: the text and geometry stay as they are.
    #[test]
    fn colour_only_pulse_writes_only_the_foreground() {
        let mut h = Harness::new(120, 40);
        h.fill_rows();
        h.frame();
        // The first pulse splits row 40 into two runs; later pulses only recolour the first one.
        h.feed(b"\x1b[40;1H\x1b[31ms\x1b[39m");
        h.frame();
        for tick in 0..60 {
            let colour = 32 + tick % 5;
            h.feed(format!("\x1b[40;1H\x1b[{colour}ms\x1b[39m").as_bytes());
            assert_eq!(
                h.frame(),
                1,
                "tick {tick}: only the pulsing row is projected"
            );
            assert_eq!(
                (h.doc.calls, h.doc.texts),
                (1, 0),
                "tick {tick}: only the foreground is written"
            );
        }
        h.check();
    }

    /// A coloured word appearing inside a row adds two runs to that row only; removing it again hides them and
    /// restores the text of the first run.
    #[test]
    fn run_appearing_and_disappearing_touches_only_its_row() {
        let mut h = Harness::new(120, 40);
        h.fill_rows();
        h.frame();
        // Row 40 becomes three runs. The first run shrinks (text and size); the two new nodes need every property once.
        h.feed(b"\x1b[40;8H\x1b[31mX\x1b[39m");
        assert_eq!(h.frame(), 1, "only the changed row is projected");
        assert_eq!((h.doc.calls, h.doc.texts), (18, 3));
        h.check();
        // Writing the original glyph back merges the runs: the two extra nodes are hidden and nothing else is written.
        h.feed(b"\x1b[40;8Hl");
        assert_eq!(h.frame(), 1, "only the changed row is projected");
        assert_eq!(
            (h.doc.calls, h.doc.texts),
            (4, 1),
            "text, size and two hides"
        );
        h.check();
    }

    /// Full clear, full-screen scroll, resize and the alternate screen each leave the document showing the screen:
    /// every affected row is rewritten and no stale cell survives.
    #[test]
    fn clears_scrolls_resizes_and_alt_screen_leave_no_stale_cells() {
        let mut h = Harness::new(120, 40);
        h.fill_rows();
        h.frame();
        h.feed(b"\x1b[2J");
        assert_eq!(h.frame(), 40, "a full clear rewrites every row");
        h.check();
        h.fill_rows();
        h.frame();
        h.feed(b"\x1b[40;1H\n");
        assert_eq!(h.frame(), 40, "a full-screen scroll moves every row");
        h.check();
        h.screen.resize(100, 30);
        h.frame();
        h.check();
        h.feed(b"\x1b[?1049h\x1b[1;1HALT");
        h.frame();
        h.check();
        h.feed(b"\x1b[?1049l");
        h.frame();
        h.check();
    }

    /// Random cell writes, colours and scrolls: after every frame the shadow document equals the screen.
    #[test]
    fn random_edits_keep_the_shadow_document_equal_to_the_screen() {
        const WORDS: [&str; 5] = ["ab", "x", " ", "hello", "█"];
        let mut h = Harness::new(60, 20);
        let mut seed = 0x2545_f491_u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        for step in 0..400 {
            let mut bytes = Vec::new();
            for _ in 0..1 + next() % 4 {
                let (row, col) = (next() % 20 + 1, next() % 60 + 1);
                let colour = 30 + next() % 8;
                let word = WORDS[next() % WORDS.len()];
                bytes.extend(format!("\x1b[{row};{col}H\x1b[{colour}m{word}\x1b[0m").bytes());
            }
            if step % 37 == 0 {
                bytes.extend(b"\x1b[20;1H\n");
            }
            h.feed(&bytes);
            h.frame();
            h.check();
        }
    }

    /// Stage timing breakdown of the terminal pipeline, best of 5 per stage. Not a pass/fail check:
    /// `cargo test -p flamewm-terminal --profile fast pipeline_breakdown -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark: run with --ignored --nocapture"]
    fn pipeline_breakdown() {
        use crate::parser::Perform;
        use std::time::Instant;

        struct Null;
        impl Perform for Null {
            fn print(&mut self, c: char) {
                std::hint::black_box(c);
            }
            fn execute(&mut self, byte: u8) {
                std::hint::black_box(byte);
            }
            fn csi(&mut self, p: Option<u8>, params: &[Vec<u16>], i: &[u8], a: u8) {
                std::hint::black_box((p, params, i, a));
            }
            fn esc(&mut self, i: &[u8], f: u8) {
                std::hint::black_box((i, f));
            }
            fn osc(&mut self, s: &[Vec<u8>]) {
                std::hint::black_box(s);
            }
        }
        fn best(mut run: impl FnMut() -> f64) -> f64 {
            (0..5).map(|_| run()).fold(f64::MAX, f64::min)
        }
        fn secs(f: impl FnOnce()) -> f64 {
            let started = Instant::now();
            f();
            started.elapsed().as_secs_f64()
        }

        let plain: Vec<u8> = (0..60_000)
            .flat_map(|n| {
                format!("row {n:6} the quick brown fox jumps over the lazy dog\r\n").into_bytes()
            })
            .collect();
        let sgr: Vec<u8> = (0..60_000)
            .flat_map(|n| {
                format!(
                    "\x1b[1;3{}m{n:6}\x1b[0m \x1b[38;5;{}mjumps over\x1b[0m the lazy dog\r\n",
                    n % 7,
                    n % 256
                )
                .into_bytes()
            })
            .collect();
        let linefeeds = vec![b'\n'; 60_000];
        let palette = builtin_themes()[0].palette.clone();
        let options = |cursor| GridOptions {
            view_offset: 0,
            selection: None,
            cursor,
            cursor_shape: CursorShape::Block,
        };
        let mut rows_out: Vec<(&str, f64, usize, &str)> = Vec::new();

        // parse: VT state machine only, into a no-op performer.
        let parse_plain = best(|| secs(|| Parser::new().advance(&plain, &mut Null)));
        let parse_sgr = best(|| secs(|| Parser::new().advance(&sgr, &mut Null)));
        // parse + screen apply (cell writes, SGR, wrap); apply = total - parse.
        let total_plain = best(|| {
            secs(|| {
                let mut screen = Screen::new(120, 40, 10_000);
                Parser::new().advance(&plain, &mut screen);
                std::hint::black_box(&screen);
            })
        });
        let total_sgr = best(|| {
            secs(|| {
                let mut screen = Screen::new(120, 40, 10_000);
                Parser::new().advance(&sgr, &mut screen);
                std::hint::black_box(&screen);
            })
        });
        // scroll: a full screen fed bare linefeeds, one scroll_up (row removal, blank row, history pack) each.
        let scroll = best(|| {
            secs(|| {
                let mut screen = Screen::new(120, 40, 10_000);
                Parser::new().advance(b"\x1b[40;1H", &mut screen);
                Parser::new().advance(&linefeeds, &mut screen);
                std::hint::black_box(&screen);
            })
        });

        let mut mixed = Screen::new(120, 40, 10_000);
        Parser::new().advance(&sgr, &mut mixed);

        // shaping: a cold RunCache rebuilds every row (glyph_rects, run merge) of a mixed-text screen.
        let shape_full = best(|| {
            secs(|| {
                let mut cache = RunCache::default();
                std::hint::black_box(cache.update(&mut mixed, &palette, &options(false)));
            })
        });
        // dirty tracking: warm cache, one typed char per update (dirty row + key compare), 2000 updates.
        let mut warm = RunCache::default();
        warm.update(&mut mixed, &palette, &options(false));
        let typing = best(|| {
            secs(|| {
                for _ in 0..2000 {
                    Parser::new().advance(b"x\x08", &mut mixed);
                    std::hint::black_box(warm.update(&mut mixed, &palette, &options(false)));
                }
            }) / 2000.0
        });
        // cursor blink: warm cache, cursor drawn on/off alternately (rebuilds the cursor row only), 2000 updates.
        let blink = best(|| {
            secs(|| {
                for i in 0..2000 {
                    std::hint::black_box(warm.update(&mut mixed, &palette, &options(i % 2 == 0)));
                }
            }) / 2000.0
        });
        // paint: retained-UI projection of a full screen of runs (cold UiCache, every row written).
        let rows = {
            let mut cache = RunCache::default();
            cache.update(&mut mixed, &palette, &options(false)).to_vec()
        };
        let paint_full = best(|| {
            secs(|| {
                let mut ui = UiCache::default();
                ui.project_rows(
                    &mut Recorder::default(),
                    crate::pool::TIERS[1],
                    (8.0, 16.0),
                    &rows,
                )
                .expect("project");
            })
        });

        let per = |total: f64, n: f64| total * 1e9 / n;
        let bytes_plain = plain.len() as f64;
        let bytes_sgr = sgr.len() as f64;
        rows_out.push((
            "parse (plain)",
            per(parse_plain, bytes_plain),
            plain.len(),
            "ns/byte",
        ));
        rows_out.push((
            "parse (sgr)",
            per(parse_sgr, bytes_sgr),
            sgr.len(),
            "ns/byte",
        ));
        rows_out.push((
            "apply = total-parse (plain)",
            per(total_plain - parse_plain, bytes_plain),
            plain.len(),
            "ns/byte",
        ));
        rows_out.push((
            "apply = total-parse (sgr)",
            per(total_sgr - parse_sgr, bytes_sgr),
            sgr.len(),
            "ns/byte",
        ));
        rows_out.push((
            "scroll (linefeed, full screen)",
            per(scroll, 60_000.0),
            60_000,
            "ns/linefeed",
        ));
        rows_out.push((
            "shape: cold RunCache, 40 rows",
            per(shape_full, 40.0),
            40,
            "ns/row",
        ));
        rows_out.push((
            "dirty: typed char + update",
            typing * 1e9,
            2000,
            "ns/update",
        ));
        rows_out.push((
            "cursor blink repaint update",
            blink * 1e9,
            2000,
            "ns/update",
        ));
        rows_out.push((
            "paint: UI projection, 40 rows",
            per(paint_full, 40.0),
            40,
            "ns/row",
        ));
        for (name, value, n, unit) in &rows_out {
            eprintln!("pipeline {name}: {value:.0} {unit} (n={n}, best of 5)");
        }
    }

    #[test]
    fn htop_steady_state_counters() {
        const TICKS: usize = 50;
        let palette = builtin_themes()[0].palette.clone();
        let options = GridOptions {
            view_offset: 0,
            selection: None,
            cursor: false,
            cursor_shape: CursorShape::Block,
        };
        let mut screen = Screen::new(80, 42, 0);
        let mut parser = Parser::new();
        let mut cache = RunCache::default();
        let mut ui = UiCache::default();

        parser.advance(&htop_tick(0), &mut screen);
        let mut prev = cache.update(&mut screen, &palette, &options).to_vec();
        ui.project_rows(
            &mut Recorder::default(),
            crate::pool::TIERS[2],
            (8.0, 16.0),
            &prev,
        )
        .expect("project");

        let (mut dirty, mut rebuilt, mut run_texts, mut texts, mut calls, mut frames) =
            (0, 0, 0, 0, 0, 0);
        for tick in 1..=TICKS {
            parser.advance(&htop_tick(tick), &mut screen);
            dirty += screen.pending_dirty_rows();
            let rows = cache.update(&mut screen, &palette, &options).to_vec();
            rebuilt += cache.rebuilt;
            // Each run of a rebuilt row owns one text string.
            run_texts += rows
                .iter()
                .zip(&prev)
                .filter(|(row, old)| !Arc::ptr_eq(row, old))
                .map(|(row, _)| row.len())
                .sum::<usize>();
            let mut doc = Recorder::default();
            ui.project_rows(&mut doc, crate::pool::TIERS[2], (8.0, 16.0), &rows)
                .expect("project");
            texts += doc.texts;
            calls += doc.calls;
            frames += 1;
            prev = rows;
        }
        let per = |total: usize| total as f64 / TICKS as f64;
        eprintln!(
            "htop bench ({TICKS} ticks, per tick): dirty_rows={:.2} rebuilt_rows={:.2} run_text_strings={:.2} projected_text_nodes={:.2} setter_calls={:.2} frames={:.2}",
            per(dirty),
            per(rebuilt),
            per(run_texts),
            per(texts),
            per(calls),
            per(frames)
        );
    }

    /// The shipped terminal document (tier 0, staged by build.rs with its real stylesheets) must paint no text
    /// shadow: no run may inherit the root `--text-shadow` default, which would paint a blurred offset copy under
    /// every glyph, whatever the desktop `textShadow` setting says.
    #[test]
    fn terminal_text_paints_no_shadow() {
        let page = std::path::Path::new(env!("OUT_DIR")).join("terminal/terminal-0.html");
        let compiled = flamewm_render_compiler::compile_file(
            &page,
            &[],
            flamewm_render_compiler::CompileOptions::default(),
        )
        .expect("compile staged terminal page");
        let texts: Vec<_> = compiled
            .document
            .nodes
            .iter()
            .filter(|node| !node.text.is_empty())
            .collect();
        assert!(!texts.is_empty(), "terminal page has no text runs");
        for node in texts {
            assert!(
                node.style.text_shadow.is_none(),
                "terminal text node {:?} inherits a text shadow: {:?}",
                node.id,
                node.style.text_shadow
            );
        }
    }
}
