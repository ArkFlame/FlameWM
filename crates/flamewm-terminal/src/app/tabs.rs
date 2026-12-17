//! Tab lifecycle, the tab bar with its hit areas, and inline tab rename.

use super::layout::PaneNode;
use super::{App, Tab, View};
use crate::glyphs::Arm;
use crate::pty::Launch;
use crate::screen::char_width;
use crate::view::Row;
use crate::view::Run;
use crate::view::text_run;

/// Display cells of a tab title the bar shows.
const TAB_TITLE_CELLS: usize = 24;

/// Cells a tab's close affordance (`× `) takes after its label.
const CLOSE_CELLS: usize = 2;

/// Cells the new-tab button (` + `) takes.
const NEW_TAB_CELLS: usize = 3;

/// Cursor drawn after the text of a tab being renamed.
const RENAME_CURSOR: &str = "\u{258f}";

fn display_cells(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// `text` cut to at most `TAB_TITLE_CELLS` display cells. A wide glyph that would cross the limit is dropped, so the
/// result never exceeds the limit and never splits a character.
fn title_prefix(text: &str) -> &str {
    let mut cells = 0;
    for (at, c) in text.char_indices() {
        cells += char_width(c);
        if cells > TAB_TITLE_CELLS {
            return &text[..at];
        }
    }
    text
}

/// First tab a strip `budget` cells wide shows: the window ending at the active tab, so the active tab is always
/// visible. A window always starts at a tab boundary; when everything fits it starts at tab 0.
fn strip_window(widths: &[usize], active: usize, budget: usize) -> usize {
    let mut first = active.min(widths.len().saturating_sub(1));
    let mut used = widths.get(first).copied().unwrap_or(0);
    while first > 0 && used + widths[first - 1] <= budget {
        used += widths[first - 1];
        first -= 1;
    }
    first
}

fn bar_text_run(col: usize, text: &str, fg: u32, bg: Option<u32>, bold: bool) -> Run {
    let mut run = text_run(col, text, fg, bg, bold);
    run.cells = display_cells(text);
    run
}

/// Paints a one-cell insertion marker at `col`, splitting the run that covers it. Past the last cell the marker
/// lands on the last cell instead, so it is always visible.
fn mark_drop(row: Vec<Run>, col: usize, colour: u32) -> Vec<Run> {
    let past_end = row
        .last()
        .map(|run| run.col + run.cells)
        .filter(|end| col >= *end);
    let col = past_end.map_or(col, |end| end.saturating_sub(1));
    let mut out = Vec::with_capacity(row.len() + 2);
    let mut marked = false;
    for run in row {
        let end = run.col + run.cells;
        if marked || !(run.col..end).contains(&col) {
            out.push(run);
            continue;
        }
        let at = col - run.col;
        if at > 0 {
            out.push(slice_run(&run, 0, at));
        }
        let mut marker = slice_run(&run, at, at + 1);
        marker.bg = Some(colour);
        out.push(marker);
        if at + 1 < run.cells {
            out.push(slice_run(&run, at + 1, run.cells));
        }
        marked = true;
    }
    out
}

/// `run` cut to cells `from..to` (relative to the run), text cut one character per cell.
fn slice_run(run: &Run, from: usize, to: usize) -> Run {
    let shape = run.shape.map(|arm| Arm {
        x0: (arm.x0 - from as f32).max(0.0),
        x1: (arm.x1 - from as f32).min((to - from) as f32),
        ..arm
    });
    Run {
        col: run.col + from,
        cells: to - from,
        text: run.text.chars().skip(from).take(to - from).collect(),
        fg: run.fg,
        bg: run.bg,
        bold: run.bold,
        shape,
    }
}

/// Index of an element after the element at `from` moved to `to`.
fn remap_index(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < index && index <= to {
        index - 1
    } else if to <= index && index < from {
        index + 1
    } else {
        index
    }
}

/// Inline tab rename in progress: the tab index and the text typed so far.
pub struct Rename {
    pub tab: usize,
    pub text: String,
}

/// Tab bar targets, in window coordinates on row 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Tab(usize),
    Close(usize),
    NewTab,
    Settings,
}

