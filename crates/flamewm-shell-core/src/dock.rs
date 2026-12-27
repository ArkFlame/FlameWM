//! Dock model: pinned-app list mutation, pinned/running merge order, and
//! gradient-edge geometry for the taskbar surface. Pure logic; no X11 or CSS
//! output lives here.

use flamewm_api::window::{WindowSnapshot, WindowState};

/// Screen edge a dock or gradient surface sits on or fades from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

impl Edge {
    #[must_use]
    pub fn is_vertical(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }

    /// CSS `linear-gradient` direction that starts opaque at this screen edge
    /// and ends transparent toward the screen interior.
    #[must_use]
    pub fn gradient_direction(self) -> &'static str {
        match self {
            Edge::Top => "to bottom",
            Edge::Bottom => "to top",
            Edge::Left => "to right",
            Edge::Right => "to left",
        }
    }
}

/// Most pins the dock menu adds. The dock has 24 slots (`flamewm_shell::dock::MAX_SLOTS`) and keeps
/// one for Trash, so this is the most pins that can all be visible at once. Stored pins past it
/// still load (see `DOCK_PINNED_MAX`) and show behind the `+N` cell.
pub const MAX_VISIBLE_PINS: usize = 23;

/// Adds `app_id` at the end unless already pinned (dedupe). Returns `false`
/// when nothing changed (duplicate, empty id, or the visible pin limit is reached).
pub fn pin_app(pinned: &mut Vec<String>, app_id: &str) -> bool {
    if app_id.is_empty() || pinned.iter().any(|id| id == app_id) || pinned.len() >= MAX_VISIBLE_PINS
    {
        return false;
    }
    pinned.push(app_id.to_owned());
    true
}

/// Removes `app_id` if present. Returns whether it was removed.
pub fn unpin_app(pinned: &mut Vec<String>, app_id: &str) -> bool {
    let before = pinned.len();
    pinned.retain(|id| id != app_id);
    pinned.len() != before
}

/// Moves the entry at `from` so it lands at index `to` (clamped to the end).
/// Returns `false` for an out-of-range source.
pub fn move_pinned(pinned: &mut Vec<String>, from: usize, to: usize) -> bool {
    if from >= pinned.len() {
        return false;
    }
    let item = pinned.remove(from);
    let to = to.min(pinned.len());
    pinned.insert(to, item);
    true
}

/// One dock slot. `running` drives the activity dot; `pinned` decides which
/// side of the separator it sits on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockEntry {
    pub app_id: String,
    pub pinned: bool,
    pub running: bool,
}

/// Merged dock layout: pinned apps in stored order, then (when enabled)
/// running-but-unpinned apps in first-seen order. `separator_after` is the
/// index after which a separator is drawn, present only when both groups are
/// non-empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockLayout {
    pub entries: Vec<DockEntry>,
    pub separator_after: Option<usize>,
    /// Separator before the Trash slot, after the last app. Set by the shell
    /// layout; independent of the group boundary so both can be drawn.
    pub trash_separator_after: Option<usize>,
    /// Entries cut to fit the slot capacity. When non-zero, `entries` ends with an
    /// [`OVERFLOW_SLOT_ID`] cell that shows this count as `+N`.
    pub overflow: usize,
    /// Stored pins cut by the slot capacity. They are not shown, but menu and drag edits must
    /// write them back so a visible-only list never erases them.
    pub hidden_pins: Vec<String>,
}

/// Builds the dock layout. Running apps that are also pinned are shown once,
/// in their pinned position. Duplicate running ids are ignored. Unpinned
/// running apps are omitted entirely when `show_running` is false.
#[must_use]
pub fn merge_dock(pinned: &[String], running: &[String], show_running: bool) -> DockLayout {
    let known: Vec<&str> = pinned.iter().chain(running).map(String::as_str).collect();
    let matches = |existing: &[DockEntry], id: &str| {
        existing
            .iter()
            .any(|entry| flamewm_api::app_identity::same_identity_among(id, &entry.app_id, &known))
    };
    let mut entries: Vec<DockEntry> = Vec::with_capacity(pinned.len() + running.len());
    for id in pinned {
        if id.is_empty() || matches(&entries, id) {
            continue;
        }
        entries.push(DockEntry {
            app_id: id.clone(),
            pinned: true,
            running: running.iter().any(|running_id| {
                flamewm_api::app_identity::same_identity_among(id, running_id, &known)
            }),
        });
    }
    let pinned_count = entries.len();
    if show_running {
        for id in running {
            if id.is_empty() || matches(&entries, id) {
                continue;
            }
            entries.push(DockEntry {
                app_id: id.clone(),
                pinned: false,
                running: true,
            });
        }
    }
    let separator_after =
        (pinned_count > 0 && entries.len() > pinned_count).then(|| pinned_count - 1);
    DockLayout {
        entries,
        separator_after,
        trash_separator_after: None,
        overflow: 0,
        hidden_pins: Vec::new(),
    }
}

