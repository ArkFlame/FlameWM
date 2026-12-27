//! Dock surface lifecycle and clicks. The surface exists only while `dock.enabled`
//! is true; it is projected from the window snapshot and follows settings changes.

use super::*;
use flamewm_api::PanelEdge;

use crate::notification_center::is_escape_key;
use flamewm_shell::dock::{self, DockSettings};
use flamewm_shell::icon_loader::IconTarget;
use flamewm_shell_core::autohide::{AutoHide, PointerSurface};
use flamewm_shell_core::dock::{
    dock_entry_state, drag_off_removes, has_windows_for_app, hover_scaled_rect, move_pinned,
    slot_at, windows_for_app, DockEntryState, DockPreviewHover, Edge, HOVER_SCALE,
    MAX_PREVIEW_CARDS, OVERFLOW_SLOT_ID, TRASH_SLOT_ID,
};
use flamewm_ui_document::UiDocumentAccess;
use flamewm_ui_x11::{ActionPhase, DockEdge, SurfaceEvent};

/// Pointer distance (surface px) before a pressed pinned slot becomes a drag.
const DRAG_START_PX: f32 = 6.0;
/// Preview card icon edge in CSS px; matches `.dock-preview-icon`.
const PREVIEW_ICON_CSS: f32 = 24.0;
/// Pointer distance off the bar (surface px) that unpins a dragged slot.
const DRAG_OFF_PX: f32 = 48.0;
/// Avoid capturing and repainting a label while the pointer is crossing slots.
const LABEL_HOVER_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

/// A label is only drawn after the pointer has remained on one slot. Repeated motion
/// within that slot does not restart the delay or schedule another repaint.
#[derive(Debug, Clone, Copy, Default)]
struct DockLabelDelay {
    deadline: Option<Instant>,
}

impl DockLabelDelay {
    fn change_slot(&mut self, hovered: Option<usize>, now: Instant) {
        self.deadline = hovered.map(|_| now + LABEL_HOVER_DELAY);
    }

    fn poll(&mut self, now: Instant) -> bool {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.deadline = None;
            true
        } else {
            false
        }
    }
}
/// Base delay of the not-ready catalog poll backoff (see [`catalog_not_ready_poll_interval`]). Once
/// the catalog is ready, revalidation spacing comes from [`catalog_revalidate_interval`].
/// `sync_dock` runs on every reactor tick, and the zero-window stamp revalidation stats every
/// catalog dir and file, so an unthrottled check per tick would repeat that pass for every
/// pointer-motion burst.
const CATALOG_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);
/// Revalidation spacing while the inotify watch covers the application dirs: a safety net for
/// changes the watch cannot report (symlinked desktop files, network mounts).
const CATALOG_WATCHED_REVALIDATE_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(300);
/// Revalidation spacing when the watch is unavailable or its budget is spent: the only way to see
/// installs and removals, so it stays slow but bounded.
const CATALOG_POLLED_REVALIDATE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Spacing between ready-catalog revalidations, chosen by whether the inotify watch is active.
fn catalog_revalidate_interval() -> std::time::Duration {
    if flamewm_applications::catalog_watch_active() {
        CATALOG_WATCHED_REVALIDATE_INTERVAL
    } else {
        CATALOG_POLLED_REVALIDATE_INTERVAL
    }
}
/// Spacing of the tick while a background catalog refresh is in flight (see `next_deadline`).
const CATALOG_REFRESH_POLL: std::time::Duration = std::time::Duration::from_millis(50);
/// Cap for the not-ready catalog poll backoff. Matches the visible clock's worst-case
/// boundary (<=60s), so readiness pickup stays bounded by 60s even with a hidden clock,
/// while a permanently failed warm spawn costs at most one early-out tick per minute
/// instead of one per [`CATALOG_REFRESH_INTERVAL`].
const CATALOG_NOT_READY_MAX_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// Delay before the next not-ready catalog poll, given the polls already elapsed
/// (0-based, like other retry counters in this crate): 5s, 10s, 20s, 40s, then capped
/// at [`CATALOG_NOT_READY_MAX_INTERVAL`].
fn catalog_not_ready_poll_interval(attempts: u32) -> std::time::Duration {
    match attempts {
        0 => CATALOG_REFRESH_INTERVAL,
        1 => CATALOG_REFRESH_INTERVAL * 2,
        2 => CATALOG_REFRESH_INTERVAL * 4,
        3 => CATALOG_REFRESH_INTERVAL * 8,
        _ => CATALOG_NOT_READY_MAX_INTERVAL,
    }
}

/// A pinned slot pressed with the primary button; becomes a drag past `DRAG_START_PX`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DockDrag {
    pub(crate) from: usize,
    pub(crate) start: (f32, f32),
    pub(crate) pos: (f32, f32),
    pub(crate) active: bool,
}

/// Last projected dock state; an identical state skips the document write.
pub(crate) type DockSync = (dock::DockFrame, (i32, i32, u32, u32), Vec<String>, bool);

/// `(placed rect, reserved bar px, corner radius px)` last sent to the window system.
type DockStrutKey = ((i32, i32, u32, u32), u32, u32);

/// Dock surface placement state. Each field caches the last value written, so a tick only
/// talks to the window system when something changed.
#[derive(Default)]
pub(crate) struct DockStage {
    /// Reveal strip surface: mapped only while the dock is hidden.
    pub(crate) reveal: Option<flamewm_ui_x11::SurfaceHandle>,
    pub(crate) autohide: Option<AutoHide>,
    placed: Option<(i32, i32, u32, u32)>,
    reveal_placed: Option<(i32, i32, u32, u32)>,
    /// `(dock mapped, reveal mapped)`.
    mapped: Option<(bool, bool)>,
    /// `(placed rect, reserved bar px, corner radius px)` last sent to the window system.
    strut: Option<DockStrutKey>,
    /// Backdrop inputs last installed; a recapture happens only when content,
    /// material, live-source mode or sampled rect changes.
    backdrop: flamewm_shell::effect_deps::BackdropCache,
    /// Whether the previous placement was mid-slide; the first still frame after one recomposes.
    backdrop_moving: bool,
    /// Hover label popup, created on first hover and hidden otherwise.
    pub(crate) label: Option<flamewm_ui_x11::SurfaceHandle>,
    /// Text and root position the label popup last showed; `None` while hidden. A tick with the
    /// same label writes nothing, so the popup is not re-mapped and repainted every frame.
    label_shown: Option<(String, (i32, i32))>,
    /// Delays the expensive backdrop capture until the pointer rests on a slot.
    label_delay: DockLabelDelay,
    /// Hover state machine for the window preview popup (delay, grace, pointer on popup).
    pub(crate) preview_hover: DockPreviewHover,
    /// Set when a pointer hold changed the auto-hide model since the last rebuild. Only then may an
    /// auto-hide dock skip the idle early-out; an unchanged hold leaves the applied state current.
    autohide_dirty: bool,
    /// `(surface, inside)` of the last pointer hold `dock_pointer` applied.
    pointer_last: Option<(PointerSurface, bool)>,
    /// Shared catalog snapshot the pinned-app fallback was built from. A different `Arc` from
    /// `SharedApplicationCatalog::current()` means a refresh published new entries.
    pub(crate) catalog_source: Option<std::sync::Arc<flamewm_applications::ApplicationCatalog>>,
    /// `SharedApplicationCatalog::revision()` read before `catalog_source` was last taken. While
    /// the shared revision still equals this, the catalog snapshot cannot have changed.
    pub(crate) catalog_revision: Option<u64>,
    /// Last gated stamp revalidation of the shared catalog (see [`catalog_revalidate_interval`]).
    catalog_checked: Option<std::time::Instant>,
    /// Not-ready catalog polls elapsed so far; indexes
    /// [`catalog_not_ready_poll_interval`]. Reset when the catalog becomes ready (and
    /// wholesale when the dock is disabled, via `DockStage::default()`).
    catalog_not_ready_attempts: u32,
    /// Armed not-ready poll deadline stamped by `sync_dock`. `next_deadline` reports it
    /// verbatim, so repeated wake computations cannot push the poll forward; `None`
    /// before the first enabled sync, where the base interval is armed instead.
    catalog_not_ready_deadline: Option<std::time::Instant>,
    /// Last computed layout and frame, keyed by everything that can change them. The open menu
    /// is not part of the key: opening it must not relayout the dock.
    layout_cache: Option<DockLayoutCache>,
    /// Icon names last written to the slots, in slot order. A catalog refresh can change an app's
    /// icon while its display name stays the same, so the unchanged test compares these as well.
    shown_icon_names: Vec<String>,
    /// Values, rect and orientation last written to the dock status strip. Cleared while the
    /// taskbar owns the status items (or before the first strip write).
    status: projection::DockStatusCache,
    /// Apps whose launch request is still in flight, with the instant it was submitted. A repeat
    /// click for the same app is dropped until one hop period passes; the guard is per app, so
    /// another app can still launch. Once the app has a window the dock focuses instead of
    /// launching, and the bounded lifetime keeps the guard from ever sticking.
    launch_pending: Vec<(String, std::time::Instant)>,
}

impl DockStage {
    /// The next tooltip wake, if the pointer is still waiting on a slot.
    pub(crate) fn label_deadline(&self) -> Option<Instant> {
        self.label_delay.deadline
    }

    /// Next gated catalog revalidation (`catalog_checked` + [`CATALOG_REFRESH_INTERVAL`]), for
    /// `publish_wake` to arm. `None` only while the dock is disabled. Before the first enabled
    /// `sync_dock` stamps `catalog_checked`, arm the base interval instead of `None`: that sync
    /// (tick runs it before `publish_wake`) stamps and revalidates, so the armed wake costs one
    /// tick and cannot spin, and a readiness transition landing between that sync's check and
    /// this publish still gets the tick that stamps.
    ///
    /// Tradeoff: demand-driven, like the clock — arming this costs one reactor wake (and its
    /// stamp-stat pass in `sync_dock`) per interval on an otherwise idle desktop, but only while
    /// the dock is enabled. Without it, an install/remove while idle stays invisible in pinned
    /// slots until some unrelated event happens to tick.
    ///
    /// While the shared catalog is not ready, arm a bounded poll instead of `None`: the
    /// warm worker completes the `OnceLock` without writing any wake byte, so the readiness
    /// transition is otherwise picked up only by an unrelated tick. The visible clock bounds
    /// that wait to its next boundary (<=60s), but a hidden clock (or game mode) arms no
    /// clock deadline, leaving the wait unbounded on an idle desktop. The poll backs off
    /// exponentially (5s, 10s, 20s, 40s, capped at 60s; see
    /// [`catalog_not_ready_poll_interval`]) so a permanently failed warm spawn costs at most
    /// one early-out tick per minute, while readiness pickup stays bounded by the 60s cap.
    /// The poll tick itself does no stat scan while not ready (the gated revalidation in
    /// `sync_dock` still requires a ready catalog and retains the 5s throttle), so this
    /// costs one early-out tick per backoff step only until readiness (which resets the
    /// backoff in `sync_dock`), after which the regular rescan deadline above takes over.
    pub(crate) fn next_deadline(&self, dock_enabled: bool) -> Option<std::time::Instant> {
        if !dock_enabled {
            return None;
        }
        if flamewm_applications::ready_shared_application_catalog().is_none() {
            return Some(
                self.catalog_not_ready_deadline
                    .unwrap_or_else(|| std::time::Instant::now() + CATALOG_REFRESH_INTERVAL),
            );
        }
        // A background catalog refresh is publishing: poll soon so the rebuild follows it.
        if flamewm_applications::catalog_refresh_in_flight() {
            return Some(std::time::Instant::now() + CATALOG_REFRESH_POLL);
        }
        let interval = catalog_revalidate_interval();
        Some(self.catalog_checked.map_or_else(
            || std::time::Instant::now() + interval,
            |checked| checked + interval,
        ))
    }

    /// True when `app_id` already has a launch in flight. Expired entries are dropped first, so
    /// a click is never blocked past [`flamewm_shell_core::dock::BOUNCE_PERIOD`].
    fn is_launch_pending(&mut self, app_id: &str, now: std::time::Instant) -> bool {
        self.expire_launch_pending(now);
        self.launch_pending.iter().any(|(id, _)| id == app_id)
    }

    /// Records a submitted launch so a repeat click inside the same hop is ignored.
    fn mark_launch_pending(&mut self, app_id: String, now: std::time::Instant) {
        self.launch_pending.push((app_id, now));
    }

    /// Drops guards past the hop period, keeping the list bounded on every tick.
    fn expire_launch_pending(&mut self, now: std::time::Instant) {
        self.launch_pending.retain(|(_, started)| {
            now.saturating_duration_since(*started) < flamewm_shell_core::dock::BOUNCE_PERIOD
        });
    }
}

/// Inputs that can change the dock layout or frame. Deliberately excludes the menu open state
/// and the hovered slot: pointer motion with the menu open reuses the cached layout instead of
/// rebuilding it, and a hover change only rewrites the two hovered icon nodes
/// (`set_dock_hover_scale`), so it never invalidates the layout or frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DockLayoutKey {
    /// Settings revision and whether a snapshot was present.
    settings: (u64, bool),
    /// Shared catalog revision the pinned-app fallback was built from.
    catalog: Option<u64>,
    /// Output rect and UI scale percent the dock is placed on.
    output: (i32, i32, i32, i32, u16),
    /// Auto-hide animation state: eased offset bits and whether it is fully hidden.
    autohide: (u32, bool),
    /// Status strip width in CSS px (bits): the strip grows and shrinks as items appear, so a
    /// cached frame without its width would clip or gap the bar.
    status: u32,
}

/// Last layout and frame computed for one `DockLayoutKey`.
struct DockLayoutCache {
    key: DockLayoutKey,
    layout: flamewm_shell_core::dock::DockLayout,
    frame: dock::DockFrame,
}

