use super::*;
use crate::entry::settings_values::{accent_color, percent_alpha, setting_percent};

/// One model item's rubber target, frozen at gesture start. `slot` is the visual node id
/// (`desktop-item-{index}`), formatted once here instead of on every toggle.
pub(super) struct RubberItem {
    slot: &'static str,
    id: String,
    rect: Rect,
}

/// Projects every item once; the rubber gesture then tests against these frozen rects.
pub(super) fn rubber_snapshot(state: &DesktopState) -> Vec<RubberItem> {
    let cells = projected_cells(state);
    let mut items = Vec::with_capacity(cells.len());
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
        items.push(RubberItem {
            slot: projection::item_slot_id(index),
            id: item.id.clone(),
            rect: Rect::new(point.x, point.y, grid.cell_width, grid.cell_height),
        });
    }
    items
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

/// Moves the selection to `rubber`'s hit set by flipping only the items whose membership
/// changed (symmetric difference against the current selection). `on_toggle(slot, selected)`
/// runs once per changed item and is the only place visuals are mutated.
fn diff_rubber_hits(
    items: &[RubberItem],
    selection: &mut SelectionModel,
    rubber: Rect,
    mut on_toggle: impl FnMut(&str, bool) -> Result<(), String>,
) -> Result<(), String> {
    for item in items {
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
        on_toggle(item.slot, hit)?;
    }
    Ok(())
}

pub(super) fn apply_rubber_hits(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    rubber: Rect,
) -> Result<(), String> {
    // Resolve the selection style once per update, not once per toggled item.
    update_rubber_selection(
        document,
        &state.rubber_items,
        &mut state.selection,
        rubber,
        selection_style(&state.settings),
    )
}

/// Applies one rect against the frozen items. An equal rect is a complete no-op: its hit set,
/// selection and overlay are already current, so repeated identical motion and a trailing release
/// skip the full per-item scan instead of re-testing every tile.
pub(super) fn update_rubber_selection(
    document: &mut impl UiDocumentAccess,
    items: &[RubberItem],
    selection: &mut SelectionModel,
    rect: Rect,
    style: (u8, UiColor),
) -> Result<(), String> {
    if selection.rubber() == Some(rect) {
        rubber_scan_hit();
        rubber_noop_hit();
        return Ok(());
    }
    selection.set_rubber(rect);
    let (fill_alpha, accent) = style;
    let _scan = rubber_scan_point().start();
    diff_rubber_hits(items, selection, rect, |slot, selected| {
        sync_item_selection(document, slot, selected, fill_alpha, accent)
    })
}

fn selection_style(settings: &SettingsSnapshot) -> (u8, UiColor) {
    (
        percent_alpha(setting_percent(settings, "DesktopSelectionFillOpacity", 20)),
        accent_color(settings),
    )
}

fn sync_item_selection(
    document: &mut impl UiDocumentAccess,
    slot: &str,
    selected: bool,
    fill_alpha: u8,
    accent: UiColor,
) -> Result<(), String> {
    if selected {
        document.background(
            slot,
            UiColor {
                a: fill_alpha,
                ..accent
            },
        )?;
        rubber_write_hit();
        document.border(slot, UiColor { a: 0xdd, ..accent })?;
        rubber_write_hit();
        Ok(())
    } else {
        document.background_clear(slot)?;
        rubber_write_hit();
        document.border_clear(slot)?;
        rubber_write_hit();
        Ok(())
    }
}

/// Repaints the selected-tile chrome only for items whose selection state changed, or every
/// selected tile when the selection style changed. A sync whose inputs equal the last projected
/// snapshot issues no document writes and clones nothing.
pub(super) fn sync_selection_visuals(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let (fill_alpha, accent) = selection_style(&state.settings);
    let previous = std::mem::take(&mut state.selection_visuals);
    let style_changed = previous
        .as_ref()
        .is_none_or(|projected| projected.fill_alpha != fill_alpha || projected.accent != accent);
    if !style_changed
        && previous
            .as_ref()
            .is_some_and(|projected| projected.selected == *state.selection.selected())
    {
        state.selection_visuals = previous;
        return Ok(());
    }
    // First pass has no snapshot: rewrite every slot so the template's initial state is not
    // trusted, exactly like the previous unconditional pass.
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
        sync_item_selection(document, slot, selected, fill_alpha, accent)?;
    }
    let selected_now = state.selection.selected().clone();
    state.selection_visuals = Some(SelectionVisuals {
        fill_alpha,
        accent,
        selected: selected_now,
    });
    Ok(())
}

