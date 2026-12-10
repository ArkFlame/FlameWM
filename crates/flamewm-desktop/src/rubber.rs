use super::*;
use crate::entry::settings_values::accent_color;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

/// Side of one spatial bucket in px. A band step visits only the items in the buckets its old and
/// new rects touch. Any positive size is correct; this one is about one icon tile.
const RUBBER_BUCKET: i32 = 128;

/// One model item's rubber target, frozen at gesture start. `slot` is the visual node id
/// (`desktop-item-{index}`), formatted once here instead of on every toggle. `gesture` is the spatial
/// index shared by every item frozen in the same snapshot, so the index always matches the items.
pub(super) struct RubberItem {
    slot: &'static str,
    id: String,
    rect: Rect,
    gesture: Rc<GestureIndex>,
}

/// The band whose hit set the selection currently equals. `revision` is the selection's revision
/// after the band was applied; any change made outside the band (a removed item, a click, a swap)
/// bumps it and invalidates the basis in O(1).
#[derive(Clone, Copy)]
struct AppliedBand {
    rect: Rect,
    revision: u64,
}

#[cfg(test)]
thread_local! {
    /// Steps that had no basis and so visited every item. Work-count tests read it.
    static FULL_PASSES: Cell<usize> = const { Cell::new(0) };
}

/// Records one full pass over every item (test builds only; a no-op in the shipped binary).
fn note_full_pass() {
    #[cfg(test)]
    FULL_PASSES.with(|count| count.set(count.get() + 1));
}

/// Spatial bucket index over one frozen snapshot. Positions index the snapshot's `Vec<RubberItem>`.
/// Items outside both the old and the new band cannot change membership, so a band step visits only
/// the items in the buckets of those two rects (the swept-region idea of xfdesktop's two-pass rubber
/// update in `xfdesktop-icon-view.c`, which re-tests only the slots the band crossed).
struct GestureIndex {
    buckets: HashMap<(i32, i32), Vec<u32>>,
    /// Band the selection last equalled, if no later change invalidated it.
    applied: Cell<Option<AppliedBand>>,
}

impl GestureIndex {
    /// Indexes `rects` by position. A new index has no basis, so its first step is a full pass.
    fn new(rects: &[Rect]) -> Self {
        let mut buckets: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (index, rect) in rects.iter().enumerate() {
            for key in bucket_keys(*rect) {
                buckets.entry(key).or_default().push(index as u32);
            }
        }
        Self {
            buckets,
            applied: Cell::new(None),
        }
    }

    /// The basis, only while the selection is unchanged since the band was applied. Any mutation of
    /// the selection (including a same-size swap of one id for another) bumps its revision.
    fn applied_for(&self, selection: &SelectionModel) -> Option<AppliedBand> {
        self.applied
            .get()
            .filter(|applied| applied.revision == selection.revision())
    }