/// Comparable snapshot of the auto-hide animation state for `DockLayoutKey`.
fn autohide_key(model: Option<AutoHide>) -> (u32, bool) {
    model.map_or((0, false), |model| {
        (model.offset().to_bits(), model.is_hidden())
    })
}

/// Pure decision for the pinned-app fallback on a pointer-idle test. Returns `true` when the
/// dock must be rebuilt. The shared catalog is only fetched (`RwLock` read + `Arc` clone) when its
/// revision moved since the snapshot the dock was built from.
pub(crate) fn catalog_idle_stale(
    built_source: bool,
    built_revision: Option<u64>,
    ready: bool,
    shared_revision: Option<u64>,
) -> Option<bool> {
    match (ready, shared_revision) {
        // Not ready: stale only if the dock still holds a snapshot.
        (false, _) => Some(built_source),
        (true, Some(rev)) if built_source && built_revision == Some(rev) => Some(false),
        // Revision moved (or unknown): caller must fetch and compare by `Arc` identity.
        _ => None,
    }
}

/// A slide is in progress when the eased offset is strictly between shown (0) and hidden (1).
pub(crate) fn dock_offset_moving(offset: f32) -> bool {
    offset > 0.0 && offset < 1.0
}

/// `FLAMEWM_DOCK_SLIDE_BACKDROP_REUSE=1` opts into reusing one composition for a whole slide.
/// Read once per process; off by default.
fn slide_backdrop_reuse() -> bool {
    static REUSE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *REUSE
        .get_or_init(|| std::env::var("FLAMEWM_DOCK_SLIDE_BACKDROP_REUSE").is_ok_and(|v| v == "1"))
}

/// Rect the dock backdrop is keyed and captured on: the rect the dock occupies this tick (`moved`).
/// With `reuse` on and a slide in progress, the resting rect (`placed`) instead, so the key stays
/// put and a tick reuses the composition; the settle frame then recomposes at the exact rect.
pub(crate) fn backdrop_key_rect(
    reuse: bool,
    moving: bool,
    placed: (i32, i32, u32, u32),
    moved: (i32, i32, u32, u32),
) -> (i32, i32, u32, u32) {
    if reuse && moving {
        placed
    } else {
        moved
    }
}

/// True on the first still frame after a slide: the composition made during motion is dropped.
pub(crate) fn backdrop_settles(was_moving: bool, moving: bool) -> bool {
    was_moving && !moving
}

/// True when the pinned-app fallback must be rebuilt: the shared catalog published a different
/// snapshot (compared by `Arc` identity, no content read), or it became ready or unready.
pub(crate) fn catalog_snapshot_stale<T: ?Sized>(
    built: Option<&std::sync::Arc<T>>,
    current: Option<&std::sync::Arc<T>>,
) -> bool {
    match (built, current) {
        (Some(built), Some(current)) => !std::sync::Arc::ptr_eq(built, current),
        (None, None) => false,
        _ => true,
    }
}

/// Icon name one dock slot shows: the trash glyph for the trash slot, else its resolved app icon.
fn slot_icon_name<'a>(
    entry: &flamewm_shell_core::dock::DockEntry,
    resolved: Option<(&'a str, &'a str)>,
    trash_full: bool,
) -> &'a str {
    if entry.app_id == TRASH_SLOT_ID {
        return flamewm_shell_core::dock::trash_icon_name(trash_full);
    }
    resolved.map_or("", |(_, icon)| icon)
}

/// Whether the icons last written to the slots still match the current ones. Compares in place:
/// it runs on every idle dock tick, so it must not build the name list.
fn slot_icon_names_match(
    shown: &[String],
    entries: &[flamewm_shell_core::dock::DockEntry],
    resolved: &[Option<(&str, &str)>],
    trash_full: bool,
) -> bool {
    shown.len() == entries.len()
        && entries
            .iter()
            .zip(resolved)
            .zip(shown)
            .all(|((entry, resolved), shown)| shown == slot_icon_name(entry, *resolved, trash_full))
}

/// Whether a pointer hold must be applied to the dock: the surface or its inside state differs
/// from the last one applied (an enter, leave or surface switch), or the auto-hide model moved.
/// A repeated hold on the same surface with an unchanged model changes nothing.
pub(crate) fn pointer_state_changed(
    previous: Option<(PointerSurface, bool)>,
    surface: PointerSurface,
    inside: bool,
    model_before: Option<AutoHide>,
    model_after: Option<AutoHide>,
) -> bool {
    previous != Some((surface, inside)) || model_before != model_after
}

/// A node leave is also delivered when crossing between two slots. Treat that as a
/// dock hold while the pointer is still inside the bar, rather than hiding and
/// re-showing the dock for each crossing.
fn pointer_in_dock_bar(inside_node: bool, x: f32, y: f32, bar: dock::Rect) -> bool {
    inside_node || (x >= bar.x && x < bar.x + bar.w && y >= bar.y && y < bar.y + bar.h)
}

/// Inputs to one placement pass, grouped to keep the call readable.
struct DockPlacement {
    placed: (i32, i32, u32, u32),
    output: (i32, i32, i32, i32),
    scale: f32,
    auto_hide: bool,
    /// `dock.reserveSpace` and `dock.cornerStyle=squared`, read by the strut and the window clip.
    reserve_space: bool,
    squared: bool,
    /// False when the dock has no entries; it then stays unmapped, reveal included.
    shown: bool,
    model: AutoHide,
}

fn strut_edge(edge: Edge) -> DockEdge {
    match edge {
        Edge::Bottom => DockEdge::Bottom,
        Edge::Top => DockEdge::Top,
        Edge::Left => DockEdge::Left,
        Edge::Right => DockEdge::Right,
    }
}

fn dock_edge(edge: PanelEdge) -> Edge {
    match edge {
        PanelEdge::Bottom => Edge::Bottom,
        PanelEdge::Top => Edge::Top,
        PanelEdge::Left => Edge::Left,
        PanelEdge::Right => Edge::Right,
    }
}

/// Accessible name for one dock slot (WAI-ARIA 1.2: a button is named from `aria-label`). Trash is
/// "Trash"; otherwise the app name, else the humanised desktop id, else "Application".
pub(crate) fn dock_slot_label(app_name: Option<&str>, desktop_id: &str, is_trash: bool) -> String {
    if is_trash {
        return "Trash".to_owned();
    }
    if let Some(name) = app_name.map(str::trim).filter(|name| !name.is_empty()) {
        return name.to_owned();
    }
    let segment = desktop_id.rsplit('.').next().unwrap_or_default().trim();
    let mut chars = segment.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Application".to_owned(),
    }
}

/// Hover and accessible text for the `+N` overflow cell: the number of entries it stands in for.
fn overflow_label(hidden: usize) -> String {
    if hidden == 1 {
        "1 more app".to_owned()
    } else {
        format!("{hidden} more apps")
    }
}

/// Document id of the icon node for 0-based slot `index` (`dock-slot-{index+1}-icon`). The ids
/// are built once; a slot past the table falls back to formatting, so the result never changes.
fn dock_icon_node_id(index: usize) -> std::borrow::Cow<'static, str> {
    match dock::icon_node_id(index) {
        Some(id) => std::borrow::Cow::Borrowed(id),
        None => std::borrow::Cow::Owned(format!("dock-slot-{}-icon", index + 1)),
    }
}

/// Writes `aria-label` on `dock-slot-N` (1-based) for each slot label, in slot order.
pub(crate) fn set_slot_labels(
    labels: &[String],
    mut set: impl FnMut(&str, &str) -> Result<(), String>,
) -> Result<(), String> {
    use std::fmt::Write as _;
    // One id buffer for the whole sweep: rewritten in place, not one String per slot per projection.
    let mut id = String::with_capacity(16);
    for (index, label) in labels.iter().enumerate() {
        id.clear();
        let _ = write!(id, "dock-slot-{}", index + 1);
        set(&id, label)?;
    }
    Ok(())
}

impl ShellLoop {
    /// True when `sync_dock` would return without rebuilding: the last projection is current for
    /// the given domains and settings, and no slide, drag, menu or bounce is running.
    fn dock_idle(
        &self,
        changed: flamewm_shell::runtime::ChangedDomains,
        force: bool,
        now: std::time::Instant,
    ) -> bool {
        // A slide still in progress (for example auto-hide just turned off) must keep stepping.
        let stage_settled = self
            .dock_stage
            .autohide
            .is_none_or(|model| model.deadline(now).is_none());
        // Peek the one flag the idle test needs; the full settings (which allocate the pinned
        // app list) are built only for a real rebuild.
        let auto_hide = dock::dock_auto_hide(self.settings_cache.as_ref());
        // The dock owns the status tray while the taskbar is off, so a system-only change
        // (volume, battery, clock, network) must reach the strip instead of being skipped.
        let status_shown = self
            .settings_cache
            .as_ref()
            .is_some_and(|settings| !taskbar_enabled(settings));
        // A catalog refresh changes pinned-app names and icons without any shell domain change.
        // The shared catalog read (Arc/RwLock) is the last term, so unchanged motion stays cheap.
        !force
            && self.dock_last.is_some()
            && !changed.windows
            && !changed.workspaces
            && !changed.panels
            && (!status_shown || !changed.system)
            && self.dock_settings_key
                == Some((self.settings_revision, self.settings_cache.is_some()))
            && (!auto_hide || !self.dock_stage.autohide_dirty)
            && stage_settled
            && self.dock_drag.is_none()
            && self.dock_menu_slot.is_none()
            && self.dock_bounce.is_none()
            && {
                let shared = flamewm_applications::ready_shared_application_catalog();
                if let Some(stale) = catalog_idle_stale(
                    self.dock_stage.catalog_source.is_some(),
                    self.dock_stage.catalog_revision,
                    shared.is_some(),
                    shared.map(flamewm_applications::SharedApplicationCatalog::revision),
                ) {
                    !stale
                } else {
                    let current_catalog =
                        shared.map(flamewm_applications::SharedApplicationCatalog::current);
                    !catalog_snapshot_stale(
                        self.dock_stage.catalog_source.as_ref(),
                        current_catalog.as_ref(),
                    )
                }
            }
    }

