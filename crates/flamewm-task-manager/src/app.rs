//! On-demand UI facade for the process monitor: document painting, cached row/sort state,
//! and every user interaction that runs on the X11 thread.
//! The sampler and window lifecycle stay in the crate root facade.
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::mpsc::SyncSender;

use flamewm_api::settings::SettingsSnapshot;
use flamewm_ui_core::context_menu::menu_surface;
use flamewm_ui_core::surface::surface_fill;
use flamewm_ui_core::virtual_list::VirtualListModel;
use flamewm_ui_x11::{
    UiActionEvent, UiActionPhase, UiColor, UiDocumentAccess, UiKeyEvent, UiKeyPhase,
};

use crate::sort::{Sort, folded_cmp, process_matches};
use crate::ui_state::{Histories, PaintedRow, RowBackground, RowText};
use crate::{HEIGHT, ProcessRequest, WIDTH, WorkerMsg, graph, model};

/// Row nodes in the compiled template (`ui/task-manager/task-manager.html`, `row-0..row-255`):
/// the document API can only restyle existing nodes, so this is the physical slot ceiling, sized
/// for a list viewport taller than any display (256*30px) rather than the old 40-row cap.
const ROWS: usize = 256;
const CORES: usize = 32;
const CORES_PER_COLUMN: usize = 8;
const CORE_COLUMNS: usize = CORES / CORES_PER_COLUMN;
const ROW_HEIGHT: u32 = 30;
const ROW_OVERSCAN: usize = 2;
/// At most `ROWS` row slots exist, so a taller viewport can never paint more rows than this.
const MAX_VIEWPORT_HEIGHT: u32 = ROWS as u32 * ROW_HEIGHT;
/// Rows per wheel notch: a notch always moves a whole number of rows.
const WHEEL_ROWS: usize = 3;
const SCROLLBAR_WIDTH: f32 = 8.0;
const SCROLLBAR_MIN_THUMB: f32 = 24.0;
const BODY_BORDER: u32 = 1;
const LIST_TOP: u32 = BODY_BORDER + 50 + 196 + 46 + 1 + 4;
const FIXED_HEIGHT: u32 = LIST_TOP + 30 + BODY_BORDER;
const MENU_WIDTH: f32 = 215.0;
// 11 rows at 31px, two 1px separators with 5px margins, padding and border: about 375px.
const MENU_HEIGHT: f32 = 384.0;
const NICE_LEVELS: [(i32, &str); 5] = [
    (-5, "Above normal priority"),
    (0, "Normal priority"),
    (5, "Below normal priority"),
    (10, "Low priority"),
    (19, "Idle priority"),
];
const CPU_RGB: u32 = 0x003d_aee9;
const MEMORY_RGB: u32 = 0x00b7_7ee0;
const DOWNLOAD_RGB: u32 = 0x004f_d18b;
const UPLOAD_RGB: u32 = 0x00f4_a259;
const HEAT_RGB: u32 = 0x003d_aee9;
const DANGER_RGB: u32 = 0x00ff_858d;
const MIN_NETWORK_SCALE: f32 = 64.0 * 1024.0;
/// Keep CPU ordering stable across fluctuations smaller than half a percentage point.
const CPU_SORT_HYSTERESIS: f64 = 0.5;

pub(super) fn visible_rows(height: u32) -> usize {
    (height.saturating_sub(FIXED_HEIGHT) / ROW_HEIGHT).clamp(1, ROWS as u32) as usize
}

/// Visible row slots for the current first row and hit count. Only these slots are formatted;
/// the always-empty tail of the table is never touched. The range is also bounded by the
/// template's physical row nodes (`ROWS`), the fixed row buffers that `row_text` indexes.
fn visible_slots(first: usize, viewport: usize, hits: usize) -> std::ops::Range<usize> {
    0..viewport.min(hits.saturating_sub(first)).min(ROWS)
}

/// Thumb geometry for the bounded process viewport, derived from the same model as the row
/// projection: thumb size is the viewport's exact share of the content, and its travel covers
/// the whole scrollable extent.
#[derive(Clone, Copy)]
struct ScrollbarGeometry {
    track: f32,
    thumb: f32,
    top: f32,
}

impl ScrollbarGeometry {
    fn for_model(model: VirtualListModel, track: f32) -> Option<Self> {
        let content = model.content_height();
        let viewport = model.viewport_height.min(content);
        if viewport == 0 || content <= viewport || track <= 0.0 {
            return None;
        }
        let thumb = (track * viewport as f32 / content as f32)
            .max(SCROLLBAR_MIN_THUMB)
            .min(track);
        let span = track - thumb;
        let top = span * model.clamped_offset() as f32 / (content - viewport) as f32;
        Some(Self { track, thumb, top })
    }

    /// Inverse drag mapping: the first row for a pointer at `y` holding `grab` px inside the thumb.
    fn first_at(self, y: f32, grab: f32, model: VirtualListModel) -> usize {
        let span = self.track - self.thumb;
        let content = model.content_height();
        let viewport = model.viewport_height.min(content);
        if span <= 0.0 || content <= viewport {
            return 0;
        }
        let fraction = ((y - grab) / span).clamp(0.0, 1.0);
        (fraction * (content - viewport) as f32 / ROW_HEIGHT as f32) as usize
    }
}

/// Last thumb geometry written to the document; equal geometry repeats no document calls.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PaintedScrollbar {
    visible: bool,
    thumb_top: u32,
    thumb_height: u32,
}

/// Last formatted text of one metrics cell, keyed by the exact values it renders. An equal key
/// reuses the string and emits no document call, so only a moved value reformats. Keys are
/// bit-exact for floats (`to_bits`), so "equal key" always implies "identical text".
struct CachedText<K> {
    key: Option<K>,
    text: String,
}
impl<K> Default for CachedText<K> {
    fn default() -> Self {
        Self {
            key: None,
            text: String::new(),
        }
    }
}
impl<K: PartialEq + Clone> CachedText<K> {
    /// Formats this cell for `key` and returns the text, or `None` when the key is unchanged.
    fn render(&mut self, key: &K, write: impl FnOnce(&mut String)) -> Option<&str> {
        if self.key.as_ref() == Some(key) {
            return None;
        }
        self.key = Some(key.clone());
        self.text.clear();
        write(&mut self.text);
        Some(&self.text)
    }
}

/// Metrics text cells cached by the values they render: a sample where a value is unchanged
/// formats and writes nothing, while a moved value rebuilds exactly its own cell.
#[derive(Default)]
struct MetricsText {
    cores_count: CachedText<usize>,
    cpu_pct: CachedText<u64>,
    load: CachedText<String>,
    mem: CachedText<(u64, u64)>,
    swap: CachedText<(u64, u64)>,
    net_total: CachedText<u64>,
    net_down: CachedText<u64>,
    net_up: CachedText<u64>,
    head_mem_pct: CachedText<(u64, u64)>,
}

/// The signal a confirmation dialog will send. End task and Force kill are never interchangeable,
/// so each one has its own dialog and its own confirmation state.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfirmAction {
    Terminate,
    Kill,
}

