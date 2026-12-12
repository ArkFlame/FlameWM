//! Tab lifecycle, the tab bar with its hit areas, and inline tab rename.

use super::layout::PaneNode;
use super::{App, Tab, View};
use crate::pty::Launch;
use crate::screen::char_width;
use crate::view::Row;
use crate::view::Run;
use crate::view::text_run;

/// Characters of a tab title the bar shows.
const TAB_TITLE_CHARS: usize = 24;

/// Cursor drawn after the text of a tab being renamed.
const RENAME_CURSOR: &str = "\u{258f}";

fn display_cells(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn bar_text_run(col: usize, text: &str, fg: u32, bg: Option<u32>, bold: bool) -> Run {
    let mut run = text_run(col, text, fg, bg, bold);
    run.cells = display_cells(text);
    run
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
/// active tab, the colours the bar uses or a displayed title changed.
pub(super) struct TabBarCache {
    shape: BarShape,
    active: usize,
    /// Foreground, muted text and selection colours the labels were drawn with.
    colours: (u32, u32, u32),
    /// Title each tab showed when built, rename text and cursor included.
    titles: Vec<String>,
    /// The bar's runs as a shared row; frames hand this out as row 0.
    pub(super) row: Row,
    pub(super) hits: Vec<(usize, usize, Hit)>,
    hover: Option<Hit>,
    base_row: Row,
}

impl TabBarCache {
    pub(super) fn unbuilt() -> Self {
        Self {
            shape: BarShape::Unbuilt,
            active: 0,
            colours: (0, 0, 0),
            titles: Vec::new(),
            row: Row::from(Vec::<Run>::new()),
            hits: Vec::new(),
            hover: None,
            base_row: Row::from(Vec::<Run>::new()),
        }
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
        self.sync_grid();
        Ok(())
    }

    /// Opens a tab in the focused pane's working directory (the shell when the directory is unknown).
    pub fn open_tab_here(&mut self) -> Result<(), String> {
        let cwd = self
            .focused_pane()
            .and_then(|pane| pane.session.working_directory());
        self.open_tab(Launch::shell(cwd))
    }

    pub fn close_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            if self
                .rename
                .as_ref()
                .is_some_and(|rename| rename.tab == index)
            {
                self.rename = None;
            } else if let Some(rename) = &mut self.rename {
                if rename.tab > index {
                    rename.tab -= 1;
                }
            }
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

    /// Keeps `active` on the same tab after the tab at `index` was removed.
    pub(super) fn retarget_active(&mut self, index: usize) {
        if index < self.active {
            self.active -= 1;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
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
        title.chars().take(TAB_TITLE_CHARS).collect()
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
            Some(title) => title.chars().take(TAB_TITLE_CHARS).eq(shown.chars()),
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
                    let width = label_width + 2;
                    let bg = if active { accent_bg } else { None };
                    let colour = if active { fg } else { muted };
                    runs.push(bar_text_run(col, &label, colour, bg, active));
                    hits.push((col, col + label_width, Hit::Tab(index)));
                    runs.push(bar_text_run(
                        col + label_width,
                        "× ",
                        colour,
                        bg,
                        false,
                    ));
                    hits.push((col + label_width, col + width, Hit::Close(index)));
                    col += width;
                    titles.push(title);
                }
                runs.push(bar_text_run(col, " + ", fg, None, true));
                hits.push((col, col + 3, Hit::NewTab));
            }
            BarShape::Hidden | BarShape::Unbuilt => {}
        }
        let row = Row::from(runs);
        TabBarCache {
            shape,
            active: self.active,
            colours,
            titles,
            row: row.clone(),
            hits,
            hover: None,
            base_row: row,
        }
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
        let cache = &self.bar_cache;
        let hover = col.and_then(|col| {
            cache
                .hits
                .iter()
                .find(|(start, end, _)| (*start..*end).contains(&col))
                .map(|(_, _, hit)| *hit)
        });
        if cache.hover == hover {
            return false;
        }
        let cache = &mut self.bar_cache;
        cache.hover = hover;
        let Some(hit) = hover else {
            cache.row = cache.base_row.clone();
            return true;
        };
        let Some((start, end, _)) = cache
            .hits
            .iter()
            .find(|(_, _, candidate)| *candidate == hit)
            .copied()
        else {
            cache.hover = None;
            cache.row = cache.base_row.clone();
            return true;
        };
        let selection = cache.colours.2;
        cache.row = cache
            .base_row
            .iter()
            .map(|run| {
                let mut run = run.clone();
                if run.col < end && run.col + run.cells > start {
                    run.bg = Some(selection);
                }
                run
            })
            .collect();
        true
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
                }
            }
            Hit::Close(index) => self.close_tab(index),
            Hit::NewTab => {
                let _ = self.open_tab_here();
            }
            Hit::Settings => self.close_settings(),
        }
    }
}
