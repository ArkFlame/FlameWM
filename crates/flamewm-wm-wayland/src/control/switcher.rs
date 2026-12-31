//! Alt+Tab switcher and new-popup focus handling.

use super::*;
use crate::popup_grab::newest_keyboard_popup;
use flamewm_api::switcher::SwitcherThumb;
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

/// Most previews kept across opens. Matches `MAX_THUMBS` in the X11 path
/// (`crates/flamewm-wm-x11/src/wm/switcher_thumbs.rs`).
const THUMB_CAP: usize = 24;

/// Previews captured eagerly at open. Every other window is captured lazily, when it becomes the
/// highlighted entry, so a long list costs no readbacks it never shows.
const EAGER_CAPTURES: usize = 4;

/// Below this many entries a linear scan beats building an id index (and allocating it).
const INDEX_THRESHOLD: usize = 8;

/// Sentinel entry for the virtual Desktop row. It is appended after every real window, has no
/// preview and no capture, and selecting it reveals the desktop (`reveal_desktop`) instead of
/// focusing a window. `WindowId::MAX` is never a model id.
pub(crate) const DESKTOP_ENTRY: WindowId = WindowId::MAX;

/// Title the shell shows on the Desktop row.
const DESKTOP_TITLE: &str = "Desktop";

/// The switcher list for `windows` (MRU order): empty when there is no window to show, otherwise
/// every window followed by the Desktop row, so one window still has a target.
fn switcher_list(mut windows: Vec<WindowId>) -> Vec<WindowId> {
    if !windows.is_empty() {
        windows.push(DESKTOP_ENTRY);
    }
    windows
}

/// Shortest gap between two captures of one window while the switcher is open. Repaints inside it
/// wait for the next due moment, so a busy client cannot cost a readback per commit.
const MIN_REFRESH: Duration = Duration::from_millis(200);

/// Preview cache shared by every open. Last capture wins and the oldest capture is evicted at
/// `THUMB_CAP`, so a minimised or other-workspace window keeps its last frame across opens. The
/// bound keeps the memory fixed (about 1.5 MiB at the 160x100 box).
#[derive(Default)]
pub(super) struct ThumbCache {
    /// Oldest capture first, with its capture time. A repeat `store` for a window moves it to the back.
    slots: VecDeque<(WindowId, Instant, SwitcherThumb)>,
    /// Windows whose preview this open already sent, so later publishes send a reference only.
    /// A set: membership is the only question asked, and a list made each publish quadratic.
    announced: HashSet<WindowId>,
    /// Set while the session is locked: no pixels may be stored or published.
    locked: bool,
}

/// Process-wide preview generations. Unique across opens, so the shell's pixel cache never serves
/// one window's pixels for another window of a later open.
static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The shared empty pixel buffer a reference publish carries: an `Arc` clone instead of a fresh
/// allocation for every entry on every publish.
fn empty_pixels() -> std::sync::Arc<Vec<u8>> {
    static EMPTY: std::sync::OnceLock<std::sync::Arc<Vec<u8>>> = std::sync::OnceLock::new();
    std::sync::Arc::clone(EMPTY.get_or_init(|| std::sync::Arc::new(Vec::new())))
}

impl ThumbCache {
    /// Drops every pre-lock preview and blocks captures and publishes until `unlock`.
    pub(super) fn lock(&mut self) {
        *self = Self::default();
        self.locked = true;
    }

    /// Resumes previews after unlock; the next capture fills the empty cache.
    pub(super) fn unlock(&mut self) {
        self.locked = false;
    }

    /// Keeps `thumb` as the preview for `id`. Wire references and malformed or empty buffers are
    /// refused, so the entry keeps its `title` and `app_id` row. Evicts the oldest preview at `THUMB_CAP`.
    /// A preview with generation `0` (untracked) gets a fresh generation here.
    pub(super) fn store(&mut self, id: WindowId, mut thumb: SwitcherThumb) -> bool {
        if self.locked
            || thumb.is_reference()
            || !thumb.is_well_formed()
            || thumb.width == 0
            || thumb.height == 0
        {
            return false;
        }
        if thumb.generation == 0 {
            thumb.generation =
                NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        }
        self.slots.retain(|(known, _, _)| *known != id);
        self.announced.remove(&id);
        if self.slots.len() == THUMB_CAP {
            self.slots.pop_front();
        }
        self.slots.push_back((id, Instant::now(), thumb));
        true
    }

    /// Starts a new open: every kept preview's pixels are sent once again, so no open relies on
    /// pixels a previous open sent.
    pub(super) fn begin_open(&mut self) {
        self.announced.clear();
    }

    /// True when `id` has no preview yet or its last capture is at least `MIN_REFRESH` old.
    fn refresh_due(&self, id: WindowId, now: Instant) -> bool {
        self.slots
            .iter()
            .find(|(known, _, _)| *known == id)
            .is_none_or(|(_, captured, _)| now.duration_since(*captured) >= MIN_REFRESH)
    }

    /// The preview to publish for `id`, if one was stored for this open. The first publish carries
    /// pixels; later ones send the same generation without pixels, so a Tab press does not resend
    /// every preview.
    pub(super) fn wire(&mut self, id: WindowId) -> Option<SwitcherThumb> {
        if self.locked {
            return None;
        }
        let (_, _, thumb) = self.slots.iter().find(|(known, _, _)| *known == id)?;
        if self.announced.contains(&id) {
            return Some(SwitcherThumb {
                width: thumb.width,
                height: thumb.height,
                generation: thumb.generation,
                rgba: empty_pixels(),
            });
        }
        self.announced.insert(id);
        Some(thumb.clone())
    }
}