/// A tab drag in progress: the tab the primary press started on and the insertion slot under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TabDrag {
    /// Index of the dragged tab in the current order.
    tab: usize,
    /// Insertion index under the pointer, `0..=tabs.len()`, in the current order.
    drop: usize,
}

impl TabDrag {
    /// Index the tab takes once removed from its slot, or `None` when the drag would not move it.
    fn target(self) -> Option<usize> {
        let slot = if self.drop <= self.tab {
            self.drop
        } else {
            self.drop - 1
        };
        (slot != self.tab).then_some(slot)
    }

    /// Whether the bar paints a drop marker for this drag.
    fn marks(self) -> bool {
        self.target().is_some()
    }
}

/// Grid rows the tab strip takes at the top of the window: 1 when the strip shows, else 0. The strip shows with
/// more than one tab, or when `forced` (an inline rename or the settings view). Every layout, hit test and PTY size
/// reads this one value through `App::strip_rows`, so nothing is offset.
pub const fn tab_strip_rows(tab_count: usize, forced: bool) -> usize {
    if forced || tab_count > 1 { 1 } else { 0 }
}

/// What the bar shows: the settings back button, the tab strip, or nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarShape {
    /// No bar has been built yet; never equal to a built shape.
    Unbuilt,
    Back,
    Strip,
    Hidden,
}

/// Tab bar row and hit areas on row 0, kept with the inputs they were built from. Rebuilt only when the shape, the
/// active tab, the window width, the colours the bar uses or a displayed title changed.
pub(super) struct TabBarCache {
    shape: BarShape,
    active: usize,
    /// Window columns the strip window was fitted to; a resize re-fits which tabs show.
    cols: usize,
    /// Foreground, muted text and selection colours the labels were drawn with.
    colours: (u32, u32, u32),
    /// Title each tab showed when built, rename text and cursor included.
    titles: Vec<String>,
    /// The bar's runs as a shared row; frames hand this out as row 0.
    pub(super) row: Row,
    pub(super) hits: Vec<(usize, usize, Hit)>,
    hover: Option<Hit>,
    /// Pointer column the hover was resolved from, kept across rebuilds so a title change does not blink the fill
    /// off under a stationary pointer.
    hover_col: Option<usize>,
    /// Tab drag in progress, kept across rebuilds so a title change does not end it.
    drag: Option<TabDrag>,
    base_row: Row,
}

impl TabBarCache {
    pub(super) fn unbuilt() -> Self {
        Self {
            shape: BarShape::Unbuilt,
            active: 0,
            cols: 0,
            colours: (0, 0, 0),
            titles: Vec::new(),
            row: Row::from(Vec::<Run>::new()),
            hits: Vec::new(),
            hover: None,
            hover_col: None,
            drag: None,
            base_row: Row::from(Vec::<Run>::new()),
        }
    }

    /// Hit area at column `col`, if any covers it.
    fn hit_at(&self, col: usize) -> Option<Hit> {
        self.hits
            .iter()
            .find(|(start, end, _)| (*start..*end).contains(&col))
            .map(|(_, _, hit)| *hit)
    }

    /// Rebuilds `row` from `base_row` with the hover fill and the drag drop marker applied. With neither, the
    /// row stays the shared base allocation, so an idle bar allocates nothing.
    fn repaint_row(&mut self) {
        if self.hover.is_none() && !self.drag.is_some_and(TabDrag::marks) {
            self.row = self.base_row.clone();
            return;
        }
        let selection = self.colours.2;
        let hover = self.hover.and_then(|hit| {
            self.hits
                .iter()
                .find(|(_, _, candidate)| *candidate == hit)
                .map(|(start, end, _)| (*start, *end))
        });
        let mut row: Vec<Run> = self
            .base_row
            .iter()
            .map(|run| {
                let mut run = run.clone();
                if let Some((start, end)) = hover
                    && run.col < end
                    && run.col + run.cells > start
                {
                    run.bg = Some(selection);
                }
                run
            })
            .collect();
        if let Some(drag) = self.drag
            && drag.marks()
            && let Some(col) = self.drop_column(drag.drop)
        {
            row = mark_drop(row, col, selection);
        }
        self.row = Row::from(row);
    }