    /// Creates, moves, projects, or destroys the dock surface to match the settings and windows.
    /// Auto-hide slides the dock toward its edge; once fully hidden, only the reveal strip is mapped.
    pub(crate) fn sync_dock(
        &mut self,
        runtime: &mut SurfaceRuntime,
        changed: flamewm_shell::runtime::ChangedDomains,
        force: bool,
    ) {
        if !dock::dock_enabled(self.settings_cache.as_ref()) {
            self.dock_entries.clear();
            self.dock_hidden_pins.clear();
            self.dock_last = None;
            self.dock_hover = None;
            self.close_dock_menu(runtime);
            self.dismiss_dock_preview(runtime);
            // A drag or bounce begun before disabling would otherwise survive into a re-enable:
            // a stale `dock_drag` pins the dock open and blocks the idle early-out.
            self.dock_drag = None;
            self.dock_bounce = None;
            self.dock_press_focus = None;
            self.dock_settings_key = None;
            if let Some(surface) = self.dock_surface.take() {
                let _ = runtime.destroy(surface);
            }
            if let Some(reveal) = self.dock_stage.reveal.take() {
                let _ = runtime.destroy(reveal);
            }
            if let Some(label) = self.dock_stage.label.take() {
                let _ = runtime.destroy(label);
            }
            self.dock_stage = DockStage::default();
            return;
        }
        // Pointer motion is the bulk of the event stream; only a domain change, a settings
        // revision change, or an owned animation (auto-hide, drag, menu) needs a rebuild.
        let now = std::time::Instant::now();
        // Apps installed or removed bump no revision here by themselves. The inotify watch refreshes
        // the shared catalog on its reactor callback; this throttled revalidation is the safety net
        // (every `catalog_revalidate_interval`) and the only path while the watch is inactive. The
        // zero-window check stats every dir and file, which is too much per tick. A published
        // snapshot bumps the revision, so the idle test then falls through to a rebuild instead of
        // returning early.
        if self
            .dock_stage
            .catalog_checked
            .is_none_or(|at| now.duration_since(at) >= catalog_revalidate_interval())
        {
            if flamewm_applications::ready_shared_application_catalog().is_some() {
                // Ready: the not-ready poll backoff is spent; the regular 5s rescan
                // deadline (`catalog_checked` below) takes over from here.
                self.dock_stage.catalog_not_ready_attempts = 0;
                self.dock_stage.catalog_not_ready_deadline = None;
                // Stamp before the request so a persistent scan error cannot retry every tick.
                self.dock_stage.catalog_checked = Some(now);
                // The stat walk runs on the catalog worker, not this turn. Its published snapshot
                // reaches the idle test on a later tick; `next_deadline` polls while it runs.
                flamewm_applications::refresh_installed_applications_in_background();
            } else if self
                .dock_stage
                .catalog_not_ready_deadline
                .is_none_or(|at| now >= at)
            {
                // Not ready: advance the poll backoff, but only once its armed deadline
                // has passed, so unrelated early ticks cannot push the next poll (and
                // readiness pickup) further out. While not ready `catalog_checked` is
                // never stamped, so this gated block runs every tick and the deadline
                // guard is what bounds the tick rate; the first enabled sync arms the
                // base interval. No stat scan happens on this path.
                let delay =
                    catalog_not_ready_poll_interval(self.dock_stage.catalog_not_ready_attempts);
                self.dock_stage.catalog_not_ready_deadline = Some(now + delay);
                self.dock_stage.catalog_not_ready_attempts =
                    self.dock_stage.catalog_not_ready_attempts.saturating_add(1);
            }
        }
        if self.dock_idle(changed, force, now) {
            return;
        }
        let mut rebuilt = false;
        let settings: DockSettings = dock::dock_settings(self.settings_cache.as_ref());
        if self.dock_last.is_none() {
            // A rebuild reads the Trash folder once; later changes re-read it only on reveal.
            self.dock_trash_full =
                flamewm_shell_core::dock::trash_has_items(&dock::trash_data_home());
        }
        let snapshot = self.shell.snapshot();
        let Some(panel) = snapshot.panels.panels.first() else {
            if let Some(surface) = self.dock_surface {
                let _ = runtime.hide(surface);
            }
            if let Some(reveal) = self.dock_stage.reveal {
                let _ = runtime.hide(reveal);
            }
            if let Some(label) = self.dock_stage.label {
                let _ = runtime.hide(label);
            }
            self.dismiss_dock_preview(runtime);
            self.dock_stage.mapped = Some((false, false));
            self.dock_stage.label_shown = None;
            // A drag with no panel would otherwise pin the dock open until the panel returns.
            self.dock_drag = None;
            // Not stamped, and the cached frame is dropped: with settings unchanged the
            // retained key and frame would satisfy `dock_idle`, so no later sync would
            // rebuild after the panel returns and the menu would refuse on the stale rect.
            self.dock_last = None;
            self.dock_settings_key = None;
            return;
        };
        let Some(output) = snapshot
            .displays
            .outputs
            .iter()
            .find(|o| o.id == panel.output)
        else {
            if let Some(surface) = self.dock_surface {
                let _ = runtime.hide(surface);
            }
            if let Some(reveal) = self.dock_stage.reveal {
                let _ = runtime.hide(reveal);
            }
            if let Some(label) = self.dock_stage.label {
                let _ = runtime.hide(label);
            }
            self.dismiss_dock_preview(runtime);
            self.dock_stage.mapped = Some((false, false));
            self.dock_stage.label_shown = None;
            self.dock_drag = None;
            // As in the no-panel branch: drop the cached frame/key so the next sync
            // after this output returns rebuilds and restamps instead of idling.
            self.dock_last = None;
            self.dock_settings_key = None;
            return;
        };
        // Pinned apps missing from the shell snapshot fall back to the shared launcher catalog. It is
        // read, never re-discovered on the UI thread; until it is ready the fallback is empty and the
        // next dock pass after it lands rebuilds from it. The gated stamp revalidation above already
        // ran this pass, so this snapshot is at most `CATALOG_REFRESH_INTERVAL` stale.
        // Revision is read before the snapshot: a refresh in between only causes one extra refetch.
        // The revision is the cheap test: while it is unchanged the snapshot is the same `Arc`, so the
        // per-tick `RwLock` read and `Arc` clone are skipped.
        let shared = flamewm_applications::ready_shared_application_catalog();
        let shared_revision = shared.map(flamewm_applications::SharedApplicationCatalog::revision);
        if shared_revision != self.dock_stage.catalog_revision {
            let shared_catalog =
                shared.map(flamewm_applications::SharedApplicationCatalog::current);
            if catalog_snapshot_stale(
                self.dock_stage.catalog_source.as_ref(),
                shared_catalog.as_ref(),
            ) {
                self.dock_stage.catalog_source.clone_from(&shared_catalog);
            }
            self.dock_stage.catalog_revision = shared_revision;
        }
        let geometry = output.geometry;
        let output_rect = (geometry.x, geometry.y, geometry.width, geometry.height);
        // The taskbar keeps its strip when the dock shares its edge, unless `taskbar.enabled` is
        // off; with the taskbar off the dock carries the status tray instead.
        let taskbar_shown = self.settings_cache.as_ref().is_none_or(taskbar_enabled);
        let items = crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref());
        let status_width = if taskbar_shown {
            0.0
        } else {
            projection::dock_status_width(&snapshot.system, items)
        };
        let scale = flamewm_shell::runtime::panel_ui_scale(output.shell_scale_percent);
        // Layout and frame are the expensive part of a menu-open tick: pointer motion keeps
        // calling sync_dock, so reuse them while every input but the menu itself is unchanged.
        let layout_key = DockLayoutKey {
            settings: (self.settings_revision, self.settings_cache.is_some()),
            catalog: self.dock_stage.catalog_revision,
            output: (
                output_rect.0,
                output_rect.1,
                output_rect.2,
                output_rect.3,
                output.shell_scale_percent,
            ),
            autohide: autohide_key(self.dock_stage.autohide),
            status: status_width.to_bits(),
        };
        // Windows are not in the key: a changed window domain bypasses the cache instead of
        // fingerprinting the whole list. The entry is dropped on a bypass so a later call with
        // no changed domain cannot reuse a layout built from older windows.
        let cached = if force || changed.windows || changed.panels {
            self.dock_stage.layout_cache = None;
            None
        } else {
            self.dock_stage
                .layout_cache
                .take()
                .filter(|cache| cache.key == layout_key)
        };
        let (layout, frame) = if let Some(cache) = cached {
            (cache.layout, cache.frame)
        } else {
            // Cut to what fits this output: the cap drops trailing entries (running apps first)
            // and never Trash.
            let capacity = dock::slot_capacity(
                output_rect,
                settings.edge,
                scale,
                settings.icon_size,
                status_width,
            );
            let layout = dock::layout_for(&settings, &snapshot.windows, capacity);
            let states: Vec<DockEntryState> = layout
                .entries
                .iter()
                .map(|entry| dock_entry_state(&entry.app_id, &snapshot.windows))
                .collect();
            let frame = dock::dock_frame_with_state_status(
                &states,
                layout.separator_after,
                layout.trash_separator_after,
                settings.icon_size,
                settings.edge,
                status_width,
            );
            (layout, frame)
        };
        let inset = if taskbar_shown && dock_edge(panel.edge) == settings.edge {
            if settings.edge.is_vertical() {
                panel.geometry.width
            } else {
                panel.geometry.height
            }
        } else {
            0
        };
        let placed = dock::place(&frame, output_rect, scale, inset);
        let mut model = self
            .dock_stage
            .autohide
            .unwrap_or_else(|| AutoHide::new(settings.auto_hide, now));
        // Covered mode (`dock.autoHideCovered`): hide only while a visible window on this
        // output overlaps the dock. The scan is skipped unless both flags can use it.
        let covered = settings.auto_hide
            && settings.auto_hide_covered
            && snapshot.windows.iter().any(|window| {
                window.is_visible()
                    && !window.skip_taskbar
                    && window.output == panel.output
                    && flamewm_shell_core::dock::rect_overlaps(
                        (
                            window.outer_geometry.x,
                            window.outer_geometry.y,
                            window.outer_geometry.width,
                            window.outer_geometry.height,
                        ),
                        placed,
                    )
            });
        let hide = settings.auto_hide && (!settings.auto_hide_covered || covered);
        if let Some(motion) = self.settings_cache.as_ref() {
            model.set_motion(flamewm_api::motion::motion_scale(motion));
        }
        model.set_auto_hide(hide, now);
        model.set_fullscreen(snapshot.windows.iter().any(|window| {
            window.state == flamewm_api::window::WindowState::Fullscreen
                && window.output == panel.output
        }));
        model.set_pinned_open(
            self.dock_drag.is_some() || self.dock_menu_slot.is_some(),
            now,
        );
        model.step(now);
        self.dock_stage.autohide = Some(model);
        self.dock_stage.autohide_dirty = false;
        let surface = match self.dock_surface {
            Some(surface) => surface,
            None => match flamewm_shell::runtime::create_dock_surface(runtime, placed, scale) {
                Ok(surface) => {
                    self.dock_surface = Some(surface);
                    // A freshly created Dock paints the current taskbar material and outline at once.
                    if let Some(settings) = self.settings_cache.as_ref() {
                        let _ = runtime.with_document(surface, |document| {
                            crate::entry::settings_projection::project(
                                document,
                                settings,
                                crate::entry::settings_projection::SurfaceKind::Dock,
                            )
                        });
                    }
                    surface
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: dock surface create failed: {error}"
                    );
                    return;
                }
            },
        };
        let reveal_rect = dock::reveal_rect(placed, output_rect, settings.edge, scale);
        let reveal = match self.dock_stage.reveal {
            Some(reveal) => reveal,
            None => {
                match flamewm_shell::runtime::create_dock_surface(runtime, reveal_rect, scale) {
                    Ok(reveal) => {
                        // The reveal target is invisible. Never paint the dock document
                        // into this input surface, even on its first map.
                        let _ = runtime
                            .with_document(reveal, |document| document.visible("dock", false));
                        self.dock_stage.reveal = Some(reveal);
                        reveal
                    }
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: dock reveal create failed: {error}"
                        );
                        return;
                    }
                }
            }
        };
        let catalog: &[flamewm_applications::DesktopEntry] = self
            .dock_stage
            .catalog_source
            .as_deref()
            .map_or(&[], flamewm_applications::ApplicationCatalog::entries);
        let lookup = |id: &str| -> Option<(&str, &str)> {
            snapshot
                .applications
                .iter()
                .find(|app| app.id.as_str() == id)
                .map(|app| (app.name.as_str(), app.icon_name.as_str()))
                .or_else(|| {
                    catalog
                        .iter()
                        .find(|entry| entry.application.id.as_str() == id)
                        .map(|entry| {
                            (
                                entry.application.name.as_str(),
                                entry.application.icon_name.as_str(),
                            )
                        })
                })
        };
        // One catalog/snapshot lookup per entry, shared by the name, icon and label
        // passes; each entry used to scan both lists three times per rebuild.
        let resolved: Vec<Option<(&str, &str)>> = layout
            .entries
            .iter()
            .map(|entry| lookup(&entry.app_id))
            .collect();
        let names: Vec<String> = layout
            .entries
            .iter()
            .zip(&resolved)
            .map(|(entry, resolved)| {
                if entry.app_id == TRASH_SLOT_ID {
                    return "Trash".to_owned();
                }
                if entry.app_id == OVERFLOW_SLOT_ID {
                    return overflow_label(layout.overflow);
                }
                (*resolved).map_or_else(|| entry.app_id.clone(), |(name, _)| name.to_owned())
            })
            .collect();
        // Compare against the last published dock frame by reference, so an idle tick does not
        // clone the frame, the name list or the entry list just to throw them away.
        let squared = settings.squared_corners;
        // A settings edit past the slot cut changes only the hidden pins, which leaves the visible
        // dock unchanged; refresh them here so the next pin write does not resurrect a removed one.
        if self.dock_hidden_pins != layout.hidden_pins {
            self.dock_hidden_pins.clone_from(&layout.hidden_pins);
        }
        let unchanged = self.dock_last.as_ref().is_some_and(|last| {
            last.0 == frame
                && last.1 == placed
                && last.2 == names
                && self.dock_entries == layout.entries
                && last.3 == squared
                && slot_icon_names_match(
                    &self.dock_stage.shown_icon_names,
                    &layout.entries,
                    &resolved,
                    self.dock_trash_full,
                )
        });
        if !unchanged {
            let fallback_icon_px = (settings.icon_size * scale).round().max(1.0) as u32;
            let icon_names: Vec<String> = layout
                .entries
                .iter()
                .zip(&resolved)
                .map(|(entry, resolved)| {
                    slot_icon_name(entry, *resolved, self.dock_trash_full).to_owned()
                })
                .collect();
            let app_labels: Vec<String> = layout
                .entries
                .iter()
                .zip(&resolved)
                .map(|(entry, resolved)| {
                    if entry.app_id == OVERFLOW_SLOT_ID {
                        return overflow_label(layout.overflow);
                    }
                    let app_name = (*resolved).map(|(name, _)| name);
                    dock_slot_label(app_name, &entry.app_id, entry.app_id == TRASH_SLOT_ID)
                })
                .collect();
            let overflow_index = layout
                .entries
                .iter()
                .position(|entry| entry.app_id == OVERFLOW_SLOT_ID);
            async_projection::bump_dock_view_epoch();
            let icon_loader = &mut self.icon_loader;
            let outcome = runtime.with_document(surface, |document| {
                dock::project_dock(document, &frame, settings.squared_corners)?;
                dock::project_overflow(document, &frame, overflow_index, layout.overflow)?;
                set_slot_labels(&app_labels, |id, label| {
                    document.attribute(id, "aria-label", label)
                })?;
                // Same miss policy as the taskbar and launcher: a cached raster, else the transparent
                // placeholder plus one worker request. The dock's default glyph never shows for a miss.
                for (index, name) in icon_names.iter().enumerate() {
                    // `DockSlot` carries a u8: slots past 255 get no icon instead of aliasing slot 0.
                    let Ok(slot) = u8::try_from(index) else {
                        break;
                    };
                    let target = IconTarget::DockSlot(slot);
                    let icon_id = async_projection::icon_node_id_for_target(target);
                    // Request the snapped device edge of this slot's laid-out rect, so a
                    // fractional origin or shell scale never makes paint resample the raster.
                    let icon_px = frame
                        .icons
                        .get(index)
                        .copied()
                        .map_or(fallback_icon_px, |rect| {
                            dock::snapped_icon_edge(rect, scale)
                        });
                    let mut loader = icon_loader.as_mut();
                    async_projection::schedule_visible(
                        document,
                        &icon_id,
                        &mut loader,
                        target,
                        name,
                        icon_px,
                        icon_px,
                    )?;
                }
                Ok::<(), String>(())
            });
            if let Err(error) = &outcome {
                flamewm_api::diag_eprintln!("flamewm-shell: dock projection failed: {error:?}");
            }
            let _ = runtime.redraw(surface);
            if outcome.is_ok() {
                // `dock_entries` is the single retained copy of the entries; the retained key
                // compares against it, so a rebuild clones them once instead of twice.
                self.dock_entries.clone_from(&layout.entries);
                self.dock_stage.shown_icon_names = icon_names;
                self.dock_last = Some((frame.clone(), placed, names, squared));
                // A rebuilt slot table may put a different app under the stationary pointer.
                // Drop the old identity until the next real hover event hit-tests the new geometry.
                self.dock_hover = None;
                rebuilt = true;
            } else {
                // A failed pass may have written part of the dock. Drop the retained key so the
                // next tick re-projects instead of treating the partial document as committed.
                self.dock_last = None;
            }
        }
        match frame.status {
            Some(rect) => {
                let outcome = runtime.with_document(surface, |document| {
                    projection::project_dock_status(
                        document,
                        &snapshot.system,
                        items,
                        scale.to_bits(),
                        (rect.x, rect.y, rect.w, rect.h),
                        settings.edge.is_vertical(),
                        &mut self.dock_stage.status,
                    )
                });
                match outcome {
                    Ok(true) => {
                        let _ = runtime.redraw(surface);
                    }
                    Ok(false) => {}
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: dock status projection failed: {error:?}"
                        );
                        self.dock_stage.status.clear();
                    }
                }
            }
            None => self.dock_stage.status.clear(),
        }
        self.place_dock(
            runtime,
            (surface, reveal),
            &frame,
            DockPlacement {
                placed,
                output: output_rect,
                scale,
                auto_hide: settings.auto_hide,
                reserve_space: settings.reserve_space,
                squared: settings.squared_corners,
                shown: !layout.entries.is_empty() || status_width > 0.0,
                model,
            },
        );
        if rebuilt {
            self.dismiss_dock_preview(runtime);
        }
        self.sync_dock_label(runtime);
        self.dock_settings_key = Some((self.settings_revision, self.settings_cache.is_some()));
        self.dock_stage.layout_cache = Some(DockLayoutCache {
            key: layout_key,
            layout,
            frame,
        });
    }

    /// Shows the hover label of the hovered slot as its own popup above or below the bar, or
    /// hides it. The popup follows the dock's slide-adjusted rect and never paints inside the dock.
    pub(crate) fn sync_dock_label(&mut self, runtime: &mut SurfaceRuntime) {
        let dock_mapped = self.dock_stage.mapped.is_some_and(|(dock, _)| dock);
        let hovered = self.dock_hover.filter(|_| {
            dock_mapped
                && self.dock_stage.label_delay.deadline.is_none()
                && self.dock_menu_slot.is_none()
                && self.dock_preview_entry.is_none()
        });
        let shown = match (hovered, self.dock_stage.placed, self.dock_last.as_ref()) {
            (Some(index), Some(placed), Some(state)) => {
                let name = state.2.get(index).map_or("", String::as_str);
                state
                    .0
                    .labels
                    .get(index)
                    .copied()
                    .filter(|label| label.w > 0.0 && !name.is_empty())
                    .map(|label| (name, placed, label))
            }
            _ => None,
        };
        let Some((name, placed, label)) = shown else {
            if self.dock_stage.label_shown.take().is_some() {
                if let Some(popup) = self.dock_stage.label {
                    let _ = runtime.hide(popup);
                }
            }
            return;
        };
        let x = placed.0 + label.x.round() as i32;
        let y = placed.1 + label.y.round() as i32;
        // Unchanged text and place: the popup already shows it, so skip the per-tick re-map and
        // repaint that made the label flicker over window content. Compare borrowed: pointer
        // motion is the bulk of the event stream and must not allocate a label string per event.
        if self
            .dock_stage
            .label_shown
            .as_ref()
            .is_some_and(|(shown_name, position)| {
                shown_name.as_str() == name && *position == (x, y)
            })
        {
            return;
        }
        let popup = match self.dock_stage.label {
            Some(popup) => popup,
            None => match flamewm_shell::runtime::create_dock_label_surface(
                runtime,
                (x, y, dock::LABEL_W as u32, dock::LABEL_H as u32),
            ) {
                Ok(popup) => {
                    self.dock_stage.label = Some(popup);
                    popup
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!("flamewm-shell: dock label create failed: {error}");
                    return;
                }
            },
        };
        // Hidden while it moves and captures: a capture of a mapped label would bake the label itself.
        let _ = runtime.hide(popup);
        let _ = runtime.move_resize(popup, x, y, dock::LABEL_W as u32, dock::LABEL_H as u32);
        let _ = runtime.with_document(popup, |document| {
            document.text("dock-tip-text", name.to_owned())
        });
        Self::apply_label_backdrop(
            runtime,
            popup,
            (x, y, dock::LABEL_W as u32, dock::LABEL_H as u32),
        );
        let _ = runtime.show(popup);
        let _ = runtime.redraw(popup);
        self.dock_stage.label_shown = Some((name.to_owned(), (x, y)));
    }

    /// Bakes the real pixels beneath the label rect as its backdrop: X11 windows are opaque, so
    /// unbacked white text would sit on a grey box. No tint, so the label shows the true background.
    fn apply_label_backdrop(
        runtime: &mut SurfaceRuntime,
        popup: flamewm_ui_x11::SurfaceHandle,
        rect: (i32, i32, u32, u32),
    ) {
        let words = match runtime.live_backdrop(popup, rect, 0) {
            Ok(Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Pixels(words))) => Some(words),
            // The surface already holds these pixels; nothing to upload.
            Ok(Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Unchanged)) => return,
            Ok(None) | Err(_) => runtime.desktop_backdrop(rect, 0, 0),
        };
        let _ = runtime
            .set_surface_backdrop(popup, words.as_deref().map(|words| (words, rect.2, rect.3)));
    }

    /// Hides the hover window preview popup without changing the hover state machine.
    fn hide_dock_preview(&mut self, runtime: &mut SurfaceRuntime) {
        if let Some(preview) = self.dock_preview {
            let _ = runtime.ungrab_pointer(preview);
            let _ = runtime.hide(preview);
        }
        self.dock_preview_entry = None;
        self.dock_preview_windows.clear();
    }

    /// Escape, click-away, or a rebuild: close the popup and forget every pending transition.
    pub(crate) fn dismiss_dock_preview(&mut self, runtime: &mut SurfaceRuntime) {
        self.dock_stage.preview_hover.dismiss();
        self.hide_dock_preview(runtime);
        self.sync_dock_label(runtime);
    }

    /// True when the dock entry at `index` has at least one listed window for a preview popup.
    fn dock_entry_has_preview(&self, index: usize) -> bool {
        let Some(entry) = self.dock_entries.get(index) else {
            return false;
        };
        if entry.app_id == TRASH_SLOT_ID || entry.app_id == OVERFLOW_SLOT_ID {
            return false;
        }
        let snapshot = self.shell.snapshot();
        has_windows_for_app(&entry.app_id, &snapshot.windows)
    }

    /// Applies the state machine's open/close result to the preview surface.
    fn sync_dock_preview_transition(&mut self, runtime: &mut SurfaceRuntime, now: Instant) {
        let visible = self.dock_stage.preview_hover.poll(now);
        if visible == self.dock_preview_entry {
            return;
        }
        if let Some(index) = visible {
            if !self.open_dock_preview(runtime, index) {
                self.dock_stage.preview_hover.dismiss();
                self.hide_dock_preview(runtime);
            }
        } else {
            self.hide_dock_preview(runtime);
        }
        self.sync_dock_label(runtime);
    }

    /// Steps the hover preview state machine on the shell tick. Only a pending open or close
    /// deadline wakes the loop, so an idle dock costs nothing.
    pub(crate) fn tick_dock_preview(&mut self, runtime: &mut SurfaceRuntime, now: Instant) {
        let hidden = self
            .dock_stage
            .autohide
            .as_ref()
            .is_some_and(AutoHide::is_hidden);
        let mapped = self.dock_stage.mapped.is_some_and(|(dock, _)| dock);
        if hidden || !mapped || self.dock_surface.is_none() {
            self.dock_stage.label_delay.change_slot(None, now);
            if self.dock_preview_entry.is_some()
                || self.dock_stage.preview_hover.visible().is_some()
                || self.dock_stage.preview_hover.deadline().is_some()
            {
                self.dismiss_dock_preview(runtime);
            }
            return;
        }
        self.sync_dock_preview_transition(runtime, now);
        if self.dock_stage.label_delay.poll(now) {
            self.sync_dock_label(runtime);
        }
    }

    /// Opens or updates the preview popup for dock slot `index`, showing one card per window.
    /// Returns false when there is no window or the surface/edit fails, so the caller can reset.
    fn open_dock_preview(&mut self, runtime: &mut SurfaceRuntime, index: usize) -> bool {
        let Some((frame, placed, ..)) = self.dock_last.as_ref() else {
            return false;
        };
        let Some(entry) = self.dock_entries.get(index).cloned() else {
            return false;
        };
        if entry.app_id == TRASH_SLOT_ID || entry.app_id == OVERFLOW_SLOT_ID {
            return false;
        }
        let frame = frame.clone();
        let placed = *placed;
        let snapshot = self.shell.snapshot();
        let windows = windows_for_app(&entry.app_id, &snapshot.windows);
        if windows.is_empty() {
            return false;
        }
        let card_windows = &windows[..windows.len().min(MAX_PREVIEW_CARDS)];
        let refs: Vec<flamewm_api::WindowRef> =
            card_windows.iter().map(|window| window.reference).collect();
        let (app_name, icon_name) = snapshot
            .applications
            .iter()
            .find(|app| app.id.as_str() == entry.app_id.as_str())
            .map(|app| (app.name.clone(), app.icon_name.clone()))
            .or_else(|| {
                self.dock_stage
                    .catalog_source
                    .as_deref()
                    .and_then(|catalog| {
                        catalog
                            .entries()
                            .iter()
                            .find(|candidate| candidate.application.id.as_str() == entry.app_id)
                            .map(|candidate| {
                                (
                                    candidate.application.name.clone(),
                                    candidate.application.icon_name.clone(),
                                )
                            })
                    })
            })
            .unwrap_or_else(|| (entry.app_id.clone(), String::new()));
        let cards: Vec<(String, String)> = card_windows
            .iter()
            .map(|window| {
                let title = if window.title.trim().is_empty() {
                    app_name.clone()
                } else {
                    window.title.clone()
                };
                let state = if window.state == flamewm_api::window::WindowState::Minimized {
                    "Minimized".to_owned()
                } else if window.focused {
                    "Focused".to_owned()
                } else {
                    String::new()
                };
                (title, state)
            })
            .collect();
        let scale = placed.2 as f32 / frame.width.max(1.0);
        let (x, y, w, h) = dock::preview_popup_rect(&frame, placed, index, cards.len(), scale);
        let output_bounds = snapshot.panels.panels.first().and_then(|panel| {
            snapshot
                .displays
                .outputs
                .iter()
                .find(|output| output.id == panel.output)
                .map(|output| output.geometry)
        });
        let wanted = flamewm_api::Rect::new(x, y, w as i32, h as i32);
        let clamped = output_bounds.map_or(wanted, |bounds| wanted.clamp_inside(bounds));
        let geometry = (
            clamped.x,
            clamped.y,
            clamped.width as u32,
            clamped.height as u32,
        );
        let preview = match self.dock_preview {
            Some(preview) => {
                let _ =
                    runtime.move_resize(preview, geometry.0, geometry.1, geometry.2, geometry.3);
                preview
            }
            None => match flamewm_shell::runtime::create_dock_preview_surface(runtime, geometry) {
                Ok(preview) => {
                    self.dock_preview = Some(preview);
                    preview
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: dock preview create failed: {error}"
                    );
                    return false;
                }
            },
        };
        let settings = self.settings_cache.as_ref();
        if let Some(settings) = settings {
            let percents = crate::entry::settings_projection::surface_backdrop_percents(settings);
            if let Err(error) = runtime.set_popup_backdrop(preview, Some(percents)) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: dock preview backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        let icon_px = (PREVIEW_ICON_CSS * scale).round().max(1.0) as u32;
        let icon_loader = &mut self.icon_loader;
        let outcome = runtime.with_document(preview, |document| {
            if let Some(settings) = settings {
                crate::entry::settings_projection::apply_surface_glass(
                    document,
                    settings,
                    "dock-preview",
                )?;
            }
            for n in 0..MAX_PREVIEW_CARDS {
                let card = format!("dock-preview-card-{}", n + 1);
                match cards.get(n) {
                    Some((title, state_label)) => {
                        document.visible(&card, true)?;
                        document.text_ref(&format!("{card}-title"), title)?;
                        let state_id = format!("{card}-state");
                        if state_label.is_empty() {
                            document.visible(&state_id, false)?;
                        } else {
                            document.text_ref(&state_id, state_label)?;
                            document.visible(&state_id, true)?;
                        }
                        let Ok(slot) = u8::try_from(n) else {
                            continue;
                        };
                        let target = IconTarget::DockPreview(slot);
                        let icon_id = async_projection::icon_node_id_for_target(target);
                        let mut loader = icon_loader.as_mut();
                        async_projection::schedule_visible(
                            document,
                            &icon_id,
                            &mut loader,
                            target,
                            &icon_name,
                            icon_px,
                            icon_px,
                        )?;
                    }
                    None => document.visible(&card, false)?,
                }
            }
            Ok::<(), String>(())
        });
        if let Err(error) = outcome {
            flamewm_api::diag_eprintln!("flamewm-shell: dock preview projection failed: {error:?}");
            return false;
        }
        let _ = runtime.show(preview);
        let _ = runtime.redraw(preview);
        if let Err(error) = runtime.grab_pointer(preview) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: dock preview pointer grab refused: {error:?}"
            );
        }
        self.dock_preview_entry = Some(index);
        self.dock_preview_windows = refs;
        true
    }

    /// Hover, Escape, click-away, card activation and per-card close on the preview popup.
    pub(crate) fn route_dock_preview_event(
        &mut self,
        runtime: &mut SurfaceRuntime,
        event: &SurfaceEvent,
    ) -> Result<(), UiBackendError> {
        let now = Instant::now();
        if is_escape_key(&event.action.action, event.action.text.as_deref())
            || (event.action.phase == ActionPhase::Release
                && !event.action.inside
                && event.action.action == "surface.outside.release")
        {
            self.dismiss_dock_preview(runtime);
            return Ok(());
        }
        if event.action.phase == ActionPhase::Hover {
            self.dock_stage
                .preview_hover
                .hover_popup(event.action.inside, now);
            self.sync_dock_preview_transition(runtime, now);
            self.publish_wake(now);
            return Ok(());
        }
        if event.action.phase != ActionPhase::Release
            || !event.action.inside
            || event.action.button != 1
        {
            return Ok(());
        }
        let action = event.action.action.as_str();
        if let Some(n) = action
            .strip_prefix("dock.preview.close.")
            .and_then(|n| n.parse::<usize>().ok())
        {
            if let Some(window) = self.dock_preview_windows.get(n.wrapping_sub(1)).copied() {
                self.submit(ControlRequest::CloseWindow(window));
            }
            self.dismiss_dock_preview(runtime);
            return Ok(());
        }
        if let Some(n) = action
            .strip_prefix("dock.preview.card.")
            .and_then(|n| n.parse::<usize>().ok())
        {
            if let Some(window) = self.dock_preview_windows.get(n.wrapping_sub(1)).copied() {
                let state = self
                    .shell
                    .snapshot()
                    .windows
                    .iter()
                    .find(|candidate| candidate.reference == window)
                    .map(|candidate| candidate.state);
                let request = if state == Some(flamewm_api::window::WindowState::Minimized) {
                    ControlRequest::RestoreWindow(window)
                } else {
                    ControlRequest::ActivateWindow(window)
                };
                self.submit(request);
            }
            self.dismiss_dock_preview(runtime);
        }
        Ok(())
    }

    /// Moves the dock and reveal strip, keeps the work-area strut in step with auto-hide, and maps
    /// exactly one of them: the dock while shown, the reveal strip while hidden.
    fn place_dock(
        &mut self,
        runtime: &mut SurfaceRuntime,
        (surface, reveal): (flamewm_ui_x11::SurfaceHandle, flamewm_ui_x11::SurfaceHandle),
        frame: &dock::DockFrame,
        placement: DockPlacement,
    ) {
        let DockPlacement {
            placed,
            output,
            scale,
            auto_hide,
            reserve_space,
            squared,
            shown,
            model,
        } = placement;
        let extent = dock::slide_extent(placed, frame.edge, output);
        let offset = (model.offset() * extent as f32).round() as i32;
        let moved = dock::slide_rect(placed, frame.edge, offset);
        if self.dock_stage.placed != Some(moved) {
            let _ = runtime.move_resize(surface, moved.0, moved.1, moved.2, moved.3);
            self.dock_stage.placed = Some(moved);
        }
        // Default: each slide tick keys and captures on the rect the dock occupies. Opt-in reuse
        // (FLAMEWM_DOCK_SLIDE_BACKDROP_REUSE=1) keys on the resting rect; the first still frame after
        // a slide drops the cache and recomposes once at the exact rect.
        let moving = dock_offset_moving(model.offset());
        if backdrop_settles(self.dock_stage.backdrop_moving, moving) {
            self.dock_stage.backdrop.clear();
        }
        self.dock_stage.backdrop_moving = moving;
        // Only a shown dock samples the desktop under its pill; hidden, it does no capture work.
        if shown && !model.is_hidden() {
            let key_rect = backdrop_key_rect(slide_backdrop_reuse(), moving, placed, moved);
            self.apply_dock_backdrop(runtime, surface, key_rect);
        } else {
            self.dock_stage.backdrop.clear();
        }
        let reveal_rect = dock::reveal_rect(placed, output, frame.edge, scale);
        if self.dock_stage.reveal_placed != Some(reveal_rect) {
            let _ = runtime.move_resize(
                reveal,
                reveal_rect.0,
                reveal_rect.1,
                reveal_rect.2,
                reveal_rect.3,
            );
            self.dock_stage.reveal_placed = Some(reveal_rect);
            // The reveal strip never gets a projection, so it needs one paint before it can hit-test.
            let _ = runtime.redraw(reveal);
        }
        // Reserve and clip only when they change: an auto-hidden or unreserved Dock sends a zero-thickness
        // bar, which deletes its strut. The window is exactly the bar, so the pill clips its corners
        // with radius = half the bar thickness; `squared` clips nothing.
        let bar_css = if frame.edge.is_vertical() {
            frame.bar.w
        } else {
            frame.bar.h
        };
        // The strut's extent comes from the bar's distance to the screen edge (`apply_dock_strut`),
        // so the taskbar band between the Dock and the edge is already inside it.
        let reserved = dock::reserve_thickness(reserve_space, auto_hide, bar_css, scale);
        let corner_radius = dock::dock_corner_radius(bar_css, scale, squared);
        if self.dock_stage.strut != Some((placed, reserved, corner_radius)) {
            let _ = runtime.set_dock_frame(
                surface,
                Some(strut_edge(frame.edge)),
                corner_radius,
                Some(reserved),
            );
            self.dock_stage.strut = Some((placed, reserved, corner_radius));
        }
        let hidden = model.is_hidden();
        // The visible dock owns input once revealed. Do not leave a second window
        // over its icons or over the taskbar.
        let mapped = (shown && !hidden, shown && hidden);
        if self.dock_stage.mapped != Some(mapped) {
            let reveal_was_mapped = self.dock_stage.mapped.is_some_and(|(_, reveal)| reveal);
            let _ = if mapped.0 {
                runtime.show(surface)
            } else {
                runtime.hide(surface)
            };
            let _ = if mapped.1 {
                // X11 surfaces are opaque. Copy the scene behind the invisible
                // input target before mapping, avoiding a visible edge line.
                Self::apply_label_backdrop(runtime, reveal, reveal_rect);
                runtime.show(reveal)
            } else {
                runtime.hide(reveal)
            };
            // The strip is painted once at creation while unmapped; repaint on each map so it hit-tests.
            if mapped.1 && !reveal_was_mapped {
                let _ = runtime.redraw(reveal);
            }
            self.dock_stage.mapped = Some(mapped);
        }
    }

    /// Installs the dock's pseudo-transparency: what lies beneath the pill, opacity and blur from
    /// the taskbar material, so changing the surface material changes both together. With windows
    /// beneath (X11 window manager) the live composition shows them; otherwise the desktop layer.
    /// Recomposes on a rect or material change, and on root child changes while the live path is
    /// in use. A pointer hover, a slide or a same-generation tick reuses the cached composition.
    /// An opaque material takes no capture.
    fn apply_dock_backdrop(
        &mut self,
        runtime: &mut SurfaceRuntime,
        surface: flamewm_ui_x11::SurfaceHandle,
        rect: (i32, i32, u32, u32),
    ) {
        use flamewm_shell::effect_deps::{blur_affected_rect, trace_details, BackdropKey};
        static DEBUG_TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

        let (opacity, blur) = match self.settings_cache.as_ref() {
            Some(settings) => crate::entry::settings_projection::dock_backdrop_percents(settings),
            None => return,
        };
        // Opaque material hides whatever lies beneath: drop any backdrop and capture nothing.
        if !flamewm_ui_x11::backdrop::backdrop_needed(opacity, blur) {
            if self.dock_stage.backdrop.installed() {
                let _ = runtime.set_surface_backdrop(surface, None);
                self.dock_stage.backdrop.clear();
            }
            return;
        }
        let generation = self.take_effect_generation(runtime);
        let live_active = runtime.live_backdrop_in_use();
        let key = BackdropKey {
            rect,
            opacity,
            blur,
            // A static desktop-layer backdrop does not sample root children.
            generation: if live_active { generation } else { 0 },
            live: live_active,
        };
        let previous = self.dock_stage.backdrop.last_key();
        if !self.dock_stage.backdrop.needs_recompose(key) {
            return;
        }
        // Only the blur reach of this rect can be affected by a content change.
        // The cache key above carries the same reach through every later motion.
        // Computing it is worth nothing unless the backdrop trace is actually on;
        // this gate mirrors the one in `crate::surface_backdrop::backdrop_trace`.
        let trace_enabled = *DEBUG_TRACE
            .get_or_init(|| std::env::var_os("FLAMEWM_DEBUG_BACKDROP").is_some_and(|v| v == "1"));
        if let Some(trace) = trace_details(trace_enabled, || {
            let affected = blur_affected_rect(rect, opacity, blur, runtime.root_geometry());
            let content_invalidation = previous.is_some_and(|old| old.generation != key.generation);
            format!(
                "dock backdrop previous={previous:?} rect={rect:?} affected={affected:?} generation={generation} live={live_active} content_invalidation={content_invalidation}",
            )
        }) {
            crate::surface_backdrop::backdrop_trace(format_args!("{trace}"));
        }
        self.dock_stage.backdrop.mark(key);
        if rect.2 == 0 || rect.3 == 0 {
            let _ = runtime.set_surface_backdrop(surface, None);
            return;
        }
        match runtime.live_backdrop(surface, rect, blur) {
            // The pixels beneath are unchanged: the snapshot already on the dock is current.
            Ok(Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Unchanged)) => return,
            Ok(Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Pixels(words))) => {
                let _ = runtime.set_surface_backdrop(surface, Some((&words, rect.2, rect.3)));
                return;
            }
            // No redirected frames (no window manager redirect): the desktop layer alone.
            Ok(None) | Err(_) => {}
        }
        let words = runtime.desktop_backdrop(rect, opacity, blur);
        let _ = match words {
            Some(words) => runtime.set_surface_backdrop(surface, Some((&words, rect.2, rect.3))),
            None => runtime.set_surface_backdrop(surface, None),
        };
    }

    /// Pointer over the dock or its reveal strip; keeps the dock shown or starts its hide delay.
    /// Applies the hold at once: the event path does not tick, so this syncs the slide and
    /// republishes the hide deadline itself.
    pub(crate) fn dock_pointer(
        &mut self,
        runtime: &mut SurfaceRuntime,
        surface: PointerSurface,
        inside: bool,
    ) {
        let now = std::time::Instant::now();
        let before = self.dock_stage.autohide;
        if let Some(mut model) = self.dock_stage.autohide {
            model.set_pointer(surface, inside, now);
            // A repeated hold state (the usual case for motion inside the bar) leaves the model
            // equal, so the sync below stays idle instead of rebuilding the whole dock.
            self.dock_stage.autohide_dirty |= Some(model) != before;
            self.dock_stage.autohide = Some(model);
        }
        let changed = pointer_state_changed(
            self.dock_stage.pointer_last,
            surface,
            inside,
            before,
            self.dock_stage.autohide,
        );
        self.dock_stage.pointer_last = Some((surface, inside));
        // Repeated motion can arrive while a menu, drag or bounce is active. Those states
        // deliberately make `dock_idle` false, so checking it here used to run a complete
        // sync on every motion. The normal tick owns their progress and domain changes.
        if changed {
            self.sync_dock(
                runtime,
                flamewm_shell::runtime::ChangedDomains::default(),
                false,
            );
            self.publish_wake(now);
        }
    }

    /// Hover on the reveal strip: the dock slides in while the pointer is over it.
    pub(crate) fn route_dock_reveal(&mut self, runtime: &mut SurfaceRuntime, event: &SurfaceEvent) {
        if event.action.phase == ActionPhase::Hover {
            // Hover events repeat while the pointer remains inside. Re-read the Trash directory
            // only when entering the reveal strip, not once per pointer-motion event.
            if event.action.inside
                && self.dock_stage.pointer_last != Some((PointerSurface::Reveal, true))
            {
                // Revealing is the only time the Trash folder is re-read; a change forces a rebuild.
                self.refresh_dock_trash();
            }
            self.dock_pointer(runtime, PointerSurface::Reveal, event.action.inside);
        }
    }

    /// Every stored pin in order, including those past the visible capacity (they stay hidden
    /// behind the `+N` cell). Rebuilding the list from `dock_entries` would drop them on the next
    /// pin write.
    fn stored_dock_pins(&self) -> Vec<String> {
        dock::dock_settings(self.settings_cache.as_ref()).pinned
    }

    /// Writes the pinned list to `dock.pinned` through the settings service.
    fn persist_dock_pins(&mut self, mut ids: Vec<String>) {
        // Stored pins past the slot capacity are not shown, but they stay after the visible ones
        // so an edit to the visible pins never erases them.
        let hidden: Vec<String> = self
            .dock_hidden_pins
            .iter()
            .filter(|id| !ids.contains(*id))
            .cloned()
            .collect();
        ids.extend(hidden);
        self.submit(ControlRequest::ApplySettings(
            flamewm_api::settings::SettingsTransaction {
                expected_revision: self.settings_revision,
                changes: vec![flamewm_api::settings::SettingsChange {
                    key: "dock.pinned".to_owned(),
                    value: Some(flamewm_api::settings::SettingValue::Text(ids.join(","))),
                }],
                reset_section: None,
            },
        ));
    }

    /// Reorders or unpins the dragged pinned slot, then persists the new list.
    /// Live preview: moves the dragged slot with the pointer (`position` only, no relayout) and
    /// dims it while it sits past the unpin distance. The next rebuild restores its rest place.
    fn preview_dock_drag(&mut self, runtime: &mut SurfaceRuntime, drag: DockDrag) {
        let Some((frame, ..)) = self.dock_last.as_ref() else {
            return;
        };
        let (Some(base), Some(surface)) = (frame.slots.get(drag.from).copied(), self.dock_surface)
        else {
            return;
        };
        // The frame's edge is the one the slots were laid out on. Reading the settings here would
        // rebuild the whole `DockSettings` (the pinned list included) on every drag motion.
        let vertical = frame.edge.is_vertical();
        let (origin_x, origin_y) = flamewm_shell_core::dock::drag_preview_origin(
            (base.x, base.y),
            drag.start,
            drag.pos,
            vertical,
        );
        let (cross, bar_extent) = if vertical {
            (drag.pos.0 - frame.bar.x, frame.bar.w)
        } else {
            (drag.pos.1 - frame.bar.y, frame.bar.h)
        };
        let off_bar = drag_off_removes(cross, bar_extent, DRAG_OFF_PX);
        let slot_id = format!("dock-slot-{}", drag.from + 1);
        let result = runtime.with_document(surface, |document| {
            document.position(&slot_id, origin_x, origin_y)?;
            document.opacity(&slot_id, if off_bar { 0.4 } else { 1.0 })
        });
        if let Err(error) = result {
            flamewm_api::diag_eprintln!("flamewm-shell: dock drag preview failed: {error:?}");
        }
    }

    fn finish_dock_drag(&mut self, drag: DockDrag) {
        // Taking the cached state forces the next sync to rebuild on every exit below, which
        // restores the preview's slot place and opacity.
        let Some(state) = self.dock_last.take() else {
            return;
        };
        let frame = state.0;
        let Some(strip) = frame.slots.first().copied() else {
            return;
        };
        let vertical = frame.edge.is_vertical();
        let (along, cross) = if vertical {
            (drag.pos.1 - strip.y, drag.pos.0 - frame.bar.x)
        } else {
            (drag.pos.0 - strip.x, drag.pos.1 - frame.bar.y)
        };
        let bar_extent = if vertical { frame.bar.w } else { frame.bar.h };
        let pitch = if frame.slots.len() > 1 {
            if vertical {
                frame.slots[1].y - strip.y
            } else {
                frame.slots[1].x - strip.x
            }
        } else if vertical {
            strip.h
        } else {
            strip.w
        };
        let pinned_count = self.dock_entries.iter().take_while(|e| e.pinned).count();
        // Visible pinned slots are a prefix of the stored list, so `drag.from` indexes both.
        let mut ids = self.stored_dock_pins();
        if drag_off_removes(cross, bar_extent, DRAG_OFF_PX) {
            if drag.from < ids.len() {
                ids.remove(drag.from);
            }
        } else {
            let target = slot_at(along, pitch, pinned_count);
            if !move_pinned(&mut ids, drag.from, target) || target == drag.from {
                return;
            }
        }
        self.persist_dock_pins(ids);
    }

    /// Press, drag, and release on dock slots, then clicks that launch or focus.
    pub(crate) fn route_dock_event(
        &mut self,
        runtime: &mut SurfaceRuntime,
        event: &SurfaceEvent,
    ) -> Result<(), UiBackendError> {
        let slot = (event.action.phase != ActionPhase::Hover)
            .then(|| {
                event
                    .action
                    .action
                    .strip_prefix("dock.slot.")
                    .and_then(|n| n.parse::<usize>().ok())
            })
            .flatten();
        let (x, y) = (event.action.x, event.action.y);
        let action = event.action.action.as_str();
        if self.dock_preview_entry.is_some()
            && is_escape_key(&event.action.action, event.action.text.as_deref())
        {
            self.dismiss_dock_preview(runtime);
            return Ok(());
        }
        // Status nodes (only present while the taskbar is off) reuse the taskbar's popover
        // controls. No dock slot owns these actions, so resolve them before the slot branches.
        if slot.is_none()
            && event.action.phase == ActionPhase::Release
            && event.action.inside
            && event.action.button == 1
            && matches!(
                action,
                "volume.open" | "network.open" | "bluetooth.open" | "battery.open" | "clock.open"
            )
        {
            let snapshot = self.shell.snapshot();
            let Some(panel) = snapshot.panels.panels.first() else {
                return Ok(());
            };
            let output = panel.output.clone();
            let interaction = flamewm_shell::runtime::InteractionContext {
                source_surface: event.surface,
                output: output.clone(),
                display_generation: snapshot.displays.generation,
                panels_revision: snapshot.panels.revision,
            };
            // Mirror the panel route: the popover is placed against the output the click came from.
            self.shell.select_panel_output(output);
            self.shell.dispatch_with_context(action, interaction);
            return self.apply_controls(runtime);
        }
        let inside_dock = event.action.phase == ActionPhase::Hover
            && self
                .dock_last
                .as_ref()
                .map_or(event.action.inside, |state| {
                    pointer_in_dock_bar(event.action.inside, x, y, state.0.bar)
                });
        if event.action.phase == ActionPhase::Hover {
            self.dock_pointer(runtime, PointerSurface::Dock, inside_dock);
        }
        // Press-time focus for this slot, consumed on release (a secondary release also clears
        // it). It must be read before the match so the click handling below can use it.
        let focus_before = if event.action.phase == ActionPhase::Release {
            self.dock_press_focus
                .take()
                .filter(|(pressed, _)| Some(*pressed) == slot)
                .and_then(|(_, focus)| focus)
        } else {
            None
        };
        match event.action.phase {
            ActionPhase::Press => {
                self.close_dock_menu(runtime);
                // A press also cancels a preview still inside its open delay, so a click that
                // lands before the cards appear does not pop them up over the window it activates.
                self.dismiss_dock_preview(runtime);
                // Capture focus now, before the click can change it: the release decides from the
                // press-time focus so a dock click cannot first focus the app and then treat it
                // as already focused (which would never minimise).
                self.dock_press_focus = slot.and_then(|n| {
                    let entry = self.dock_entries.get(n.wrapping_sub(1))?;
                    let snapshot = self.shell.snapshot();
                    let known: Vec<&str> = std::iter::once(entry.app_id.as_str())
                        .chain(snapshot.windows.iter().map(|w| w.app_id.as_str()))
                        .collect();
                    let focus = snapshot
                        .windows
                        .iter()
                        .find(|w| {
                            !w.skip_taskbar
                                && w.focused
                                && flamewm_api::app_identity::same_identity_among(
                                    &entry.app_id,
                                    w.app_id.as_str(),
                                    &known,
                                )
                        })
                        .map(|w| w.reference);
                    Some((n, focus))
                });
                let pinned_count = self.dock_entries.iter().take_while(|e| e.pinned).count();
                self.dock_drag = slot
                    .filter(|n| event.action.button == 1 && *n >= 1 && *n <= pinned_count)
                    .map(|n| DockDrag {
                        from: n - 1,
                        start: (x, y),
                        pos: (x, y),
                        active: false,
                    });
                return Ok(());
            }
            ActionPhase::Motion => {
                if let Some(drag) = self.dock_drag.as_mut() {
                    drag.pos = (x, y);
                    let (dx, dy) = (x - drag.start.0, y - drag.start.1);
                    if dx * dx + dy * dy >= DRAG_START_PX * DRAG_START_PX {
                        drag.active = true;
                    }
                }
                if let Some(drag) = self.dock_drag.filter(|drag| drag.active) {
                    self.preview_dock_drag(runtime, drag);
                }
                return Ok(());
            }
            ActionPhase::Release => {
                if event.action.button == 1 && self.dock_preview_entry.is_some() {
                    self.dismiss_dock_preview(runtime);
                }
                // The backend emits press only for the primary button; secondary opens on release.
                if event.action.button == 3 {
                    let open_slot = self.dock_menu_slot;
                    self.close_dock_menu(runtime);
                    if let Some(n) = slot.filter(|n| *n >= 1 && *n <= self.dock_entries.len()) {
                        if event.action.inside {
                            // A second right-click on the same slot only closes its menu.
                            if open_slot != Some(n - 1) {
                                self.open_dock_menu(runtime, n - 1);
                            }
                        }
                    }
                    return Ok(());
                }
                if let Some(mut drag) = self.dock_drag.take() {
                    // The drag's pinned-open hold must be stepped out by a real sync.
                    self.dock_settings_key = None;
                    if drag.active {
                        drag.pos = (x, y);
                        self.finish_dock_drag(drag);
                        return Ok(());
                    }
                }
            }
            ActionPhase::Hover => {}
        }
        if event.action.phase == ActionPhase::Hover {
            // The open menu owns the space above the bar, so no hover label shows.
            // Hit-test the un-magnified slot rects, not the document node under the pointer: a
            // hover-grown icon can extend past its slot, and a hit on that overhang would
            // un-hover the slot, shrink the icon, and re-hover it on the next event.
            let hovered = self
                .dock_last
                .as_ref()
                .and_then(|state| {
                    // Same un-magnified rect containment as `dock::hover_slot`, scanned in place:
                    // pointer motion is the bulk of the event stream, so it must not build a
                    // rect `Vec` for every Hover event.
                    state
                        .0
                        .slots
                        .iter()
                        .position(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h)
                })
                .filter(|_| inside_dock && self.dock_menu_slot.is_none())
                .filter(|index| *index < self.dock_entries.len())
                // A slot with no name would paint an empty label box above the bar.
                .filter(|index| {
                    self.dock_last
                        .as_ref()
                        .and_then(|state| state.2.get(*index))
                        .is_some_and(|name| !name.is_empty())
                });
            if hovered != self.dock_hover {
                let now = Instant::now();
                self.set_dock_hover_scale(runtime, hovered);
                self.dock_hover = hovered;
                self.dock_stage.label_delay.change_slot(hovered, now);
                self.sync_dock_label(runtime);
                let eligible = hovered.filter(|index| self.dock_entry_has_preview(*index));
                if let Some(index) = eligible {
                    self.dock_stage.preview_hover.hover_entry(index, now);
                } else {
                    self.dock_stage.preview_hover.leave_entry(now);
                }
                self.sync_dock_preview_transition(runtime, now);
                self.publish_wake(now);
            }
            return Ok(());
        }
        if event.action.phase != ActionPhase::Release
            || !event.action.inside
            || event.action.button != 1
        {
            return Ok(());
        }
        let Some(slot) = slot else {
            return Ok(());
        };
        let Some(entry) = self.dock_entries.get(slot.wrapping_sub(1)) else {
            return Ok(());
        };
        if entry.app_id == OVERFLOW_SLOT_ID {
            // The `+N` cell lists nothing to open.
            return Ok(());
        }
        if entry.app_id == TRASH_SLOT_ID {
            if let Err(error) = flamewm_applications::open_directory(&dock::trash_files_dir()) {
                flamewm_api::diag_eprintln!("flamewm-shell: trash open failed: {error}");
            }
            return Ok(());
        }
        let request = {
            let snapshot = self.shell.snapshot();
            let windows = &snapshot.windows;
            // A launch (no running window yet) starts the optional hop; a focus click does not.
            if !entry.running {
                let now = std::time::Instant::now();
                // A repeat click while the same app is still launching is one activation burst:
                // drop it instead of submitting a second spawn.
                if self.dock_stage.is_launch_pending(&entry.app_id, now) {
                    return Ok(());
                }
                self.dock_stage
                    .mark_launch_pending(entry.app_id.clone(), now);
                if dock::dock_launch_bounce(self.settings_cache.as_ref()) {
                    // A bounce still running on another icon would otherwise stay lifted: the
                    // overwrite below drops it from the tick, so settle it to rest first.
                    if let Some((previous, _)) = self.dock_bounce.take() {
                        self.lift_dock_icon(runtime, previous, 0.0);
                    }
                    self.dock_bounce = Some((
                        slot.wrapping_sub(1),
                        flamewm_shell_core::dock::LaunchBounce::start(now, windows.len()),
                    ));
                }
            }
            dock::click_request(&entry.app_id, windows, focus_before)
        };
        self.submit(request);
        Ok(())
    }
}