/// Alt+Tab state while the switcher is open: the window order, the highlighted entry and the captures.
pub(super) struct Switcher {
    order: Vec<WindowId>,
    selected: usize,
    /// Windows whose preview the render path still has to capture, in switcher order.
    pending: VecDeque<WindowId>,
    /// Listed windows that repainted while open. Only the highlighted one is kept; it is re-queued
    /// once `MIN_REFRESH` has passed.
    dirty: Vec<WindowId>,
    /// The window focused when the switcher opened. Its preview is never captured or refreshed here.
    origin: Option<WindowId>,
    /// A preview was stored since the last publish; `flush_switcher_thumbs` emits once per frame.
    emit_due: bool,
}

/// What `emit_switcher` publishes: window order, highlighted index, and one optional preview per entry.
type SwitcherView = (Vec<WindowId>, usize, Vec<Option<SwitcherThumb>>);

/// Eager previews queued at open: the first `EAGER_CAPTURES` visible windows in switcher order,
/// skipping the Desktop row, the window focused at open and hidden windows (minimised or on another
/// workspace, which keep the frame they had when last visible).
fn capture_queue(
    order: &[WindowId],
    origin: Option<WindowId>,
    hidden: impl Fn(WindowId) -> bool,
) -> VecDeque<WindowId> {
    order
        .iter()
        .copied()
        .filter(|id| *id != DESKTOP_ENTRY && Some(*id) != origin && !hidden(*id))
        .take(EAGER_CAPTURES)
        .collect()
}

/// Pure rule: a capture is wanted for `id` when it is a real window other than the origin and its
/// preview is missing or due (`refresh_due`, see `ThumbCache::refresh_due`).
fn capture_wanted(id: WindowId, origin: Option<WindowId>, refresh_due: bool) -> bool {
    id != DESKTOP_ENTRY && Some(id) != origin && refresh_due
}

impl Switcher {
    /// The list `emit_switcher` publishes. Takes the cache `&mut` because a preview is marked announced when sent.
    fn view(&self, cache: &mut ThumbCache) -> SwitcherView {
        let thumbs = self.order.iter().map(|id| cache.wire(*id)).collect();
        (self.order.clone(), self.selected, thumbs)
    }

    /// Queues a capture for the highlighted entry when it has none fresh. A queued highlight moves to
    /// the front, so the window under the highlight is captured before the eager backlog.
    fn queue_highlight(&mut self, cache: &ThumbCache, now: Instant) {
        let Some(id) = self.order.get(self.selected).copied() else {
            return;
        };
        if !capture_wanted(id, self.origin, cache.refresh_due(id, now)) {
            return;
        }
        self.pending.retain(|queued| *queued != id);
        self.pending.push_front(id);
    }
}

/// Shows the desktop by hiding the visible windows through the show-desktop toggle, which keeps
/// the hidden set so a later pick restores exactly those windows. Nothing is closed. A desktop
/// that is already shown stays shown.
fn reveal_desktop(state: &mut State) {
    // A visible fullscreen window is minimised like any other. Minimising sets only `minimized`, so
    // its `mode` stays Fullscreen and restore brings it back fullscreen with no mode change. The
    // refocus and capture transition below release the game's keyboard focus and pointer capture.
    if !state.model.show_desktop_shown() {
        state.model.toggle_show_desktop();
    }
    // The hidden windows leave the stack, so the focused one (minimised by the toggle) must lose the
    // keyboard too: otherwise the old window keeps its lock, its capture and the hidden cursor.
    // Same order as the show-desktop shortcut (toggle, then refocus), plus the capture transition.
    state.refocus();
    state.capture_owner_transition();
    state.request_redraw();
}

/// Ends a shown desktop before a window is focused, restoring the windows it hid.
fn leave_desktop(state: &mut State) {
    if state.model.show_desktop_shown() {
        state.model.toggle_show_desktop();
        state.request_redraw();
    }
}

/// Highlight after opening. Forward lands on the second window, the one a Tab returns to; reverse
/// (Alt+Shift+Tab) lands on the least recent window at the end of the list.
fn open_selection(len: usize, reverse: bool) -> usize {
    if reverse {
        len.saturating_sub(1)
    } else {
        1.min(len.saturating_sub(1))
    }
}

/// Highlight after one more press, wrapping over `len` entries in the press direction.
fn advance_selection(selected: usize, len: usize, reverse: bool) -> usize {
    match len {
        0 => 0,
        _ if reverse => (selected + len - 1) % len,
        _ => (selected + 1) % len,
    }
}

/// Drops entries whose window no longer exists (destroyed mid-switch). The highlight stays on the
/// same window when it survives; otherwise it clamps into the shorter list.
fn prune_gone(switcher: &mut Switcher, exists: impl Fn(WindowId) -> bool) {
    let highlighted = switcher.order.get(switcher.selected).copied();
    switcher.order.retain(|id| exists(*id));
    switcher.pending.retain(|id| exists(*id));
    switcher.dirty.retain(|id| exists(*id));
    switcher.selected = highlighted
        .and_then(|id| switcher.order.iter().position(|known| *known == id))
        .unwrap_or_else(|| {
            let clamped = switcher
                .selected
                .min(switcher.order.len().saturating_sub(1));
            // The Desktop row is last. A lost highlight must not land on it (it hides every window
            // when committed), so the real window above it takes the highlight, as in the X11 prune.
            if switcher.order.get(clamped) == Some(&DESKTOP_ENTRY) && clamped > 0 {
                clamped - 1
            } else {
                clamped
            }
        });
}