    /// Positions of items whose buckets `old` or `new` touches, each once, ascending. Every item
    /// that intersects either rect is among them.
    fn touched(&self, old: Rect, new: Rect) -> Vec<u32> {
        let mut out = Vec::new();
        for rect in [old, new] {
            for key in bucket_keys(rect) {
                if let Some(list) = self.buckets.get(&key) {
                    out.extend_from_slice(list);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// Every bucket a rect can touch. The rect is widened by one px on each side so that the
/// half-open `Rect::intersects` test, including zero-sized edges, never misses a bucket.
fn bucket_keys(rect: Rect) -> impl Iterator<Item = (i32, i32)> {
    let x0 = (rect.x - 1).div_euclid(RUBBER_BUCKET);
    let y0 = (rect.y - 1).div_euclid(RUBBER_BUCKET);
    let x1 = (rect.x + rect.width.max(1)).div_euclid(RUBBER_BUCKET);
    let y1 = (rect.y + rect.height.max(1)).div_euclid(RUBBER_BUCKET);
    (x0..=x1).flat_map(move |bx| (y0..=y1).map(move |by| (bx, by)))
}

/// Freezes `(slot, id, rect)` entries into items that share one spatial index.
fn freeze(entries: Vec<(&'static str, String, Rect)>) -> Vec<RubberItem> {
    let rects: Vec<Rect> = entries.iter().map(|entry| entry.2).collect();
    let gesture = Rc::new(GestureIndex::new(&rects));
    entries
        .into_iter()
        .map(|(slot, id, rect)| RubberItem {
            slot,
            id,
            rect,
            gesture: Rc::clone(&gesture),
        })
        .collect()
}

/// Projects every item once; the rubber gesture then tests against these frozen rects.
pub(super) fn rubber_snapshot(state: &DesktopState) -> Vec<RubberItem> {
    let cells = projected_cells(state);
    let mut entries = Vec::with_capacity(cells.len());
    // Items are laid out output by output; resolve the grid once per run instead of once
    // per item.
    let mut last_output: Option<OutputId> = None;
    let mut last_grid = state.grid;
    for (index, (item, (output, cell))) in state.model.items().zip(&cells).enumerate() {
        let grid = if last_output.as_ref() == Some(output) {
            last_grid
        } else {
            let grid = grid_for_output(state, output);
            last_output = Some(output.clone());
            last_grid = grid;
            grid
        };
        let point = grid.cell_to_pixel(*cell);
        entries.push((
            projection::item_slot_id(index),
            item.id.clone(),
            Rect::new(point.x, point.y, grid.cell_width, grid.cell_height),
        ));
    }
    freeze(entries)
}

pub(super) fn rubber_bounds(state: &DesktopState) -> Rect {
    state
        .selection_output
        .as_ref()
        .map_or(state.grid.work_area, |output| {
            grid_for_output(state, output).work_area
        })
}

/// Deselects ids that no longer have a frozen rubber item (the item was removed mid-gesture).
pub(super) fn drop_missing_selected(selection: &mut SelectionModel, items: &[RubberItem]) {
    let live: BTreeSet<&str> = items.iter().map(|item| item.id.as_str()).collect();
    let stale: Vec<String> = selection
        .selected()
        .iter()
        .filter(|id| !live.contains(id.as_str()))
        .cloned()
        .collect();
    for id in &stale {
        selection.deselect(id);
    }
}

pub(super) fn end_rubber_gesture(state: &mut DesktopState) {
    state.selection_start = None;
    state.rubber_pending = None;
    state.selection_output = None;
    state.selection.clear_rubber();
    state.rubber_items.clear();
}

/// Moves the selection to `rubber`'s hit set, flipping only the items whose membership changed.
/// `on_toggle(item, selected)` runs once per changed item and is the only place visuals mutate.
///
/// With a valid basis (the band last applied, selection unchanged since) only the items in the buckets
/// of the old and new rect are visited: any other item intersects neither, so its membership is
/// unchanged. Without a basis (gesture start, layout change, selection changed by someone else)
/// every item is tested once and the basis is rebuilt. Production reads the basis once in
/// `update_rubber_selection`; this entry point is the test harness for the same step.
#[cfg(test)]
fn diff_rubber_hits(
    items: &[RubberItem],
    selection: &mut SelectionModel,
    rubber: Rect,
    on_toggle: impl FnMut(&RubberItem, bool) -> Result<(), String>,
) -> Result<(), String> {
    // Every item of a snapshot shares its index; no items means no hit can change.
    let Some(first) = items.first() else {
        return Ok(());
    };
    let basis = first.gesture.applied_for(selection);
    diff_from_basis(items, selection, rubber, basis, on_toggle)
}

/// [`diff_rubber_hits`] with the basis already read by the caller, so a motion checks it once.
fn diff_from_basis(
    items: &[RubberItem],
    selection: &mut SelectionModel,
    rubber: Rect,
    basis: Option<AppliedBand>,
    mut on_toggle: impl FnMut(&RubberItem, bool) -> Result<(), String>,
) -> Result<(), String> {
    let Some(first) = items.first() else {
        return Ok(());
    };
    let index = Rc::clone(&first.gesture);
    let touched = match basis {
        Some(applied) => index.touched(applied.rect, rubber),
        None => {
            note_full_pass();
            (0..items.len() as u32).collect()
        }
    };
    let mut outcome = Ok(());
    for position in touched {
        let item = &items[position as usize];
        let hit = item.rect.intersects(rubber);
        if hit == selection.selected().contains(&item.id) {
            continue;
        }
        rubber_toggle_hit();
        if hit {
            selection.select(item.id.clone());
        } else {
            selection.deselect(&item.id);
        }
        if let Err(error) = on_toggle(item, hit) {
            outcome = Err(error);
            break;
        }
    }
    // A failed step leaves the selection half-applied, so it has no basis and the next step re-tests
    // everything.
    index.applied.set(outcome.is_ok().then(|| AppliedBand {
        rect: rubber,
        revision: selection.revision(),
    }));
    outcome
}

pub(super) fn apply_rubber_hits(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    rubber: Rect,
) -> Result<(), String> {
    // Resolve the outline accent once per update, not once per toggled item.
    update_rubber_selection(
        document,
        &state.rubber_items,
        &mut state.selection,
        &mut state.selection_visuals,
        rubber,
        selection_accent(&state.settings),
    )
}

/// Applies one rect against the frozen items. An equal rect is a complete no-op: its hit set,
/// selection and overlay are already current, so repeated identical motion and a trailing release
/// skip the scan instead of re-testing every tile.
///
/// `visuals` is the outline snapshot. Each toggled tile is recorded in it as it is painted, so the
/// next `sync_selection_visuals` sees the snapshot agree with the selection and does not rescan
/// every item. A failed tile write drops the snapshot, forcing a full repaint on the next sync.
pub(super) fn update_rubber_selection(
    document: &mut impl UiDocumentAccess,
    items: &[RubberItem],
    selection: &mut SelectionModel,
    visuals: &mut Option<SelectionVisuals>,
    rect: Rect,
    accent: UiColor,
) -> Result<(), String> {
    selection.set_rubber(rect);
    let Some(first) = items.first() else {
        return Ok(());
    };
    let basis = first.gesture.applied_for(selection);
    if basis.is_some_and(|applied| applied.rect == rect) {
        rubber_scan_hit();
        rubber_noop_hit();
        return Ok(());
    }
    let _scan = rubber_scan_point().start();
    diff_from_basis(items, selection, rect, basis, |item, selected| {
        if let Err(error) = sync_item_selection(document, item.slot, selected, accent) {
            *visuals = None;
            return Err(error);
        }
        if let Some(projected) = visuals.as_mut() {
            if selected {
                projected.selected.insert(item.id.clone());
            } else {
                projected.selected.remove(&item.id);
            }
        }
        Ok(())
    })
}

/// Outline colour of a selected tile. Selection draws no fill: a tile fill paints over the icon and
/// costs a background write per toggled tile, so the setting is no longer read.
fn selection_accent(settings: &SettingsSnapshot) -> UiColor {
    accent_color(settings)
}

/// Writes one tile's outline. Selection is outline-only, so a tile takes one border write and
/// never a background write.
fn sync_item_selection(
    document: &mut impl UiDocumentAccess,
    slot: &str,
    selected: bool,
    accent: UiColor,
) -> Result<(), String> {
    if selected {
        document.border(slot, UiColor { a: 0xdd, ..accent })?;
    } else {
        document.border_clear(slot)?;
    }
    rubber_write_hit();
    Ok(())
}

/// Repaints the selected-tile outline only for items whose selection state changed, or every
/// selected tile when the accent changed. A sync whose inputs equal the last snapshot issues no
/// document writes and clones nothing.
pub(super) fn sync_selection_visuals(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let accent = selection_accent(&state.settings);
    let previous = std::mem::take(&mut state.selection_visuals);
    let style_changed = previous
        .as_ref()
        .is_none_or(|projected| projected.accent != accent);
    if !style_changed
        && previous
            .as_ref()
            .is_some_and(|projected| projected.selected == *state.selection.selected())
    {
        state.selection_visuals = previous;
        return Ok(());
    }
    // First pass has no snapshot: clear the fill and rewrite every outline so the template's
    // initial state is not trusted.
    let first_pass = previous.is_none();
    for (index, item) in state.model.items().enumerate() {
        let selected = state.selection.selected().contains(&item.id);
        let was_selected = previous
            .as_ref()
            .is_some_and(|projected| projected.selected.contains(&item.id));
        if !first_pass && selected == was_selected && !(selected && style_changed) {
            continue;
        }
        let slot = projection::item_slot_id(index);
        if first_pass {
            document.background_clear(slot)?;
        }
        sync_item_selection(document, slot, selected, accent)?;
    }
    let selected_now = state.selection.selected().clone();
    state.selection_visuals = Some(SelectionVisuals {
        accent,
        selected: selected_now,
    });
    Ok(())
}

/// Minimum spacing between two outgoing band updates: one compositor frame. Only the wire is
/// coalesced; input handling still runs on every event.
pub(crate) const MARQUEE_UPDATE_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(16);

/// Leading-edge gate for the band apply (hit diff, tile outlines, document overlay). An apply runs
/// at most once per [`MARQUEE_UPDATE_INTERVAL`]. A motion inside the interval stays in
/// `rubber_pending`, and the loop wakes at `next_due` to apply the newest point (trailing edge).
/// Release and cancel never wait on this gate: release applies its exact final rect directly.
#[derive(Default, Clone, Copy)]
pub(crate) struct RubberGate {
    last_applied: Option<std::time::Instant>,
}

impl RubberGate {
    fn due(&self, now: std::time::Instant) -> bool {
        self.last_applied
            .is_none_or(|last| now.saturating_duration_since(last) >= MARQUEE_UPDATE_INTERVAL)
    }

    fn next_due(&self) -> Option<std::time::Instant> {
        self.last_applied.map(|last| last + MARQUEE_UPDATE_INTERVAL)
    }
}

/// Takes the deferred point when the gate is due and records the apply. Otherwise the point stays
/// pending for the trailing flush. Nothing pending means nothing to take.
pub(crate) fn take_due_point<T>(
    pending: &mut Option<T>,
    gate: &mut RubberGate,
    now: std::time::Instant,
) -> Option<T> {
    if pending.is_none() || !gate.due(now) {
        return None;
    }
    let point = pending.take()?;
    gate.last_applied = Some(now);
    Some(point)
}

/// One request the band link must send.
#[derive(Clone, Copy)]
pub(crate) enum MarqueeWireAction {
    Begin(Rect),
    Update(Rect),
    End,
}

/// Pure coalescing state of the outgoing band. Begin and End are never deferred. Update goes out
/// at most once per [`MARQUEE_UPDATE_INTERVAL`]; the newest deferred rect waits in `pending` and
/// [`Self::on_flush_tick`] delivers it, so the last state always reaches the compositor.
#[derive(Default, Clone, Copy)]
pub(crate) struct MarqueeWire {
    /// The compositor holds a band from this desktop (Begin delivered, End not yet).
    shown: bool,
    /// The rect the compositor was last told.
    sent: Option<Rect>,
    /// Newest rect deferred by the frame interval.
    pending: Option<Rect>,
    last_sent: Option<std::time::Instant>,
}

impl MarqueeWire {
    fn due(&self, now: std::time::Instant) -> bool {
        self.last_sent
            .is_none_or(|last| now.saturating_duration_since(last) >= MARQUEE_UPDATE_INTERVAL)
    }

    /// The request for a new overlay state at `now`, if any.
    pub(crate) fn on_overlay(
        &mut self,
        overlay: Option<Rect>,
        now: std::time::Instant,
    ) -> Option<MarqueeWireAction> {
        let Some(rect) = overlay else {
            self.pending = None;
            self.sent = None;
            let was_shown = std::mem::replace(&mut self.shown, false);
            return was_shown.then_some(MarqueeWireAction::End);
        };
        if !self.shown {
            self.pending = None;
            return Some(MarqueeWireAction::Begin(rect));
        }
        if self.sent == Some(rect) {
            // The compositor already shows this rect, so an older deferred rect is stale.
            self.pending = None;
            return None;
        }
        if self.due(now) {
            self.pending = None;
            return Some(MarqueeWireAction::Update(rect));
        }
        self.pending = Some(rect);
        None
    }

    /// Delivers the deferred rect once the frame interval has passed.
    pub(crate) fn on_flush_tick(&mut self, now: std::time::Instant) -> Option<MarqueeWireAction> {
        self.pending.as_ref()?;
        if !self.shown {
            // No band to update: a deferred rect has nothing to reach. Dropping it here keeps the
            // loop from waking for it again.
            self.pending = None;
            return None;
        }
        if !self.due(now) {
            return None;
        }
        let rect = self.pending.take()?;
        Some(MarqueeWireAction::Update(rect))
    }

    /// When a deferred rect becomes due, so the caller can wake up for it. `None` when nothing is
    /// deferred or no band is shown to receive it.
    pub(crate) fn next_flush(&self) -> Option<std::time::Instant> {
        match (self.pending, self.last_sent) {
            (Some(_), Some(last)) if self.shown => Some(last + MARQUEE_UPDATE_INTERVAL),
            _ => None,
        }
    }

    /// Records a sent action. A refused Begin or Update drops the band, so the next overlay
    /// begins again and any deferred rect for the dropped band is discarded.
    pub(crate) fn record(
        &mut self,
        action: MarqueeWireAction,
        sent_ok: bool,
        now: std::time::Instant,
    ) {
        match action {
            MarqueeWireAction::Begin(rect) | MarqueeWireAction::Update(rect) if sent_ok => {
                self.shown = true;
                self.sent = Some(rect);
                self.last_sent = Some(now);
            }
            MarqueeWireAction::Begin(_) | MarqueeWireAction::Update(_) | MarqueeWireAction::End => {
                self.shown = false;
                self.sent = None;
                self.pending = None;
            }
        }
    }
}

/// Drives the compositor-drawn rubber band (capability `desktop.marquee-overlay`). One bus
/// connection is reused. A failed send drops it and the capability, so the next change reconnects
/// and reads the capability again. A backend without the capability keeps the document node.
#[derive(Default)]
pub(crate) struct MarqueeLink {
    client: Option<flamewm_control_dbus::ControlClient>,
    /// `None` until read and again after a bus failure; `Some(false)` on backends without it.
    capable: Option<bool>,
    /// Coalescing state of the outgoing band.
    wire: MarqueeWire,
    /// Leading-edge gate for the tile and overlay apply of the same band (see [`RubberGate`]). Kept
    /// here, not on the desktop state, because the band is the one rubber owner in this module.
    pub(crate) tile_gate: RubberGate,
    /// Whether this link has made the document band node visible. Starts false, matching the hidden
    /// node `initialize_transient_visibility` leaves. Every document write marks the desktop surface
    /// dirty, so a hide or show that changes nothing would commit the window for no pixels; this flag
    /// skips those writes.
    node_visible: bool,
    /// Earliest time to retry a bus connect that failed. Until then the document node is used, and
    /// no connect is attempted per motion. A compositor that starts after the desktop is still found.
    retry_at: Option<std::time::Instant>,
    /// Test seam: every action that would have gone over the bus, in order.
    #[cfg(test)]
    log: Vec<MarqueeWireAction>,
}

/// Delay before a failed bus connect is attempted again.
const CAPABILITY_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

impl MarqueeLink {
    /// Reads the capability once per successful connection. A missing bus is retried after
    /// [`CAPABILITY_RETRY`] instead of being cached as "not capable" for the whole session.
    pub(crate) fn ensure_capable(&mut self) {
        if self.capable.is_some() {
            return;
        }
        let now = std::time::Instant::now();
        if self.retry_at.is_some_and(|at| now < at) {
            return;
        }
        let Ok(client) =
            flamewm_control_dbus::ControlClient::connect(flamewm_dbus_reactor::BusKind::Session)
        else {
            self.retry_at = Some(now + CAPABILITY_RETRY);
            return;
        };
        let mut capable = false;
        if let Ok(flamewm_control_core::ControlResponse::Capabilities(items)) = client
            .call_with_timeout(
                &flamewm_control_core::ControlRequest::GetCapabilities,
                std::time::Duration::from_millis(250),
            )
        {
            capable = items
                .iter()
                .any(|item| item == flamewm_api::capabilities::names::DESKTOP_MARQUEE_OVERLAY);
        }
        self.client = Some(client);
        self.retry_at = None;
        self.capable = Some(capable);
    }

    /// Whether the compositor draws the band, so the document node must stay hidden.
    pub(crate) fn draws_band(&self) -> bool {
        self.capable == Some(true)
    }

    /// Mirrors the overlay: Begin for the first rect, Update while shown (at most one per frame,
    /// see [`MarqueeWire`]), End on hide.
    pub(crate) fn sync(&mut self, overlay: Option<Rect>) {
        self.sync_at(overlay, std::time::Instant::now());
    }

    fn sync_at(&mut self, overlay: Option<Rect>, now: std::time::Instant) {
        if let Some(action) = self.wire.on_overlay(overlay, now) {
            self.execute(action, now);
        }
    }

    /// Delivers a deferred rect whose frame interval has passed. Call from the event loop tick.
    pub(crate) fn flush_pending(&mut self) {
        let now = std::time::Instant::now();
        if let Some(action) = self.wire.on_flush_tick(now) {
            self.execute(action, now);
        }
    }

    /// When the loop must wake to deliver a deferred rect; `None` when nothing is deferred.
    pub(crate) fn next_flush_at(&self) -> Option<std::time::Instant> {
        self.wire.next_flush()
    }

    /// Earliest loop wake for either deferred item: the band's wire rect, or a deferred tile apply
    /// when a motion point is still pending (`rubber_pending`).
    pub(crate) fn next_wake(&self, tile_apply_pending: bool) -> Option<std::time::Instant> {
        let tile = tile_apply_pending
            .then(|| self.tile_gate.next_due())
            .flatten();
        match (self.wire.next_flush(), tile) {
            (Some(wire), Some(tile)) => Some(wire.min(tile)),
            (wire, tile) => wire.or(tile),
        }
    }

    fn execute(&mut self, action: MarqueeWireAction, now: std::time::Instant) {
        let sent = self.transmit(action);
        self.wire.record(action, sent, now);
    }

    #[cfg(test)]
    fn transmit(&mut self, action: MarqueeWireAction) -> bool {
        self.log.push(action);
        true
    }

    #[cfg(not(test))]
    fn transmit(&mut self, action: MarqueeWireAction) -> bool {
        let request = match action {
            MarqueeWireAction::Begin(rect) => {
                flamewm_control_core::ControlRequest::DesktopMarqueeBegin { rect }
            }
            MarqueeWireAction::Update(rect) => {
                flamewm_control_core::ControlRequest::DesktopMarqueeUpdate { rect }
            }
            MarqueeWireAction::End => flamewm_control_core::ControlRequest::DesktopMarqueeEnd,
        };
        self.send(&request)
    }

    /// Sends one request with no reply expected. `false` when the bus refused it, and the link is
    /// then reset so the next change reconnects.
    fn send(&mut self, request: &flamewm_control_core::ControlRequest) -> bool {
        if self.client.is_none() {
            self.client = flamewm_control_dbus::ControlClient::connect(
                flamewm_dbus_reactor::BusKind::Session,
            )
            .ok();
        }
        let sent = self
            .client
            .as_ref()
            .is_some_and(|client| client.send_no_reply(request).is_ok());
        if !sent {
            self.client = None;
            self.capable = None;
        }
        sent
    }
}

/// Shows `overlay` at its rect, or hides the overlay for `None`. Setters run only on change.
/// On a compositor that draws the band, the rect goes over the bus instead of the document node.
pub(super) fn set_selection_overlay(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    overlay: Option<Rect>,
) -> Result<(), String> {
    if state.selection_overlay == overlay {
        return Ok(());
    }
    state.marquee.ensure_capable();
    paint_overlay(document, &mut state.marquee, overlay)?;
    state.selection_overlay = overlay;
    Ok(())
}

/// The overlay's output for one change, with no equality check (the caller owns that). A compositor
/// that draws the band gets zero document writes: the band goes over the bus, and only a node this
/// link showed earlier (before the capability was known) is hidden. Otherwise the document node
/// is shown and moved.
fn paint_overlay(
    document: &mut impl UiDocumentAccess,
    marquee: &mut MarqueeLink,
    overlay: Option<Rect>,
) -> Result<(), String> {
    if marquee.draws_band() {
        if marquee.node_visible {
            document.visible("desktop-selection", false)?;
            marquee.node_visible = false;
        }
        marquee.sync(overlay);
        return Ok(());
    }
    match overlay {
        Some(rect) => {
            if !marquee.node_visible {
                document.visible("desktop-selection", true)?;
                marquee.node_visible = true;
            }
            document.position("desktop-selection", rect.x as f32, rect.y as f32)?;
            document.size("desktop-selection", rect.width as f32, rect.height as f32)?;
        }
        None => {
            if marquee.node_visible {
                document.visible("desktop-selection", false)?;
                marquee.node_visible = false;
            }
        }
    }
    Ok(())
}

pub(super) fn normalized_selection_rect(start: Point, end: Point, bounds: Rect) -> Rect {
    let start_x = start.x.clamp(bounds.x, bounds.right().saturating_sub(1));
    let start_y = start.y.clamp(bounds.y, bounds.bottom().saturating_sub(1));
    let end_x = end.x.clamp(bounds.x, bounds.right().saturating_sub(1));
    let end_y = end.y.clamp(bounds.y, bounds.bottom().saturating_sub(1));
    Rect::new(
        start_x.min(end_x),
        start_y.min(end_y),
        (start_x - end_x).unsigned_abs().max(1) as i32,
        (start_y - end_y).unsigned_abs().max(1) as i32,
    )
}

#[cfg(test)]
mod marquee_wire_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn rect(x: i32) -> Rect {
        Rect::new(x, 0, 50, 50)
    }

    /// Begins a band at `t0` and confirms the send.
    fn begun(wire: &mut MarqueeWire, t0: Instant) {
        let action = wire.on_overlay(Some(rect(0)), t0).expect("begin");
        assert!(matches!(action, MarqueeWireAction::Begin(_)));
        wire.record(action, true, t0);
    }

    #[test]
    fn begin_and_end_are_never_deferred() {
        let t0 = Instant::now();
        let mut wire = MarqueeWire::default();
        begun(&mut wire, t0);
        // A new band starting inside the frame interval of the last send still goes out now.
        let mut fresh = MarqueeWire::default();
        assert!(matches!(
            fresh.on_overlay(Some(rect(3)), t0),
            Some(MarqueeWireAction::Begin(_))
        ));
        assert!(matches!(
            wire.on_overlay(None, t0 + Duration::from_millis(1)),
            Some(MarqueeWireAction::End)
        ));
        assert!(wire.on_overlay(None, t0).is_none(), "End only once");
    }

    #[test]
    fn updates_inside_the_frame_interval_coalesce_to_the_newest_rect() {
        let t0 = Instant::now();
        let mut wire = MarqueeWire::default();
        begun(&mut wire, t0);
        assert!(
            wire.on_overlay(Some(rect(1)), t0 + Duration::from_millis(2))
                .is_none()
        );
        assert!(
            wire.on_overlay(Some(rect(2)), t0 + Duration::from_millis(5))
                .is_none()
        );
        assert!(
            wire.on_overlay(Some(rect(3)), t0 + Duration::from_millis(10))
                .is_none()
        );
        assert_eq!(
            wire.next_flush(),
            Some(t0 + MARQUEE_UPDATE_INTERVAL),
            "wake when the frame interval ends"
        );
        assert!(wire.on_flush_tick(t0 + Duration::from_millis(15)).is_none());
        let action = wire
            .on_flush_tick(t0 + Duration::from_millis(16))
            .expect("deferred rect delivered");
        assert!(matches!(action, MarqueeWireAction::Update(r) if r.x == 3));
        wire.record(action, true, t0 + Duration::from_millis(16));
        assert!(wire.next_flush().is_none());
    }

    #[test]
    fn update_after_the_interval_is_sent_at_once() {
        let t0 = Instant::now();
        let mut wire = MarqueeWire::default();
        begun(&mut wire, t0);
        let action = wire
            .on_overlay(Some(rect(1)), t0 + MARQUEE_UPDATE_INTERVAL)
            .expect("due update");
        assert!(matches!(action, MarqueeWireAction::Update(r) if r.x == 1));
    }

    #[test]
    fn returning_to_the_sent_rect_cancels_the_deferred_one() {
        let t0 = Instant::now();
        let mut wire = MarqueeWire::default();
        begun(&mut wire, t0);
        assert!(
            wire.on_overlay(Some(rect(1)), t0 + Duration::from_millis(2))
                .is_none()
        );
        assert!(
            wire.on_overlay(Some(rect(0)), t0 + Duration::from_millis(3))
                .is_none()
        );
        assert!(wire.on_flush_tick(t0 + Duration::from_millis(40)).is_none());
    }

    #[test]
    fn hiding_drops_the_deferred_rect() {
        let t0 = Instant::now();
        let mut wire = MarqueeWire::default();
        begun(&mut wire, t0);
        assert!(
            wire.on_overlay(Some(rect(1)), t0 + Duration::from_millis(2))
                .is_none()
        );
        assert!(matches!(
            wire.on_overlay(None, t0 + Duration::from_millis(3)),
            Some(MarqueeWireAction::End)
        ));
        assert!(wire.on_flush_tick(t0 + Duration::from_millis(40)).is_none());
    }

    #[test]
    fn a_refused_update_drops_the_band_so_the_next_overlay_begins_again() {
        let t0 = Instant::now();
        let mut wire = MarqueeWire::default();
        begun(&mut wire, t0);
        let action = wire
            .on_overlay(Some(rect(1)), t0 + MARQUEE_UPDATE_INTERVAL)
            .expect("update");
        wire.record(action, false, t0 + MARQUEE_UPDATE_INTERVAL);
        assert!(matches!(
            wire.on_overlay(Some(rect(2)), t0 + MARQUEE_UPDATE_INTERVAL),
            Some(MarqueeWireAction::Begin(_))
        ));
    }

    #[test]
    fn hundred_motion_events_over_one_hundred_ms_send_at_most_frame_rate() {
        let t0 = Instant::now();
        let mut wire = MarqueeWire::default();
        begun(&mut wire, t0);
        let mut sent = 1usize;
        for step in 1..100u64 {
            let now = t0 + Duration::from_millis(step);
            if let Some(action) = wire.on_overlay(Some(rect(step as i32)), now) {
                wire.record(action, true, now);
                sent += 1;
            }
        }
        // Updates at 16, 32, 48, 64, 80 and 96 ms plus the Begin: 7 sends for 100 events.
        assert_eq!(sent, 7);
        // The newest rect (step 99) is still deferred and reaches the compositor on the tick.
        let tick = t0 + Duration::from_millis(112);
        let action = wire.on_flush_tick(tick).expect("final rect delivered");
        assert!(matches!(action, MarqueeWireAction::Update(r) if r.x == 99));
    }

    #[test]
    fn a_refused_deferred_update_leaves_no_flush_to_wake_for() {
        let t0 = Instant::now();
        let mut wire = MarqueeWire::default();
        begun(&mut wire, t0);
        assert!(
            wire.on_overlay(Some(rect(1)), t0 + Duration::from_millis(2))
                .is_none()
        );
        let action = wire
            .on_flush_tick(t0 + MARQUEE_UPDATE_INTERVAL)
            .expect("deferred rect due");
        wire.record(action, false, t0 + MARQUEE_UPDATE_INTERVAL);
        // Nothing is shown and nothing is deferred: the loop must not keep waking for the rect.
        assert!(wire.next_flush().is_none());
        assert!(
            wire.on_flush_tick(t0 + Duration::from_millis(500))
                .is_none()
        );
    }

    #[test]
    fn a_deferred_rect_is_not_kept_past_its_band() {
        let t0 = Instant::now();
        let mut wire = MarqueeWire::default();
        begun(&mut wire, t0);
        assert!(
            wire.on_overlay(Some(rect(1)), t0 + Duration::from_millis(2))
                .is_none()
        );
        let refused = MarqueeWireAction::End;
        wire.record(refused, false, t0 + Duration::from_millis(3));
        assert!(wire.next_flush().is_none());
    }
}

#[cfg(test)]
mod rubber_tests {
    use super::*;

    fn grid_items() -> Vec<RubberItem> {
        freeze(
            (0_usize..100)
                .map(|i| {
                    (
                        projection::item_slot_id(i),
                        format!("item-{i:03}"),
                        Rect::new(((i % 10) * 20) as _, ((i / 10) * 20) as _, 16, 16),
                    )
                })
                .collect(),
        )
    }

    /// A reference hit set computed from scratch, independent of the incremental path.
    fn reference_hits(items: &[RubberItem], rubber: Rect) -> BTreeSet<String> {
        let mut reference = SelectionModel::default();
        reference.set_rubber(rubber);
        reference.hit_test(items.iter().map(|item| (item.id.as_str(), item.rect)))
    }

    #[test]
    fn rubber_motion_matches_full_hit_test_and_toggles_only_changed_items() {
        let items = grid_items();
        let mut selection = SelectionModel::default();
        let (mut toggles, mut expected_toggles) = (0usize, 0usize);
        let mut no_op_toggles = 0usize;

        // 100 no-op motions at one rect: the hit set is stable, so nothing toggles.
        let still = Rect::new(0, 0, 50, 50);
        diff_rubber_hits(&items, &mut selection, still, |_, _| Ok(())).expect("settle");
        let mut previous = selection.selected().clone();
        for _ in 0..100 {
            diff_rubber_hits(&items, &mut selection, still, |_, _| {
                no_op_toggles += 1;
                Ok(())
            })
            .expect("no-op step");
        }
        assert_eq!(no_op_toggles, 0);

        // 100 moving steps: the sweep crosses items in and out of the rubber band.
        for step in 0..100 {
            let rubber = Rect::new(step * 2, 0, 50, 200);
            let mut reference = SelectionModel::default();
            reference.set_rubber(rubber);
            let expected =
                reference.hit_test(items.iter().map(|item| (item.id.as_str(), item.rect)));
            expected_toggles += expected.symmetric_difference(&previous).count();
            previous = expected.clone();

            diff_rubber_hits(&items, &mut selection, rubber, |_, _| {
                toggles += 1;
                Ok(())
            })
            .expect("moving step");
            assert_eq!(selection.selected(), &expected, "step {step}");
        }
        assert_eq!(toggles, expected_toggles);
        assert!(toggles > 0);
        eprintln!(
            "BENCH rubber_motion_toggles={toggles} rubber_motion_expected_toggles={expected_toggles} rubber_noop_toggles={no_op_toggles}"
        );
    }

    #[test]
    fn rubber_motion_does_not_project_cells_per_motion() {
        let items = grid_items();
        let mut selection = SelectionModel::default();
        let before = PROJECTED_CELLS_CALLS.with(std::cell::Cell::get);
        for step in 0..100 {
            let rubber = Rect::new(step * 2, 0, 50, 200);
            diff_rubber_hits(&items, &mut selection, rubber, |_, _| Ok(())).expect("motion");
        }
        assert_eq!(PROJECTED_CELLS_CALLS.with(std::cell::Cell::get), before);
    }

    #[test]
    fn rubber_refresh_drops_selection_of_items_removed_mid_gesture() {
        let items = grid_items();
        let mut selection = SelectionModel::default();
        selection.select("item-001");
        selection.select("item-002");
        selection.select("removed-item");
        // The refreshed snapshot no longer contains "removed-item".
        drop_missing_selected(&mut selection, &items);
        assert_eq!(
            selection
                .selected()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["item-001", "item-002"]
        );
    }

    /// Counts document mutations, including no-op calls, so a motion that settles can be
    /// distinguished from one that still rewrites every tile.
    #[derive(Default)]
    struct CountingDoc {
        writes: usize,
        /// Background (fill) writes of any kind. Selection is outline-only, so this stays zero.
        fills: usize,
    }

    impl UiDocumentAccess for CountingDoc {
        fn text(&mut self, _id: &str, _text: String) -> Result<(), String> {
            Ok(())
        }
        fn image_rgb8(&mut self, _id: &str, _image: RuntimeImage) -> Result<(), String> {
            Ok(())
        }
        fn image_rgba8(&mut self, _id: &str, _image: RuntimeImage) -> Result<(), String> {
            Ok(())
        }
        fn visible(&mut self, _id: &str, _visible: bool) -> Result<(), String> {
            self.writes += 1;
            Ok(())
        }
        fn toggle(
            &mut self,
            _track_id: &str,
            _knob_id: &str,
            _checked: bool,
        ) -> Result<(), String> {
            Ok(())
        }
        fn position(&mut self, _id: &str, _left: f32, _top: f32) -> Result<(), String> {
            self.writes += 1;
            Ok(())
        }
        fn size(&mut self, _id: &str, _width: f32, _height: f32) -> Result<(), String> {
            self.writes += 1;
            Ok(())
        }
        fn background(&mut self, _id: &str, _color: UiColor) -> Result<(), String> {
            self.writes += 1;
            self.fills += 1;
            Ok(())
        }
        fn border(&mut self, _id: &str, _color: UiColor) -> Result<(), String> {
            self.writes += 1;
            Ok(())
        }
        fn foreground(&mut self, _id: &str, _color: UiColor) -> Result<(), String> {
            Ok(())
        }
        fn background_clear(&mut self, _id: &str) -> Result<(), String> {
            self.writes += 1;
            self.fills += 1;
            Ok(())
        }
        fn border_clear(&mut self, _id: &str) -> Result<(), String> {
            self.writes += 1;
            Ok(())
        }
        fn foreground_clear(&mut self, _id: &str) -> Result<(), String> {
            Ok(())
        }
        fn font_size(&mut self, _id: &str, _size: f32) -> Result<(), String> {
            Ok(())
        }
        fn font_weight(&mut self, _id: &str, _weight: u16) -> Result<(), String> {
            Ok(())
        }
        fn overflow(
            &mut self,
            _id: &str,
            _x: flamewm_ui_document::Overflow,
            _y: flamewm_ui_document::Overflow,
        ) -> Result<(), String> {
            Ok(())
        }
        fn layer(
            &mut self,
            _id: &str,
            _layer: flamewm_ui_core::style::UiLayer,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    fn link_with(capable: bool) -> MarqueeLink {
        MarqueeLink {
            capable: Some(capable),
            ..MarqueeLink::default()
        }
    }

    #[test]
    fn geometry_motion_with_unchanged_membership_writes_no_tile() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        // Band inside item-000 (0,0,16,16) only: the first step selects it.
        update(
            &mut document,
            &items,
            &mut selection,
            Rect::new(2, 2, 10, 10),
        );
        assert_eq!(selection.selected().len(), 1);
        let before = document.writes;
        // Moving and resizing inside the same tile never changes the hit set, so no document write.
        for step in 0..20 {
            let rect = Rect::new(2 + step % 3, 2 + step % 2, 10, 10 - step % 4);
            update(&mut document, &items, &mut selection, rect);
        }
        assert_eq!(
            document.writes, before,
            "unchanged membership writes nothing"
        );
        assert_eq!(selection.selected().len(), 1);
    }

    #[test]
    fn membership_change_writes_exactly_the_newly_toggled_tiles() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        update(
            &mut document,
            &items,
            &mut selection,
            Rect::new(2, 2, 10, 10),
        );
        let before = document.writes;
        // x 2..42 hits item-000, item-001 and item-002; only the last two are new.
        update(
            &mut document,
            &items,
            &mut selection,
            Rect::new(2, 2, 40, 10),
        );
        assert_eq!(selection.selected().len(), 3);
        assert_eq!(
            document.writes - before,
            2,
            "one write per newly toggled tile"
        );
    }

    #[test]
    fn compositor_band_leaves_the_document_node_untouched() {
        let mut document = CountingDoc::default();
        let mut link = link_with(true);
        let first = Rect::new(0, 0, 50, 50);
        paint_overlay(&mut document, &mut link, Some(first)).expect("begin");
        paint_overlay(&mut document, &mut link, Some(Rect::new(0, 0, 60, 70))).expect("move");
        paint_overlay(&mut document, &mut link, Some(Rect::new(0, 0, 70, 90))).expect("move");
        paint_overlay(&mut document, &mut link, None).expect("end");
        assert_eq!(
            document.writes, 0,
            "compositor-drawn band never writes desktop-selection"
        );
        assert!(
            matches!(link.log.first(), Some(MarqueeWireAction::Begin(r)) if *r == first),
            "Begin goes over the bus first"
        );
        assert!(
            matches!(link.log.last(), Some(MarqueeWireAction::End)),
            "End is never deferred"
        );
    }

    #[test]
    fn unchanged_overlay_geometry_is_not_resent_over_the_bus() {
        let mut document = CountingDoc::default();
        let mut link = link_with(true);
        let rect = Rect::new(0, 0, 50, 50);
        for _ in 0..50 {
            paint_overlay(&mut document, &mut link, Some(rect)).expect("same rect");
        }
        assert_eq!(
            link.log.len(),
            1,
            "only the Begin; identical rects are not re-sent"
        );
        assert_eq!(document.writes, 0);
    }

    #[test]
    fn fallback_node_still_moves_and_hides_without_capability() {
        let mut document = CountingDoc::default();
        let mut link = link_with(false);
        paint_overlay(&mut document, &mut link, Some(Rect::new(0, 0, 50, 50))).expect("show");
        assert_eq!(document.writes, 3, "show, position, size");
        paint_overlay(&mut document, &mut link, Some(Rect::new(5, 5, 60, 60))).expect("move");
        assert_eq!(
            document.writes, 5,
            "move and resize only; the node stays shown"
        );
        paint_overlay(&mut document, &mut link, None).expect("hide");
        assert_eq!(document.writes, 6, "hide once");
        paint_overlay(&mut document, &mut link, None).expect("hide again");
        assert_eq!(document.writes, 6, "a hidden node is not hidden again");
        assert!(link.log.is_empty(), "no bus traffic without the capability");
    }

    #[test]
    fn capability_arriving_after_fallback_hides_the_node_once() {
        let mut document = CountingDoc::default();
        let mut link = link_with(false);
        paint_overlay(&mut document, &mut link, Some(Rect::new(0, 0, 50, 50))).expect("show");
        assert!(link.node_visible);
        link.capable = Some(true);
        paint_overlay(&mut document, &mut link, Some(Rect::new(0, 0, 60, 60))).expect("handover");
        assert_eq!(document.writes, 4, "exactly one hide on handover");
        assert!(!link.node_visible);
        paint_overlay(&mut document, &mut link, Some(Rect::new(0, 0, 70, 70))).expect("band");
        assert_eq!(
            document.writes, 4,
            "no further document writes under the capability"
        );
    }

    fn test_accent() -> UiColor {
        UiColor {
            r: 61,
            g: 91,
            b: 255,
            a: 51,
        }
    }

    fn update(
        document: &mut CountingDoc,
        items: &[RubberItem],
        selection: &mut SelectionModel,
        rect: Rect,
    ) {
        update_rubber_selection(document, items, selection, &mut None, rect, test_accent())
            .expect("rubber update");
    }

    #[test]
    fn marquee_empty_and_filled_write_only_hit_tiles() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let empty = Rect::new(199, 199, 1, 1);
        let filled = Rect::new(0, 0, 200, 200);

        update(&mut document, &items, &mut selection, empty);
        assert!(selection.selected().is_empty());
        assert_eq!(document.writes, 0, "empty marquee writes nothing");

        update(&mut document, &items, &mut selection, filled);
        assert_eq!(selection.selected().len(), 100);
        assert_eq!(document.writes, 100, "one border write per hit tile");
        assert_eq!(
            document.fills, 0,
            "selection is outline-only: no fill writes"
        );

        update(&mut document, &items, &mut selection, empty);
        assert!(selection.selected().is_empty());
        assert_eq!(
            document.writes, 200,
            "clearing writes one border clear per tile"
        );
        assert_eq!(document.fills, 0, "clearing never touches the fill");
        eprintln!("BENCH marquee_empty_filled_writes={}", document.writes);
    }

    #[test]
    fn gated_burst_ends_on_the_exact_final_selection_via_the_trailing_wake() {
        use std::time::{Duration, Instant};
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let mut gate = RubberGate::default();
        let mut pending: Option<Rect> = None;
        let t0 = Instant::now();
        let rect_at = |step: i32| Rect::new(step * 2, 0, 50, 200);
        let mut applies = 0usize;
        // 200 motion events 0.5 ms apart; each stages its rect and runs the flush step.
        for step in 0..200 {
            let now = t0 + Duration::from_micros(500 * step as u64);
            pending = Some(rect_at(step));
            if let Some(rect) = take_due_point(&mut pending, &mut gate, now) {
                update(&mut document, &items, &mut selection, rect);
                applies += 1;
            }
        }
        assert!(
            pending.is_some(),
            "the newest point waits for the trailing wake"
        );
        let wake = gate.next_due().expect("a deferred point has a wake");
        assert!(
            wake > t0 + Duration::from_micros(500 * 199),
            "wake is after the last event"
        );
        let rect = take_due_point(&mut pending, &mut gate, wake).expect("trailing apply");
        update(&mut document, &items, &mut selection, rect);
        applies += 1;
        assert!(pending.is_none());
        assert!(
            applies <= 8,
            "200 events in ~100 ms apply at frame rate, got {applies}"
        );
        assert_eq!(
            selection.selected(),
            &reference_hits(&items, rect_at(199)),
            "the final selection is exact after the burst"
        );
    }

    #[test]
    fn trailing_flush_delivers_the_newest_deferred_point_exactly_once() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut gate = RubberGate::default();
        let mut pending = Some(1);
        assert_eq!(
            take_due_point(&mut pending, &mut gate, t0),
            Some(1),
            "leading edge"
        );
        pending = Some(2);
        assert_eq!(
            take_due_point(&mut pending, &mut gate, t0 + Duration::from_millis(5)),
            None
        );
        pending = Some(3);
        assert_eq!(gate.next_due(), Some(t0 + MARQUEE_UPDATE_INTERVAL));
        assert_eq!(
            take_due_point(&mut pending, &mut gate, t0 + Duration::from_millis(15)),
            None,
            "not due inside the interval"
        );
        assert_eq!(
            take_due_point(&mut pending, &mut gate, t0 + MARQUEE_UPDATE_INTERVAL),
            Some(3),
            "the newest point is delivered, the older one is replaced"
        );
        assert_eq!(
            take_due_point(&mut pending, &mut gate, t0 + Duration::from_millis(100)),
            None,
            "nothing pending, nothing to deliver"
        );
    }

    #[test]
    fn gated_steps_with_unchanged_membership_write_nothing() {
        use std::time::{Duration, Instant};
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let mut gate = RubberGate::default();
        let mut pending: Option<Rect> = None;
        let t0 = Instant::now();
        update(
            &mut document,
            &items,
            &mut selection,
            Rect::new(2, 2, 10, 10),
        );
        let before = document.writes;
        // Moves and resizes inside item-000 for 100 ms of events: membership never changes.
        for step in 0..200i32 {
            let now = t0 + Duration::from_micros(500 * step as u64);
            pending = Some(Rect::new(2 + step % 3, 2 + step % 2, 10, 10 - step % 4));
            if let Some(rect) = take_due_point(&mut pending, &mut gate, now) {
                update(&mut document, &items, &mut selection, rect);
            }
        }
        assert_eq!(
            document.writes, before,
            "unchanged membership writes no tile"
        );
        assert_eq!(selection.selected().len(), 1);
    }

    #[test]
    fn marquee_keeps_outline_snapshot_in_step_so_sync_does_not_rewrite() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let mut visuals = Some(SelectionVisuals {
            accent: test_accent(),
            selected: BTreeSet::new(),
        });
        let filled = Rect::new(0, 0, 200, 200);
        update_rubber_selection(
            &mut document,
            &items,
            &mut selection,
            &mut visuals,
            filled,
            test_accent(),
        )
        .expect("rubber update");
        let snapshot = visuals.as_ref().expect("snapshot kept on success");
        assert_eq!(
            &snapshot.selected,
            selection.selected(),
            "snapshot tracks every toggle, so a following sync sees no change"
        );

        // A band that moves across tiles keeps the snapshot equal after every step.
        for step in 0..60 {
            let rect = Rect::new(step * 3, 0, 40, 20);
            update_rubber_selection(
                &mut document,
                &items,
                &mut selection,
                &mut visuals,
                rect,
                test_accent(),
            )
            .expect("rubber step");
            assert_eq!(
                &visuals.as_ref().expect("kept").selected,
                selection.selected()
            );
        }
    }

    #[test]
    fn marquee_failed_tile_write_drops_snapshot_for_full_repaint() {
        struct FailingDoc;
        impl UiDocumentAccess for FailingDoc {
            fn text(&mut self, _id: &str, _text: String) -> Result<(), String> {
                Ok(())
            }
            fn image_rgb8(&mut self, _id: &str, _image: RuntimeImage) -> Result<(), String> {
                Ok(())
            }
            fn image_rgba8(&mut self, _id: &str, _image: RuntimeImage) -> Result<(), String> {
                Ok(())
            }
            fn visible(&mut self, _id: &str, _visible: bool) -> Result<(), String> {
                Ok(())
            }
            fn toggle(&mut self, _t: &str, _k: &str, _c: bool) -> Result<(), String> {
                Ok(())
            }
            fn position(&mut self, _id: &str, _l: f32, _t: f32) -> Result<(), String> {
                Ok(())
            }
            fn size(&mut self, _id: &str, _w: f32, _h: f32) -> Result<(), String> {
                Ok(())
            }
            fn background(&mut self, _id: &str, _color: UiColor) -> Result<(), String> {
                Ok(())
            }
            fn border(&mut self, _id: &str, _color: UiColor) -> Result<(), String> {
                Err("refused".to_owned())
            }
            fn foreground(&mut self, _id: &str, _color: UiColor) -> Result<(), String> {
                Ok(())
            }
            fn background_clear(&mut self, _id: &str) -> Result<(), String> {
                Ok(())
            }
            fn border_clear(&mut self, _id: &str) -> Result<(), String> {
                Ok(())
            }
            fn foreground_clear(&mut self, _id: &str) -> Result<(), String> {
                Ok(())
            }
            fn font_size(&mut self, _id: &str, _size: f32) -> Result<(), String> {
                Ok(())
            }
            fn font_weight(&mut self, _id: &str, _weight: u16) -> Result<(), String> {
                Ok(())
            }
            fn overflow(
                &mut self,
                _id: &str,
                _x: flamewm_ui_document::Overflow,
                _y: flamewm_ui_document::Overflow,
            ) -> Result<(), String> {
                Ok(())
            }
            fn layer(
                &mut self,
                _id: &str,
                _layer: flamewm_ui_core::style::UiLayer,
            ) -> Result<(), String> {
                Ok(())
            }
        }
        let items = grid_items();
        let mut selection = SelectionModel::default();
        let mut visuals = Some(SelectionVisuals {
            accent: test_accent(),
            selected: BTreeSet::new(),
        });
        let result = update_rubber_selection(
            &mut FailingDoc,
            &items,
            &mut selection,
            &mut visuals,
            Rect::new(0, 0, 200, 200),
            test_accent(),
        );
        assert!(result.is_err());
        assert!(
            visuals.is_none(),
            "a refused write forces a full repaint next sync"
        );
    }

    #[test]
    fn marquee_fast_reversal_matches_hit_test_and_skips_stable_tiles() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let mut stable_steps = 0usize;
        let mut changed_steps = 0usize;

        for step in (0..60).chain((0..60).rev()) {
            let rect = Rect::new(step * 2, 0, 40, 20);
            let before = document.writes;
            update(&mut document, &items, &mut selection, rect);
            match document.writes - before {
                0 => stable_steps += 1,
                n => {
                    assert!(n >= 1, "a changed step writes its tiles");
                    assert_eq!(document.fills, 0, "outline-only selection never fills");
                    changed_steps += 1;
                }
            }
            let mut reference = SelectionModel::default();
            reference.set_rubber(rect);
            let expected =
                reference.hit_test(items.iter().map(|item| (item.id.as_str(), item.rect)));
            assert_eq!(selection.selected(), &expected, "step {step}");
        }
        assert!(
            stable_steps > 0,
            "a moving rect with an unchanged hit set must not write"
        );
        assert!(changed_steps > 0, "the sweep must cross real hits");
        eprintln!(
            "BENCH marquee_reversal_stable_steps={stable_steps} changed_steps={changed_steps}"
        );
    }

    #[test]
    fn marquee_repeated_identical_motion_writes_nothing() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let rect = Rect::new(0, 0, 50, 50);

        update(&mut document, &items, &mut selection, rect);
        let settled = document.writes;
        assert!(settled > 0);
        for _ in 0..100 {
            update(&mut document, &items, &mut selection, rect);
        }
        assert_eq!(
            document.writes, settled,
            "identical motion must not touch the document"
        );
        assert_eq!(selection.rubber(), Some(rect));
        eprintln!("BENCH marquee_repeated_motion_writes_after_settle=0 total={settled}");
    }