impl ShellLoop {
    /// Subtle hover scale (`dock.hoverScale`): grows the hovered icon and returns the previous one
    /// to rest. Only two icon nodes are written, so the repaint stays inside the dock.
    fn set_dock_hover_scale(&mut self, runtime: &mut SurfaceRuntime, hovered: Option<usize>) {
        if !dock::dock_hover_scale(self.settings_cache.as_ref()) {
            return;
        }
        let (Some((frame, ..)), Some(surface)) = (self.dock_last.as_ref(), self.dock_surface)
        else {
            return;
        };
        // At most two writes (previous and hovered icon): a stack array, no per-hover Vec.
        #[allow(clippy::type_complexity)] // fixed two-slot write buffer; see the comment above
        let mut writes: [Option<(usize, (f32, f32, f32, f32))>; 2] = [None; 2];
        let mut count = 0;
        for (index, scaled) in [(self.dock_hover, false), (hovered, true)] {
            let Some(i) = index else { continue };
            let (Some(slot), Some(icon)) = (frame.slots.get(i), frame.icons.get(i)) else {
                continue;
            };
            #[allow(clippy::cast_precision_loss)]
            let base = ((icon.x - slot.x), (icon.y - slot.y), icon.w, icon.h);
            let rect = if scaled {
                hover_scaled_rect(base, HOVER_SCALE, frame.edge)
            } else {
                base
            };
            writes[count] = Some((i, rect));
            count += 1;
        }
        if count == 0 {
            return;
        }
        let result = runtime.with_document(surface, |document| {
            for (i, (x, y, w, h)) in writes.iter().flatten() {
                let id = dock_icon_node_id(*i);
                document.position(&id, *x, *y)?;
                document.size(&id, *w, *h)?;
            }
            Ok::<(), String>(())
        });
        if let Err(error) = result {
            flamewm_api::diag_eprintln!("flamewm-shell: dock hover scale failed: {error:?}");
        }
    }