/// The switcher opens only on an unlocked session: a lock shows no window titles and no previews.
const fn switcher_may_open(session_locked: bool) -> bool {
    !session_locked
}

/// True while the list still names a real window. The Desktop row alone is not a target.
fn switcher_has_window(order: &[WindowId]) -> bool {
    order.iter().any(|id| *id != DESKTOP_ENTRY)
}

impl State {
    /// Output-sized bound `(x, y, w, h)` of the Alt+Tab card, in layout coordinates. Retained for
    /// the single-output bound tests: the shell now paints the card on every active output, so the
    /// scanout veto holds on every output whenever the switcher is open.
    #[cfg(feature = "drm")]
    #[allow(dead_code)]
    pub(crate) fn switcher_card_bound(&self) -> Option<(i32, i32, i32, i32)> {
        let focused = self.focused?;
        let window = self.model.get(focused)?;
        // Same output list the veto's `output_rect_on` reads: the placed row, or the single output.
        // An empty `layout_outputs` falls back to `[output_rect()]`; only an empty `pointer_layout` yields no bound.
        let single = [self.output_rect()];
        let outputs: &[crate::model::Rect] = if self.layout_outputs.is_empty() {
            &single
        } else {
            &self.pointer_layout
        };
        card_bound_for_focus(
            window.mode == crate::model::Mode::Fullscreen,
            window.rect,
            outputs,
        )
    }
}

/// Pure core of [`State::switcher_card_bound`]. A fullscreen focus yields the rect of the output the
/// focused window overlaps most (the card's output), so the card and the veto share one rect. Anything
/// else, or a focus that overlaps no listed output (missing from the snapshot), yields `None`: the
/// card may be anywhere, so the veto must hold.
#[cfg(feature = "drm")]
fn card_bound_for_focus(
    focused_fullscreen: bool,
    focus_rect: crate::model::Rect,
    outputs: &[crate::model::Rect],
) -> Option<(i32, i32, i32, i32)> {
    if !focused_fullscreen {
        return None;
    }
    let index = crate::output_layout::output_for_rect(outputs, focus_rect)?;
    let output = outputs[index];
    Some((output.x, output.y, output.w, output.h))
}

#[cfg(all(test, feature = "drm"))]
mod card_bound_tests {
    use super::card_bound_for_focus;
    use crate::model::Rect;
    use crate::scanout_overlay_veto::switcher_card_overlaps;

    const LEFT: Rect = Rect::new(0, 0, 1920, 1080);
    const RIGHT: Rect = Rect::new(1920, 0, 1920, 1080);

    #[test]
    fn non_fullscreen_focus_has_no_card_bound() {
        assert_eq!(card_bound_for_focus(false, RIGHT, &[LEFT, RIGHT]), None);
    }

    #[test]
    fn fullscreen_focus_bounds_the_card_to_its_output_rect() {
        assert_eq!(
            card_bound_for_focus(true, RIGHT, &[LEFT, RIGHT]),
            Some((1920, 0, 1920, 1080))
        );
    }

    #[test]
    fn card_output_is_the_only_vetoed_output() {
        let outputs = [LEFT, RIGHT];
        let bound = card_bound_for_focus(true, RIGHT, &outputs);
        assert!(switcher_card_overlaps(bound, (1920, 0, 1920, 1080)));
        assert!(!switcher_card_overlaps(bound, (0, 0, 1920, 1080)));
    }

    #[test]
    fn focus_missing_from_snapshot_fails_safe() {
        // Focus sits on no listed output: no bound, so the veto holds on every output.
        let bound = card_bound_for_focus(true, Rect::new(5000, 0, 10, 10), &[LEFT, RIGHT]);
        assert_eq!(bound, None);
        assert!(switcher_card_overlaps(bound, (0, 0, 1920, 1080)));
        assert_eq!(card_bound_for_focus(true, RIGHT, &[]), None);
    }

    #[test]
    fn straddling_rect_picks_the_output_with_larger_overlap() {
        // 120 px on LEFT, 280 px on RIGHT: RIGHT wins.
        let straddle = Rect::new(1800, 0, 400, 100);
        assert_eq!(
            card_bound_for_focus(true, straddle, &[LEFT, RIGHT]),
            Some((1920, 0, 1920, 1080))
        );
    }

    #[test]
    fn focus_lag_fullscreen_model_still_vetoes_its_output() {
        // Shell snapshot may still say non-fullscreen; the WM model (fullscreen) decides the veto.
        let bound = card_bound_for_focus(true, LEFT, &[LEFT, RIGHT]);
        assert!(switcher_card_overlaps(bound, (0, 0, 1920, 1080)));
    }
}