    /// Cell column the drop marker for insertion index `drop` is painted at: the slot's first cell, or the last
    /// shown tab's last cell for the slot after it.
    fn drop_column(&self, drop: usize) -> Option<usize> {
        let mut last = None;
        let mut last_end = 0;
        for (start, end, hit) in &self.hits {
            match hit {
                Hit::Tab(index) => {
                    if *index == drop {
                        return Some(*start);
                    }
                    last = Some(*index);
                }
                Hit::Close(_) => last_end = *end,
                _ => {}
            }
        }
        last_end
            .checked_sub(1)
            .filter(|_| last.is_some_and(|last| drop == last + 1))
    }

    /// Insertion index for a pointer at column `col`: before the first shown tab whose midpoint is past it, else
    /// after the last shown tab.
    fn drop_index(&self, col: usize) -> usize {
        let mut start = None;
        let mut after = 0;
        for (from, to, hit) in &self.hits {
            match hit {
                Hit::Tab(index) => start = Some((*index, *from)),
                Hit::Close(index) => {
                    after = *index + 1;
                    if let Some((index, from)) = start.take()
                        && col < from + (*to - from) / 2
                    {
                        return index;
                    }
                }
                _ => {}
            }
        }
        after
    }
}

/// Whether `shown` is the default title of tab number `number` (1-based), compared without building it.
fn is_default_title(shown: &str, number: usize) -> bool {
    let Some(digits) = shown.strip_prefix("Terminal ") else {
        return false;
    };
    let width = number.checked_ilog10().map_or(1, |exp| exp as usize + 1);
    digits.len() == width && digits.parse::<usize>() == Ok(number)
}

impl App {
    /// Strip rows for the current tabs and view.
    pub fn strip_rows(&self) -> usize {
        let forced = self.rename.is_some() || matches!(self.view, View::Settings(_));
        tab_strip_rows(self.tabs.len(), forced)
    }

    /// Re-fits the grid, its PTYs and the panes to the window when the strip height changed.
    pub(super) fn sync_grid(&mut self) {
        let (width, height) = self.window;
        let (cols, rows) = self.grid_for(width, height);
        if cols != self.cols || rows != self.grid_rows {
            self.set_window(width, height);
        }
    }

    /// Starts a tab. `launch` defaults to the user's shell in `cwd`.
    pub fn open_tab(&mut self, launch: Launch) -> Result<(), String> {
        let pane = self.start_pane(&launch, self.cols, self.grid_rows)?;
        let id = pane.session.id;
        // Flamefetch now prints into the PTY once before the first shell prompt.
        self.banner = false;
        self.tabs.push(Tab {
            id,
            title: None,
            root: PaneNode::Leaf(pane),
            focused: id,
        });
        self.active = self.tabs.len() - 1;
        self.refresh_focused_search();
        self.sync_grid();
        Ok(())
    }

    /// Opens a tab in the focused pane's working directory (the shell when the directory is unknown).
    pub fn open_tab_here(&mut self) -> Result<(), String> {
        // Same fallback as a split: a deleted or unreadable cwd falls back to home.
        let cwd = self.split_cwd();
        self.open_tab(Launch::shell(cwd))
    }