/// Slot index under a pointer position along the dock strip. `along` is the
/// pointer offset from the strip start in device px, `slot_extent` one slot
/// (icon plus gap). Clamped to `0..count`; `count == 0` yields 0.
#[must_use]
pub fn slot_at(along: f32, slot_extent: f32, count: usize) -> usize {
    if count == 0 || slot_extent <= 0.0 || along.is_nan() || along < 0.0 {
        return 0;
    }
    ((along / slot_extent) as usize).min(count - 1)
}

/// Index of the slot whose un-magnified rect `(x, y, w, h)` contains the pointer. Hit-tests the
/// layout rects, so a hover grow of the icon never moves the hit region.
#[must_use]
pub fn hover_slot(x: f32, y: f32, slots: &[(f32, f32, f32, f32)]) -> Option<usize> {
    slots
        .iter()
        .position(|&(sx, sy, sw, sh)| x >= sx && x < sx + sw && y >= sy && y < sy + sh)
}

/// Whether a pinned icon released at `cross` px from the dock's inner edge
/// should be unpinned (dragged off the bar). The bar is removed when the
/// pointer leaves it by more than `threshold` px on the cross axis.
#[must_use]
pub fn drag_off_removes(cross: f32, bar_extent: f32, threshold: f32) -> bool {
    cross < -threshold || cross > bar_extent + threshold
}

/// Right-click menu entries for one dock slot, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockMenuAction {
    KeepInDock,
    RemoveFromDock,
    Open,
    CloseWindows,
}

/// Menu entries for a slot. Pinned slots offer Remove, unpinned offer Keep.
/// Open always shows; Close windows only when the app has a running window.
#[must_use]
pub fn menu_items(pinned: bool, running: bool) -> Vec<DockMenuAction> {
    let mut items = Vec::with_capacity(3);
    items.push(if pinned {
        DockMenuAction::RemoveFromDock
    } else {
        DockMenuAction::KeepInDock
    });
    items.push(DockMenuAction::Open);
    if running {
        items.push(DockMenuAction::CloseWindows);
    }
    items
}

/// Inline CSS `background-image` for a taskbar surface using the gradient
/// style. `surface` must be a `var(--token)` reference, never a raw colour, so
/// the fill keeps following the surface colour token. The gradient is opaque at
/// `edge` and fades to transparent toward the interior.
#[must_use]
pub fn gradient_background(edge: Edge, surface: &str) -> String {
    format!(
        "linear-gradient({}, {surface} 0%, transparent 100%)",
        edge.gradient_direction()
    )
}

/// Straight RGBA8 ramp for a gradient taskbar: `steps` samples from `alpha` (opaque) at the
/// fade origin down to 0 at the far end. `from_start` puts the origin at index 0 (top or left).
#[must_use]
pub fn gradient_ramp(rgb: [u8; 3], alpha: u8, steps: usize, from_start: bool) -> Vec<u8> {
    let steps = steps.max(2);
    let mut pixels = Vec::with_capacity(steps * 4);
    for index in 0..steps {
        let along = if from_start { index } else { steps - 1 - index };
        let t = along as f32 / (steps - 1) as f32;
        let a = (f32::from(alpha) * (1.0 - t)).round() as u8;
        pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
    }
    pixels
}

/// Live drag preview of a pinned slot: the origin follows the pointer on the strip axis only.
/// `base` is the slot's rest origin, `start` the press point, `pos` the current pointer.
#[must_use]
pub fn drag_preview_origin(
    base: (f32, f32),
    start: (f32, f32),
    pos: (f32, f32),
    vertical: bool,
) -> (f32, f32) {
    let (dx, dy) = (pos.0 - start.0, pos.1 - start.1);
    if vertical {
        (base.0, base.1 + dy)
    } else {
        (base.0 + dx, base.1)
    }
}

/// Factor of the subtle hover scale on a dock icon (`dock.hoverScale`).
pub const HOVER_SCALE: f32 = 1.15;

/// Icon rect `(x, y, w, h)` grown by `factor`, anchored on the bar side so the icon rises away
/// from the screen edge and keeps its centre on the cross axis.
#[must_use]
pub fn hover_scaled_rect(
    rect: (f32, f32, f32, f32),
    factor: f32,
    edge: Edge,
) -> (f32, f32, f32, f32) {
    let (x, y, w, h) = rect;
    let (nw, nh) = (w * factor, h * factor);
    let (dx, dy) = (nw - w, nh - h);
    match edge {
        Edge::Bottom => (x - dx / 2.0, y - dy, nw, nh),
        Edge::Top => (x - dx / 2.0, y, nw, nh),
        Edge::Left => (x, y - dy / 2.0, nw, nh),
        Edge::Right => (x - dx, y - dy / 2.0, nw, nh),
    }
}

/// True when the window rect `(x, y, width, height)` overlaps the dock rect `(x, y, w, h)`.
/// Touching edges do not count as overlap.
#[must_use]
pub fn rect_overlaps(window: (i32, i32, i32, i32), dock: (i32, i32, u32, u32)) -> bool {
    let (wx, wy, ww, wh) = window;
    let (dx, dy, dw, dh) = dock;
    wx < dx + dw as i32 && dx < wx + ww && wy < dy + dh as i32 && dy < wy + wh
}

/// Reserved slot id of the Trash slot. Never a desktop app id, so it is never pinned or launched as one.
pub const TRASH_SLOT_ID: &str = "flamewm:trash";