impl Service {
    /// Alt+Tab (`reverse` for Alt+Shift+Tab): the first press opens the switcher on the visible
    /// windows; each further press advances the highlight, and a further press shows the card at
    /// once. Nothing is focused until Alt is released.
    pub fn switcher_step(&self, state: &mut State, reverse: bool) {
        // A locked session shows no window list and no previews, so nothing may open over it.
        if !switcher_may_open(state.session_locked) {
            return;
        }
        // Alt+Tab and the Present Windows overview are two lists of the same windows: one overlay at a time.
        state.overview_close();
        let mut slot = self.switcher.borrow_mut();
        let mut thumbs = self.thumbs.borrow_mut();
        let mut opened_now = false;
        let immediate = if let Some(switcher) = slot.as_mut() {
            prune_gone(switcher, |id| {
                id == DESKTOP_ENTRY || state.model.get(id).is_some()
            });
            switcher.selected = advance_selection(switcher.selected, switcher.order.len(), reverse);
            switcher.queue_highlight(&thumbs, Instant::now());
            true
        } else {
            let order = switcher_list(
                state
                    .model
                    .switcher_order_in_scope(state.switcher_all_workspaces),
            );
            if order.is_empty() {
                return;
            }
            thumbs.begin_open();
            let origin = state.focused;
            let mut opened = Switcher {
                pending: capture_queue(&order, origin, |id| state.model.is_hidden(id)),
                selected: open_selection(order.len(), reverse),
                order,
                dirty: Vec::new(),
                origin,
                emit_due: false,
            };
            opened.queue_highlight(&thumbs, Instant::now());
            *slot = Some(opened);
            // Collected relative motion reaches the game before the switcher takes input.
            state.flush_relative_motion();
            // Pointer capture and constraints on managed windows are off while the switcher is up.
            state.switcher_active = true;
            opened_now = true;
            // The render path captures the queued previews on the next frame.
            state.request_redraw();
            // First open shows the title/icon card at once; previews arrive later.
            true
        };
        if slot
            .as_ref()
            .is_some_and(|switcher| switcher.order.is_empty())
        {
            *slot = None;
            drop(slot);
            drop(thumbs);
            self.emit_switcher(None, false);
            return;
        }
        let view: Option<SwitcherView> = slot.as_ref().map(|switcher| switcher.view(&mut thumbs));
        drop(slot);
        drop(thumbs);
        if opened_now {
            // The owner transition re-syncs capture now that the switcher is open (it reads the flag).
            state.capture_owner_transition();
        }
        self.emit_switcher(view, immediate);
    }

    /// Escape while the switcher is open: closes it without activating anything. True when a
    /// switcher was open, so the caller consumes the key and the game never sees it.
    pub(crate) fn cancel_open_switcher(&self) -> bool {
        let open = self.switcher_open();
        if open {
            self.cancel_switcher();
        }
        open
    }

    /// Remembers the one window the taskbar tooltip wants a picture of.
    pub(crate) fn want_window_preview(&self, id: WindowId) {
        self.preview_wanted.set(Some(id));
    }

    pub(crate) fn take_window_preview(&self) -> Option<WindowId> {
        self.preview_wanted.take()
    }

    /// Sends the tooltip picture. The shell matches it to its hover by window id.
    pub(crate) fn emit_window_preview(&self, id: WindowId, thumb: SwitcherThumb) {
        let signal = ControlSignal::WindowPreview {
            window_id: id,
            entry: SwitcherEntry {
                title: String::new(),
                app_id: String::new(),
                thumb: Some(thumb),
                minimised: false,
                other_workspace: false,
            },
        };
        if let Err(error) = self.server.emit_signal_owned(signal) {
            flamewm_api::diag_eprintln!("flamewm-wayland: preview signal failed: {error}");
        }
    }

    /// Next window whose preview the render path should capture, or `None` when none is queued.
    pub(crate) fn next_switcher_capture(&self) -> Option<WindowId> {
        self.switcher.borrow_mut().as_mut()?.pending.pop_front()
    }

    /// True while the switcher is open. Lets the per-commit path skip the surface-to-window lookup
    /// that only a preview refresh needs.
    pub(crate) fn switcher_open(&self) -> bool {
        self.switcher.borrow().is_some()
    }

    /// True while the open switcher still has previews queued for capture.
    pub(crate) fn switcher_captures_pending(&self) -> bool {
        self.switcher
            .borrow()
            .as_ref()
            .is_some_and(|switcher| !switcher.pending.is_empty())
    }

    /// Closes an open switcher without activating anything. Used on lock, so the Alt release that
    /// follows cannot commit a window switch.
    pub(crate) fn cancel_switcher(&self) {
        if self.switcher.borrow_mut().take().is_some() {
            self.emit_switcher(None, false);
        }
    }

    /// On lock, drop pre-lock pixels and refuse captures and publishes until unlock.
    pub(crate) fn clear_switcher_thumbs(&self) {
        self.thumbs.borrow_mut().lock();
    }

    /// On unlock, let the next open capture previews again.
    pub(crate) fn unlock_switcher_thumbs(&self) {
        self.thumbs.borrow_mut().unlock();
    }

    /// Keeps a rendered preview for the open switcher and republishes the list. With no open
    /// switcher, or a preview the cache refuses, nothing is published.
    /// The publish is deferred to `flush_switcher_thumbs`, so one frame's captures share one emit.
    pub(crate) fn store_switcher_thumb(&self, id: WindowId, thumb: SwitcherThumb) {
        let mut thumbs = self.thumbs.borrow_mut();
        let mut slot = self.switcher.borrow_mut();
        let Some(switcher) = slot.as_mut() else {
            return;
        };
        if !thumbs.store(id, thumb) {
            return;
        }
        switcher.emit_due = true;
    }