    pub fn close_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            // A drag's source and drop indices do not survive a tab leaving the order.
            self.bar_cache.drag = None;
            let mut tab = self.tabs.remove(index);
            for pane in tab.root.leaves_mut() {
                pane.session.pty.kill();
            }
            // Release the closing tab's baked rows now instead of waiting for the next frame, and give the
            // map its buckets back so repeated open/close cycles do not keep the high-water mark.
            self.pane_runs.retain(|id, _| !tab.root.contains(*id));
            self.pane_titles.retain(|id, _| !tab.root.contains(*id));
            self.pane_runs.shrink_to_fit();
            self.retarget_active(index);
            self.sync_grid();
        }
    }

    /// Keeps `active` and an inline rename on the same tab after the tab at `index` was removed. Every tab-removal
    /// path (close, last shell exit) runs through here.
    pub(super) fn retarget_active(&mut self, index: usize) {
        if index < self.active {
            self.active -= 1;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        self.refresh_focused_search();
        if self
            .rename
            .as_ref()
            .is_some_and(|rename| rename.tab == index)
        {
            self.rename = None;
        } else if let Some(rename) = &mut self.rename
            && rename.tab > index
        {
            rename.tab -= 1;
        }
    }

    /// Title shown for tab `index`: the name set by Rename Tab, else the focused shell's title, else a default.
    fn tab_title(&self, index: usize) -> String {
        let tab = &self.tabs[index];
        let shell = tab
            .root
            .pane(tab.focused)
            .or_else(|| tab.root.leaf())
            .and_then(|pane| pane.session.screen.title.clone());
        let title = tab
            .title
            .clone()
            .or(shell)
            .unwrap_or_else(|| format!("Terminal {}", index + 1));
        title_prefix(&title).to_owned()
    }

    /// Whether `shown` is the title tab `index` displays now, compared in place: the title is never built or copied.
    fn title_is(&self, index: usize, shown: &str) -> bool {
        if let Some(rename) = self.rename.as_ref().filter(|rename| rename.tab == index) {
            return shown.strip_suffix(RENAME_CURSOR) == Some(rename.text.as_str());
        }
        let tab = &self.tabs[index];
        let shell = tab
            .root
            .pane(tab.focused)
            .or_else(|| tab.root.leaf())
            .and_then(|pane| pane.session.screen.title.as_deref());
        match tab.title.as_deref().or(shell) {
            Some(title) => title_prefix(title).chars().eq(shown.chars()),
            None => is_default_title(shown, index + 1),
        }
    }

    /// Whether `titles` are the titles the tabs show now.
    fn titles_match(&self, titles: &[String]) -> bool {
        titles.len() == self.tabs.len()
            && titles
                .iter()
                .enumerate()
                .all(|(index, shown)| self.title_is(index, shown))
    }

    fn bar_shape(&self) -> BarShape {
        if matches!(self.view, View::Settings(_)) {
            BarShape::Back
        } else if tab_strip_rows(self.tabs.len(), self.rename.is_some()) == 1 {
            BarShape::Strip
        } else {
            BarShape::Hidden
        }
    }

    /// Whether the cached bar still matches the current tabs, view, rename and colours.
    fn bar_is_current(&self, shape: BarShape, colours: (u32, u32, u32)) -> bool {
        let cache = &self.bar_cache;
        cache.shape == shape
            && cache.active == self.active
            && cache.cols == self.cols
            && cache.colours == colours
            && (shape != BarShape::Strip || self.titles_match(&cache.titles))
    }

    /// Builds the tab bar for `shape`: labels, the new-tab button and their hit areas on row 0.
    fn build_tab_bar(&self, shape: BarShape, colours: (u32, u32, u32)) -> TabBarCache {
        let (fg, muted, selection) = colours;
        let accent_bg = Some(selection);
        let mut runs = Vec::new();
        let mut hits = Vec::new();
        let mut titles = Vec::new();
        let mut col = 0;
        match shape {
            BarShape::Back => {
                let label = " ← Back ";
                let width = display_cells(label);
                runs.push(bar_text_run(0, label, fg, accent_bg, true));
                hits.push((0, width, Hit::Settings));
            }
            BarShape::Strip => {
                // Lay every tab out first: a strip wider than the window shows the tabs up to the active one
                // instead of painting past the right edge, where they could never be clicked.
                let mut entries = Vec::with_capacity(self.tabs.len());
                for index in 0..self.tabs.len() {
                    let active = index == self.active;
                    let title = match &self.rename {
                        Some(rename) if rename.tab == index => {
                            format!("{}{RENAME_CURSOR}", rename.text)
                        }
                        _ => self.tab_title(index),
                    };
                    let label = format!(" {title} ");
                    let label_width = display_cells(&label);
                    entries.push((label, label_width, title, active));
                }
                let budget = self.cols.saturating_sub(NEW_TAB_CELLS);
                let widths: Vec<usize> = entries
                    .iter()
                    .map(|(_, label_width, _, _)| *label_width + CLOSE_CELLS)
                    .collect();
                let first = strip_window(&widths, self.active, budget);
                for (offset, (label, label_width, _, active)) in entries[first..].iter().enumerate()
                {
                    let index = first + offset;
                    let width = *label_width + CLOSE_CELLS;
                    // The active tab is always painted, even in a window too narrow for it.
                    if col + width > budget && !*active {
                        break;
                    }
                    let bg = if *active { accent_bg } else { None };
                    let colour = if *active { fg } else { muted };
                    runs.push(bar_text_run(col, label, colour, bg, *active));
                    hits.push((col, col + label_width, Hit::Tab(index)));
                    runs.push(bar_text_run(col + label_width, "× ", colour, bg, false));
                    hits.push((col + label_width, col + width, Hit::Close(index)));
                    col += width;
                }
                titles.extend(entries.into_iter().map(|(_, _, title, _)| title));
                runs.push(bar_text_run(col, " + ", fg, None, true));
                hits.push((col, col + NEW_TAB_CELLS, Hit::NewTab));
            }
            BarShape::Hidden | BarShape::Unbuilt => {}
        }
        let row = Row::from(runs);
        let mut cache = TabBarCache {
            shape,
            active: self.active,
            cols: self.cols,
            colours,
            titles,
            row: row.clone(),
            hits,
            hover: None,
            hover_col: self.bar_cache.hover_col,
            // A drag outlives a rebuild caused by a title change; a hidden bar or a closed tab ends it.
            drag: self
                .bar_cache
                .drag
                .filter(|drag| shape == BarShape::Strip && drag.tab < self.tabs.len()),
            base_row: row,
        };
        // A rebuild (a shell title change, a tab switch) re-resolves the fill under the stationary pointer.
        let hover = cache.hover_col.and_then(|col| cache.hit_at(col));
        cache.hover = hover;
        cache.repaint_row();
        cache
    }

    /// Tab bar layout: labels, the new-tab button and their hit areas on row 0. The tab strip shows only with more
    /// than one tab (or while renaming). Settings opens with Ctrl+, or by typing `/theme`. Returns copies of the
    /// cached runs and hit areas.
    pub fn tab_bar(&mut self) -> (Vec<Run>, Vec<(usize, usize, Hit)>) {
        let cache = self.tab_bar_cached();
        (cache.row.to_vec(), cache.hits.clone())
    }

    /// The cached tab bar, rebuilt only when its inputs changed. Frames take its row (the same allocation while
    /// unchanged), and hit tests read its hit areas.
    pub(super) fn tab_bar_cached(&mut self) -> &TabBarCache {
        let shape = self.bar_shape();
        let colours = (
            self.palette.foreground,
            self.palette.ansi[8],
            self.palette.selection,
        );
        if !self.bar_is_current(shape, colours) {
            self.bar_cache = self.build_tab_bar(shape, colours);
        }
        &self.bar_cache
    }

    /// Update only the cached tab-bar row's hover colours; geometry and hit areas remain stable.
    pub(super) fn set_tab_hover(&mut self, col: Option<usize>) -> bool {
        self.tab_bar_cached();
        let hover = col.and_then(|col| self.bar_cache.hit_at(col));
        self.bar_cache.hover_col = col;
        if self.bar_cache.hover == hover {
            return false;
        }
        self.bar_cache.hover = hover;
        self.bar_cache.repaint_row();
        true
    }

    /// The bar target at column `col`, if a hit area covers it.
    pub(super) fn tab_hit_at(&mut self, col: usize) -> Option<Hit> {
        self.tab_bar_cached().hit_at(col)
    }

    /// Starts dragging tab `index`, after a primary press landed on it.
    pub(super) fn begin_tab_drag(&mut self, index: usize) {
        self.tab_bar_cached();
        if index < self.tabs.len() {
            self.bar_cache.drag = Some(TabDrag {
                tab: index,
                drop: index,
            });
        }
    }

    /// Whether a tab drag is in progress.
    pub(super) fn dragging_tab(&self) -> bool {
        self.bar_cache.drag.is_some()
    }

    /// Moves the drag's insertion slot to the tab boundary under `col`; only the bar row changes.
    pub(super) fn drag_tab_to(&mut self, col: usize) -> bool {
        self.tab_bar_cached();
        let drop = self.bar_cache.drop_index(col);
        let (was, now) = {
            let Some(drag) = &mut self.bar_cache.drag else {
                return false;
            };
            if drag.drop == drop {
                return false;
            }
            let was = drag.marks();
            drag.drop = drop;
            (was, drag.marks())
        };
        // A slot change only repaints while a marker is shown before or after it.
        if !was && !now {
            return false;
        }
        self.bar_cache.repaint_row();
        true
    }

    /// Ends a tab drag. `commit` moves the tab to the marked slot; otherwise the drag is cancelled.
    pub(super) fn finish_tab_drag(&mut self, commit: bool) -> bool {
        let Some(drag) = self.bar_cache.drag.take() else {
            return false;
        };
        let marked = drag.marks();
        let moved = commit && drag.target().is_some_and(|to| self.move_tab(drag.tab, to));
        if moved {
            // The tab order under the cached hit areas changed: rebuild before the next event reads them.
            self.bar_cache.shape = BarShape::Unbuilt;
        } else {
            self.bar_cache.repaint_row();
        }
        self.tab_bar_cached();
        marked || moved
    }

    /// Moves tab `from` to `to` (an index after the removal), keeping the active tab and an inline rename on the
    /// tab they belong to.
    fn move_tab(&mut self, from: usize, to: usize) -> bool {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return false;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = remap_index(self.active, from, to);
        self.refresh_focused_search();
        if let Some(rename) = &mut self.rename {
            rename.tab = remap_index(rename.tab, from, to);
        }
        true
    }

    /// Middle click on the bar closes the tab under column `col`.
    pub(super) fn middle_click_tab(&mut self, col: usize) -> bool {
        if let Some(Hit::Tab(index) | Hit::Close(index)) = self.tab_hit_at(col) {
            self.close_tab(index);
            true
        } else {
            false
        }
    }

    /// Ends an inline rename. A blank name clears the custom title, so the shell's title shows again.
    pub(super) fn finish_rename(&mut self, commit: bool) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        if let (true, Some(tab)) = (commit, self.tabs.get_mut(rename.tab)) {
            let name = rename.text.trim();
            tab.title = (!name.is_empty()).then(|| name.to_owned());
        }
    }

    pub(super) fn tab_hit(&mut self, hit: Hit) {
        match hit {
            Hit::Tab(index) => {
                self.active = if index < self.tabs.len() {
                    index
                } else {
                    self.active
                };
                self.refresh_focused_search();
            }
            Hit::Close(index) => self.close_tab(index),
            Hit::NewTab => {
                let _ = self.open_tab_here();
            }
            Hit::Settings => self.close_settings(),
        }
    }
}
