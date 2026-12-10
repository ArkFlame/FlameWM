//! Alt+Tab switcher and new-popup focus handling.

use super::*;
use flamewm_api::switcher::SwitcherThumb;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Most previews kept across opens. Matches `MAX_THUMBS` in the X11 path
/// (`crates/flamewm-wm-x11/src/wm/switcher_thumbs.rs`).
const THUMB_CAP: usize = 24;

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
    announced: Vec<WindowId>,
    /// Set while the session is locked: no pixels may be stored or published.
    locked: bool,
}

/// Process-wide preview generations. Unique across opens, so the shell's pixel cache never serves
/// one window's pixels for another window of a later open.
static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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
        self.announced.retain(|known| *known != id);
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
                rgba: Vec::new(),
            });
        }
        self.announced.push(id);
        Some(thumb.clone())
    }
}

/// Alt+Tab state while the switcher is open: the window order, the highlighted entry and the captures.
pub(super) struct Switcher {
    order: Vec<WindowId>,
    selected: usize,
    /// Windows whose preview the render path still has to capture, in switcher order.
    pending: VecDeque<WindowId>,
    /// Listed windows that repainted while open. Each is re-queued once `MIN_REFRESH` has passed.
    dirty: Vec<WindowId>,
}

/// What `emit_switcher` publishes: window order, highlighted index, and one optional preview per entry.
type SwitcherView = (Vec<WindowId>, usize, Vec<Option<SwitcherThumb>>);

/// Previews queued for one open: the first `THUMB_CAP` visible windows in switcher order. A hidden
/// window (minimised or on another workspace) keeps the frame it had when last visible.
fn capture_queue(order: &[WindowId], hidden: impl Fn(WindowId) -> bool) -> VecDeque<WindowId> {
    order
        .iter()
        .copied()
        .filter(|id| *id != DESKTOP_ENTRY && !hidden(*id))
        .take(THUMB_CAP)
        .collect()
}

impl Switcher {
    /// The list `emit_switcher` publishes. Takes the cache `&mut` because a preview is marked announced when sent.
    fn view(&self, cache: &mut ThumbCache) -> SwitcherView {
        let thumbs = self.order.iter().map(|id| cache.wire(*id)).collect();
        (self.order.clone(), self.selected, thumbs)
    }
}