    #[test]
    fn marquee_noop_increments_noop_and_not_write_counter() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let rect = Rect::new(0, 0, 50, 50);

        crate::entry::profiling::rubber_probe_reset();
        update(&mut document, &items, &mut selection, rect);
        let first = crate::entry::profiling::rubber_probe_counts();
        assert_eq!(first[0], 0, "first update performs a full hit scan");
        assert_eq!(first[1], 0, "first update is not an equal-rect no-op");
        assert!(first[2] > 0, "first sweep changes membership");
        assert_eq!(first[3], document.writes as u64, "one counter per write");

        let settled_writes = document.writes;
        let settled_toggles = first[2];
        update(&mut document, &items, &mut selection, rect);
        let second = crate::entry::profiling::rubber_probe_counts();
        assert_eq!(second[1], first[1] + 1, "equal rect increments noop once");
        assert_eq!(second[0], first[0] + 1, "equal rect avoids one full scan");
        assert_eq!(
            second[2], settled_toggles,
            "no-op must not change membership"
        );
        assert_eq!(second[3], settled_writes as u64, "no-op writes nothing");
        eprintln!(
            "BENCH marquee_counter_probe noop={} scan={} toggle={} write={}",
            second[1], second[0], second[2], second[3]
        );
    }

    #[test]
    fn marquee_partial_overlap_toggles_only_crossed_tiles() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        // Preselect a strip; the new rect crosses some of it and leaves the rest alone.
        for id in ["item-000", "item-001", "item-002", "item-010", "item-011"] {
            selection.select(id);
        }
        let rect = Rect::new(35, 5, 20, 30);
        let before = document.writes;
        update(&mut document, &items, &mut selection, rect);

        let mut reference = SelectionModel::default();
        for id in ["item-000", "item-001", "item-002", "item-010", "item-011"] {
            reference.select(id);
        }
        reference.set_rubber(rect);
        let expected = reference.hit_test(items.iter().map(|item| (item.id.as_str(), item.rect)));
        assert_eq!(selection.selected(), &expected);
        assert!(expected.contains("item-001") && expected.contains("item-002"));
        assert!(!expected.contains("item-000") && !expected.contains("item-010"));
        assert_eq!(
            document.writes - before,
            3,
            "three crossed tiles, one outline write each (selection is outline-only)"
        );
        eprintln!("BENCH marquee_overlap_writes={}", document.writes - before);
    }

    #[test]
    fn marquee_release_on_applied_rect_keeps_selection_without_rewrite() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let rect = Rect::new(0, 0, 40, 40);

        update(&mut document, &items, &mut selection, rect);
        let selected = selection.selected().clone();
        let after_motion = document.writes;

        // The release path calls `apply_rubber_hits` again with the final pointer rect.
        update(&mut document, &items, &mut selection, rect);
        assert_eq!(
            document.writes, after_motion,
            "release must not repeat the hit scan"
        );
        selection.clear_rubber();
        assert_eq!(selection.rubber(), None);
        assert_eq!(
            selection.selected(),
            &selected,
            "final click keeps its selection"
        );
        eprintln!(
            "BENCH marquee_release_extra_writes={}",
            document.writes - after_motion
        );
    }

    /// A wide, irregular layout of 128 items (the `SLOT_COUNT` slot table limit) spread over about
    /// 2000 x 1000 px, so a band touches only a few buckets and most items are far from any step.
    fn wide_items() -> Vec<RubberItem> {
        freeze(
            (0_usize..128)
                .map(|i| {
                    (
                        projection::item_slot_id(i),
                        format!("item-{i:03}"),
                        Rect::new(
                            ((i % 16) * 130) as i32 - 60 + ((i * 7) % 11) as i32,
                            ((i / 16) * 130) as i32 - 30 + ((i * 5) % 9) as i32,
                            16 + (i % 7) as i32 * 9,
                            16 + (i % 5) as i32 * 13,
                        ),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn incremental_steps_match_a_full_scan_on_an_irregular_layout() {
        let items = wide_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        // A stale selection outside the band: the first step must clear it like a full scan.
        selection.select("item-127");
        for step in 0..300_i32 {
            let rect = Rect::new(
                (step * 7) % 1000 - 200,
                (step * 11) % 700 - 60,
                1 + (step * 13) % 260,
                1 + (step * 5) % 180,
            );
            update(&mut document, &items, &mut selection, rect);
            assert_eq!(
                selection.selected(),
                &reference_hits(&items, rect),
                "step {step} rect {rect:?}"
            );
        }
    }

    #[test]
    fn a_small_step_visits_only_items_near_the_band_edge() {
        let items = wide_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        update(
            &mut document,
            &items,
            &mut selection,
            Rect::new(0, 0, 50, 50),
        );
        let touched = items[0]
            .gesture
            .touched(Rect::new(0, 0, 50, 50), Rect::new(1, 0, 50, 50));
        assert!(
            touched.len() < 40,
            "a one-px step visited {} of 128 items",
            touched.len()
        );
        // The step itself still matches the reference.
        update(
            &mut document,
            &items,
            &mut selection,
            Rect::new(1, 0, 50, 50),
        );
        assert_eq!(
            selection.selected(),
            &reference_hits(&items, Rect::new(1, 0, 50, 50))
        );
        eprintln!("BENCH rubber_one_px_step_touched={} of 128", touched.len());
    }

    #[test]
    fn a_layout_change_mid_gesture_retests_every_item_once() {
        let before = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let rect = Rect::new(0, 0, 60, 60);
        update(&mut document, &before, &mut selection, rect);
        // Refresh replaces the snapshot: the same band now hits a different set.
        let after = freeze(
            before
                .iter()
                .map(|item| {
                    (
                        item.slot,
                        item.id.clone(),
                        Rect::new(
                            item.rect.x + 90,
                            item.rect.y,
                            item.rect.width,
                            item.rect.height,
                        ),
                    )
                })
                .collect(),
        );
        update(&mut document, &after, &mut selection, rect);
        assert_eq!(selection.selected(), &reference_hits(&after, rect));
    }

    #[test]
    fn a_selection_changed_outside_the_band_forces_a_full_pass() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let rect = Rect::new(0, 0, 60, 60);
        update(&mut document, &items, &mut selection, rect);
        selection.select("item-099");
        update(&mut document, &items, &mut selection, rect);
        assert!(
            !selection.selected().contains("item-099"),
            "an item outside the band is cleared, as in a full scan"
        );
        assert_eq!(selection.selected(), &reference_hits(&items, rect));
    }

    #[test]
    fn a_same_size_selection_swap_is_retested_even_at_an_equal_rect() {
        let items = grid_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        let rect = Rect::new(0, 0, 60, 60);
        update(&mut document, &items, &mut selection, rect);
        assert!(selection.selected().contains("item-000"));
        // Swap one id for another outside the band: the count stays the same.
        selection.deselect("item-000");
        selection.select("item-099");
        assert_eq!(
            selection.selected().len(),
            reference_hits(&items, rect).len()
        );
        // Equal rect must not short-circuit on the stale basis.
        update(&mut document, &items, &mut selection, rect);
        assert_eq!(selection.selected(), &reference_hits(&items, rect));
        assert!(!selection.selected().contains("item-099"));
        assert!(selection.selected().contains("item-000"));
    }

    #[test]
    fn a_motion_costs_no_full_pass_and_an_outside_change_costs_exactly_one() {
        let items = wide_items();
        let mut document = CountingDoc::default();
        let mut selection = SelectionModel::default();
        FULL_PASSES.with(|count| count.set(0));

        update(
            &mut document,
            &items,
            &mut selection,
            Rect::new(0, 0, 50, 50),
        );
        assert_eq!(FULL_PASSES.with(Cell::get), 1, "gesture start has no basis");
        let mut last = Rect::new(0, 0, 50, 50);
        for step in 1..60_i32 {
            last = Rect::new(step, step % 7, 50, 50);
            update(&mut document, &items, &mut selection, last);
        }
        assert_eq!(
            FULL_PASSES.with(Cell::get),
            1,
            "every motion step reuses the basis and visits only nearby items"
        );
        update(&mut document, &items, &mut selection, last);
        assert_eq!(FULL_PASSES.with(Cell::get), 1, "an equal rect is a no-op");

        selection.select("item-127");
        update(&mut document, &items, &mut selection, last);
        assert_eq!(
            FULL_PASSES.with(Cell::get),
            2,
            "one change outside the band costs exactly one full pass"
        );
        assert_eq!(selection.selected(), &reference_hits(&items, last));
    }

    #[test]
    fn a_failed_step_has_no_basis_and_the_next_step_is_exact() {
        let items = grid_items();
        let mut selection = SelectionModel::default();
        let rect = Rect::new(0, 0, 200, 200);
        let failed = diff_rubber_hits(&items, &mut selection, rect, |_, _| {
            Err("sync failed".to_owned())
        });
        assert!(failed.is_err());
        let mut document = CountingDoc::default();
        update(&mut document, &items, &mut selection, rect);
        assert_eq!(selection.selected(), &reference_hits(&items, rect));
    }

    #[test]
    fn bucket_index_never_misses_an_intersecting_pair() {
        let mut rects = Vec::new();
        for x in [-300, -128, -127, -1, 0, 1, 127, 128, 255, 300] {
            for y in [-130, 0, 127, 128, 300] {
                for w in [0, 1, 50, 128, 200] {
                    rects.push(Rect::new(x, y, w, w / 2));
                }
            }
        }
        for a in &rects {
            let keys_a: Vec<_> = bucket_keys(*a).collect();
            for b in &rects {
                if a.intersects(*b) {
                    assert!(
                        bucket_keys(*b).any(|key| keys_a.contains(&key)),
                        "{a:?} and {b:?} intersect but share no bucket"
                    );
                }
            }
        }
    }
}