    /// Advances the launch hop: writes the icon's lifted position while it runs, then the rest
    /// position once. Nothing is written while the dock is hidden or rebuilding.
    pub(crate) fn tick_dock_bounce(
        &mut self,
        runtime: &mut SurfaceRuntime,
        now: std::time::Instant,
    ) {
        self.dock_stage.expire_launch_pending(now);
        let Some((index, bounce)) = self.dock_bounce else {
            return;
        };
        let windows = self.shell.snapshot().windows.len();
        let lift = bounce.lift(now).filter(|_| !bounce.arrived(windows));
        if lift.is_none() {
            // The first window (or the period's end) settles the icon back to rest.
            self.dock_bounce = None;
        }
        let lifted = lift.map_or(0.0_f32, |lift| lift as f32);
        self.lift_dock_icon(runtime, index, lifted);
    }

    /// Moves one dock icon `lifted` px above its slot rest position (0 settles it back).
    fn lift_dock_icon(&self, runtime: &mut SurfaceRuntime, index: usize, lifted: f32) {
        let hidden = self
            .dock_stage
            .autohide
            .as_ref()
            .is_some_and(AutoHide::is_hidden);
        let (Some((frame, ..)), Some(surface), false) =
            (self.dock_last.as_ref(), self.dock_surface, hidden)
        else {
            return;
        };
        let (Some(slot), Some(icon)) = (frame.slots.get(index), frame.icons.get(index)) else {
            return;
        };
        let (x, y) = (icon.x - slot.x, icon.y - slot.y);
        let id = dock_icon_node_id(index);
        let result =
            runtime.with_document(surface, |document| document.position(&id, x, y - lifted));
        if let Err(error) = result {
            flamewm_api::diag_eprintln!("flamewm-shell: dock launch bounce failed: {error:?}");
        }
    }