/// Reserved slot id of the `+N` overflow cell that stands in for entries past the slot capacity.
/// Like [`TRASH_SLOT_ID`], never a desktop app id.
pub const OVERFLOW_SLOT_ID: &str = "flamewm:overflow";

/// True when the freedesktop Trash `files/` folder under `data_home` holds at least one entry.
/// Read only when the dock is revealed or rebuilt, never on a timer.
#[must_use]
pub fn trash_has_items(data_home: &std::path::Path) -> bool {
    std::fs::read_dir(data_home.join("Trash/files"))
        .is_ok_and(|mut entries| entries.next().is_some())
}

/// Freedesktop icon for the Trash slot: `user-trash-full` when it has items, else `user-trash`.
#[must_use]
pub fn trash_icon_name(full: bool) -> &'static str {
    if full {
        "user-trash-full"
    } else {
        "user-trash"
    }
}

/// Every app id the identity check may consult: the queried id plus each window's id.
fn known_app_ids<'a>(app_id: &'a str, windows: &'a [WindowSnapshot]) -> Vec<&'a str> {
    std::iter::once(app_id)
        .chain(windows.iter().map(|window| window.app_id.as_str()))
        .collect()
}

/// Whether one window is listed in the taskbar and belongs to `app_id`.
fn window_listed_for_app(app_id: &str, known: &[&str], window: &WindowSnapshot) -> bool {
    !window.skip_taskbar
        && window.state != WindowState::Hidden
        && flamewm_api::app_identity::same_identity_among(app_id, window.app_id.as_str(), known)
}

/// Visible, taskbar-listed windows matching `app_id` with canonical app identity matching.
#[must_use]
pub fn windows_for_app<'a>(app_id: &str, windows: &'a [WindowSnapshot]) -> Vec<&'a WindowSnapshot> {
    let known = known_app_ids(app_id, windows);
    windows
        .iter()
        .filter(|window| window_listed_for_app(app_id, &known, window))
        .collect()
}

/// Same predicate as [`windows_for_app`] without collecting the matches: stops at the
/// first listed window. Use it where only presence matters (dock preview eligibility).
#[must_use]
pub fn has_windows_for_app(app_id: &str, windows: &[WindowSnapshot]) -> bool {
    let known = known_app_ids(app_id, windows);
    windows
        .iter()
        .any(|window| window_listed_for_app(app_id, &known, window))
}

/// Most dock preview cards a popup renders. Further windows stay listed by the app only.
pub const MAX_PREVIEW_CARDS: usize = 8;

/// Which underline-pill style a dock entry shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DockIndicator {
    #[default]
    None,
    Running,
    Focused,
    Minimized,
}

/// Aggregate window state powering one dock entry's indicator and preview popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DockEntryState {
    pub windows: usize,
    pub focused: bool,
    /// True when there is at least one window and every window is minimized.
    pub minimized: bool,
}

impl DockEntryState {
    /// True when at least one listed window belongs to the app.
    #[must_use]
    pub const fn running(self) -> bool {
        self.windows > 0
    }

    /// True when the app has two or more windows.
    #[must_use]
    pub const fn multiple(self) -> bool {
        self.windows >= 2
    }

    /// Visual pill style: focused wins over minimized, which wins over running.
    #[must_use]
    pub const fn indicator(self) -> DockIndicator {
        if self.windows == 0 {
            DockIndicator::None
        } else if self.focused {
            DockIndicator::Focused
        } else if self.minimized {
            DockIndicator::Minimized
        } else {
            DockIndicator::Running
        }
    }
}

/// Classifies one dock app from the current window snapshot.
#[must_use]
pub fn dock_entry_state(app_id: &str, windows: &[WindowSnapshot]) -> DockEntryState {
    // One pass over the listed windows: counts, focus and minimized are folded in place, so no
    // match list is collected. `minimized` stays false when nothing matches.
    let known = known_app_ids(app_id, windows);
    let mut state = DockEntryState::default();
    let mut all_minimized = true;
    for window in windows
        .iter()
        .filter(|window| window_listed_for_app(app_id, &known, window))
    {
        state.windows += 1;
        state.focused |= window.focused;
        all_minimized &= window.state == WindowState::Minimized;
    }
    state.minimized = state.windows > 0 && all_minimized;
    state
}

/// Delay before hovering a dock entry opens its window preview popup.
pub const PREVIEW_OPEN_DELAY: std::time::Duration = std::time::Duration::from_millis(450);
/// Grace period after the pointer leaves both the entry and the popup before it closes.
pub const PREVIEW_CLOSE_DELAY: std::time::Duration = std::time::Duration::from_millis(180);

/// Pure hover state machine for the dock window preview popup. It exposes one deadline at a
/// time, so no wake is armed while the pointer rests on an open entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DockPreviewHover {
    hovered_entry: Option<usize>,
    pending_entry: Option<usize>,
    open_entry: Option<usize>,
    pointer_over_popup: bool,
    open_deadline: Option<std::time::Instant>,
    close_deadline: Option<std::time::Instant>,
}

