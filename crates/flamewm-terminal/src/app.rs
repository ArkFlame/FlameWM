//! Terminal application state: tabs, the active view (terminal or settings), selection, scrollback position, mouse
//! reporting and the commands that persist theme and config changes. Rendering lives in `ui` and `view`.

mod grid;
mod keyboard;
mod layout;
mod overlay;
mod pointer;
mod preferences;
mod scroll;
mod selection;
mod tabs;
mod window_title;

pub use layout::{Axis, PaneNode, Rect};
pub use pointer::mouse_report;
pub use tabs::{Hit, Rename};

use self::grid::GridRow;
use crate::pool::Pool;
use crate::pool::TIERS;
use crate::pty::Launch;
use crate::pty::PtySize;
use crate::screen::{ScrollbackBudget, TOTAL_BYTE_BUDGET};
use crate::session::FRAME;
use crate::session::Session;
use crate::session::SessionEvent;
use crate::settings::SettingsView;
use crate::store::TerminalConfig;
use crate::store::ThemeStore;
use crate::suggest::History;
use crate::suggest::LineInput;
use crate::theme;
use crate::themes::Palette;
use crate::themes::Theme;
use crate::view::RunCache;
use crate::view::Span;
use crate::wake_timer::WakeTimer;
use flamewm_api::settings::SettingsSnapshot;
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Cell pitch as a fraction of the font size for the bundled monospace face (advance and line height).
const CELL_WIDTH_RATIO: f32 = 0.6;

const CELL_HEIGHT_RATIO: f32 = 1.25;

/// Logical cell size whose product with `scale` is a whole number of device pixels.
fn cell_metrics(size: f32, scale: f32) -> (f32, f32) {
    let snap = |ratio: f32| (size * scale * ratio).round().max(1.0) / scale;
    (snap(CELL_WIDTH_RATIO), snap(CELL_HEIGHT_RATIO))
}

/// Rows the largest UI pool can show: one tab bar plus grid rows.
pub const MAX_GRID_ROWS: usize = TIERS[TIERS.len() - 1].rows - 1;

/// The smallest pool tier that holds a `cols` x `rows` grid, given the tier the window uses now. A smaller tier
/// replaces the current one only when the grid leaves a quarter spare, so a resize near a boundary does not flip
/// the document back and forth. Grids beyond the largest tier use it (their extra runs merge, as before).
fn pool_tier_for(cols: usize, rows: usize, current: usize) -> usize {
    let need = rows + 1;
    // `quarters` = 4 means exactly full; 3 means at most three quarters full.
    let fits = |pool: Pool, quarters: usize| {
        need * 4 <= pool.rows * quarters && cols * 4 <= pool.runs * quarters
    };
    let smallest = TIERS
        .iter()
        .position(|pool| fits(*pool, 4))
        .unwrap_or(TIERS.len() - 1);
    if smallest < current && !fits(TIERS[smallest], 3) {
        current
    } else {
        smallest
    }
}

/// One shell in a tab: its PTY and screen, plus the view state that belongs to it alone.
pub struct Pane {
    pub session: Session,
    /// The line typed at this pane's prompt, for suggestions and the history record.
    pub input: LineInput,
    /// The line typed at the prompt: Enter on a `/theme` line opens the theme menu instead of running the shell command.
    input_line: String,
    /// Lines scrolled back from the live bottom; 0 shows the live grid.
    pub view_offset: usize,
    pub selection: Option<Span>,
    /// Open find bar, when the user has searched this pane.
    pub search: Option<crate::search::Search>,
    drag_anchor: Option<(usize, usize)>,
    /// Pointer of the drag in pane-local rows (negative above the pane, past its height below it) and column. Kept
    /// while the pointer is outside so auto-scroll can extend the selection as the view moves under it.
    drag_pointer: Option<(i64, usize)>,
    /// Last primary press in this pane: time, absolute row, column and click count (1 to 3).
    last_click: Option<(Instant, usize, usize, u8)>,
    /// Text of this pane's last mouse selection.
    pub selection_text: String,
    /// Scrollback drop count the selection was last checked against. A drop renumbers every absolute line index.
    selection_drops: u64,
    /// Alternate-screen state the selection was last checked against. Entering or leaving it changes which lines the
    /// absolute indices name (the alternate grid has no scrollback), so a selection made on the other screen is stale.
    selection_alt: bool,
    /// Grid size last given to the PTY, so an unchanged layout does not signal the child again.
    size: (usize, usize),
    /// Test seam: pins the prompt check, which otherwise needs a line-editing shell on a live PTY.
    #[cfg(test)]
    prompt: Option<bool>,
}

