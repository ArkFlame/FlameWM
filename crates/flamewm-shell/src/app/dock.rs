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

mod drag;
mod hover;
mod menu;
mod placement;
mod preview;
mod sync;

#[cfg(test)]
mod autohide_idle_tests;
#[cfg(test)]
mod backdrop_motion_tests;
#[cfg(test)]
mod catalog_snapshot_tests;
#[cfg(test)]
mod dock_icon_node_id_tests;
#[cfg(test)]
mod dock_layout_key_tests;
#[cfg(test)]
mod slot_label_tests;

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