/// An open confirmation, bound to the process identity it was opened for. The selection can move
/// to a neighbouring row when that process exits, and a confirmation must never retarget itself.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Confirm {
    action: ConfirmAction,
    pid: u32,
    start: u64,
}
pub(super) struct Application {
    snapshot: model::Snapshot,
    histories: Histories,
    /// One flag per graph card (cpu, memory, network): a card whose history did not change keeps
    /// its raster and its document image, and is not redrawn.
    graphs_dirty: [bool; 3],
    pub(super) theme: SettingsSnapshot,
    pub(super) theme_dirty: bool,
    /// Metrics text and core meters change only with a new sample or a resize.
    pub(super) metrics_dirty: bool,
    /// Text last emitted into each core meter lane. A lane whose rendered percent did not change
    /// skips its document calls and its colour math on the next sample.
    core_text: [[u8; 4]; CORES],
    /// Forces the next metrics paint to emit every lane (first paint, resize: the track width).
    pub(super) core_marks_dirty: bool,
    /// Last formatted text per metrics cell; unchanged values skip format and document write.
    metrics_text: MetricsText,
    /// Swap values whose fill width was last written. The width is geometry, not text: an equal
    /// pair recomputes the same fraction, so the document call is skipped until a value moves.
    swap_fill: Option<(u64, u64)>,
    /// Core count whose lane visibility and static labels were last emitted.
    lanes_shown: usize,
    /// Row slots currently marked visible in the document. Hides are emitted only for the slots
    /// that left the window, so the always-empty tail of the table costs nothing per paint.
    painted_rows: usize,
    /// Set by `set_viewport` when a resize maps to the current row count, consumed by the
    /// immediately following `forget_painted_rows` (the resize handler calls both back to
    /// back): that resize moved no row, so the forget is skipped. `paint` clears any token
    /// it still holds on entry, so a caller that sets the viewport without the paired
    /// forget can only lose the skip (a full forget later), never arm it for an unrelated
    /// forget such as uncover. Every other forget caller sees this clear and forgets.
    sub_row_resize: bool,
    sort: Sort,
    descending: bool,
    painted_header_sort: Option<(Sort, bool)>,
    search_active: bool,
    query: String,
    first: usize,
    /// Pointer offset inside the scrollbar thumb while it is dragged; `None` when idle.
    scroll_drag: Option<f32>,
    /// Last scrollbar geometry emitted, so an unchanged viewport costs no document calls.
    scrollbar: Option<PaintedScrollbar>,
    selected: Option<(u32, u64)>,
    /// Hovered process identity, not its slot: a sample re-sort or a scroll moves rows between
    /// slots, and the highlight must stay on the process under the pointer.
    hovered: Option<(u32, u64)>,
    rows: Vec<(u32, u64)>,
    /// Formatted cells for the visible row slots, indexed by slot.
    row_text: Vec<RowText>,
    /// Matching process indices in display order. Rebuilt only when the snapshot, the sort or the
    /// query changes, so a repaint for hover, a click or a scroll never re-sorts the whole table.
    hits: Vec<usize>,
    hits_dirty: bool,
    /// Last CPU sort key per process as `(pid, start, key)`, ascending by pid like the snapshot.
    /// The start time pairs each key with one process, so PID reuse starts a fresh ranking.
    cpu_sort_keys: Vec<(u32, u64, f64)>,
    /// Alternate vector keeps the previous allocation while the current sample's keys are rebuilt.
    cpu_sort_keys_next: Vec<(u32, u64, f64)>,
    /// CPU sort key of each snapshot process, indexed like `snapshot.processes`. The comparator
    /// reads this slice instead of hashing the PID map twice per comparison; capacity is kept
    /// across samples.
    cpu_keys: Vec<f64>,
    /// Lowercased copy of `query`, and the query text it was folded from. Refolded only when the
    /// query text changes, so a sample taken while a search is active copies no string.
    folded_query: String,
    folded_source: String,
    /// Two ping-pong raster buffers per graph card: `image_rgba8_shared` keeps the last raster
    /// alive, so the next sample draws into the uniquely-owned alternate instead of a new `Vec`.
    graph_rasters: [[Arc<Vec<u8>>; 2]; 3],
    graph_phase: [usize; 3],
    /// Process identity, nice value, name and confirmation kind last written into the menus.
    menu_text: Option<(u32, i32, String, Option<Confirm>)>,
    context: bool,
    /// Open confirmation, if any, bound to the action and process identity it was opened for.
    confirm: Option<Confirm>,
    pub(super) viewport: usize,
    pub(super) window: (f32, f32),
    pub(super) message: String,
    /// Last visible PID set the worker accepted; a failed `try_send` leaves this stale so the
    /// next paint retries instead of the sampler keeping a superseded viewport forever.
    visible_pids: Vec<u32>,
    actions: SyncSender<WorkerMsg>,
    pub(super) window_visible: bool,
}
impl Application {
    pub(super) fn new(theme: SettingsSnapshot, actions: SyncSender<WorkerMsg>) -> Self {
        Self {
            snapshot: model::Snapshot::default(),
            histories: Histories::default(),
            graphs_dirty: [true; 3],
            theme,
            theme_dirty: true,
            metrics_dirty: true,
            core_text: [[0_u8; 4]; CORES],
            core_marks_dirty: true,
            metrics_text: MetricsText::default(),
            swap_fill: None,
            lanes_shown: usize::MAX,
            painted_rows: 0,
            sub_row_resize: false,
            sort: Sort::Cpu,
            descending: true,
            painted_header_sort: None,
            search_active: false,
            query: String::new(),
            first: 0,
            scroll_drag: None,
            scrollbar: None,
            selected: None,
            hovered: None,
            rows: Vec::new(),
            row_text: (0..visible_rows(HEIGHT))
                .map(|_| RowText::default())
                .collect(),
            hits: Vec::new(),
            hits_dirty: true,
            cpu_sort_keys: Vec::new(),
            cpu_sort_keys_next: Vec::new(),
            cpu_keys: Vec::new(),
            folded_query: String::new(),
            folded_source: String::new(),
            graph_rasters: [
                [Arc::default(), Arc::default()],
                [Arc::default(), Arc::default()],
                [Arc::default(), Arc::default()],
            ],
            graph_phase: [0; 3],
            menu_text: None,
            context: false,
            confirm: None,
            viewport: visible_rows(HEIGHT),
            window: (WIDTH as f32, HEIGHT as f32),
            message: "Monitoring active · updates every second".into(),
            visible_pids: Vec::new(),
            actions,
            window_visible: false,
        }
    }
    pub(super) fn accept(&mut self, snapshot: model::Snapshot) {
        // Only a vanished selection needs its position in the outgoing ordering (to move to the
        // nearest row). Computing it eagerly rebuilt the whole hit list on every sample: while
        // the window is hidden the table never paints, so `hits_dirty` stays set and each accept
        // re-sorted the snapshot it was about to replace.
        let selected_gone = self.selected.is_some_and(|identity| {
            !snapshot
                .processes
                .iter()
                .any(|process| (process.pid, process.start) == identity)
        });
        let selected_position = if selected_gone {
            self.ensure_hits();
            self.selected.and_then(|identity| {
                self.hits.iter().position(|&index| {
                    let process = &self.snapshot.processes[index];
                    (process.pid, process.start) == identity
                })
            })
        } else {
            None
        };
        let memory = if snapshot.mem_total == 0 {
            0.0
        } else {
            100.0 * snapshot.mem_used as f32 / snapshot.mem_total as f32
        };
        // Every history is pushed (no short circuit): each card's flag records its own change.
        let cpu = self.histories.cpu.push(snapshot.cpu_total as f32);
        let memory_changed = self.histories.memory.push(memory);
        let download = self.histories.download.push(snapshot.net_rx as f32);
        let upload = self.histories.upload.push(snapshot.net_tx as f32);
        self.graphs_dirty[0] |= cpu;
        self.graphs_dirty[1] |= memory_changed;
        self.graphs_dirty[2] |= download | upload;
        self.snapshot = snapshot;
        self.hits_dirty = true;
        if selected_gone {
            self.ensure_hits();
            self.selected = selected_position
                .and_then(|position| {
                    self.hits
                        .get(position.min(self.hits.len().saturating_sub(1)))
                })
                .map(|&index| {
                    let process = &self.snapshot.processes[index];
                    (process.pid, process.start)
                });
        }
        // A shrinking snapshot can leave the first row past the table. The exact clamp needs the
        // filtered ordering (paint), but the process count is a cheap upper bound until then.
        self.first = self.first.min(self.snapshot.processes.len());
        self.metrics_dirty = true;
    }
    /// Matching processes in display order, rebuilt only after the snapshot, sort or query changed.
    fn ensure_hits(&mut self) {
        if !self.hits_dirty {
            return;
        }
        self.hits_dirty = false;
        // A folded copy is only needed for a real query: `process_matches` short-circuits on `""`.
        // It is rebuilt only when the query text moved, not on every sample.
        if self.folded_source != self.query {
            self.folded_source.clone_from(&self.query);
            self.folded_query = if self.query.is_empty() {
                String::new()
            } else {
                self.query.to_lowercase()
            };
        }
        let sort = self.sort;
        let descending = self.descending;
        let processes = &self.snapshot.processes;
        let query = self.folded_query.as_str();
        self.hits.clear();
        // Ping-pong the vectors: prior keys remain available for hysteresis, while the cleared
        // alternate reuses its capacity. Exited PIDs drop out without any per-sample allocation.
        // The same pass also builds the filtered hit list and, for a CPU sort, the per-process
        // key slice the comparator reads: no second walk of the snapshot and no hash per process.
        let cpu_sort = sort == Sort::Cpu;
        let mut cpu_sort_keys = std::mem::take(&mut self.cpu_sort_keys_next);
        cpu_sort_keys.clear();
        self.cpu_keys.clear();
        if cpu_sort {
            self.cpu_keys.reserve(processes.len());
            cpu_sort_keys.reserve(processes.len());
        }
        // Both the snapshot and the previous keys are ascending by pid, so one forward cursor finds
        // each process's previous key. Only the CPU comparator reads the hysteresis keys, so other
        // sorts skip the lookup and leave the keys empty: a later CPU sort starts from current
        // values.
        let previous = &self.cpu_sort_keys;
        let mut previous_at = 0_usize;
        for (index, process) in processes.iter().enumerate() {
            if cpu_sort {
                while previous
                    .get(previous_at)
                    .is_some_and(|&(pid, _, _)| pid < process.pid)
                {
                    previous_at += 1;
                }
                let cpu = match previous.get(previous_at) {
                    Some(&(pid, start, cpu))
                        if pid == process.pid
                            && start == process.start
                            && (cpu - process.cpu).abs() < CPU_SORT_HYSTERESIS =>
                    {
                        cpu
                    }
                    _ => process.cpu,
                };
                cpu_sort_keys.push((process.pid, process.start, cpu));
                self.cpu_keys.push(cpu);
            }
            if process_matches(process, query) {
                self.hits.push(index);
            }
        }
        self.cpu_sort_keys_next = std::mem::replace(&mut self.cpu_sort_keys, cpu_sort_keys);
        // The sampler hands processes over in ascending pid order. If that order already satisfies
        // the selected sort, sorting cannot change it, so skip the O(n log n) pass; the check walks
        // the list once and stops at the first inversion in the usual (pid-ordered) case.
        let cpu_keys = &self.cpu_keys;
        let compare = |&ai: &usize, &bi: &usize| {
            let a = &processes[ai];
            let b = &processes[bi];
            let order = match sort {
                Sort::Cpu => cpu_keys
                    .get(ai)
                    .copied()
                    .unwrap_or(a.cpu)
                    .total_cmp(&cpu_keys.get(bi).copied().unwrap_or(b.cpu)),
                Sort::Memory => a.rss_kib.cmp(&b.rss_kib),
                Sort::Pid => a.pid.cmp(&b.pid),
                // Folded in the comparator, so a name sort copies no `String` per process.
                Sort::Name => folded_cmp(&a.name, &b.name),
            };
            let order = if descending { order.reverse() } else { order };
            order
                .then_with(|| a.pid.cmp(&b.pid))
                .then_with(|| a.start.cmp(&b.start))
        };
        if !self
            .hits
            .windows(2)
            .all(|pair| compare(&pair[0], &pair[1]).is_le())
        {
            self.hits.sort_unstable_by(compare);
        }
    }
    /// Pixel height of the row viewport: the model track between the first row and the footer.
    fn list_height(&self) -> f32 {
        (self.window.1 - FIXED_HEIGHT as f32).max(0.0)
    }
    /// Shared row-window model: the single authority for clamping and ensure-visible.
    fn list_model(&self) -> VirtualListModel {
        VirtualListModel {
            row_count: self.hits.len(),
            row_height: ROW_HEIGHT,
            // Bounded only by the template's physical row nodes (`ROWS`), sized above any
            // display height; a taller window now really shows more rows instead of leaving
            // blank space under a 40-row ceiling.
            viewport_height: self.list_height().min(MAX_VIEWPORT_HEIGHT as f32) as u32,
            scroll_offset: (self.first as u32).saturating_mul(ROW_HEIGHT),
        }
    }
    /// Last first row the model can scroll to; every scroll action clamps against it so the
    /// thumb reaches the track end instead of snapping back on the next paint.
    fn max_first(&self) -> usize {
        let model = self.list_model();
        (model.content_height().saturating_sub(model.viewport_height) / ROW_HEIGHT) as usize
    }
    /// Display-order position of a stable `(pid, start)` identity in the current projection.
    fn row_position(&self, key: (u32, u64)) -> Option<usize> {
        self.hits.iter().position(|&index| {
            let process = &self.snapshot.processes[index];
            (process.pid, process.start) == key
        })
    }
    fn visible_model(&self) -> VirtualListModel {
        let mut model = self.list_model();
        model.scroll_offset = model.clamped_offset();
        model
    }
    fn clamp_first(&mut self) {
        self.first = (self.visible_model().scroll_offset / ROW_HEIGHT) as usize;
    }
    fn reveal_key(&mut self, key: (u32, u64)) {
        // Resolve the identity to its current display row instead of materializing every
        // `(pid, start)` key: keyboard navigation, sorting and the context menu reveal on each
        // keypress, and `hits` already carries the position-to-process mapping.
        match self.row_position(key) {
            Some(row) => {
                let model = self.visible_model().ensure_row_visible(row);
                self.first = (model.clamped_offset() / ROW_HEIGHT) as usize;
            }
            None => self.clamp_first(),
        }
    }
    fn scrollbar_geometry(&self) -> Option<ScrollbarGeometry> {
        ScrollbarGeometry::for_model(self.visible_model(), self.list_height())
    }
    /// Paints the track/thumb only when its geometry moved; a hidden track also ends a drag.
    fn paint_scrollbar(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let next = self.scrollbar_geometry().map_or(
            PaintedScrollbar {
                visible: false,
                thumb_top: 0,
                thumb_height: 0,
            },
            |geometry| PaintedScrollbar {
                visible: true,
                thumb_top: geometry.top.round() as u32,
                thumb_height: geometry.thumb.round() as u32,
            },
        );
        if self.scrollbar == Some(next) {
            return Ok(());
        }
        self.scrollbar = Some(next);
        doc.visible("process-scroll-track", next.visible)?;
        if !next.visible {
            self.scroll_drag = None;
            return Ok(());
        }
        doc.size(
            "process-scroll-thumb",
            SCROLLBAR_WIDTH,
            next.thumb_height as f32,
        )?;
        // Track-relative: the thumb's containing block is the track, not the window.
        doc.position("process-scroll-thumb", 0.0, next.thumb_top as f32)
    }
    fn drag_scrollbar(
        &mut self,
        event: &UiActionEvent,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        self.ensure_hits();
        self.clamp_first();
        match event.phase {
            UiActionPhase::Press => {
                self.scroll_drag = self
                    .scrollbar_geometry()
                    .map(|geometry| event.y - LIST_TOP as f32 - geometry.top);
            }
            UiActionPhase::Motion => {
                if let (Some(grab), Some(geometry)) = (self.scroll_drag, self.scrollbar_geometry())
                {
                    let first =
                        geometry.first_at(event.y - LIST_TOP as f32, grab, self.visible_model());
                    self.first = first.min(self.max_first());
                    return self.paint(doc);
                }
            }
            UiActionPhase::Release => self.scroll_drag = None,
            UiActionPhase::Hover => {}
        }
        Ok(())
    }
    fn click_scrollbar(
        &mut self,
        event: &UiActionEvent,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        // A press captures the track node, so this release is a track click, not a thumb drag.
        if event.phase != UiActionPhase::Release || event.button != 1 {
            return Ok(());
        }
        self.ensure_hits();
        self.clamp_first();
        let Some(geometry) = self.scrollbar_geometry() else {
            return Ok(());
        };
        let max_first = self.max_first();
        let y = (event.y - LIST_TOP as f32).clamp(0.0, geometry.track);
        self.first = if y < geometry.top {
            self.first.saturating_sub(self.viewport)
        } else if y > geometry.top + geometry.thumb {
            (self.first + self.viewport).min(max_first)
        } else {
            geometry
                .first_at(y, geometry.thumb / 2.0, self.visible_model())
                .min(max_first)
        };
        self.context = false;
        self.paint(doc)
    }
    fn selected_process(&self) -> Option<&model::Process> {
        let (pid, start) = self.selected?;
        self.snapshot
            .processes
            .iter()
            .find(|p| p.pid == pid && p.start == start)
    }
    /// Resolves the session and process-group leaders once. Signalling either takes down the
    /// terminal session that hosts this window, including the process that would paint the
    /// refusal message.
    fn session_leaders() -> [u32; 2] {
        static LEADERS: std::sync::OnceLock<[u32; 2]> = std::sync::OnceLock::new();
        *LEADERS.get_or_init(|| {
            let pgrp = rustix::process::getpgrp().as_raw_nonzero().get() as u32;
            // `getsid(None)` reads our own session; on failure the process group is the closest
            // safe bound, and it is protected either way.
            let sid =
                rustix::process::getsid(None).map_or(pgrp, |pid| pid.as_raw_nonzero().get() as u32);
            [pgrp, sid]
        })
    }
    /// PIDs the task manager must never signal: PID 1 anchors the system, its own process hosts
    /// both this UI and the sampler worker that would deliver the signal, and the session and
    /// process-group leaders host every process in this terminal session.
    fn protected(pid: u32) -> Option<&'static str> {
        if pid <= 1 {
            Some("PID 1 is the init process and cannot be ended")
        } else if pid == std::process::id() {
            Some("The task manager cannot end its own process")
        } else {
            let [pgrp, sid] = Self::session_leaders();
            if pid == sid {
                Some("The task manager cannot end the session leader: this ends your session")
            } else if pid == pgrp {
                Some("The task manager cannot end the process-group leader: this ends your session")
            } else {
                None
            }
        }
    }
    /// Opens the confirmation for the selected process, or reports why it cannot be signalled.
    fn ask(&mut self, action: ConfirmAction) {
        self.context = false;
        self.confirm = None;
        let Some((pid, start)) = self
            .selected_process()
            .map(|process| (process.pid, process.start))
        else {
            return;
        };
        match Self::protected(pid) {
            Some(reason) => self.message = reason.into(),
            None => self.confirm = Some(Confirm { action, pid, start }),
        }
    }
    /// Sends the confirmed signal. The worker re-checks PID/start identity; the protected PIDs are
    /// refused here too because the confirmation may predate a fresh sample.
    fn dispatch(&mut self, action: ConfirmAction) {
        // A button can only fire the dialog that is actually open for the action it names.
        let Some(confirm) = self.confirm.filter(|confirm| confirm.action == action) else {
            return;
        };
        self.confirm = None;
        if self.selected != Some((confirm.pid, confirm.start)) {
            self.message = "The selected process changed; the action was cancelled".into();
            return;
        }
        match Self::protected(confirm.pid) {
            Some(reason) => self.message = reason.into(),
            None => self.enqueue(ProcessRequest::Signal {
                pid: confirm.pid,
                start: confirm.start,
                force: action == ConfirmAction::Kill,
            }),
        }
    }
    /// Pauses (SIGSTOP) or resumes (SIGCONT) the selected process. No confirmation: both are
    /// reversible. The worker still re-checks PID/start identity before it sends anything.
    fn pause_selected(&mut self, resume: bool) {
        self.context = false;
        self.confirm = None;
        let Some((pid, start)) = self
            .selected_process()
            .map(|process| (process.pid, process.start))
        else {
            return;
        };
        match Self::protected(pid) {
            Some(reason) => self.message = reason.into(),
            None => self.enqueue(ProcessRequest::Pause { pid, start, resume }),
        }
    }
    pub(super) fn paint(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        // Expire an unconsumed sub-row token: its paired forget belongs to the handler
        // that set it, before this paint. Clearing here bounds the token to that handler
        // even if a future caller paints without forgetting (and fails safe if a paint
        // ever lands between `set_viewport` and its forget: a full forget, never a
        // wrong skip).
        self.sub_row_resize = false;
        let accent = accent_color(&self.theme);
        if std::mem::take(&mut self.theme_dirty) {
            self.paint_theme(doc, accent)?;
        }
        // The per-sample metrics text and graph rasters are invisible while the window is
        // hidden, so their dirty flags are kept and the uncover paint emits them once. Only
        // the table was gated before, so a hidden window still formatted every metric cell
        // and redrew three graph rasters per accepted sample.
        if self.window_visible {
            if std::mem::take(&mut self.metrics_dirty) {
                self.paint_metrics(doc)?;
            }
            let dirty = std::mem::take(&mut self.graphs_dirty);
            if dirty.iter().any(|&card| card) {
                self.paint_graphs(doc, dirty)?;
            }
            self.paint_table(doc, accent)?;
        }
        self.paint_menus(doc)
    }
    fn paint_theme(&self, doc: &mut impl UiDocumentAccess, accent: u32) -> Result<(), String> {
        let surface = surface_fill(&self.theme);
        doc.background(
            "task-manager",
            UiColor::from_rgb(surface.rgb, surface.alpha),
        )?;
        flamewm_ui_x11::surface_style::project_surface_outline(doc, "task-manager", &self.theme)?;
        doc.color_variable("--accent", UiColor::from_rgb(accent, 255))?;
        doc.color_variable("--accent-soft", UiColor::from_rgb(accent, 42))?;
        // Menu selected-row style (ui/shared/menu.css): the Start category wash and outline.
        doc.color_variable(
            "--accent-select",
            UiColor::from_rgb(
                accent,
                flamewm_ui_core::context_menu::MENU_SELECT_WASH_ALPHA,
            ),
        )?;
        doc.color_variable(
            "--accent-select-edge",
            UiColor::from_rgb(
                accent,
                flamewm_ui_core::context_menu::MENU_SELECT_EDGE_ALPHA,
            ),
        )?;
        // Text and overlay tokens follow the appearance; the root defaults in task-manager.css are Dark.
        flamewm_ui_document::appearance_tokens::project_appearance_tokens(doc, &self.theme)?;
        doc.color_variable(
            "--border",
            flamewm_ui_x11::surface_style::surface_outline(&self.theme),
        )?;
        let menu = menu_surface(&self.theme);
        for id in ["context", "confirm", "confirm-kill"] {
            doc.background(
                id,
                UiColor::from_rgb(menu.fill.rgb, menu.fill.alpha.max(242)),
            )?;
            doc.corner_radius(id, menu.radius as f32)?;
        }
        doc.foreground("menu-end-text", UiColor::from_rgb(DANGER_RGB, 255))?;
        doc.foreground("menu-kill-text", UiColor::from_rgb(DANGER_RGB, 255))
    }
    fn paint_metrics(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        let snapshot = &self.snapshot;
        let count = snapshot.cores.len();
        let columns = count.div_ceil(CORES_PER_COLUMN).clamp(1, CORE_COLUMNS);
        let track = core_track_width(self.window.0, columns);
        let force = std::mem::take(&mut self.core_marks_dirty);
        // Two buffers reused for every element id and text cell: the metrics text cells are cached
        // by value in `metrics_text`, and `text_ref` then skips unchanged cells instead of
        // allocating ~80 strings.
        let mut id = String::with_capacity(24);
        let mut text = String::with_capacity(64);
        // Lane visibility and the static `0`..`31`/`31+` labels depend only on the core count, so
        // they are emitted when it changes instead of on every 1 s sample.
        if force || self.lanes_shown != count {
            self.lanes_shown = count;
            for column in 0..CORE_COLUMNS {
                id.clear();
                let _ = write!(id, "core-col-{column}");
                doc.visible(&id, column == 0 || column * CORES_PER_COLUMN < count)?;
            }
            for i in 0..CORES {
                id.clear();
                let _ = write!(id, "core-{i}");
                doc.visible(&id, i < count)?;
            }
            for i in 0..count.min(CORES) {
                id.clear();
                let _ = write!(id, "core-label-{i}");
                text.clear();
                if i == CORES - 1 && count > CORES {
                    let _ = write!(text, "{i}+");
                } else {
                    let _ = write!(text, "{i}");
                }
                doc.text_ref(&id, &text)?;
            }
        }
        let lanes = count.min(CORES);
        for i in 0..lanes {
            let overflow = i == CORES - 1 && count > CORES;
            let value = if overflow {
                snapshot.cores[i..].iter().sum::<f64>() / (count - i) as f64
            } else {
                snapshot.cores[i]
            }
            .clamp(0.0, 100.0);
            // The lane renders an integer percent; when that rendered text is unchanged the
            // meter keeps its previous text, fill width and colour, so an idle core costs no
            // document call and no colour interpolation at all.
            text.clear();
            let _ = write!(text, "{value:.0}%");
            let mut slot = [0_u8; 4];
            slot[..text.len()].copy_from_slice(text.as_bytes());
            if !force && self.core_text[i] == slot {
                continue;
            }
            self.core_text[i] = slot;
            id.clear();
            let _ = write!(id, "core-pct-{i}");
            doc.text_ref(&id, &text)?;
            id.clear();
            let _ = write!(id, "cpu-fill-{i}");
            doc.size(&id, track * value as f32 / 100.0, 7.0)?;
            doc.background(&id, UiColor::from_rgb(load_color(value), 255))?;
        }
        if let Some(value) = self.metrics_text.cores_count.render(&count, |text| {
            let _ = write!(text, "{count} threads");
        }) {
            doc.text_ref("cores-count", value)?;
        }
        if let Some(value) =
            self.metrics_text
                .cpu_pct
                .render(&snapshot.cpu_total.to_bits(), |text| {
                    let _ = write!(text, "{:.0}%", snapshot.cpu_total);
                })
        {
            doc.text_ref("cpu-total", value)?;
            doc.text_ref("cpu-value", value)?;
            doc.text_ref("head-cpu-pct", value)?;
        }
        if let Some(value) = self.metrics_text.load.render(&snapshot.load, |text| {
            let _ = write!(text, "Load {}", snapshot.load);
        }) {
            doc.text_ref("cpu-foot", value)?;
        }
        if let Some(value) =
            self.metrics_text
                .mem
                .render(&(snapshot.mem_used, snapshot.mem_total), |text| {
                    let _ = write!(
                        text,
                        "{:.1} / {:.1} GiB",
                        gib(snapshot.mem_used),
                        gib(snapshot.mem_total)
                    );
                })
        {
            doc.text_ref("mem-value", value)?;
        }
        if let Some(value) =
            self.metrics_text
                .swap
                .render(&(snapshot.swap_used, snapshot.swap_total), |text| {
                    let _ = write!(
                        text,
                        "{:.1} / {:.1} GiB",
                        gib(snapshot.swap_used),
                        gib(snapshot.swap_total)
                    );
                })
        {
            doc.text_ref("swap-text", value)?;
        }
        // The swap meter's width is geometry, not text: cache the pair it was computed from so an
        // unchanged sample writes no size, while any moved value recomputes and rewrites it.
        if self.swap_fill != Some((snapshot.swap_used, snapshot.swap_total)) {
            self.swap_fill = Some((snapshot.swap_used, snapshot.swap_total));
            doc.size(
                "swap-fill",
                fraction_width(snapshot.swap_used, snapshot.swap_total, 60),
                5.0,
            )?;
        }
        if let Some(value) = self.metrics_text.net_total.render(
            &(snapshot.net_rx + snapshot.net_tx).to_bits(),
            |text| {
                rate_into(text, snapshot.net_rx + snapshot.net_tx);
            },
        ) {
            doc.text_ref("net-value", value)?;
        }
        if let Some(value) = self
            .metrics_text
            .net_down
            .render(&snapshot.net_rx.to_bits(), |text| {
                rate_into(text, snapshot.net_rx);
            })
        {
            doc.text_ref("net-down", value)?;
        }
        if let Some(value) = self
            .metrics_text
            .net_up
            .render(&snapshot.net_tx.to_bits(), |text| {
                rate_into(text, snapshot.net_tx);
            })
        {
            doc.text_ref("net-up", value)?;
        }
        text.clear();
        let _ = write!(
            text,
            "{} processes · {} threads · {} running · up {}",
            snapshot.tasks, snapshot.threads, snapshot.running, snapshot.uptime
        );
        doc.text_ref("summary", &text)?;
        if let Some(value) = self.metrics_text.head_mem_pct.render(
            &(snapshot.mem_used, snapshot.mem_total),
            |text| {
                let _ = write!(
                    text,
                    "{:.0}%",
                    fraction_width(snapshot.mem_used, snapshot.mem_total, 100)
                );
            },
        ) {
            doc.text_ref("head-mem-pct", value)?;
        }
        Ok(())
    }
    /// Redraws and uploads only the cards whose history changed. An unchanged card keeps the raster
    /// and document image it already shows, so a flat idle line costs no redraw and no upload.
    fn paint_graphs(
        &mut self,
        doc: &mut impl UiDocumentAccess,
        dirty: [bool; 3],
    ) -> Result<(), String> {
        let histories = &self.histories;
        if dirty[0] {
            paint_card(
                doc,
                "cpu-graph",
                &mut self.graph_rasters[0],
                &mut self.graph_phase[0],
                &[graph::Series {
                    history: &histories.cpu,
                    rgb: CPU_RGB,
                    filled: true,
                }],
                100.0,
            )?;
        }
        if dirty[1] {
            paint_card(
                doc,
                "mem-graph",
                &mut self.graph_rasters[1],
                &mut self.graph_phase[1],
                &[graph::Series {
                    history: &histories.memory,
                    rgb: MEMORY_RGB,
                    filled: true,
                }],
                100.0,
            )?;
        }
        if dirty[2] {
            let network_scale = histories
                .download
                .peak()
                .max(histories.upload.peak())
                .max(MIN_NETWORK_SCALE);
            paint_card(
                doc,
                "net-graph",
                &mut self.graph_rasters[2],
                &mut self.graph_phase[2],
                &[
                    graph::Series {
                        history: &histories.download,
                        rgb: DOWNLOAD_RGB,
                        filled: true,
                    },
                    graph::Series {
                        history: &histories.upload,
                        rgb: UPLOAD_RGB,
                        filled: false,
                    },
                ],
                network_scale,
            )?;
        }
        Ok(())
    }
    /// Applies a new window height: the viewport row count follows it and the per-slot text
    /// buffers grow to match (never shrink, so a shrink/grow cycle reallocates nothing).
    /// A height that maps to the current row count (a sub-row drag step, or none at all)
    /// changes no slot, so the grow is skipped entirely.
    pub(super) fn set_viewport(&mut self, height: u32) {
        let viewport = visible_rows(height);
        self.sub_row_resize = viewport == self.viewport;
        if viewport != self.viewport {
            self.viewport = viewport;
            self.grow_row_text(viewport);
        }
    }
    fn grow_row_text(&mut self, slots: usize) {
        while self.row_text.len() < slots {
            self.row_text.push(RowText::default());
        }
    }
    /// Forgets what the shown rows last emitted, so the next table paint re-emits them.
    /// Called on resize and on uncover, where the document may have been laid out afresh.
    /// Only slots below `painted_rows` can hold a `Some(painted)`: `paint_table` sets it only
    /// for shown slots and clears it for every slot the moment it leaves the window, and
    /// freshly grown slots start as `None`. Scanning the whole allocation (up to `ROWS`
    /// after a shrink) on every resize-drag event would rewrite `None` over `None`.
    ///
    /// Exception: a resize that kept the row count (`sub_row_resize`, set by the
    /// `set_viewport` the resize handler calls immediately before this) forgets nothing;
    /// `paint` expires a still-armed token, so it can only ever skip that paired forget.
    /// Rows are fixed 30px flex slots in slot order (`.process-list`/`.row` in the
    /// template CSS), so a sub-row step changed no row's position, and the resize
    /// hand-off retains the same document — it relayouts it, it does not rebuild its
    /// nodes, so the emitted text and backgrounds still stand. Safety nets already in
    /// `paint_table` cover the rest: a slot whose visibility flips (the partial-row
    /// count can still move by one) is fully re-emitted, a slot whose process identity
    /// moved (a tail-clamped `first`) fails its `RowText::update` identity check and
    /// re-emits, and `paint_scrollbar` diffs its own geometry. Clearing the caches here
    /// bought only a full re-emit, about 14 document calls per shown row, per drag step.
    pub(super) fn forget_painted_rows(&mut self) {
        if std::mem::take(&mut self.sub_row_resize) {
            return;
        }
        for cells in self.row_text.iter_mut().take(self.painted_rows) {
            cells.painted = None;
        }
        // The thumb overrides are re-emitted after a resize or uncover for the same reason.
        self.scrollbar = None;
        self.painted_header_sort = None;
    }
    /// Slot range `paint_table` materializes: the model's visible rows plus overscan,
    /// capped by the template slots and the hit count. The sampler set derives from this
    /// same range so overscan rows get their details probed too.
    fn shown_slots(&self) -> std::ops::Range<usize> {
        let visible_rows = self.list_model().visible_rows();
        visible_slots(
            self.first,
            (visible_rows.len() + ROW_OVERSCAN).min(ROWS),
            self.hits.len(),
        )
    }
    /// Tells the sampler which PIDs are on screen so off-screen rows defer their
    /// `status`/`cmdline` probes. Only a changed, non-empty set is sent: empty would defer
    /// every row (e.g. before the first sample), and an unchanged set costs a channel slot
    /// per paint — detected by streaming the slots against the last-sent set, so an
    /// unchanged paint allocates no replacement `Vec`. On a full channel the set stays
    /// unrecorded and the next paint retries.
    fn send_visible_pids(&mut self) {
        let slots = self.shown_slots();
        if slots.start == slots.end
            || (slots.len() == self.visible_pids.len()
                && slots
                    .clone()
                    .map(|slot| self.snapshot.processes[self.hits[self.first + slot]].pid)
                    .eq(self.visible_pids.iter().copied()))
        {
            return;
        }
        let pids: Vec<u32> = slots
            .map(|slot| self.snapshot.processes[self.hits[self.first + slot]].pid)
            .collect();
        if self
            .actions
            .try_send(WorkerMsg::VisiblePids(pids.clone()))
            .is_ok()
        {
            self.visible_pids = pids;
        }
    }
    fn paint_table(&mut self, doc: &mut impl UiDocumentAccess, accent: u32) -> Result<(), String> {
        self.ensure_hits();
        self.clamp_first();
        self.send_visible_pids();
        self.paint_scrollbar(doc)?;
        // One id buffer and one value buffer for the search box and the column headers: a repaint
        // costs no `String` per cell, and `text_ref` skips unchanged text inside the document. Row
        // cells come from the per-slot `RowText` cache and are re-formatted only when they change.
        let mut id = String::with_capacity(32);
        let mut value = String::with_capacity(96);
        value.clear();
        if self.search_active {
            let _ = write!(value, "{}▌", self.query);
        } else if self.query.is_empty() {
            value.push_str("Search processes");
        } else {
            let _ = write!(value, "{}  ×", self.query);
        }
        doc.text_ref("search", &value)?;
        // Truthful empty and pending states: before the first sample there is nothing to list,
        // and a filter with no hit must say so instead of keeping a stale action message.
        let status = if self.hits.is_empty() {
            if self.query.is_empty() {
                "Waiting for the first process sample…"
            } else {
                "No processes match the search"
            }
        } else {
            self.message.as_str()
        };
        doc.text_ref("status", status)?;
        let header_sort = (self.sort, self.descending);
        if self.painted_header_sort != Some(header_sort) {
            for (sort, id, label) in [
                (Sort::Name, "head-name-label", "Name"),
                (Sort::Pid, "head-pid-label", "PID"),
                (Sort::Cpu, "head-cpu-label", "CPU"),
                (Sort::Memory, "head-mem-label", "Memory"),
            ] {
                let arrow = match (self.sort == sort, self.descending) {
                    (false, _) => "",
                    (true, true) => " ↓",
                    (true, false) => " ↑",
                };
                value.clear();
                let _ = write!(value, "{label}{arrow}");
                doc.text_ref(id, &value)?;
            }
            self.painted_header_sort = Some(header_sort);
        }
        self.rows.clear();
        let total = self.snapshot.mem_total.max(1);
        // Row slots that can be visible with the current first row. Their visibility flags are
        // emitted only when this count moves: restating every template slot (most of them always
        // empty at the default window size) cost a document call per slot on every paint.
        let shown_slots = self.shown_slots();
        let shown = shown_slots.end;
        self.grow_row_text(shown);
        if shown != self.painted_rows {
            // A slot whose visibility flips is re-emitted in full on its next paint, so the row
            // diff never trusts what the document held before it was hidden.
            for slot in self.painted_rows..shown {
                id.clear();
                let _ = write!(id, "row-{slot}");
                doc.visible(&id, true)?;
                self.row_text[slot].painted = None;
            }
            for slot in shown..self.painted_rows {
                id.clear();
                let _ = write!(id, "row-{slot}");
                doc.visible(&id, false)?;
                self.row_text[slot].painted = None;
            }
            self.painted_rows = shown;
        }
        for slot in 0..shown {
            let p = &self.snapshot.processes[self.hits[self.first + slot]];
            self.rows.push((p.pid, p.start));
            let memory_share = 100.0 * p.rss_kib as f64 / total as f64;
            let background = if self.selected == Some((p.pid, p.start)) {
                RowBackground::Selected(accent)
            } else if self.hovered == Some((p.pid, p.start)) {
                RowBackground::Hovered(accent)
            } else {
                RowBackground::Clear
            };
            let painted = PaintedRow {
                cpu_heat: heat_alpha(p.cpu / 50.0),
                mem_heat: heat_alpha(memory_share / 10.0),
                background,
            };
            let cells = &mut self.row_text[slot];
            let changed = cells.update(p);
            // A row whose text and paint inputs all match what the document already shows repeats
            // no document call: on an idle sample only the changed rows are emitted.
            if !changed && cells.painted == Some(painted) {
                continue;
            }
            cells.painted = Some(painted);
            cell_id(&mut id, slot, "name");
            doc.text_ref(&id, &cells.name_text)?;
            cell_id(&mut id, slot, "dot");
            doc.background(&id, UiColor::from_rgb(state_color(p.state), 255))?;
            cell_id(&mut id, slot, "pid");
            doc.text_ref(&id, &cells.pid_text)?;
            cell_id(&mut id, slot, "user");
            doc.text_ref(&id, &p.user)?;
            cell_id(&mut id, slot, "state");
            doc.text_ref(&id, state_name(p.state))?;
            cell_id(&mut id, slot, "threads");
            doc.text_ref(&id, &cells.threads_text)?;
            cell_id(&mut id, slot, "pri");
            doc.text_ref(&id, &cells.priority_text)?;
            cell_id(&mut id, slot, "nice");
            doc.text_ref(&id, &cells.nice_text)?;
            cell_id(&mut id, slot, "virt");
            doc.text_ref(&id, &cells.virt_text)?;
            cell_id(&mut id, slot, "cpu");
            doc.text_ref(&id, &cells.cpu_text)?;
            cell_id(&mut id, slot, "mem");
            doc.text_ref(&id, &cells.mem_text)?;
            cell_id(&mut id, slot, "cmd");
            doc.text_ref(&id, &p.command)?;
            cell_id(&mut id, slot, "cpu");
            doc.background(&id, UiColor::from_rgb(HEAT_RGB, painted.cpu_heat))?;
            cell_id(&mut id, slot, "mem");
            doc.background(&id, UiColor::from_rgb(HEAT_RGB, painted.mem_heat))?;
            id.clear();
            let _ = write!(id, "row-{slot}");
            match background {
                RowBackground::Selected(color) => {
                    doc.background(&id, UiColor::from_rgb(color, 60))?;
                }
                RowBackground::Hovered(color) => {
                    doc.background(&id, UiColor::from_rgb(color, 32))?;
                }
                RowBackground::Clear => doc.background_clear(&id)?,
            }
        }
        Ok(())
    }
    fn paint_menus(&mut self, doc: &mut impl UiDocumentAccess) -> Result<(), String> {
        doc.visible("context", self.context)?;
        // No menu open: skip the title/label formatting and the selected-process scan entirely.
        if !self.context && self.confirm.is_none() {
            doc.visible("confirm", false)?;
            return doc.visible("confirm-kill", false);
        }
        let Some((pid, start, nice, name)) = self.selected_process().map(|process| {
            (
                process.pid,
                process.start,
                process.nice,
                Arc::clone(&process.name),
            )
        }) else {
            // The selected process exited (or its PID was recycled): a menu that still names it
            // would offer an action on a stale identity, so close both menus instead.
            self.context = false;
            self.confirm = None;
            self.menu_text = None;
            doc.visible("context", false)?;
            doc.visible("confirm", false)?;
            return doc.visible("confirm-kill", false);
        };
        // The selection follows the nearest row when a process exits; a confirmation opened for
        // another identity must close instead of silently retargeting the signal it will send.
        if self
            .confirm
            .is_some_and(|confirm| confirm.pid != pid || confirm.start != start)
        {
            self.confirm = None;
            self.menu_text = None;
        }
        let action = self.confirm.map(|confirm| confirm.action);
        doc.visible("confirm", action == Some(ConfirmAction::Terminate))?;
        doc.visible("confirm-kill", action == Some(ConfirmAction::Kill))?;
        // A protected process keeps its priority entries but must not offer a signal action.
        let protected = Self::protected(pid).is_some();
        doc.visible("menu-end", !protected)?;
        doc.visible("menu-kill", !protected)?;
        doc.visible("menu-stop", !protected)?;
        doc.visible("menu-continue", !protected)?;
        // The menu strings depend only on PID, nice value, name and the open confirmation. A
        // sample that leaves them unchanged keeps the strings already in the document.
        if self.menu_text.as_ref().is_some_and(|(p, n, s, c)| {
            *p == pid && *n == nice && s.as_str() == name.as_ref() && *c == self.confirm
        }) {
            return Ok(());
        }
        doc.text("context-title", format!("{name} · PID {pid}"))?;
        for (level, label) in NICE_LEVELS {
            let mark = if nice == level { "✓  " } else { "    " };
            doc.text(&format!("menu-nice-{level}-text"), format!("{mark}{label}"))?;
        }
        match action {
            Some(ConfirmAction::Terminate) => {
                doc.text("confirm-text", format!("Terminate {name} (PID {pid})?"))?;
            }
            Some(ConfirmAction::Kill) => {
                doc.text(
                    "confirm-kill-text",
                    format!("Force kill {name} (PID {pid})?"),
                )?;
            }
            None => {}
        }
        self.menu_text = Some((pid, nice, name.to_string(), self.confirm));
        Ok(())
    }
    fn enqueue(&mut self, request: ProcessRequest) {
        self.message = if self.actions.try_send(WorkerMsg::Action(request)).is_ok() {
            "Applying process action…".into()
        } else {
            "Process action queue is full or unavailable".into()
        };
    }
    /// Resolves a physical slot to its process identity against the projection as it is at
    /// dispatch time. A fresh sample (or a query/sort edit) marks `hits` dirty without
    /// rebuilding the painted `rows` cache, and table painting is skipped while the window is
    /// hidden, so reading the cache could select the process that used to occupy the slot
    /// rather than the one the current ordering puts there.
    fn slot_identity(&mut self, slot: usize) -> Option<(u32, u64)> {
        self.ensure_hits();
        self.clamp_first();
        let index = *self.hits.get(self.first.checked_add(slot)?)?;
        let process = &self.snapshot.processes[index];
        Some((process.pid, process.start))
    }
    /// Slot currently showing `identity`, if it is among the painted slots. Used to re-aim
    /// hover highlights after a re-sort or scroll moved the process to another slot.
    fn slot_of(&self, identity: (u32, u64)) -> Option<usize> {
        // Only the painted window can hold a slot, so scan just it instead of every hit: the
        // result is the same (`first <= position < first + rows.len()`), but a hover edge no
        // longer walks the whole process list.
        let window = self.hits.get(self.first..)?;
        window.iter().take(self.rows.len()).position(|&index| {
            let process = &self.snapshot.processes[index];
            (process.pid, process.start) == identity
        })
    }
    fn choose(&mut self, row: usize) {
        if let Some(identity) = self.slot_identity(row) {
            self.selected = Some(identity);
        }
    }
    fn choose_sort(&mut self, next: Sort) {
        if self.sort == next {
            self.descending = !self.descending;
        } else {
            self.sort = next;
            self.descending = matches!(next, Sort::Cpu | Sort::Memory);
        }
        self.hits_dirty = true;
        self.first = 0;
        self.ensure_hits();
        if self
            .selected
            .and_then(|identity| {
                self.hits.iter().position(|&i| {
                    let process = &self.snapshot.processes[i];
                    (process.pid, process.start) == identity
                })
            })
            .is_some()
        {
            self.reveal_key(self.selected.unwrap_or_default());
        }
    }
    pub(super) fn action(
        &mut self,
        event: &UiActionEvent,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if event.action == "scroll" {
            // Native wheel events carry signed (dx,dy) text; do not scroll for pointer motion.
            let dy = event
                .text
                .as_deref()
                .and_then(|v| v.split_once(','))
                .and_then(|(_, dy)| dy.parse::<f32>().ok())
                .unwrap_or(0.0);
            let list_bottom = LIST_TOP as f32 + self.list_height().min(MAX_VIEWPORT_HEIGHT as f32);
            if dy != 0.0 && (LIST_TOP as f32..list_bottom).contains(&event.y) {
                self.ensure_hits();
                self.clamp_first();
                let max = self.max_first();
                if dy > 0.0 {
                    self.first = (self.first + WHEEL_ROWS).min(max);
                } else {
                    self.first = self.first.saturating_sub(WHEEL_ROWS);
                }
                self.context = false;
                return self.paint(doc);
            }
            return Ok(());
        }
        if event.action == "tm.scroll.thumb" {
            return self.drag_scrollbar(event, doc);
        }
        if event.action == "tm.scroll.track" {
            return self.click_scrollbar(event, doc);
        }
        if matches!(event.phase, UiActionPhase::Hover | UiActionPhase::Motion) {
            let next = event
                .action
                .strip_prefix("tm.row.")
                .and_then(|slot| slot.parse::<usize>().ok())
                .and_then(|slot| self.slot_identity(slot));
            if next != self.hovered {
                // `slot_of` indexes the snapshot through `hits`, which a sample leaves stale until
                // the next rebuild. A hover that resolved no slot skips `slot_identity`, so rebuild.
                self.ensure_hits();
                let previous = std::mem::replace(&mut self.hovered, next);
                let accent = accent_color(&self.theme);
                // One reused id buffer for the two rows that changed highlight. The identity is
                // resolved back to its current slot: a sample may have reordered rows since the
                // pointer event was produced, and the highlight belongs to the process.
                let mut id = String::with_capacity(16);
                for identity in [previous, next].into_iter().flatten() {
                    let Some(slot) = self.slot_of(identity) else {
                        continue;
                    };
                    id.clear();
                    let _ = write!(id, "row-{slot}");
                    if self.selected == Some(identity) {
                        doc.background(&id, UiColor::from_rgb(accent, 60))?;
                    } else if next == Some(identity) {
                        doc.background(&id, UiColor::from_rgb(accent, 32))?;
                    } else {
                        doc.background_clear(&id)?;
                    }
                }
            }
            return Ok(());
        }
        if event.phase != UiActionPhase::Release {
            return Ok(());
        }
        let action = event.action.as_str();
        if let Some(slot) = action
            .strip_prefix("tm.row.")
            .and_then(|s| s.parse::<usize>().ok())
        {
            self.choose(slot);
            self.confirm = None;
            self.context = event.button == 3;
            if self.context {
                let (width, height) = self.window;
                doc.position(
                    "context",
                    event.x.min(width - MENU_WIDTH).max(5.0),
                    event.y.min(height - MENU_HEIGHT).max(5.0),
                )?;
            }
        } else {
            match action {
                "tm.sort.cpu" => self.choose_sort(Sort::Cpu),
                "tm.sort.mem" => self.choose_sort(Sort::Memory),
                "tm.sort.pid" => self.choose_sort(Sort::Pid),
                "tm.sort.name" => self.choose_sort(Sort::Name),
                "tm.search" => {
                    self.search_active = true;
                    self.context = false;
                }
                "tm.refresh" => {
                    let _ = self.actions.try_send(WorkerMsg::RefreshNow);
                    self.message = "Refreshing process data".into();
                }
                "tm.cancel" => {
                    self.context = false;
                    self.confirm = None;
                }
                "tm.terminate" => self.ask(ConfirmAction::Terminate),
                "tm.kill" => self.ask(ConfirmAction::Kill),
                "tm.stop" => self.pause_selected(false),
                "tm.continue" => self.pause_selected(true),
                "tm.confirm-terminate" => self.dispatch(ConfirmAction::Terminate),
                "tm.confirm-kill" => self.dispatch(ConfirmAction::Kill),
                _ => {
                    if let Some(nice) = action
                        .strip_prefix("tm.nice.")
                        .and_then(|s| s.parse::<i32>().ok())
                    {
                        self.context = false;
                        if NICE_LEVELS.iter().any(|(level, _)| *level == nice) {
                            // Resolve the stored selection against the current snapshot, as the
                            // F7/F8 path does, so a recycled PID is never addressed by its
                            // previous start time alone.
                            if let Some(process) = self.selected_process() {
                                let (pid, start) = (process.pid, process.start);
                                self.enqueue(ProcessRequest::Nice { pid, start, nice });
                            }
                        } else {
                            self.message = "Unsupported priority level".into();
                        }
                    }
                }
            }
        }
        self.paint(doc)
    }
    pub(super) fn key(
        &mut self,
        key: &UiKeyEvent,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if key.phase != UiKeyPhase::Press {
            return Ok(());
        }
        let name = key.key.to_lowercase();
        if let Some(confirm) = self.confirm {
            match name.as_str() {
                "escape" => self.confirm = None,
                // Enter confirms the same action as the mouse path; the worker re-checks the
                // PID/start-time identity before touching the process.
                "return" | "enter" => self.dispatch(confirm.action),
                _ => {}
            }
            return self.paint(doc);
        }
        if self.search_active {
            match name.as_str() {
                "escape" | "return" | "enter" => self.search_active = false,
                "backspace" => {
                    self.query.pop();
                    self.hits_dirty = true;
                    self.first = 0;
                }
                _ => {
                    if let Some(text) = &key.text {
                        self.query
                            .extend(text.chars().filter(|c| !c.is_control()).take(8));
                        if self.query.chars().count() > 128 {
                            self.query = self.query.chars().take(128).collect();
                        }
                        self.hits_dirty = true;
                        self.first = 0;
                    }
                }
            }
        } else {
            match name.as_str() {
                "menu" | "context_menu" | "apps" if self.selected.is_some() => {
                    self.open_selected_context_menu(doc)?;
                    return self.paint(doc);
                }
                "f10"
                    if self.selected.is_some()
                        && key
                            .modifiers
                            .iter()
                            .any(|modifier| modifier.eq_ignore_ascii_case("shift")) =>
                {
                    self.open_selected_context_menu(doc)?;
                    return self.paint(doc);
                }
                "f5" => {
                    let _ = self.actions.try_send(WorkerMsg::RefreshNow);
                    self.message = "Refreshing process data".into();
                }
                "f3" | "/" => self.search_active = true,
                "f" if key
                    .modifiers
                    .iter()
                    .any(|modifier| modifier.eq_ignore_ascii_case("ctrl")) =>
                {
                    self.search_active = true;
                }
                "escape" => {
                    if self.query.is_empty() {
                        self.selected = None;
                    } else {
                        self.query.clear();
                        self.hits_dirty = true;
                    }
                    self.context = false;
                }
                "f6" => self.choose_sort(match self.sort {
                    Sort::Cpu => Sort::Memory,
                    Sort::Memory => Sort::Pid,
                    Sort::Pid => Sort::Name,
                    Sort::Name => Sort::Cpu,
                }),
                "r" => self.choose_sort(self.sort),
                "up" | "down" | "page_up" | "page_down" | "prior" | "next" | "home" | "end" => {
                    self.ensure_hits();
                    let len = self.hits.len();
                    if len == 0 {
                        return Ok(());
                    }
                    let pos = self.selected.and_then(|identity| {
                        self.hits.iter().position(|&i| {
                            let p = &self.snapshot.processes[i];
                            (p.pid, p.start) == identity
                        })
                    });
                    let step = match name.as_str() {
                        "page_up" | "page_down" | "prior" | "next" => self.viewport,
                        _ => 1,
                    };
                    // With no selection, Page/Home/End scroll the viewport itself; Up/Down land
                    // on the first row. With a selection they move it and keep it visible.
                    let index = match (pos, name.as_str()) {
                        (_, "home") => 0,
                        (_, "end") => len - 1,
                        (Some(pos), "up" | "page_up" | "prior") => pos.saturating_sub(step),
                        (Some(pos), _) => (pos + step).min(len - 1),
                        (None, "page_up" | "prior") => {
                            self.first = self.first.saturating_sub(self.viewport);
                            return self.paint(doc);
                        }
                        (None, "page_down" | "next") => {
                            self.first = self.first.saturating_add(self.viewport);
                            self.clamp_first();
                            return self.paint(doc);
                        }
                        (None, _) => 0,
                    };
                    let proc_index = self.hits[index];
                    let process = &self.snapshot.processes[proc_index];
                    let key = (process.pid, process.start);
                    self.selected = Some(key);
                    self.reveal_key(key);
                }
                "f7" | "f8" => {
                    if let Some(p) = self.selected_process() {
                        let (pid, start, target) = (
                            p.pid,
                            p.start,
                            (p.nice + if name == "f7" { -1 } else { 1 }).clamp(-20, 19),
                        );
                        self.enqueue(ProcessRequest::Nice {
                            pid,
                            start,
                            nice: target,
                        });
                    }
                }
                "f4" => {
                    let resume = key
                        .modifiers
                        .iter()
                        .any(|modifier| modifier.eq_ignore_ascii_case("shift"));
                    self.pause_selected(resume);
                }
                "f9" => self.ask(ConfirmAction::Terminate),
                "delete"
                    if key
                        .modifiers
                        .iter()
                        .any(|modifier| modifier.eq_ignore_ascii_case("shift")) =>
                {
                    self.ask(ConfirmAction::Kill);
                }
                "delete" => self.ask(ConfirmAction::Terminate),
                _ => (),
            }
        }
        self.paint(doc)
    }
    fn open_selected_context_menu(
        &mut self,
        doc: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        self.ensure_hits();
        let Some(identity) = self.selected.filter(|_| self.selected_process().is_some()) else {
            self.context = false;
            return Ok(());
        };
        self.reveal_key(identity);
        let Some(position) = self.hits.iter().position(|&index| {
            let process = &self.snapshot.processes[index];
            (process.pid, process.start) == identity
        }) else {
            self.context = false;
            return Ok(());
        };
        self.context = true;
        self.confirm = None;
        let height = self.window.1;
        let y = LIST_TOP as f32 + position.saturating_sub(self.first) as f32 * ROW_HEIGHT as f32;
        doc.position("context", 5.0_f32, y.min(height - MENU_HEIGHT).max(5.0))
    }
}
/// Writes one row-cell element id into the reused buffer: no `format!` per cell per paint.
fn cell_id(id: &mut String, slot: usize, cell: &str) {
    id.clear();
    let _ = write!(id, "r-{slot}-{cell}");
}
/// Renders one graph card into the ping-pong buffer the document does not hold, then uploads it.
/// `Arc::make_mut` then reuses that buffer in place, so a redraw allocates nothing.
fn paint_card(
    doc: &mut impl UiDocumentAccess,
    id: &'static str,
    rasters: &mut [Arc<Vec<u8>>; 2],
    phase: &mut usize,
    series: &[graph::Series<'_>],
    full_scale: f32,
) -> Result<(), String> {
    *phase ^= 1;
    graph::render_into(series, full_scale, Arc::make_mut(&mut rasters[*phase]));
    doc.image_rgba8_shared(
        id,
        id.to_owned(),
        graph::WIDTH,
        graph::HEIGHT,
        Arc::clone(&rasters[*phase]),
    )
}
fn rate_into(out: &mut String, bytes_per_second: f64) {
    out.clear();
    let value = bytes_per_second.max(0.0);
    if value >= 1_048_576.0 {
        let _ = write!(out, "{:.1} MiB/s", value / 1_048_576.0);
    } else if value >= 1024.0 {
        let _ = write!(out, "{:.1} KiB/s", value / 1024.0);
    } else {
        let _ = write!(out, "{value:.0} B/s");
    }
}
fn state_name(state: char) -> &'static str {
    match state {
        'R' => "Running",
        'S' => "Sleeping",
        'D' => "Disk wait",
        'Z' => "Zombie",
        'T' => "Stopped",
        't' => "Traced",
        'I' => "Idle",
        'X' | 'x' => "Dead",
        _ => "Unknown",
    }
}
fn state_color(state: char) -> u32 {
    match state {
        'R' => 0x004f_d18b,
        'D' => 0x00f4_c152,
        'Z' | 'X' | 'x' => 0x00ff_6b6b,
        'T' | 't' => 0x00b7_7ee0,
        _ => 0x007f_8389,
    }
}
/// htop/btop-style meter colour: teal when idle, amber when busy, red when saturated.
fn load_color(percent: f64) -> u32 {
    const STOPS: [(f64, [f64; 3]); 3] = [
        (0.0, [61.0, 219.0, 217.0]),
        (60.0, [244.0, 193.0, 82.0]),
        (100.0, [255.0, 107.0, 107.0]),
    ];
    let value = percent.clamp(0.0, 100.0);
    let upper = STOPS
        .iter()
        .position(|(at, _)| value <= *at)
        .unwrap_or(2)
        .max(1);
    let (low_at, low) = STOPS[upper - 1];
    let (high_at, high) = STOPS[upper];
    let t = (value - low_at) / (high_at - low_at);
    let channel = |index: usize| (low[index] + (high[index] - low[index]) * t).round() as u32;
    channel(0) << 16 | channel(1) << 8 | channel(2)
}
/// Windows 11-style heat cell: a faint tint at rest that deepens with the share in `fraction`.
fn heat_alpha(fraction: f64) -> u8 {
    (14.0 + 116.0 * fraction.clamp(0.0, 1.0)).round() as u8
}
/// Inner width of one core meter track, from the CSS geometry of `.metrics`, `.cores-card`,
/// `.core-col` and `.core`: the flexible tracks share what the fixed cards and labels leave.
fn core_track_width(window_width: f32, columns: usize) -> f32 {
    const GRAPH_CARDS: f32 = 3.0 * 232.0;
    const METRIC_GAPS: f32 = 3.0 * 12.0;
    const METRIC_PADDING: f32 = 2.0 * 16.0;
    const CARD_CHROME: f32 = 2.0 * 12.0 + 2.0 + 2.0;
    const CORE_FIXED: f32 = 16.0 + 30.0 + 2.0 * 6.0;
    const TRACK_CHROME: f32 = 2.0 * 1.0 + 2.0 * 1.0;
    let columns = columns.max(1) as f32;
    let card = window_width - GRAPH_CARDS - METRIC_GAPS - METRIC_PADDING - CARD_CHROME;
    ((card - 14.0 * (columns - 1.0)) / columns - CORE_FIXED - TRACK_CHROME).max(0.0)
}
fn gib(value: u64) -> f64 {
    value as f64 / 1_048_576.0
}
fn fraction_width(used: u64, total: u64, width: u32) -> f32 {
    if total == 0 {
        0.0
    } else {
        (used.min(total) as f64 / total as f64 * f64::from(width)) as f32
    }
}
fn accent_color(snapshot: &SettingsSnapshot) -> u32 {
    flamewm_ui_core::accent::accent(snapshot).0
}

#[cfg(test)]
mod tests;