pub struct Tab {
    /// Session id of the tab's first leaf, which names the tab.
    pub id: u64,
    /// Name set with Rename Tab; wins over the title the shell sets.
    pub title: Option<String>,
    pub root: PaneNode,
    /// Session id of the leaf that has the keyboard and the cursor.
    pub focused: u64,
}

#[derive(Debug)]
pub enum View {
    Terminal,
    Settings(SettingsView),
}

/// What one applied session event asks of the window loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventOutcome {
    /// No tabs remain; the window should close.
    pub closed: bool,
    /// The frame, or a tab title in the tab strip, may now differ from the last committed frame.
    pub repaint: bool,
}

pub struct App {
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// Window title last handed to the window loop; compared so only a real change is written.
    window_title: String,
    /// Active tab and its focused pane at the last title probe; a switch in either is a new title source.
    window_title_focus: Option<(usize, u64)>,
    /// Set by a key press or by output from the focused pane, the only events that move the foreground job, its
    /// directory or the program title. Cleared by the probe, so other events read no `/proc`.
    window_title_due: bool,
    /// When the focused pane's foreground job was last probed, and the OSC title seen at that probe.
    window_title_probed: Option<Instant>,
    window_title_osc: Option<String>,
    /// The wake armed to probe the title once the probe gap ends, if one is pending.
    window_title_timer_at: Option<Instant>,
    next_id: u64,
    pub cols: usize,
    pub grid_rows: usize,
    /// Index into `TIERS` of the pool the window's document was built with.
    pub pool_tier: usize,
    /// Device scale the cell size was computed for.
    metrics_scale: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub config: TerminalConfig,
    /// Scrollback memory shared by every open screen. Each screen keeps a fair share of it, and a new screen trims
    /// the others to theirs.
    scrollback_budget: Arc<ScrollbackBudget>,
    pub config_path: PathBuf,
    pub store: ThemeStore,
    pub themes: Vec<Theme>,
    pub snapshot: Option<SettingsSnapshot>,
    pub palette: Palette,
    pub surface_alpha: u8,
    pub surface_stroke: flamewm_ui_x11::UiColor,
    pub view: View,
    /// System CLIPBOARD handle. `None` when no X connection is available; copy and paste then stay in-process.
    pub clipboard: Option<flamewm_clipboard::Clipboard>,
    pub events: Sender<SessionEvent>,
    pub wake: UnixStream,
    /// A file drag hovers the window (between enter/over and leave or drop).
    pub drop_hover: bool,
    /// ARK extractions started by drops, collected on the wake socket by `poll_ark_drops`.
    pub ark_drops: Vec<crate::drop_target::PendingArkDrop>,
    /// Finished ARK drop folders still kept for their pasted paths, oldest first. Removed on exit.
    pub ark_dirs: std::collections::VecDeque<PathBuf>,
    pub first_launch: Option<Launch>,
    pub packaged_root: PathBuf,
    /// Last projected rows and font, so only changed rows reach the UI.
    pub ui: crate::ui::UiCache,
    /// Open context menu: window row and column of its top-left cell.
    pub menu: Option<(usize, usize)>,
    pub rename: Option<Rename>,
    /// Global "most used" command store, shared with other terminal windows through its file.
    pub history: History,
    /// File and history completion for the focused line, with the ghost suffix cache. Behind a cell because drawing
    /// reads the ghost through `&self`.
    pub completion: RefCell<crate::path_suggest::Completion>,
    /// Grid runs of each pane, rebuilt only for the rows that changed. Panes that closed drop out each frame.
    pane_runs: HashMap<u64, RunCache>,
    /// Title each pane last reported, so an output batch copies a title only when it changed.
    pane_titles: HashMap<u64, String>,
    /// Tab bar row and hit areas, rebuilt only when their inputs change.
    bar_cache: tabs::TabBarCache,
    /// Settings body rows, rebuilt only when the settings view or its inputs change. Dropped outside settings.
    settings_body: Option<grid::SettingsBody>,
    /// Bumped by every theme reload, so the settings body knows its theme list is unchanged.
    themes_rev: u64,
    /// Grid rows as last composed from the pane rows, reused while those pane rows are unchanged.
    grid_composed: Vec<GridRow>,
    /// Per-row pane inputs used while composing a frame, kept so a frame allocates no list per row.
    grid_inputs: Vec<Vec<(crate::view::Row, Rect)>>,
    /// Row list of the last projected frame, handed back by the projector so a frame allocates no row container.
    pub frame_rows: Vec<crate::view::Row>,
    /// Scrollback offset glide for the last wheel step. Only runs while frames are requested.
    pub(crate) scroll: crate::scroll::ScrollGlide,
    /// Frame ticker for the glide, created on the first animated step.
    scroll_timer: Option<Sender<()>>,
    /// Whether one glide frame request is in flight, so a frame does not queue a second.
    scroll_ticking: bool,
    /// Pane whose selection drag is auto-scrolling because the pointer left it vertically.
    drag_scroll: Option<u64>,
    /// Startup banner shown above the first tab until its output scrolls.
    banner: bool,
    /// Window size in logical px, as last reported by the window. Grid and PTY size follow it.
    window: (u32, u32),
    /// Latest size the window reported that is not laid out yet. A drag fills it many times per frame.
    pending_window: Option<(u32, u32)>,
    /// When the window was last laid out. `None` until the first configure after map, which lays out at once.
    last_window_layout: Option<Instant>,
    /// Deadline of the one-shot timer that wakes the loop to lay out a held size. `None` when none was started.
    window_timer_at: Option<Instant>,
    /// Deadline of the one-shot timer that wakes the loop when a synchronized-output window ends. `None` when none
    /// was started.
    sync_timer_at: Option<Instant>,
    /// Thread that delivers both one-shot timers above, started by the first arm.
    wake_timer: WakeTimer,
}