impl DockPreviewHover {
    /// Hovering `index` arms or keeps the open delay for that entry. Re-hovering the already-open
    /// entry cancels any pending switch or close.
    pub fn hover_entry(&mut self, index: usize, now: std::time::Instant) {
        self.close_deadline = None;
        self.pointer_over_popup = false;
        self.hovered_entry = Some(index);
        if self.open_entry == Some(index) {
            self.pending_entry = None;
            self.open_deadline = None;
            return;
        }
        if self.pending_entry != Some(index) || self.open_deadline.is_none() {
            self.pending_entry = Some(index);
            self.open_deadline = Some(now + PREVIEW_OPEN_DELAY);
        }
    }

    /// Pointer left every eligible dock entry. A pending open cancels immediately; an open popup
    /// gets a short grace so crossing into the popup does not flicker it closed.
    pub fn leave_entry(&mut self, now: std::time::Instant) {
        self.hovered_entry = None;
        self.pending_entry = None;
        self.open_deadline = None;
        if self.open_entry.is_some() && !self.pointer_over_popup && self.close_deadline.is_none() {
            self.close_deadline = Some(now + PREVIEW_CLOSE_DELAY);
        }
    }

    /// Pointer entered or left the popup surface. Entering cancels a pending close.
    pub fn hover_popup(&mut self, inside: bool, now: std::time::Instant) {
        self.pointer_over_popup = inside;
        if inside {
            self.close_deadline = None;
        } else if self.open_entry.is_some()
            && self.hovered_entry.is_none()
            && self.close_deadline.is_none()
        {
            self.close_deadline = Some(now + PREVIEW_CLOSE_DELAY);
        }
    }

    /// Advances due deadlines and returns the entry the popup should show, if any.
    #[must_use]
    pub fn poll(&mut self, now: std::time::Instant) -> Option<usize> {
        if self.open_deadline.is_some_and(|deadline| now >= deadline) {
            self.open_deadline = None;
            if let Some(index) = self.pending_entry.take() {
                self.open_entry = Some(index);
            }
        }
        if self.close_deadline.is_some_and(|deadline| now >= deadline) {
            self.close_deadline = None;
            if self.hovered_entry.is_none() && !self.pointer_over_popup {
                self.open_entry = None;
            }
        }
        self.open_entry
    }

    /// Entry the popup is open for, if any.
    #[must_use]
    pub const fn visible(&self) -> Option<usize> {
        self.open_entry
    }

    /// Next wake instant for an open or close transition; `None` while idle or resting open.
    #[must_use]
    pub fn deadline(&self) -> Option<std::time::Instant> {
        match (self.open_deadline, self.close_deadline) {
            (Some(open), Some(close)) => Some(open.min(close)),
            (open, close) => open.or(close),
        }
    }