    /// Publishes the switcher once when previews were stored since the last publish. Called once per
    /// render pass after its captures, so N captures cost one signal.
    pub(crate) fn flush_switcher_thumbs(&self) {
        let mut slot = self.switcher.borrow_mut();
        let Some(switcher) = slot.as_mut() else {
            return;
        };
        if !std::mem::take(&mut switcher.emit_due) {
            return;
        }
        let mut thumbs = self.thumbs.borrow_mut();
        let view = switcher.view(&mut thumbs);
        drop(thumbs);
        drop(slot);
        self.emit_switcher(Some(view), false);
    }

    /// A surface of `id` committed new pixels. A listed window queues a preview refresh while the
    /// switcher is open; `promote_switcher_refreshes` releases it once `MIN_REFRESH` has passed.
    /// True when a refresh now waits, so the caller wakes the render path.
    pub(crate) fn note_switcher_commit(&self, id: WindowId) -> bool {
        let mut slot = self.switcher.borrow_mut();
        let Some(switcher) = slot.as_mut() else {
            return false;
        };
        // Only the highlighted window is refreshed; the origin keeps its preview from earlier opens.
        let highlighted = switcher.order.get(switcher.selected).copied();
        if highlighted != Some(id) || switcher.origin == Some(id) || switcher.pending.contains(&id)
        {
            return false;
        }
        if !switcher.dirty.contains(&id) {
            switcher.dirty.push(id);
        }
        true
    }

    /// Moves refreshes that are due into the capture queue. True while refreshes still wait, so the
    /// render path keeps running until they come due.
    pub(crate) fn promote_switcher_refreshes(&self, now: Instant) -> bool {
        let mut slot = self.switcher.borrow_mut();
        let Some(switcher) = slot.as_mut() else {
            return false;
        };
        let thumbs = self.thumbs.borrow();
        let highlighted = switcher.order.get(switcher.selected).copied();
        let Switcher { dirty, pending, .. } = switcher;
        // `retain` keeps the refreshes still waiting for their due time and moves the due ones to the
        // capture queue in one pass. A not-yet-due id stays in `dirty` without being revisited.
        dirty.retain(|id| {
            // A window that is no longer highlighted drops its refresh; highlight queues it again.
            if Some(*id) != highlighted {
                return false;
            }
            if !thumbs.refresh_due(*id, now) {
                return true;
            }
            if !pending.contains(id) {
                pending.push_back(*id);
            }
            false
        });
        !dirty.is_empty()
    }

    /// Drops listed windows the model no longer holds and republishes only when the list changed.
    /// Closes the overlay when no real window is left (the Desktop row alone never keeps it open).
    fn prune_switcher_gone(&self, exists: impl Fn(WindowId) -> bool) {
        let mut slot = self.switcher.borrow_mut();
        let Some(switcher) = slot.as_mut() else {
            return;
        };
        // `prune_gone` only ever removes entries, so an unchanged length means unchanged order:
        // no need to clone the whole list on every dispatch while the switcher is open.
        let before = switcher.order.len();
        prune_gone(switcher, |id| id == DESKTOP_ENTRY || exists(id));
        if switcher.order.len() == before {
            return;
        }
        if !switcher_has_window(&switcher.order) {
            *slot = None;
            drop(slot);
            self.emit_switcher(None, false);
            return;
        }
        let mut thumbs = self.thumbs.borrow_mut();
        let view = switcher.view(&mut thumbs);
        drop(thumbs);
        drop(slot);
        self.emit_switcher(Some(view), false);
    }

    /// Alt released: commits the highlighted window and closes the switcher overlay.
    pub(super) fn finish_switcher_if_released(&self, state: &mut State) {
        // Runs after every loop dispatch, input at 1 kHz included: with no switcher open there
        // is nothing to finish, so skip the xkb modifier-state lock entirely.
        if self.switcher.borrow().is_none() {
            return;
        }
        // A window destroyed mid-switch leaves the list at once, not only at the next Tab or release.
        self.prune_switcher_gone(|id| state.model.get(id).is_some());
        if self.switcher.borrow().is_none() {
            return;
        }
        if state
            .seat
            .get_keyboard()
            .is_some_and(|keyboard| keyboard.modifier_state().alt)
        {
            return;
        }
        let Some(mut switcher) = self.switcher.borrow_mut().take() else {
            return;
        };
        // A window destroyed since the last Tab must not be activated: the highlight falls to a live
        // neighbour, or nothing is focused when none is left.
        prune_gone(&mut switcher, |id| {
            id == DESKTOP_ENTRY || state.model.get(id).is_some()
        });
        self.emit_switcher(None, false);
        // The overlay is gone: the next frame must return to scanout / the window beneath it.
        state.request_redraw();
        // Cleared before the pick, so the focus change below re-reads capture policy with the switcher shut.
        state.switcher_active = false;
        match switcher.order.get(switcher.selected).copied() {
            Some(DESKTOP_ENTRY) => reveal_desktop(state),
            Some(id) => {
                // A window pick leaves the shown desktop first, so its windows come back.
                leave_desktop(state);
                apply_command(state, Command::Activate(id));
            }
            None => {}
        }
        // Same-window return: focus does not move, so set_focus would not re-sync. Explicit transition.
        state.capture_owner_transition();
    }