impl App {
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: TerminalConfig,
        config_path: PathBuf,
        store: ThemeStore,
        snapshot: Option<SettingsSnapshot>,
        packaged_root: PathBuf,
        events: Sender<SessionEvent>,
        wake: UnixStream,
        window: (u32, u32),
        first_launch: Option<Launch>,
    ) -> Self {
        let mut app = Self {
            tabs: Vec::new(),
            active: 0,
            window_title: String::new(),
            window_title_focus: None,
            window_title_due: true,
            window_title_probed: None,
            window_title_osc: None,
            window_title_timer_at: None,
            next_id: 1,
            cols: 80,
            grid_rows: 24,
            pool_tier: 0,
            metrics_scale: 1.0,
            cell_w: 1.0,
            cell_h: 1.0,
            config,
            scrollback_budget: ScrollbackBudget::new(TOTAL_BYTE_BUDGET),
            config_path,
            themes: Vec::new(),
            palette: crate::themes::DEFAULT_PALETTE.clone(),
            store,
            snapshot,
            surface_alpha: 255,
            surface_stroke: flamewm_ui_x11::UiColor {
                r: 255,
                g: 255,
                b: 255,
                a: 63,
            },
            view: View::Terminal,
            clipboard: None,
            events,
            wake,
            drop_hover: false,
            ark_drops: Vec::new(),
            ark_dirs: std::collections::VecDeque::new(),
            first_launch,
            packaged_root,
            ui: crate::ui::UiCache::default(),
            pane_runs: HashMap::new(),
            pane_titles: HashMap::new(),
            bar_cache: tabs::TabBarCache::unbuilt(),
            settings_body: None,
            themes_rev: 0,
            grid_composed: Vec::new(),
            grid_inputs: Vec::new(),
            frame_rows: Vec::new(),
            scroll: crate::scroll::ScrollGlide::default(),
            scroll_timer: None,
            scroll_ticking: false,
            drag_scroll: None,
            menu: None,
            rename: None,
            history: History::open_default(),
            completion: RefCell::default(),
            banner: false,
            window,
            pending_window: None,
            last_window_layout: None,
            window_timer_at: None,
            sync_timer_at: None,
            wake_timer: WakeTimer::default(),
        };
        app.refresh_metrics();
        app.set_window(window.0, window.1);
        app.reload_themes();
        app
    }

    /// Recomputes cell metrics from the font size.
    pub fn refresh_metrics(&mut self) {
        // Whole device pixels: the text backend hints advances to integer pixels, so any other pitch drifts across a
        // row. At 125% a 12 px font advances 9 device px, not 7 logical px times 1.25.
        let size = f32::from(self.config.font_size);
        self.metrics_scale = flamewm_ui_x11::device_scale() as f32;
        (self.cell_w, self.cell_h) = cell_metrics(size, self.metrics_scale);
    }

    pub fn reload_themes(&mut self) {
        self.themes = self.store.all_themes();
        self.themes_rev = self.themes_rev.wrapping_add(1);
        self.palette =
            theme::resolve_palette(&self.config.theme, &self.themes, self.snapshot.as_ref());
        self.surface_alpha = theme::surface_alpha(self.config.background_opacity);
        if let Some(snapshot) = self.snapshot.as_ref() {
            self.surface_stroke = flamewm_ui_x11::surface_style::surface_outline(snapshot);
        }
    }

    /// Grid size for a window in logical px. The tab strip, when it shows, takes the top row (`strip_rows`).
    pub fn grid_for(&self, width: u32, height: u32) -> (usize, usize) {
        let cols = ((width as f32 / self.cell_w).floor() as usize).clamp(10, 400);
        let rows = ((height as f32 / self.cell_h).floor() as usize)
            .saturating_sub(self.strip_rows())
            .clamp(4, MAX_GRID_ROWS);
        (cols, rows)
    }

    pub fn pool(&self) -> Pool {
        TIERS[self.pool_tier]
    }

    /// Records the window size and relayouts. Returns whether the size differs from the last one, so a resize that
    /// keeps the size (a repeated configure) needs no repaint.
    pub fn set_window(&mut self, width: u32, height: u32) -> bool {
        let resized = self.window != (width, height);
        self.window = (width, height);
        let (cols, rows) = self.grid_for(width, height);
        // A new grid size moves every cell, so a selection no longer describes what is drawn.
        self.pool_tier = pool_tier_for(cols, rows, self.pool_tier);
        if cols != self.cols || rows != self.grid_rows {
            self.cols = cols;
            self.grid_rows = rows;
            self.drag_scroll = None;
            for tab in &mut self.tabs {
                for pane in tab.root.leaves_mut() {
                    pane.selection = None;
                    pane.drag_anchor = None;
                    pane.drag_pointer = None;
                }
            }
        }
        self.relayout();
        resized
    }

    /// Takes a size the window reported. A drag sends many configures per frame, so the latest size is kept and laid out
    /// at most once per `FRAME`; a timer wakes the loop when the frame ends, so the final size is laid out within one
    /// frame of the burst ending. The first configure after map, and any configure a frame after the last layout, lays
    /// out at once. Returns whether the layout changed now: a held size returns `false` and is laid out by
    /// `flush_window_layout`.
    pub fn window_resized(&mut self, width: u32, height: u32) -> bool {
        self.pending_window = Some((width, height));
        match self.window_layout_wait(Instant::now()) {
            None => self.layout_pending_window(),
            Some(wait) => {
                if self.arm_window_timer(wait) {
                    false
                } else {
                    self.layout_pending_window()
                }
            }
        }
    }

    /// Lays out a held window size once a frame has passed since the last layout. Runs on every wake, so the timer
    /// armed by `window_resized` lands here. Returns whether the layout changed.
    pub fn flush_window_layout(&mut self) -> bool {
        // The compositor publishes the scale once the window exists, and again when it moves outputs.
        if flamewm_ui_x11::device_scale() as f32 != self.metrics_scale {
            self.refresh_metrics();
            self.pending_window = self.pending_window.or(Some(self.window));
            self.layout_pending_window();
            return true;
        }
        if self.pending_window.is_none() {
            return false;
        }
        match self.window_layout_wait(Instant::now()) {
            None => self.layout_pending_window(),
            Some(wait) => {
                if self.arm_window_timer(wait) {
                    false
                } else {
                    self.layout_pending_window()
                }
            }
        }
    }

    /// Time until the next window layout may run, or `None` when one may run now.
    fn window_layout_wait(&self, now: Instant) -> Option<Duration> {
        let last = self.last_window_layout?;
        (last + FRAME)
            .checked_duration_since(now)
            .filter(|wait| !wait.is_zero())
    }

    /// Lays out the held size, if any. Returns whether the layout changed.
    fn layout_pending_window(&mut self) -> bool {
        let Some((width, height)) = self.pending_window.take() else {
            return false;
        };
        self.last_window_layout = Some(Instant::now());
        self.set_window(width, height)
    }

    /// Arranges one wake byte on the wake socket at `at` through the shared timer. Returns `false` when no timer could
    /// start, so the caller must not hold anything for that wake.
    pub(crate) fn arm_wake(&mut self, at: Instant) -> bool {
        self.wake_timer.arm(at, &self.wake)
    }

    /// Starts a one-shot timer that writes the wake byte after `wait`, unless a timer already fires at or after that
    /// point. Returns `false` when no timer could start, so the caller lays out now instead of holding the size.
    fn arm_window_timer(&mut self, wait: Duration) -> bool {
        let now = Instant::now();
        if self.window_timer_at.is_some_and(|at| at > now) {
            return true;
        }
        let at = now + wait;
        if !self.wake_timer.arm(at, &self.wake) {
            return false;
        }
        self.window_timer_at = Some(at);
        true
    }

    /// Whether the active tab's view is inside a synchronized-output window (DEC private mode 2026) at `now`, so the
    /// frame must wait for the program's reset. A held view keeps a one-shot wake at the window's deadline, so the
    /// frame lands even when no further output arrives. Returns `false`, without holding, when no wake can be armed:
    /// a hold that cannot end on its own is never taken.
    pub fn presentation_held(&mut self, now: Instant) -> bool {
        if !matches!(self.view, View::Terminal) {
            return false;
        }
        let Some(deadline) = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.root.sync_deadline())
            .filter(|at| *at > now)
        else {
            return false;
        };
        // A timer that fires at or before the deadline wakes the loop in time; the wake re-checks and re-arms then.
        if self
            .sync_timer_at
            .is_some_and(|at| at > now && at <= deadline)
        {
            return true;
        }
        if !self.wake_timer.arm(deadline, &self.wake) {
            return false;
        }
        self.sync_timer_at = Some(deadline);
        true
    }

    /// PTY size for a pane of `cols` x `rows` cells.
    fn pty_size(&self, cols: usize, rows: usize) -> PtySize {
        PtySize {
            cols: cols as u16,
            rows: rows as u16,
            pixel_width: (cols as f32 * self.cell_w) as u16,
            pixel_height: (rows as f32 * self.cell_h) as u16,
        }
    }

    /// Starts a pane with a fresh session id, so output and exit route back to that leaf alone.
    fn start_pane(
        &mut self,
        launch: &Launch,
        cols: usize,
        rows: usize,
    ) -> Result<Box<Pane>, String> {
        let id = self.next_id;
        self.next_id += 1;
        let wake = self.wake.try_clone().map_err(|error| error.to_string())?;
        let session = Session::start(
            id,
            launch,
            self.pty_size(cols.max(1), rows.max(1)),
            self.config.scrollback,
            &self.scrollback_budget,
            self.events.clone(),
            wake,
        )?;
        // A new screen lowers every share, so trim the open screens to theirs now.
        self.trim_scrollback_budget();
        Ok(Box::new(Pane {
            session,
            input: LineInput::default(),
            input_line: String::new(),
            view_offset: 0,
            selection: None,
            search: None,
            drag_anchor: None,
            drag_pointer: None,
            last_click: None,
            selection_text: String::new(),
            selection_drops: 0,
            selection_alt: false,
            size: (cols.max(1), rows.max(1)),
            #[cfg(test)]
            prompt: None,
        }))
    }

    /// Trims every open screen to its current share of the scrollback budget. Runs when a screen joins, which lowers
    /// every share. A screen that leaves only raises the others, so it needs no sweep.
    fn trim_scrollback_budget(&mut self) {
        for tab in &mut self.tabs {
            for pane in tab.root.leaves_mut() {
                pane.session.screen.trim_scrollback_to_budget();
            }
        }
    }

    /// Applies output or exit from a reader thread. Returns true when no tabs remain and the window should close.
    pub fn session_event(&mut self, event: SessionEvent) -> bool {
        self.apply_session_event(event).closed
    }

    /// Applies one session event and reports what the window needs: whether no tabs remain, and whether the frame
    /// may now show something different. Output always reaches its screen (scrollback, modes and replies included);
    /// only output the window displays, or a title the tab strip shows, asks for a repaint.
    pub fn apply_session_event(&mut self, event: SessionEvent) -> EventOutcome {
        match event {
            SessionEvent::Output { id, bytes } => {
                let shown = self.shows_pane(id);
                if let Some(pane) = self.pane_mut(id) {
                    pane.session.feed(&bytes);
                    // No find rescan here: a batch is one of up to 32 events per dispatch, and every reader of
                    // the matches (`draw_find`, find navigation, tab and focus changes) calls
                    // `refresh_focused_search` first, which rescans once per frame at most. Its cache is keyed
                    // by screen generation, line count and query, so skipping the eager call loses nothing.
                    pane.session.consumed(bytes.len());
                    // Hand the buffer back so the reader's next batch reuses it instead of allocating again.
                    pane.session.recycle(bytes);
                }
                if self.focused_pane().map(|pane| pane.session.id) == Some(id) {
                    self.window_title_due = true;
                }
                // No pane: the session is already dropped, so its queued-bytes
                // counter dies with it when the reader thread exits on the
                // closed master; there is no live counter left to decrement.
                self.update_banner();
                // Background output can only change the tab strip, and only through the title it shows. The check
                // runs for every batch so the recorded title always matches the screen.
                let title_moved = self.note_pane_title(id);
                EventOutcome {
                    closed: false,
                    repaint: shown || title_moved,
                }
            }
            SessionEvent::Exited { id } => {
                // Dropping the removed pane reaps the child that ended the reader thread.
                self.remove_pane(id);
                self.pane_titles.remove(&id);
                EventOutcome {
                    closed: self.tabs.is_empty(),
                    repaint: true,
                }
            }
            SessionEvent::Tick => {
                // The glide ticker is the only producer of ticks, one per request. A consumed tick ends its request, so
                // it always clears the in-flight flag; `advance_scroll` never does. A tick on a hidden window clears the
                // flag too, and the uncover `project` then sends the next request.
                let (clear, repaint) = scroll::tick_outcome(self.scroll.is_active());
                if clear {
                    self.scroll_ticking = false;
                }
                // A selection drag held past the pane edge scrolls one line per tick and re-arms while it stays there.
                let scrolled = self.advance_drag_scroll();
                EventOutcome {
                    closed: false,
                    repaint: repaint || scrolled,
                }
            }
        }
    }

    /// Compares pane `id`'s screen title with the one last recorded for it, and records the new one. The title is
    /// copied only when it changed. Returns whether it changed.
    fn note_pane_title(&mut self, id: u64) -> bool {
        let Some(pane) = self.pane(id) else {
            return false;
        };
        let title = pane.session.screen.title.as_deref();
        if title == self.pane_titles.get(&id).map(String::as_str) {
            return false;
        }
        match title.map(str::to_owned) {
            Some(title) => {
                self.pane_titles.insert(id, title);
            }
            None => {
                self.pane_titles.remove(&id);
            }
        }
        true
    }

    /// Whether output on pane `id` changes the frame now: the terminal view is up and the pane belongs to the active
    /// tab. A background tab's pane is projected again when its tab is shown, from the screen it kept.
    fn shows_pane(&self, id: u64) -> bool {
        matches!(self.view, View::Terminal)
            && self
                .tabs
                .get(self.active)
                .is_some_and(|tab| tab.root.contains(id))
    }

    /// Rescans the focused pane's find matches when hidden output outran the last scan. Cheap when the
    /// cached generation already matches the screen.
    pub(super) fn refresh_focused_search(&mut self) {
        if let Some(pane) = self.focused_pane_mut()
            && let Some(search) = pane.search.as_mut()
        {
            search.refresh(&pane.session.screen);
        }
    }

    /// Queues `bytes` for pane `id`'s child. `false` when the pane is gone or the chunk was refused.
    fn send_to(&self, id: u64, bytes: Vec<u8>) -> bool {
        self.pane(id).is_some_and(|pane| pane.session.write(bytes))
    }

    fn send_to_focused(&self, bytes: Vec<u8>) {
        if let Some(id) = self.focused_id() {
            self.send_to(id, bytes);
        }
    }
}