    /// Escape or click-away: close at once and forget every pending transition.
    pub fn dismiss(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn pin_dedupes_and_rejects_empty() {
        let mut p = s(&["a"]);
        assert!(!pin_app(&mut p, "a"));
        assert!(!pin_app(&mut p, ""));
        assert!(pin_app(&mut p, "b"));
        assert_eq!(p, s(&["a", "b"]));
    }

    #[test]
    fn pin_respects_cap() {
        let mut p: Vec<String> = (0..MAX_VISIBLE_PINS).map(|i| format!("app{i}")).collect();
        assert!(!pin_app(&mut p, "extra"));
        assert_eq!(p.len(), MAX_VISIBLE_PINS);
    }

    #[test]
    fn unpin_removes_only_match() {
        let mut p = s(&["a", "b", "c"]);
        assert!(unpin_app(&mut p, "b"));
        assert!(!unpin_app(&mut p, "b"));
        assert_eq!(p, s(&["a", "c"]));
    }

    #[test]
    fn move_reorders_and_clamps() {
        let mut p = s(&["a", "b", "c"]);
        assert!(move_pinned(&mut p, 0, 2));
        assert_eq!(p, s(&["b", "c", "a"]));
        assert!(move_pinned(&mut p, 2, 99));
        assert_eq!(p, s(&["b", "c", "a"]));
        assert!(move_pinned(&mut p, 2, 0));
        assert_eq!(p, s(&["a", "b", "c"]));
        assert!(!move_pinned(&mut p, 3, 0));
    }

    #[test]
    fn merge_orders_pinned_then_running_with_separator() {
        let layout = merge_dock(&s(&["term", "web"]), &s(&["mail", "web"]), true);
        let ids: Vec<&str> = layout.entries.iter().map(|e| e.app_id.as_str()).collect();
        assert_eq!(ids, ["term", "web", "mail"]);
        assert!(layout.entries[1].running && layout.entries[1].pinned);
        assert!(!layout.entries[0].running);
        assert!(!layout.entries[2].pinned);
        assert_eq!(layout.separator_after, Some(1));
    }

    #[test]
    fn merge_hides_unpinned_running_when_disabled() {
        let layout = merge_dock(&s(&["term"]), &s(&["mail"]), false);
        assert_eq!(layout.entries.len(), 1);
        assert_eq!(layout.separator_after, None);
    }

    #[test]
    fn merge_no_separator_without_both_groups() {
        assert_eq!(merge_dock(&[], &s(&["mail"]), true).separator_after, None);
        assert_eq!(merge_dock(&s(&["term"]), &[], true).separator_after, None);
    }

    #[test]
    fn merge_matches_pin_and_running_across_desktop_id_forms() {
        let layout = merge_dock(
            &s(&["Firefox.desktop", "org.kde.dolphin"]),
            &s(&["firefox", "dolphin"]),
            true,
        );
        let ids: Vec<&str> = layout.entries.iter().map(|e| e.app_id.as_str()).collect();
        assert_eq!(ids, ["Firefox.desktop", "org.kde.dolphin"]);
        assert!(layout.entries.iter().all(|entry| entry.running));
        assert_eq!(layout.separator_after, None);
    }

    #[test]
    fn merge_never_joins_ambiguous_reverse_dns_last_segments() {
        let layout = merge_dock(
            &s(&["foo"]),
            &s(&["org.a.foo.desktop", "org.b.foo.desktop"]),
            true,
        );
        let ids: Vec<&str> = layout.entries.iter().map(|e| e.app_id.as_str()).collect();
        assert_eq!(ids, ["foo", "org.a.foo.desktop", "org.b.foo.desktop"]);
        assert!(!layout.entries[0].running);
    }

    #[test]
    fn hover_slot_uses_unmagnified_rects() {
        let slots = [(6.0, 6.0, 50.0, 50.0), (59.0, 6.0, 50.0, 50.0)];
        assert_eq!(hover_slot(10.0, 10.0, &slots), Some(0));
        // The gap between slots and the far edge are outside.
        assert_eq!(hover_slot(56.5, 10.0, &slots), None);
        assert_eq!(hover_slot(108.9, 10.0, &slots), Some(1));
        assert_eq!(
            hover_slot(109.0, 10.0, &slots),
            None,
            "right edge is exclusive"
        );
        assert_eq!(
            hover_slot(7.0, 2.0, &slots),
            None,
            "above the bar is outside"
        );
        assert_eq!(hover_slot(10.0, 10.0, &[]), None);
    }

    #[test]
    fn slot_at_maps_pointer_to_clamped_index() {
        assert_eq!(slot_at(0.0, 60.0, 3), 0);
        assert_eq!(slot_at(59.9, 60.0, 3), 0);
        assert_eq!(slot_at(60.0, 60.0, 3), 1);
        assert_eq!(slot_at(500.0, 60.0, 3), 2);
        assert_eq!(slot_at(-5.0, 60.0, 3), 0);
        assert_eq!(slot_at(10.0, 60.0, 0), 0);
        assert_eq!(slot_at(f32::NAN, 60.0, 3), 0);
    }

    #[test]
    fn drag_off_only_past_threshold() {
        // Bar spans 0..48 on the cross axis; threshold 24.
        assert!(!drag_off_removes(20.0, 48.0, 24.0));
        assert!(!drag_off_removes(-20.0, 48.0, 24.0));
        assert!(drag_off_removes(-30.0, 48.0, 24.0));
        assert!(drag_off_removes(80.0, 48.0, 24.0));
    }

    #[test]
    fn menu_items_follow_pin_and_running_state() {
        use DockMenuAction::*;
        assert_eq!(menu_items(true, true), [RemoveFromDock, Open, CloseWindows]);
        assert_eq!(menu_items(true, false), [RemoveFromDock, Open]);
        assert_eq!(menu_items(false, true), [KeepInDock, Open, CloseWindows]);
    }

    #[test]
    fn gradient_fades_from_each_edge() {
        assert_eq!(
            gradient_background(Edge::Top, "var(--surface)"),
            "linear-gradient(to bottom, var(--surface) 0%, transparent 100%)"
        );
        assert_eq!(
            gradient_background(Edge::Bottom, "var(--surface)"),
            "linear-gradient(to top, var(--surface) 0%, transparent 100%)"
        );
        assert!(gradient_background(Edge::Left, "x").starts_with("linear-gradient(to right"));
        assert!(gradient_background(Edge::Right, "x").starts_with("linear-gradient(to left"));
        assert!(Edge::Left.is_vertical() && !Edge::Top.is_vertical());
    }

    #[test]
    fn gradient_ramp_is_opaque_at_origin_and_clear_at_far_end() {
        let start = gradient_ramp([1, 2, 3], 200, 4, true);
        assert_eq!(&start[..4], &[1, 2, 3, 200]);
        assert_eq!(&start[12..], &[1, 2, 3, 0]);
        let end = gradient_ramp([1, 2, 3], 200, 4, false);
        assert_eq!(&end[..4], &[1, 2, 3, 0]);
        assert_eq!(&end[12..], &[1, 2, 3, 200]);
        assert_eq!(
            gradient_ramp([0, 0, 0], 255, 1, true).len(),
            8,
            "steps clamp to two samples"
        );
    }

    #[test]
    fn trash_reports_items_only_when_files_folder_is_non_empty() {
        let root = std::env::temp_dir().join(format!("flamewm-trash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(!trash_has_items(&root), "missing folder is empty");
        std::fs::create_dir_all(root.join("Trash/files")).expect("files dir");
        assert!(!trash_has_items(&root), "empty folder is empty");
        std::fs::write(root.join("Trash/files/note.txt"), b"x").expect("item");
        assert!(trash_has_items(&root), "one file is full");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trash_icon_swaps_between_empty_and_full() {
        assert_eq!(trash_icon_name(false), "user-trash");
        assert_eq!(trash_icon_name(true), "user-trash-full");
    }

    #[test]
    fn drag_preview_moves_only_along_the_strip_axis() {
        assert_eq!(
            drag_preview_origin((10.0, 4.0), (50.0, 20.0), (65.0, 90.0), false),
            (25.0, 4.0)
        );
        assert_eq!(
            drag_preview_origin((10.0, 4.0), (50.0, 20.0), (65.0, 90.0), true),
            (10.0, 74.0)
        );
    }

    #[test]
    fn hover_scale_grows_away_from_the_edge_and_keeps_the_centre() {
        // 40x40 icon at (10,10) on a bottom bar: grows upward, centred horizontally.
        let (x, y, w, h) = hover_scaled_rect((10.0, 10.0, 40.0, 40.0), HOVER_SCALE, Edge::Bottom);
        assert!((w - 46.0).abs() < 1e-3 && (h - 46.0).abs() < 1e-3);
        assert!((x - 7.0).abs() < 1e-3, "centre x kept: {x}");
        assert!((y - 4.0).abs() < 1e-3, "bottom anchored: {y}");
        // Top bar grows downward (top anchored).
        let (_, ty, _, _) = hover_scaled_rect((10.0, 10.0, 40.0, 40.0), HOVER_SCALE, Edge::Top);
        assert!((ty - 10.0).abs() < 1e-3);
        // Factor 1 is the rest rect.
        assert_eq!(
            hover_scaled_rect((1.0, 2.0, 3.0, 4.0), 1.0, Edge::Left),
            (1.0, 2.0, 3.0, 4.0)
        );
    }

    #[test]
    fn rect_overlap_ignores_touching_edges() {
        let dock = (0, 100, 50, 20);
        assert!(rect_overlaps((10, 90, 30, 20), dock), "partial overlap");
        assert!(
            !rect_overlaps((0, 0, 50, 100), dock),
            "window ends on the dock top edge"
        );
        assert!(
            !rect_overlaps((50, 100, 10, 10), dock),
            "window starts on the dock right edge"
        );
        assert!(
            rect_overlaps((-10, 100, 100, 5), dock),
            "wide window across the dock"
        );
    }
}

/// Launch bounce (`dock.launchBounce`): peak lift of one pending-launch hop, in pixels.
pub const BOUNCE_HEIGHT_PX: f64 = 22.0;
/// Length of one hop; the icon is back at rest after it.
pub const BOUNCE_PERIOD: std::time::Duration = std::time::Duration::from_millis(700);
/// Redraw cadence while a hop is pending.
pub const BOUNCE_FRAME: std::time::Duration = std::time::Duration::from_millis(16);

/// One pending launch. The icon hops until the shell sees a window count above the
/// count taken at launch, or until the hop period ends. No timer runs after either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchBounce {
    started: std::time::Instant,
    windows_before: usize,
}

impl LaunchBounce {
    #[must_use]
    pub fn start(now: std::time::Instant, windows_before: usize) -> Self {
        Self {
            started: now,
            windows_before,
        }
    }

    /// Upward lift in pixels: a parabolic arc peaking at [`BOUNCE_HEIGHT_PX`] mid-period.
    /// `None` once the hop period has ended.
    #[must_use]
    pub fn lift(&self, now: std::time::Instant) -> Option<f64> {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= BOUNCE_PERIOD {
            return None;
        }
        let t = elapsed.as_secs_f64() / BOUNCE_PERIOD.as_secs_f64();
        Some(4.0 * BOUNCE_HEIGHT_PX * t * (1.0 - t))
    }

    /// True once a window appeared after the launch was requested.
    #[must_use]
    pub fn arrived(&self, windows_now: usize) -> bool {
        windows_now > self.windows_before
    }

    /// Time at which the hop ends, including while the dock is hidden.
    #[must_use]
    pub fn expires_at(&self) -> std::time::Instant {
        self.started + BOUNCE_PERIOD
    }

    /// Next redraw while the hop runs; `None` once it has ended or a window has arrived.
    /// The icon is settled at that point, so no frame is worth waking for.
    #[must_use]
    pub fn deadline(
        &self,
        now: std::time::Instant,
        windows_now: usize,
    ) -> Option<std::time::Instant> {
        if self.arrived(windows_now) {
            return None;
        }
        self.lift(now).map(|_| now + BOUNCE_FRAME)
    }
}

#[cfg(test)]
mod launch_bounce_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn hop_rises_to_peak_then_lands_after_the_period() {
        let t0 = Instant::now();
        let bounce = LaunchBounce::start(t0, 0);
        assert_eq!(bounce.lift(t0), Some(0.0));
        let mid = bounce.lift(t0 + BOUNCE_PERIOD / 2).expect("mid hop");
        assert!((mid - BOUNCE_HEIGHT_PX).abs() < 1e-9);
        assert!(bounce.lift(t0 + BOUNCE_PERIOD).is_none());
        assert!(bounce.deadline(t0 + BOUNCE_PERIOD, 0).is_none());
    }

    #[test]
    fn pending_hop_schedules_frames_only_until_it_ends() {
        let t0 = Instant::now();
        let bounce = LaunchBounce::start(t0, 2);
        assert_eq!(bounce.deadline(t0, 2), Some(t0 + BOUNCE_FRAME));
        assert_eq!(
            bounce.deadline(t0 + BOUNCE_PERIOD.saturating_sub(BOUNCE_FRAME), 2),
            Some(t0 + BOUNCE_PERIOD)
        );
        assert_eq!(bounce.deadline(t0 + BOUNCE_PERIOD, 2), None);
    }

    #[test]
    fn arrived_window_stops_frames_before_the_period_ends() {
        let t0 = Instant::now();
        let bounce = LaunchBounce::start(t0, 2);
        // A window appearing mid-hop settles the icon, so no further frame is scheduled.
        assert!(bounce.deadline(t0 + BOUNCE_PERIOD / 2, 3).is_none());
        // The visual lift is unchanged by the wake rule: the hop still reads its arc.
        assert!(bounce.lift(t0 + BOUNCE_PERIOD / 2).is_some());
    }

    #[test]
    fn first_new_window_settles_the_hop() {
        let bounce = LaunchBounce::start(Instant::now(), 2);
        assert!(!bounce.arrived(2));
        assert!(bounce.arrived(3));
    }
}

#[cfg(test)]
mod entry_state_tests {
    use super::*;
    use flamewm_api::{DesktopAppId, OutputId, Rect, WindowRef, WorkspaceRef};

    fn window(
        id: u64,
        app: &str,
        state: WindowState,
        focused: bool,
        skip_taskbar: bool,
    ) -> WindowSnapshot {
        WindowSnapshot {
            reference: WindowRef::new(id, 1),
            title: format!("Window {id}"),
            app_id: DesktopAppId::new(app),
            outer_geometry: Rect::new(0, 0, 100, 100),
            restore_geometry: Rect::new(0, 0, 100, 100),
            state,
            sticky: false,
            focused,
            workspace: WorkspaceRef::new(0, 1),
            output: OutputId::new("A"),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar,
            attention: false,
        }
    }

    #[test]
    fn classifies_not_running_running_focused_minimized_and_multiple() {
        let absent = dock_entry_state("app", &[]);
        assert_eq!(absent.indicator(), DockIndicator::None);
        assert!(!absent.running() && !absent.multiple());

        let running = dock_entry_state(
            "app",
            &[window(1, "app", WindowState::Normal, false, false)],
        );
        assert_eq!(running.indicator(), DockIndicator::Running);
        assert!(running.running() && !running.multiple() && !running.minimized);

        let focused = dock_entry_state(
            "app",
            &[
                window(1, "app", WindowState::Normal, false, false),
                window(2, "app", WindowState::Normal, true, false),
            ],
        );
        assert_eq!(focused.indicator(), DockIndicator::Focused);
        assert!(focused.multiple() && !focused.minimized);

        let minimized = dock_entry_state(
            "app",
            &[window(1, "app", WindowState::Minimized, false, false)],
        );
        assert_eq!(minimized.indicator(), DockIndicator::Minimized);
        assert!(minimized.minimized);

        let mixed = dock_entry_state(
            "app",
            &[
                window(1, "app", WindowState::Minimized, false, false),
                window(2, "app", WindowState::Normal, false, false),
            ],
        );
        assert_eq!(mixed.indicator(), DockIndicator::Running);
        assert!(!mixed.minimized && mixed.multiple());
    }

    #[test]
    fn ignores_hidden_and_skip_taskbar_windows_and_uses_canonical_identity() {
        let windows = [
            window(1, "Firefox.desktop", WindowState::Normal, true, false),
            window(2, "firefox", WindowState::Hidden, true, false),
            window(3, "firefox", WindowState::Normal, true, true),
        ];
        let state = dock_entry_state("firefox", &windows);
        assert_eq!(state.windows, 1);
        assert!(state.focused);
        assert_eq!(windows_for_app("firefox", &windows).len(), 1);
        assert!(has_windows_for_app("firefox", &windows));

        // Ambiguous reverse-DNS last segments stay apart.
        let ambiguous = [
            window(1, "org.a.foo.desktop", WindowState::Normal, false, false),
            window(2, "org.b.foo.desktop", WindowState::Normal, false, false),
        ];
        assert_eq!(dock_entry_state("foo", &ambiguous).windows, 0);
        assert!(!has_windows_for_app("foo", &ambiguous));
    }

    #[test]
    fn has_windows_for_app_agrees_with_windows_for_app() {
        let cases: [(&str, [WindowSnapshot; 3]); 3] = [
            (
                "dolphin",
                [
                    window(
                        1,
                        "org.kde.dolphin.desktop",
                        WindowState::Normal,
                        false,
                        false,
                    ),
                    window(2, "org.kde.konsole", WindowState::Normal, false, false),
                    window(3, "dolphin", WindowState::Hidden, false, false),
                ],
            ),
            (
                "foo",
                [
                    window(1, "org.a.foo.desktop", WindowState::Normal, false, false),
                    window(2, "org.b.foo.desktop", WindowState::Normal, false, false),
                    window(3, "bar", WindowState::Normal, false, false),
                ],
            ),
            (
                "firefox",
                [
                    window(1, "firefox_firefox", WindowState::Minimized, false, false),
                    window(2, "Firefox.desktop", WindowState::Normal, false, true),
                    window(3, "firefox", WindowState::Normal, false, false),
                ],
            ),
        ];
        for (app_id, windows) in &cases {
            assert_eq!(
                has_windows_for_app(app_id, windows),
                !windows_for_app(app_id, windows).is_empty(),
                "app {app_id}"
            );
        }
        assert!(!has_windows_for_app("missing", &cases[0].1));
    }
}

#[cfg(test)]
mod preview_hover_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn opens_only_after_the_hover_delay_and_clears_the_wake_when_idle() {
        let t0 = Instant::now();
        let mut hover = DockPreviewHover::default();
        assert_eq!(hover.deadline(), None);
        hover.hover_entry(0, t0);
        assert_eq!(hover.visible(), None);
        assert_eq!(hover.deadline(), Some(t0 + PREVIEW_OPEN_DELAY));
        assert_eq!(
            hover.poll(t0 + PREVIEW_OPEN_DELAY.saturating_sub(Duration::from_millis(1))),
            None
        );
        assert_eq!(hover.poll(t0 + PREVIEW_OPEN_DELAY), Some(0));
        assert_eq!(
            hover.deadline(),
            None,
            "resting on the open entry wakes nothing"
        );
    }

    #[test]
    fn leaving_before_the_delay_cancels_a_pending_open() {
        let t0 = Instant::now();
        let mut hover = DockPreviewHover::default();
        hover.hover_entry(1, t0);
        hover.leave_entry(t0 + Duration::from_millis(50));
        assert_eq!(hover.deadline(), None);
        assert_eq!(hover.poll(t0 + PREVIEW_OPEN_DELAY * 2), None);
    }

    #[test]
    fn popup_stays_while_the_pointer_is_over_the_popup_then_closes_after_leaving() {
        let t0 = Instant::now();
        let mut hover = DockPreviewHover::default();
        hover.hover_entry(0, t0);
        assert_eq!(hover.poll(t0 + PREVIEW_OPEN_DELAY), Some(0));
        let left = t0 + PREVIEW_OPEN_DELAY + Duration::from_millis(10);
        hover.leave_entry(left);
        assert_eq!(hover.deadline(), Some(left + PREVIEW_CLOSE_DELAY));
        // Entering the popup cancels the close and keeps the same entry open.
        hover.hover_popup(true, left + Duration::from_millis(50));
        assert_eq!(hover.deadline(), None);
        assert_eq!(hover.poll(left + PREVIEW_CLOSE_DELAY * 2), Some(0));
        // Leaving the popup while the entry is not hovered arms the close.
        let popup_left = left + PREVIEW_CLOSE_DELAY * 2;
        hover.hover_popup(false, popup_left);
        assert_eq!(hover.visible(), Some(0));
        assert_eq!(hover.deadline(), Some(popup_left + PREVIEW_CLOSE_DELAY));
        assert_eq!(hover.poll(popup_left + PREVIEW_CLOSE_DELAY), None);
        assert_eq!(hover.deadline(), None);
    }

    #[test]
    fn leaving_entry_without_entering_the_popup_closes_after_the_grace() {
        let t0 = Instant::now();
        let mut hover = DockPreviewHover::default();
        hover.hover_entry(0, t0);
        assert_eq!(hover.poll(t0 + PREVIEW_OPEN_DELAY), Some(0));
        let left = t0 + PREVIEW_OPEN_DELAY + Duration::from_millis(1);
        hover.leave_entry(left);
        assert_eq!(
            hover.poll(left + PREVIEW_CLOSE_DELAY.saturating_sub(Duration::from_millis(1))),
            Some(0)
        );
        assert_eq!(hover.poll(left + PREVIEW_CLOSE_DELAY), None);
    }

    #[test]
    fn hovering_a_different_entry_switches_after_the_delay() {
        let t0 = Instant::now();
        let mut hover = DockPreviewHover::default();
        hover.hover_entry(0, t0);
        assert_eq!(hover.poll(t0 + PREVIEW_OPEN_DELAY), Some(0));
        let switch = t0 + PREVIEW_OPEN_DELAY + Duration::from_millis(5);
        hover.hover_entry(1, switch);
        assert_eq!(hover.visible(), Some(0));
        assert_eq!(
            hover.poll(switch + PREVIEW_OPEN_DELAY.saturating_sub(Duration::from_millis(1))),
            Some(0)
        );
        assert_eq!(hover.poll(switch + PREVIEW_OPEN_DELAY), Some(1));
    }

    #[test]
    fn escape_or_click_away_dismisses_everything() {
        let t0 = Instant::now();
        let mut hover = DockPreviewHover::default();
        hover.hover_entry(0, t0);
        assert_eq!(hover.poll(t0 + PREVIEW_OPEN_DELAY), Some(0));
        hover.dismiss();
        assert_eq!(hover.visible(), None);
        assert_eq!(hover.deadline(), None);
        assert_eq!(hover.poll(t0 + PREVIEW_OPEN_DELAY * 2), None);
    }
}