    /// Publishes the switcher state to the shell. `immediate` asks the shell to show the card without
    /// its hold delay; the WM sets it on every open and every repeated Tab press. Lock closes the switcher before any publish, so no
    /// title or preview is sent while the session is locked.
    pub(super) fn emit_switcher(&self, view: Option<SwitcherView>, immediate: bool) {
        let signal = match view {
            Some((order, selected, thumbs)) => {
                let windows = self.mirror.borrow();
                let active = i32::try_from(windows.active_workspace).unwrap_or(-1);
                // Index the mirror once: the switcher order names the same windows, so a scan per
                // entry made this quadratic, and `active` is the same for every entry.
                let by_id: std::collections::HashMap<_, _> = if order.len() >= INDEX_THRESHOLD {
                    windows
                        .windows
                        .iter()
                        .map(|window| (window.reference.id, window))
                        .collect()
                } else {
                    std::collections::HashMap::new()
                };
                let window_of = |id: &WindowId| {
                    if by_id.is_empty() {
                        windows
                            .windows
                            .iter()
                            .find(|window| window.reference.id == *id)
                    } else {
                        by_id.get(id).copied()
                    }
                };
                let entries = order
                    .iter()
                    .zip(thumbs)
                    .map(|(id, thumb)| {
                        let (title, app_id, minimised, other_workspace) = if *id == DESKTOP_ENTRY {
                            (DESKTOP_TITLE.to_owned(), String::new(), false, false)
                        } else {
                            window_of(id).map_or(
                                (String::new(), String::new(), false, false),
                                |window| {
                                    (
                                        window.title.clone(),
                                        window.app_id.as_str().to_owned(),
                                        window.state == WindowState::Minimized,
                                        !window.sticky && window.workspace.index != active,
                                    )
                                },
                            )
                        };
                        SwitcherEntry {
                            title,
                            app_id,
                            thumb,
                            minimised,
                            other_workspace,
                        }
                    })
                    .collect();
                ControlSignal::WindowSwitcherChanged {
                    open: true,
                    immediate,
                    selected: u32::try_from(selected).unwrap_or(0),
                    entries,
                }
            }
            None => ControlSignal::WindowSwitcherChanged {
                open: false,
                immediate: false,
                selected: 0,
                entries: Vec::new(),
            },
        };
        if let Err(error) = self.server.emit_signal_owned(signal) {
            flamewm_api::diag_eprintln!("flamewm-wayland: switcher signal failed: {error}");
        }
    }

    /// The shell's launcher and OSD are override-redirect X windows, which the compositor never
    /// focuses. With no managed window focused, the newest popup takes the keyboard once it maps, so
    /// typing reaches it. With one focused, only a shell menu (`menu_takes_keyboard`) takes it, so
    /// Escape closes the menu rather than reaching the window behind it; the window gets the keyboard
    /// back once no popup is left. Docks and the desktop background (strut or below) are never focused.
    pub(super) fn focus_new_popup(&self, state: &mut State) {
        // A session lock or a live exclusive layer owns the keyboard: a popup must not take it.
        if state.session_locked || state.keyboard_pinned_by_layer() {
            return;
        }
        let candidate = newest_keyboard_popup(
            state
                .unmanaged
                .iter()
                .filter(|entry| !entry.below && entry.strut.is_none() && entry.surface.is_mapped()),
            |entry| entry.surface.title(),
            state.focused.is_some(),
        );
        let Some(entry) = candidate else {
            // No popup left: a menu that held the keyboard hands it back to the focused window.
            if self.popup_focus.borrow_mut().take().is_some() {
                state.return_focus_from_menu();
            }
            return;
        };
        let top = entry
            .surface
            .wl_surface()
            .map(|surface| (entry.surface.clone(), surface));
        let Some((popup, surface)) = top else { return };
        let window = popup.window_id();
        // Runs every loop turn: the latch (cleared on any X unmap) is what lets a re-opened popup
        // with the same XID take focus again, while a live popup stays a cheap no-op.
        let recorded = *self.popup_focus.borrow();
        if !popup_focus_needed(
            recorded,
            window,
            state.x11_focus_tracked(),
            state.x11_focus_latch(),
        ) {
            return;
        }
        *self.popup_focus.borrow_mut() = Some(window);
        state.set_keyboard_focus_with_x11(Some(surface), Some(popup));
    }
}

/// Whether `focus_new_popup` must move keyboard and X input focus to `popup`. A recorded popup
/// with a live X latch is skipped; a new XID, or a latch cleared by an unmap, re-asserts focus.
/// The latch is only checked when the X property connection exists, so a WM without it still
/// focuses each popup once rather than every turn.
fn popup_focus_needed(
    recorded: Option<u32>,
    popup: u32,
    x11_tracked: bool,
    latch: Option<u32>,
) -> bool {
    recorded != Some(popup) || (x11_tracked && latch != Some(popup))
}

#[cfg(test)]
mod popup_focus_tests {
    use super::popup_focus_needed;

    #[test]
    fn first_sight_of_a_popup_takes_focus() {
        assert!(popup_focus_needed(None, 0x30, true, None));
        assert!(popup_focus_needed(Some(0x31), 0x30, true, Some(0x30)));
    }

    #[test]
    fn live_popup_with_latch_is_skipped_each_turn() {
        assert!(!popup_focus_needed(Some(0x30), 0x30, true, Some(0x30)));
    }

    #[test]
    fn reopened_popup_with_same_xid_regains_focus_after_unmap() {
        // The unmap cleared the latch, so the recorded XID alone must not block the new map.
        assert!(popup_focus_needed(Some(0x30), 0x30, true, None));
        assert!(popup_focus_needed(Some(0x30), 0x30, true, Some(0x40)));
    }

    #[test]
    fn without_x_tracking_the_recorded_popup_is_not_reasserted_every_turn() {
        assert!(!popup_focus_needed(Some(0x30), 0x30, false, None));
    }
}