/// Minimum spacing between two outgoing band updates: one compositor frame. Only the wire is
/// coalesced; input handling still runs on every event.
pub(crate) const MARQUEE_UPDATE_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(16);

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
        let rect = self.pending?;
        if !self.shown || !self.due(now) {
            return None;
        }
        self.pending = None;
        Some(MarqueeWireAction::Update(rect))
    }

    /// When a deferred rect becomes due, so the caller can wake up for it.
    pub(crate) fn next_flush(&self) -> Option<std::time::Instant> {
        match (self.pending, self.last_sent) {
            (Some(_), Some(last)) => Some(last + MARQUEE_UPDATE_INTERVAL),
            _ => None,
        }
    }

    /// Records a sent action. A refused Begin or Update drops the band, so the next overlay
    /// begins again.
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
}

impl MarqueeLink {
    /// Reads the capability once per connection. A failed read counts as not capable.
    pub(crate) fn ensure_capable(&mut self) {
        if self.capable.is_some() {
            return;
        }
        let mut capable = false;
        if let Ok(client) =
            flamewm_control_dbus::ControlClient::connect(flamewm_dbus_reactor::BusKind::Session)
        {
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
        }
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

    fn execute(&mut self, action: MarqueeWireAction, now: std::time::Instant) {
        let request = match action {
            MarqueeWireAction::Begin(rect) => {
                flamewm_control_core::ControlRequest::DesktopMarqueeBegin { rect }
            }
            MarqueeWireAction::Update(rect) => {
                flamewm_control_core::ControlRequest::DesktopMarqueeUpdate { rect }
            }
            MarqueeWireAction::End => flamewm_control_core::ControlRequest::DesktopMarqueeEnd,
        };
        let sent = self.send(&request);
        self.wire.record(action, sent, now);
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
    if state.marquee.draws_band() {
        // The compositor draws the band: the document node stays hidden so it never draws twice.
        document.visible("desktop-selection", false)?;
        state.marquee.sync(overlay);
    } else {
        match overlay {
            Some(rect) => {
                if state.selection_overlay.is_none() {
                    document.visible("desktop-selection", true)?;
                }
                document.position("desktop-selection", rect.x as f32, rect.y as f32)?;
                document.size("desktop-selection", rect.width as f32, rect.height as f32)?;
            }
            None => document.visible("desktop-selection", false)?,
        }
    }
    state.selection_overlay = overlay;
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
}

#[cfg(test)]
mod rubber_tests {
    use super::*;

    fn grid_items() -> Vec<RubberItem> {
        (0_usize..100)
            .map(|i| RubberItem {
                slot: projection::item_slot_id(i),
                id: format!("item-{i:03}"),
                rect: Rect::new(((i % 10) * 20) as _, ((i / 10) * 20) as _, 16, 16),
            })
            .collect()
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

    fn test_style() -> (u8, UiColor) {
        (
            51,
            UiColor {
                r: 61,
                g: 91,
                b: 255,
                a: 51,
            },
        )
    }

    fn update(
        document: &mut CountingDoc,
        items: &[RubberItem],
        selection: &mut SelectionModel,
        rect: Rect,
    ) {
        update_rubber_selection(document, items, selection, rect, test_style())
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
        assert_eq!(
            document.writes, 200,
            "one background and one border per hit tile"
        );

        update(&mut document, &items, &mut selection, empty);
        assert!(selection.selected().is_empty());
        assert_eq!(document.writes, 400, "clearing writes two props per tile");
        eprintln!("BENCH marquee_empty_filled_writes={}", document.writes);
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
                    assert_eq!(n % 2, 0, "each tile takes a background and a border");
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
            6,
            "three crossed tiles, two writes each"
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
}