/// Shows the desktop by hiding the visible windows through the show-desktop toggle, which keeps
/// the hidden set so a later pick restores exactly those windows. Nothing is closed. A desktop
/// that is already shown stays shown.
fn reveal_desktop(state: &mut State) {
    if !state.model.show_desktop_shown() {
        state.model.toggle_show_desktop();
    }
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
            switcher
                .selected
                .min(switcher.order.len().saturating_sub(1))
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

impl Service {
    /// Alt+Tab (`reverse` for Alt+Shift+Tab): the first press opens the switcher on the visible
    /// windows; each further press advances the highlight, and a further press shows the card at
    /// once. Nothing is focused until Alt is released.
    pub fn switcher_step(&self, state: &mut State, reverse: bool) {
        // A locked session shows no window list and no previews, so nothing may open over it.
        if !switcher_may_open(state.session_locked) {
            return;
        }
        let mut slot = self.switcher.borrow_mut();
        let mut thumbs = self.thumbs.borrow_mut();
        let immediate = match slot.as_mut() {
            Some(switcher) => {
                prune_gone(switcher, |id| {
                    id == DESKTOP_ENTRY || state.model.get(id).is_some()
                });
                switcher.selected =
                    advance_selection(switcher.selected, switcher.order.len(), reverse);
                true
            }
            None => {
                let order = switcher_list(state.model.switcher_order());
                if order.is_empty() {
                    return;
                }
                thumbs.begin_open();
                *slot = Some(Switcher {
                    pending: capture_queue(&order, |id| state.model.is_hidden(id)),
                    selected: open_selection(order.len(), reverse),
                    order,
                    dirty: Vec::new(),
                });
                // The render path captures the queued previews on the next frame.
                state.request_redraw();
                // First open shows the title/icon card at once; previews arrive later.
                true
            }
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
    pub(crate) fn store_switcher_thumb(&self, id: WindowId, thumb: SwitcherThumb) {
        let mut thumbs = self.thumbs.borrow_mut();
        let slot = self.switcher.borrow();
        let Some(switcher) = slot.as_ref() else {
            return;
        };
        if !thumbs.store(id, thumb) {
            return;
        }
        let view = switcher.view(&mut thumbs);
        drop(slot);
        drop(thumbs);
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
        if !switcher.order.contains(&id) || switcher.pending.contains(&id) {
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
        for id in std::mem::take(&mut switcher.dirty) {
            if !thumbs.refresh_due(id, now) {
                switcher.dirty.push(id);
            } else if !switcher.pending.contains(&id) {
                switcher.pending.push_back(id);
            }
        }
        !switcher.dirty.is_empty()
    }

    /// Drops listed windows the model no longer holds and republishes only when the list changed.
    /// Closes the overlay when no real window is left (the Desktop row alone never keeps it open).
    fn prune_switcher_gone(&self, exists: impl Fn(WindowId) -> bool) {
        let mut slot = self.switcher.borrow_mut();
        let Some(switcher) = slot.as_mut() else {
            return;
        };
        let before = switcher.order.clone();
        prune_gone(switcher, |id| id == DESKTOP_ENTRY || exists(id));
        if switcher.order == before {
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
        match switcher.order.get(switcher.selected).copied() {
            Some(DESKTOP_ENTRY) => reveal_desktop(state),
            Some(id) => {
                // A window pick leaves the shown desktop first, so its windows come back.
                leave_desktop(state);
                apply_command(state, Command::Activate(id));
            }
            None => {}
        }
    }

    /// Publishes the switcher state to the shell. `immediate` asks the shell to show the card without
    /// its hold delay; the WM sets it on every open and every repeated Tab press. Lock closes the switcher before any publish, so no
    /// title or preview is sent while the session is locked.
    pub(super) fn emit_switcher(&self, view: Option<SwitcherView>, immediate: bool) {
        let signal = match view {
            Some((order, selected, thumbs)) => {
                let windows = self.mirror.borrow();
                let entries = order
                    .iter()
                    .zip(thumbs)
                    .map(|(id, thumb)| {
                        let active = i32::try_from(windows.active_workspace).unwrap_or(-1);
                        let (title, app_id, minimised, other_workspace) = if *id == DESKTOP_ENTRY {
                            (DESKTOP_TITLE.to_owned(), String::new(), false, false)
                        } else {
                            windows
                                .windows
                                .iter()
                                .find(|window| window.reference.id == *id)
                                .map_or((String::new(), String::new(), false, false), |window| {
                                    (
                                        window.title.clone(),
                                        window.app_id.as_str().to_owned(),
                                        window.state == WindowState::Minimized,
                                        !window.sticky && window.workspace.index != active,
                                    )
                                })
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
        if let Err(error) = self.server.emit_signal(&signal) {
            eprintln!("flamewm-wayland: switcher signal failed: {error}");
        }
    }

    /// The shell's launcher and OSD are override-redirect X windows, which the compositor never
    /// focuses. With no managed window focused, the newest popup takes the keyboard once it maps, so
    /// typing reaches it. Docks and the desktop background (strut or below) are never focused.
    pub(super) fn focus_new_popup(&self, state: &mut State) {
        if state.focused.is_some() {
            return;
        }
        // A session lock or a live exclusive layer owns the keyboard: a popup must not take it.
        if state.session_locked || state.keyboard_pinned_by_layer() {
            return;
        }
        let top = state
            .unmanaged
            .iter()
            .rev()
            .find(|entry| !entry.below && entry.strut.is_none() && entry.surface.is_mapped())
            .and_then(|entry| {
                entry
                    .surface
                    .wl_surface()
                    .map(|surface| (entry.surface.clone(), surface))
            });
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
        let queue = capture_queue(&[1, DESKTOP_ENTRY, 3], |_| false);
        assert_eq!(queue, VecDeque::from([1, 3]));
        let mut switcher = Switcher {
            order: vec![10, DESKTOP_ENTRY],
            selected: 1,
            pending: VecDeque::from([10]),
            dirty: vec![10],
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
            rgba: vec![0; (width * height * 4) as usize],
        }
    }

    #[test]
    fn store_keeps_complete_previews_and_refuses_bad_ones() {
        let mut cache = ThumbCache::default();
        assert!(cache.store(7, thumb(1, 4, 2)));
        assert!(!cache.store(
            8,
            SwitcherThumb {
                rgba: Vec::new(),
                ..thumb(1, 4, 2)
            }
        ));
        assert!(!cache.store(
            8,
            SwitcherThumb {
                rgba: vec![0; 3],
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
    fn capture_queue_is_capped_in_switcher_order() {
        let order: Vec<WindowId> = (0..THUMB_CAP as WindowId + 5).collect();
        let queue = capture_queue(&order, |_| false);
        assert_eq!(queue.len(), THUMB_CAP);
        assert_eq!(queue.front(), Some(&0));
        assert_eq!(queue.back(), Some(&(THUMB_CAP as WindowId - 1)));
    }

    #[test]
    fn capture_queue_skips_hidden_windows() {
        let queue = capture_queue(&[1, 2, 3], |id| id == 2);
        assert_eq!(queue, VecDeque::from([1, 3]));
    }

    fn switcher_over(order: &[WindowId], selected: usize) -> Switcher {
        Switcher {
            order: order.to_vec(),
            selected,
            pending: order.iter().copied().collect(),
            dirty: order.to_vec(),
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
    fn all_windows_gone_leaves_an_empty_switcher() {
        let mut switcher = switcher_over(&[10, 20], 1);
        prune_gone(&mut switcher, |_| false);
        assert!(switcher.order.is_empty());
        assert!(switcher.pending.is_empty());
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