#[cfg(test)]
mod desktop_row_tests {
    use super::*;

    #[test]
    fn desktop_row_follows_the_windows_and_needs_one_window() {
        assert_eq!(switcher_list(vec![]), Vec::<WindowId>::new());
        assert_eq!(switcher_list(vec![5]), vec![5, DESKTOP_ENTRY]);
        assert_eq!(switcher_list(vec![5, 6]), vec![5, 6, DESKTOP_ENTRY]);
    }

    #[test]
    fn one_window_opens_on_the_desktop_row() {
        // Forward open selects index 1, which is the Desktop row for a single window.
        let order = switcher_list(vec![5]);
        assert_eq!(order[open_selection(order.len(), false)], DESKTOP_ENTRY);
    }

    #[test]
    fn desktop_row_never_gets_a_capture_and_survives_pruning() {
        let queue = capture_queue(&[1, DESKTOP_ENTRY, 3], None, |_| false);
        assert_eq!(queue, VecDeque::from([1, 3]));
        let mut switcher = Switcher {
            order: vec![10, DESKTOP_ENTRY],
            selected: 1,
            pending: VecDeque::from([10]),
            dirty: vec![10],
            origin: None,
            emit_due: false,
        };
        prune_gone(&mut switcher, |id| id == DESKTOP_ENTRY);
        assert_eq!(switcher.order, vec![DESKTOP_ENTRY]);
        assert_eq!(switcher.selected, 0);
    }
}

#[cfg(test)]
mod thumb_tests {
    use super::*;

    fn thumb(generation: u64, width: u32, height: u32) -> SwitcherThumb {
        SwitcherThumb {
            width,
            height,
            generation,
            rgba: std::sync::Arc::new(vec![0; (width * height * 4) as usize]),
        }
    }

    #[test]
    fn store_keeps_complete_previews_and_refuses_bad_ones() {
        let mut cache = ThumbCache::default();
        assert!(cache.store(7, thumb(1, 4, 2)));
        assert!(!cache.store(
            8,
            SwitcherThumb {
                rgba: std::sync::Arc::new(Vec::new()),
                ..thumb(1, 4, 2)
            }
        ));
        assert!(!cache.store(
            8,
            SwitcherThumb {
                rgba: std::sync::Arc::new(vec![0; 3]),
                ..thumb(1, 4, 2)
            }
        ));
        assert!(!cache.store(8, thumb(1, 0, 0)));
        assert_eq!(cache.wire(7), Some(thumb(1, 4, 2)));
        assert_eq!(cache.wire(8), None);
    }

    #[test]
    fn store_replaces_per_window_and_evicts_oldest_at_cap() {
        let mut cache = ThumbCache::default();
        for id in 0..THUMB_CAP as WindowId {
            assert!(cache.store(id, thumb(1, 1, 1)));
        }
        assert!(cache.store(0, thumb(2, 2, 1)));
        assert_eq!(cache.slots.len(), THUMB_CAP);
        assert_eq!(cache.wire(0).map(|t| t.generation), Some(2));
        assert!(cache.store(999, thumb(1, 1, 1)));
        assert_eq!(cache.slots.len(), THUMB_CAP);
        assert_eq!(cache.wire(1), None, "oldest preview is evicted");
        assert!(cache.wire(0).is_some(), "refreshed preview survives");
    }

    #[test]
    fn store_assigns_generation_and_wire_sends_pixels_once() {
        let mut cache = ThumbCache::default();
        assert!(cache.store(3, thumb(0, 2, 2)));
        let first = cache.wire(3).expect("stored");
        assert_ne!(first.generation, 0);
        assert_eq!(first.rgba.len(), 16);
        let again = cache.wire(3).expect("stored");
        assert_eq!(again.generation, first.generation);
        assert!(again.is_reference(), "repeat publish is a reference");
    }

    #[test]
    fn locked_switcher_stores_and_publishes_no_thumbnails() {
        let mut cache = ThumbCache::default();
        assert!(cache.store(1, thumb(0, 2, 2)));
        cache.lock();
        assert!(cache.wire(1).is_none(), "pre-lock pixels are dropped");
        assert!(!cache.store(2, thumb(0, 2, 2)), "no capture while locked");
        assert!(cache.wire(2).is_none(), "no publish while locked");
        cache.unlock();
        assert!(cache.store(3, thumb(0, 2, 2)));
        assert!(cache.wire(3).is_some(), "unlocked capture publishes again");
    }

    #[test]
    fn refresh_waits_out_the_interval_per_window() {
        let mut cache = ThumbCache::default();
        assert!(
            cache.refresh_due(5, Instant::now()),
            "uncached window is due"
        );
        assert!(cache.store(5, thumb(1, 1, 1)));
        let now = Instant::now();
        assert!(!cache.refresh_due(5, now), "fresh capture waits");
        assert!(
            cache.refresh_due(5, now + MIN_REFRESH),
            "due after the interval"
        );
        assert!(cache.refresh_due(6, now), "other windows are independent");
    }

    #[test]
    fn begin_open_resends_pixels_once_per_open() {
        let mut cache = ThumbCache::default();
        assert!(cache.store(4, thumb(1, 2, 2)));
        assert!(!cache.wire(4).expect("stored").is_reference());
        assert!(cache.wire(4).expect("stored").is_reference());
        cache.begin_open();
        assert!(!cache.wire(4).expect("stored").is_reference());
    }