/// Whether `dir` is a directory this process can read and enter, so a shell spawned there can start in it.
///
/// The permission check is `faccessat(..., AT_EACCESS)` rather than permission bits, so ACLs, owner/group selection,
/// capabilities and root follow the kernel's own decision for this process's effective IDs; `AT_EACCESS` matches what
/// `open`/`chdir` in the spawned shell would be granted, unlike plain `access(2)`, which tests the real IDs. It also
/// needs no file descriptor, so a process at its descriptor limit does not spuriously reject a usable directory, as the
/// previous `read_dir` probe did. One traversal is saved too: `read_dir` plus `stat` on `dir/.` needed three path
/// walks (including `is_dir`) where `is_dir` plus this check needs two.
///
/// Per-UID audit: the child's pre-exec `chdir` (see `current_dir` in the PTY spawn) runs with the IDs inherited here,
/// and the spawned program is not setuid, so exec preserves them. When real and effective IDs differ (a setuid-launched
/// terminal, not an install form of this binary) `AT_EACCESS` is still the identity that `chdir`/`open` test, which is
/// the spawn decision this predicate guards. When the effective UID is root, `CAP_DAC_OVERRIDE` makes both bits pass
/// on a directory regardless of mode bits, and a root child inherits that same bypass, so a root-owned new tab matches.
fn usable_dir(dir: &std::path::Path) -> bool {
    use rustix::fs::{Access, AtFlags, CWD, accessat};
    dir.is_dir()
        && accessat(
            CWD,
            dir,
            Access::READ_OK | Access::EXEC_OK,
            AtFlags::EACCESS,
        )
        .is_ok()
}

/// The user's home directory, when it exists.
fn home_dir() -> Option<PathBuf> {
    flamewm_api::paths::home_dir().filter(|dir| usable_dir(dir))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod metrics_tests {
    use super::cell_metrics;

    #[test]
    fn cells_are_whole_device_pixels_at_every_scale() {
        assert_eq!(cell_metrics(12.0, 1.0), (7.0, 15.0));
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let (w, h) = cell_metrics(12.0, scale);
            assert!(((w * scale).round() - w * scale).abs() < 1e-4);
            assert!(((h * scale).round() - h * scale).abs() < 1e-4);
        }
        assert!((cell_metrics(12.0, 1.25).0 * 1.25 - 9.0).abs() < 1e-4);
    }
}