    /// Re-reads the Trash folder. A changed state drops the cached dock so the next sync rebuilds the icon.
    pub(crate) fn refresh_dock_trash(&mut self) {
        let full = flamewm_shell_core::dock::trash_has_items(&dock::trash_data_home());
        if full != self.dock_trash_full {
            self.dock_trash_full = full;
            self.dock_last = None;
        }
    }

    /// Hides the right-click menu. The surface stays alive for the next open.
    pub(crate) fn close_dock_menu(&mut self, runtime: &mut SurfaceRuntime) {
        let was_open = self.dock_menu_slot.take().is_some();
        if let Some(menu) = self.dock_menu {
            let _ = runtime.ungrab_pointer(menu);
            let _ = runtime.hide(menu);
        }
        self.dock_menu_items.clear();
        if was_open {
            // The dock's pinned-open hold must be stepped out by a real sync even when the
            // idle early-out would otherwise skip it (notably a fullscreen window on the dock
            // output while auto-hide is off).
            self.dock_settings_key = None;
        }
    }

    /// Shows the menu beside dock slot `index` on the dock's edge.
    pub(crate) fn open_dock_menu(&mut self, runtime: &mut SurfaceRuntime, index: usize) {
        // E173: same refuse/fresh-read ordering as sibling popup opens (E172).
        // `dock_last` is only refreshed by `sync_dock`; a RandR move/resize or
        // panel-inset change that has not been synced yet would otherwise place
        // the menu from the stale cached rect.
        self.note_popup_generation("dock-menu");
        if self.refuse_popup_on_inconsistent_geometry().is_some() {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: dock menu open refused: inconsistent geometry"
            );
            return;
        }
        // E174: the fresh `place` below reads output rect/scale and panel
        // geometry from the current snapshot, but `frame` and the taskbar
        // inset gate come from cached fields. A settings change (edge, icon
        // size, taskbar enabled) that has not been synced yet would make
        // those cached inputs stale while the recomputation still matches
        // the cached rect. `dock_settings_key` is the key `sync_dock`
        // stamps when it rebuilds the frame from current settings, so
        // refuse until a sync has done so.
        //
        // E175: sync once here instead of refusing outright. The only caller
        // is the right-click release, which first calls `close_dock_menu`;
        // closing an open menu nulls the key, so the gate below would refuse
        // every slot-switch (and any open racing the first settings apply,
        // where `settings_cache.is_some()` flips) even though an ordinary
        // sync would re-stamp the current key. `sync_dock` early-outs are
        // still safe: disabled dock, no panel, or no output leaves the key
        // unstamped and the gate refuses.
        if self.dock_settings_key != Some((self.settings_revision, self.settings_cache.is_some())) {
            self.sync_dock(
                runtime,
                flamewm_shell::runtime::ChangedDomains::default(),
                false,
            );
        }
        if self.dock_settings_key != Some((self.settings_revision, self.settings_cache.is_some())) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: dock menu open refused: dock settings are stale"
            );
            return;
        }
        let Some((frame, rect, ..)) = self.dock_last.as_ref() else {
            flamewm_api::diag_eprintln!("flamewm-shell: dock menu open refused: dock not synced");
            return;
        };
        // The menu is clamped to the output it opens on; an edge slot must not push it off screen.
        let mut output_bounds = None;
        {
            let snapshot = self.shell.snapshot();
            let fresh = snapshot.panels.panels.first().and_then(|panel| {
                let output = snapshot
                    .displays
                    .outputs
                    .iter()
                    .find(|o| o.id == panel.output)?;
                let geometry = output.geometry;
                output_bounds = Some(geometry);
                let output_rect = (geometry.x, geometry.y, geometry.width, geometry.height);
                let scale = flamewm_shell::runtime::panel_ui_scale(output.shell_scale_percent);
                let taskbar_shown = self.settings_cache.as_ref().is_none_or(taskbar_enabled);
                let inset = if taskbar_shown && dock_edge(panel.edge) == frame.edge {
                    if frame.edge.is_vertical() {
                        panel.geometry.width
                    } else {
                        panel.geometry.height
                    }
                } else {
                    0
                };
                Some(dock::place(frame, output_rect, scale, inset))
            });
            if fresh != Some(*rect) {
                return;
            }
        }
        let Some(entry) = self.dock_entries.get(index) else {
            return;
        };
        if entry.app_id == TRASH_SLOT_ID || entry.app_id == OVERFLOW_SLOT_ID {
            // Trash and the `+N` cell have no pin or run state to act on.
            return;
        }
        let Some(slot) = frame.slots.get(index).copied() else {
            return;
        };
        let mut items = flamewm_shell_core::dock::menu_items(entry.pinned, entry.running);
        if !dock::keep_offered(&entry.app_id, self.stored_dock_pins().len()) {
            items.retain(|item| *item != flamewm_shell_core::dock::DockMenuAction::KeepInDock);
        }
        let scale = rect.2 as f32 / frame.width.max(1.0);
        let (w, h) = (180.0 * scale, (items.len() as f32 * 28.0 + 10.0) * scale);
        let (w, h) = (w.round() as i32, h.round() as i32);
        let bar = frame.bar;
        let (x, y) = match frame.edge {
            Edge::Bottom => (
                rect.0 + (slot.x * scale) as i32,
                rect.1 + ((bar.y * scale) as i32) - h - 4,
            ),
            Edge::Top => (
                rect.0 + (slot.x * scale) as i32,
                rect.1 + (((bar.y + bar.h) * scale) as i32) + 4,
            ),
            Edge::Left => (
                rect.0 + (((bar.x + bar.w) * scale) as i32) + 4,
                rect.1 + (slot.y * scale) as i32,
            ),
            Edge::Right => (
                rect.0 + ((bar.x * scale) as i32) - w - 4,
                rect.1 + (slot.y * scale) as i32,
            ),
        };
        let wanted = flamewm_api::Rect::new(x, y, w.max(1), h.max(1));
        let placed = output_bounds.map_or(wanted, |bounds| wanted.clamp_inside(bounds));
        let geometry = (
            placed.x,
            placed.y,
            placed.width as u32,
            placed.height as u32,
        );
        let menu = match self.dock_menu {
            Some(menu) => {
                let _ = runtime.move_resize(menu, geometry.0, geometry.1, geometry.2, geometry.3);
                menu
            }
            None => match flamewm_shell::runtime::create_dock_menu_surface(runtime, geometry) {
                Ok(menu) => {
                    self.dock_menu = Some(menu);
                    menu
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!("flamewm-shell: dock menu create failed: {error}");
                    return;
                }
            },
        };
        let labels: Vec<&str> = items.iter().map(|item| dock::menu_label(*item)).collect();
        let settings = self.settings_cache.as_ref();
        if let Some(settings) = settings {
            let percents = crate::entry::settings_projection::surface_backdrop_percents(settings);
            if let Err(error) = runtime.set_popup_backdrop(menu, Some(percents)) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: dock menu backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        let _ = runtime.with_document(menu, |document| {
            if let Some(settings) = settings {
                crate::entry::settings_projection::apply_surface_glass(
                    document,
                    settings,
                    "dock-menu",
                )?;
            }
            for n in 1..=4usize {
                let item = format!("dock-menu-{n}");
                match labels.get(n - 1) {
                    Some(label) => {
                        document.visible(&item, true)?;
                        document.text_ref(&format!("{item}-label"), label)?;
                    }
                    None => document.visible(&item, false)?,
                }
            }
            Ok::<(), String>(())
        });
        let _ = runtime.show(menu);
        let _ = runtime.redraw(menu);
        // Grab so a press outside the menu arrives as `surface.outside.release`.
        if let Err(error) = runtime.grab_pointer(menu) {
            flamewm_api::diag_eprintln!("flamewm-shell: dock menu pointer grab refused: {error:?}");
        }
        self.dock_menu_slot = Some(index);
        if let Some(dock_surface) = self.dock_surface {
            self.set_dock_hover_scale(runtime, None);
            self.dock_hover = None;
            let _ = runtime.redraw(dock_surface);
            self.sync_dock_label(runtime);
        }
        self.dock_menu_items = items;
    }

    /// Runs the picked menu item for the slot the menu was opened on.
    pub(crate) fn route_dock_menu_event(
        &mut self,
        runtime: &mut SurfaceRuntime,
        event: &SurfaceEvent,
    ) -> Result<(), UiBackendError> {
        // Escape or a press outside the menu dismisses it without an action.
        if is_escape_key(&event.action.action, event.action.text.as_deref())
            || (event.action.phase == ActionPhase::Release
                && !event.action.inside
                && event.action.action == "surface.outside.release")
        {
            self.close_dock_menu(runtime);
            return Ok(());
        }
        if event.action.phase != ActionPhase::Release
            || !event.action.inside
            || event.action.button != 1
        {
            return Ok(());
        }
        let pick = event
            .action
            .action
            .strip_prefix("dock.menu.")
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| self.dock_menu_items.get(n.wrapping_sub(1)).copied());
        let slot = self.dock_menu_slot;
        self.close_dock_menu(runtime);
        let (Some(action), Some(slot)) = (pick, slot) else {
            return Ok(());
        };
        let Some(entry) = self.dock_entries.get(slot).cloned() else {
            return Ok(());
        };
        match action {
            flamewm_shell_core::dock::DockMenuAction::KeepInDock => {
                // `stored_dock_pins` already holds the hidden pins, so the visible cap in `pin_app`
                // is the whole rule; adding `dock_hidden_pins` on top counted them twice.
                let mut ids = self.stored_dock_pins();
                if dock::can_keep_in_dock(&entry.app_id)
                    && flamewm_shell_core::dock::pin_app(&mut ids, &entry.app_id)
                {
                    self.persist_dock_pins(ids);
                }
            }
            flamewm_shell_core::dock::DockMenuAction::RemoveFromDock => {
                let mut ids = self.stored_dock_pins();
                flamewm_shell_core::dock::unpin_app(&mut ids, &entry.app_id);
                self.persist_dock_pins(ids);
            }
            flamewm_shell_core::dock::DockMenuAction::Open => {
                self.submit(ControlRequest::LaunchApplication {
                    app: flamewm_api::DesktopAppId::new(entry.app_id.as_str()),
                    options: flamewm_api::applications::ApplicationLaunchOptions::default(),
                });
            }
            flamewm_shell_core::dock::DockMenuAction::CloseWindows => {
                let snapshot = self.shell.snapshot();
                let known: Vec<&str> = std::iter::once(entry.app_id.as_str())
                    .chain(snapshot.windows.iter().map(|w| w.app_id.as_str()))
                    .collect();
                let windows: Vec<flamewm_api::WindowRef> = snapshot
                    .windows
                    .iter()
                    .filter(|w| {
                        !w.skip_taskbar
                            && flamewm_api::app_identity::same_identity_among(
                                &entry.app_id,
                                w.app_id.as_str(),
                                &known,
                            )
                    })
                    .map(|w| w.reference)
                    .collect();
                for window in windows {
                    self.submit(ControlRequest::CloseWindow(window));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod slot_label_tests {
    use super::{dock_slot_label, set_slot_labels, TRASH_SLOT_ID};

    #[test]
    fn trash_is_named_trash_regardless_of_app_entry() {
        assert_eq!(dock_slot_label(Some("Files"), TRASH_SLOT_ID, true), "Trash");
        assert_eq!(dock_slot_label(None, TRASH_SLOT_ID, true), "Trash");
    }

    #[test]
    fn app_name_wins_and_is_trimmed() {
        assert_eq!(dock_slot_label(Some("  Mail "), "mail", false), "Mail");
    }

    #[test]
    fn missing_app_falls_back_to_humanised_desktop_id() {
        assert_eq!(
            dock_slot_label(None, "org.example.terminal", false),
            "Terminal"
        );
        assert_eq!(dock_slot_label(Some(""), "web", false), "Web");
    }

    #[test]
    fn empty_name_and_id_fall_back_to_application() {
        assert_eq!(dock_slot_label(Some("  "), "", false), "Application");
        assert_eq!(dock_slot_label(None, "org.example.", false), "Application");
    }

    #[test]
    fn duplicate_names_are_kept_verbatim_per_slot() {
        let labels = vec![
            dock_slot_label(Some("Notes"), "a.notes", false),
            dock_slot_label(Some("Notes"), "b.notes", false),
        ];
        assert_eq!(labels, ["Notes", "Notes"]);
    }

    #[test]
    fn slot_labels_land_on_dock_slot_ids_in_order() {
        let labels = vec!["Terminal".to_owned(), "Trash".to_owned()];
        let mut writes = Vec::new();
        set_slot_labels(&labels, |id, label| {
            writes.push((id.to_owned(), label.to_owned()));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            writes,
            [
                ("dock-slot-1".to_owned(), "Terminal".to_owned()),
                ("dock-slot-2".to_owned(), "Trash".to_owned()),
            ]
        );
    }
}

#[cfg(test)]
mod autohide_idle_tests {
    use flamewm_shell_core::autohide::{AutoHide, PointerSurface};
    use std::time::{Duration, Instant};

    #[test]
    fn leaving_a_slot_inside_the_bar_keeps_the_dock_held() {
        let bar = super::dock::Rect {
            x: 10.0,
            y: 5.0,
            w: 100.0,
            h: 40.0,
        };
        assert!(super::pointer_in_dock_bar(false, 60.0, 20.0, bar));
        assert!(super::pointer_in_dock_bar(true, 5.0, 20.0, bar));
        assert!(!super::pointer_in_dock_bar(false, 110.0, 20.0, bar));
        assert!(!super::pointer_in_dock_bar(false, 60.0, 45.0, bar));
    }

    #[test]
    fn fast_slot_crossings_never_render_a_label() {
        let start = Instant::now();
        let mut delay = super::DockLabelDelay::default();
        delay.change_slot(Some(0), start);
        assert!(!delay.poll(start + Duration::from_millis(100)));
        delay.change_slot(Some(1), start + Duration::from_millis(100));
        assert!(!delay.poll(start + super::LABEL_HOVER_DELAY));
        assert!(delay.poll(start + Duration::from_millis(100) + super::LABEL_HOVER_DELAY));
        assert!(!delay.poll(start + Duration::from_secs(2)));
        delay.change_slot(Some(2), start + Duration::from_secs(2));
        delay.change_slot(None, start + Duration::from_secs(2));
        assert!(!delay.poll(start + Duration::from_secs(3)));
    }

    /// A repeated hold state must leave the model equal, so `dock_pointer` does not mark the
    /// auto-hide dock dirty and the sync stays idle on every motion inside the bar.
    #[test]
    fn repeated_pointer_hold_leaves_the_model_unchanged() {
        let t0 = Instant::now();
        let mut model = AutoHide::new(true, t0);
        model.set_pointer(PointerSurface::Dock, true, t0);
        let before = model;
        model.set_pointer(PointerSurface::Dock, true, t0 + Duration::from_millis(5));
        assert!(
            model == before,
            "a repeated inside hold must not change the model"
        );
    }

    /// A real hold transition (enter, then leave) changes the model, so the dock rebuilds and
    /// applies the new hide deadline.
    #[test]
    fn hold_transitions_change_the_model() {
        let t0 = Instant::now();
        let mut model = AutoHide::new(true, t0);
        let entered = model;
        model.set_pointer(PointerSurface::Reveal, true, t0);
        assert!(
            model != entered,
            "entering the reveal strip must change the model"
        );
        let held = model;
        model.set_pointer(PointerSurface::Reveal, false, t0 + Duration::from_millis(5));
        assert!(
            model != held,
            "leaving the reveal strip must change the model"
        );
    }

    #[test]
    fn repeated_hold_on_same_surface_is_not_a_change() {
        let t0 = Instant::now();
        let mut model = AutoHide::new(true, t0);
        model.set_pointer(PointerSurface::Dock, true, t0);
        let before = Some(model);
        model.set_pointer(PointerSurface::Dock, true, t0 + Duration::from_millis(5));
        assert!(!super::pointer_state_changed(
            Some((PointerSurface::Dock, true)),
            PointerSurface::Dock,
            true,
            before,
            Some(model),
        ));
    }

    #[test]
    fn first_hover_with_no_previous_state_is_a_change() {
        let t0 = Instant::now();
        let model = AutoHide::new(true, t0);
        assert!(super::pointer_state_changed(
            None,
            PointerSurface::Dock,
            true,
            Some(model),
            Some(model),
        ));
    }

    #[test]
    fn enter_and_leave_edges_are_changes_even_without_a_model() {
        // Auto-hide off: no model, so only the surface and inside state can show the edge.
        assert!(super::pointer_state_changed(
            Some((PointerSurface::Dock, false)),
            PointerSurface::Dock,
            true,
            None,
            None,
        ));
        assert!(super::pointer_state_changed(
            Some((PointerSurface::Dock, true)),
            PointerSurface::Dock,
            false,
            None,
            None,
        ));
    }

    #[test]
    fn switching_surface_while_inside_is_a_change() {
        assert!(super::pointer_state_changed(
            Some((PointerSurface::Dock, true)),
            PointerSurface::Reveal,
            true,
            None,
            None,
        ));
    }

    #[test]
    fn model_move_with_same_pointer_state_is_a_change() {
        let t0 = Instant::now();
        let before = AutoHide::new(true, t0);
        let mut after = before;
        after.set_pinned_open(true, t0);
        assert!(super::pointer_state_changed(
            Some((PointerSurface::Dock, true)),
            PointerSurface::Dock,
            true,
            Some(before),
            Some(after),
        ));
    }
}

#[cfg(test)]
mod catalog_snapshot_tests {
    use super::catalog_snapshot_stale;
    use std::sync::Arc;

    #[test]
    fn same_catalog_snapshot_is_not_stale() {
        let snapshot = Arc::new(7_u32);
        assert!(!catalog_snapshot_stale(
            Some(&snapshot),
            Some(&snapshot.clone())
        ));
    }

    #[test]
    fn refreshed_catalog_snapshot_is_stale_even_when_equal_in_content() {
        let built = Arc::new(7_u32);
        let refreshed = Arc::new(7_u32);
        assert!(catalog_snapshot_stale(Some(&built), Some(&refreshed)));
    }

    #[test]
    fn catalog_becoming_ready_or_unready_is_stale() {
        let snapshot = Arc::new(7_u32);
        assert!(catalog_snapshot_stale(None, Some(&snapshot)));
        assert!(catalog_snapshot_stale(Some(&snapshot), None));
        assert!(!catalog_snapshot_stale::<u32>(None, None));
    }
}

#[cfg(test)]
mod backdrop_motion_tests {
    use super::{backdrop_key_rect, backdrop_settles, dock_offset_moving};
    use flamewm_shell::effect_deps::{BackdropCache, BackdropKey};

    const PLACED: (i32, i32, u32, u32) = (100, 900, 400, 64);
    const MOVED: (i32, i32, u32, u32) = (100, 960, 400, 64);

    fn key(rect: (i32, i32, u32, u32), opacity: u8, blur: u8) -> BackdropKey {
        BackdropKey {
            rect,
            opacity,
            blur,
            generation: 0,
            live: false,
        }
    }

    #[test]
    fn offset_is_moving_only_strictly_between_shown_and_hidden() {
        assert!(!dock_offset_moving(0.0));
        assert!(!dock_offset_moving(1.0));
        assert!(dock_offset_moving(0.001));
        assert!(dock_offset_moving(0.5));
        assert!(dock_offset_moving(0.999));
    }

    #[test]
    fn default_keys_every_tick_on_the_occupied_rect() {
        // Reuse off: a moving tick keys on the rect the dock occupies, never the resting rect.
        assert_eq!(backdrop_key_rect(false, true, PLACED, MOVED), MOVED);
        assert_eq!(backdrop_key_rect(false, false, PLACED, MOVED), MOVED);
        assert_eq!(backdrop_key_rect(false, false, PLACED, PLACED), PLACED);
    }

    #[test]
    fn reuse_keys_moving_frames_on_resting_rect_and_still_frames_on_moved_rect() {
        assert_eq!(backdrop_key_rect(true, true, PLACED, MOVED), PLACED);
        assert_eq!(backdrop_key_rect(true, false, PLACED, MOVED), MOVED);
        // Fully shown: moved equals placed, so the key is the same either way.
        assert_eq!(backdrop_key_rect(true, false, PLACED, PLACED), PLACED);
    }

    #[test]
    fn default_slide_ticks_recapture_each_tick_then_settle_once() {
        let mut cache = BackdropCache::default();
        let mut was_moving = false;
        let mut recomposes = 0;
        // Shown, three slide ticks at distinct offsets, then settled at the shown rect.
        let frames = [
            (false, PLACED),
            (true, (100, 920, 400, 64)),
            (true, (100, 940, 400, 64)),
            (true, (100, 960, 400, 64)),
            (false, PLACED),
        ];
        for (moving, moved) in frames {
            if backdrop_settles(was_moving, moving) {
                cache.clear();
            }
            was_moving = moving;
            let k = key(backdrop_key_rect(false, moving, PLACED, moved), 80, 50);
            if cache.needs_recompose(k) {
                recomposes += 1;
                cache.mark(k);
            }
        }
        // Every tick samples the rect it occupies: one per frame, the settle lands on PLACED.
        assert_eq!(recomposes, 5);
    }

    #[test]
    fn reuse_slide_ticks_share_one_composition_then_settle_recomposes_once() {
        let mut cache = BackdropCache::default();
        let mut was_moving = false;
        let mut recomposes = 0;
        // Shown, three slide ticks, then settled at the shown rect.
        let frames = [
            (false, PLACED),
            (true, PLACED),
            (true, PLACED),
            (true, PLACED),
            (false, PLACED),
        ];
        for (moving, moved) in frames {
            if backdrop_settles(was_moving, moving) {
                cache.clear();
            }
            was_moving = moving;
            let k = key(backdrop_key_rect(true, moving, PLACED, moved), 80, 50);
            if cache.needs_recompose(k) {
                recomposes += 1;
                cache.mark(k);
            }
        }
        // One compose at the first frame, none while sliding, one exact recompose on settle.
        assert_eq!(recomposes, 2);
    }

    #[test]
    fn settle_clears_only_on_the_transition_frame() {
        assert!(backdrop_settles(true, false));
        assert!(!backdrop_settles(false, false));
        assert!(!backdrop_settles(false, true));
        assert!(!backdrop_settles(true, true));
    }

    #[test]
    fn resize_during_or_after_motion_forces_recompose() {
        let mut cache = BackdropCache::default();
        cache.mark(key(PLACED, 80, 50));
        let resized = (PLACED.0, PLACED.1, 480, PLACED.3);
        // Reuse on: the resized resting rect is the key during motion, so it still recomposes.
        assert!(cache.needs_recompose(key(
            backdrop_key_rect(true, true, resized, resized),
            80,
            50
        )));
    }

    #[test]
    fn opacity_or_blur_change_during_motion_forces_recompose() {
        let mut cache = BackdropCache::default();
        cache.mark(key(backdrop_key_rect(true, true, PLACED, MOVED), 80, 50));
        let during = backdrop_key_rect(true, true, PLACED, MOVED);
        assert!(!cache.needs_recompose(key(during, 80, 50)));
        assert!(cache.needs_recompose(key(during, 60, 50)));
        assert!(cache.needs_recompose(key(during, 80, 70)));
    }
}

#[cfg(test)]
mod dock_icon_node_id_tests {
    use super::{catalog_idle_stale, dock_icon_node_id};

    #[test]
    fn icon_ids_match_the_slot_format_for_table_and_overflow() {
        assert_eq!(dock_icon_node_id(0), "dock-slot-1-icon");
        assert_eq!(dock_icon_node_id(31), "dock-slot-32-icon");
        assert_eq!(dock_icon_node_id(32), "dock-slot-33-icon");
    }

    #[test]
    fn unchanged_catalog_revision_skips_the_fetch() {
        // Same revision as the snapshot the dock was built from: no refetch, not stale.
        assert_eq!(
            catalog_idle_stale(true, Some(4), true, Some(4)),
            Some(false)
        );
        // Revision moved: the caller must fetch and compare.
        assert_eq!(catalog_idle_stale(true, Some(4), true, Some(5)), None);
        // Never built from a catalog yet: must fetch.
        assert_eq!(catalog_idle_stale(false, None, true, Some(0)), None);
        // Catalog became unready while the dock still holds a snapshot: stale, no fetch needed.
        assert_eq!(catalog_idle_stale(true, Some(4), false, None), Some(true));
        assert_eq!(catalog_idle_stale(false, None, false, None), Some(false));
    }
}

#[cfg(test)]
mod dock_layout_key_tests {
    use super::{autohide_key, DockLayoutKey};
    use flamewm_shell_core::autohide::AutoHide;
    use std::time::{Duration, Instant};

    fn key() -> DockLayoutKey {
        DockLayoutKey {
            settings: (7, true),
            catalog: Some(3),
            output: (0, 0, 1920, 1080, 100),
            autohide: (0, false),
            status: 0,
        }
    }

    #[test]
    fn identical_inputs_share_one_key() {
        let first = key();
        let second = key();
        assert_eq!(first, second);
    }

    #[test]
    fn every_input_changes_the_key() {
        let base = key();
        assert_ne!(
            base,
            DockLayoutKey {
                settings: (8, true),
                ..base
            }
        );
        assert_ne!(
            base,
            DockLayoutKey {
                catalog: Some(4),
                ..base
            }
        );
        assert_ne!(
            base,
            DockLayoutKey {
                catalog: None,
                ..base
            }
        );
        assert_ne!(
            base,
            DockLayoutKey {
                output: (0, 0, 1920, 1080, 125),
                ..base
            }
        );
        assert_ne!(
            base,
            DockLayoutKey {
                output: (0, 0, 2560, 1080, 100),
                ..base
            }
        );
        assert_ne!(
            base,
            DockLayoutKey {
                autohide: (1, false),
                ..base
            }
        );
        assert_ne!(
            base,
            DockLayoutKey {
                status: 30.0_f32.to_bits(),
                ..base
            }
        );
    }

    #[test]
    fn autohide_state_changes_once_the_slide_moves() {
        let t0 = Instant::now();
        let shown = AutoHide::new(true, t0);
        let mut hidden = shown;
        hidden.step(t0 + Duration::from_secs(3600));
        assert!(hidden.is_hidden());
        assert_eq!(autohide_key(Some(shown)), (0.0_f32.to_bits(), false));
        assert_ne!(autohide_key(Some(shown)), autohide_key(Some(hidden)));
    }
}