    #[test]
    fn capture_queue_is_eager_capped_in_switcher_order() {
        let order: Vec<WindowId> = (0..THUMB_CAP as WindowId + 5).collect();
        let queue = capture_queue(&order, None, |_| false);
        assert_eq!(queue.len(), EAGER_CAPTURES);
        assert_eq!(queue.front(), Some(&0));
        assert_eq!(queue.back(), Some(&(EAGER_CAPTURES as WindowId - 1)));
    }

    #[test]
    fn capture_queue_skips_hidden_windows() {
        let queue = capture_queue(&[1, 2, 3], None, |id| id == 2);
        assert_eq!(queue, VecDeque::from([1, 3]));
    }

    #[test]
    fn capture_queue_and_refresh_never_touch_the_origin() {
        // The window focused at open is not captured at open, nor refreshed as the highlight.
        let queue = capture_queue(&[1, 2, 3], Some(1), |_| false);
        assert_eq!(queue, VecDeque::from([2, 3]));
        assert!(!capture_wanted(1, Some(1), true));
        assert!(!capture_wanted(DESKTOP_ENTRY, None, true));
        assert!(capture_wanted(2, Some(1), true));
        assert!(!capture_wanted(2, Some(1), false));
    }

    fn switcher_over(order: &[WindowId], selected: usize) -> Switcher {
        Switcher {
            order: order.to_vec(),
            selected,
            pending: order.iter().copied().collect(),
            dirty: order.to_vec(),
            origin: None,
            emit_due: false,
        }
    }

    #[test]
    fn forward_open_highlights_the_second_window_and_reverse_the_last() {
        assert_eq!(open_selection(3, false), 1);
        assert_eq!(open_selection(3, true), 2);
        // A single window never opens (the caller refuses), and an empty list stays at 0.
        assert_eq!(open_selection(1, false), 0);
        assert_eq!(open_selection(0, true), 0);
    }

    #[test]
    fn each_press_wraps_in_its_direction() {
        assert_eq!(advance_selection(1, 3, false), 2);
        assert_eq!(advance_selection(2, 3, false), 0);
        assert_eq!(advance_selection(0, 3, true), 2);
        assert_eq!(advance_selection(2, 3, true), 1);
        assert_eq!(advance_selection(0, 0, false), 0);
    }

    #[test]
    fn destroyed_window_is_dropped_and_highlight_stays_on_its_neighbour() {
        // Highlight on 30 (index 2); 10 is destroyed, so 30 moves to index 1 and stays highlighted.
        let mut switcher = switcher_over(&[10, 20, 30], 2);
        prune_gone(&mut switcher, |id| id != 10);
        assert_eq!(switcher.order, vec![20, 30]);
        assert_eq!(switcher.selected, 1);
        assert!(!switcher.pending.contains(&10));
        assert!(!switcher.dirty.contains(&10));
    }

    #[test]
    fn destroyed_highlight_clamps_into_the_shorter_list() {
        let mut switcher = switcher_over(&[10, 20, 30], 2);
        prune_gone(&mut switcher, |id| id != 30);
        assert_eq!(switcher.order, vec![10, 20]);
        assert_eq!(switcher.selected, 1);
    }

    #[test]
    fn lost_highlight_never_clamps_onto_the_desktop_row() {
        // Highlight on 20, the last real window; once 20 is destroyed the clamp would land on the
        // Desktop row. The window above it takes the highlight instead.
        let mut switcher = switcher_over(&[10, 20, DESKTOP_ENTRY], 1);
        prune_gone(&mut switcher, |id| id != 20);
        assert_eq!(switcher.order, vec![10, DESKTOP_ENTRY]);
        assert_eq!(switcher.selected, 0);
    }

    #[test]
    fn all_windows_gone_leaves_an_empty_switcher() {
        let mut switcher = switcher_over(&[10, 20], 1);
        prune_gone(&mut switcher, |_| false);
        assert_eq!(switcher.order.len(), 0);
        assert_eq!(switcher.pending.len(), 0);
        assert_eq!(switcher.selected, 0);
    }

    #[test]
    fn highlighted_desktop_row_keeps_its_highlight_when_a_window_goes() {
        // Desktop highlighted (index 2). Window 10 is destroyed: the Desktop row moves to index 1.
        let mut switcher = switcher_over(&[10, 20, DESKTOP_ENTRY], 2);
        prune_gone(&mut switcher, |id| id != 10);
        assert_eq!(switcher.order, vec![20, DESKTOP_ENTRY]);
        assert_eq!(switcher.order.get(switcher.selected), Some(&DESKTOP_ENTRY));
    }

    #[test]
    fn switcher_opens_only_while_unlocked() {
        assert!(switcher_may_open(false));
        assert!(!switcher_may_open(true), "a locked session shows no list");
    }

    #[test]
    fn desktop_row_alone_is_not_a_switcher_target() {
        assert!(!switcher_has_window(&[]));
        assert!(!switcher_has_window(&[DESKTOP_ENTRY]));
        assert!(switcher_has_window(&[5, DESKTOP_ENTRY]));
    }

    #[test]
    fn locked_cache_refuses_previews_for_the_whole_lock() {
        let mut cache = ThumbCache::default();
        cache.lock();
        assert!(!cache.store(9, thumb(0, 2, 2)));
        assert!(cache.wire(9).is_none());
        cache.unlock();
        assert!(
            cache.wire(9).is_none(),
            "nothing stored during the lock comes back"
        );
    }
}
