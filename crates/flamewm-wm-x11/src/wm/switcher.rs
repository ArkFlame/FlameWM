//! Alt+Tab window switcher: most-recently-used order, cycling, commit and cancel.
//!
//! The WM owns the selection and the focus change. The shell only renders the snapshot this
//! module publishes as `WindowSwitcherChanged`; if nothing renders it, the switch still works.
//! Keys arrive from three sources: the passive root grab on the chord (Alt+Tab with `NumLock` and
//! `CapsLock` variants, from `shortcuts::resolve`), an active keyboard grab taken while the session is
//! open (`KeyboardHold::Held`, released on every close path), and the `XInput2` raw feed (see
//! `raw_keys`), which keeps the switcher working while a fullscreen client holds the keyboard and
//! the WM cannot grab it. The chord release commits from whichever source delivers it first. The pure parts (`Mru`, `switcher_order`, `Switcher`)
//! carry no X state and are unit tested; the `Wm` glue at the bottom performs the X calls.

use super::switcher_thumb_provider::{CaptureBudget, monotonic_ms};
use super::switcher_thumb_x11::X11ThumbSource;
use super::switcher_thumbs::{MAX_THUMBS, THUMB_MAX_H, THUMB_MAX_W, ThumbKey};
use super::*;
use flamewm_api::switcher::{SwitcherThumb, in_switcher_scope};
use flamewm_control_wire::{ControlSignal, SwitcherEntry};
use flamewm_x11_desktop::shortcuts::{MOD_ALT, MOD_LOCK, MOD_NUM_LOCK};

/// Most-recently-focused windows remembered for the switcher order.
const MRU_LIMIT: usize = 64;

/// Sentinel entry for the virtual Desktop row: X resource id 0 is never a real window. The row is
/// appended after every real window, has no preview, and selecting it reveals the desktop
/// (`reveal_desktop`) instead of focusing a window.
pub(crate) const DESKTOP_ENTRY: Window = 0;

/// Title the shell shows on the Desktop row.
const DESKTOP_TITLE: &str = "Desktop";

/// The switcher list for `windows` (MRU order): empty when there is no window to show, otherwise
/// every window followed by the Desktop row, so one window still leaves a target.
pub(crate) fn switcher_list(mut windows: Vec<Window>) -> Vec<Window> {
    if !windows.is_empty() {
        windows.push(DESKTOP_ENTRY);
    }
    windows
}

/// Captures the event loop may run per turn while the switcher is open. One keeps a full-size
/// window (about 10 ms to read and downscale at 1920x1080) under the 16 ms turn budget.
pub(crate) const SWITCHER_CAPTURES_PER_TURN: u32 = 1;

const XK_TAB: u32 = 0xff09;
const XK_LEFT_TAB: u32 = 0xfe20;
const XK_LEFT: u32 = 0xff51;
const XK_UP: u32 = 0xff52;
const XK_RIGHT: u32 = 0xff53;
const XK_DOWN: u32 = 0xff54;
const XK_RETURN: u32 = 0xff0d;
const XK_ESCAPE: u32 = 0xff1b;
const XK_KP_ENTER: u32 = 0xff8d;

/// Direction of one selection step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Next,
    Prev,
}

/// Focus history of managed clients, most recent first.
#[derive(Debug, Default)]
pub(crate) struct Mru(Vec<Window>);

impl Mru {
    pub(crate) fn touch(&mut self, window: Window) {
        // The list never holds duplicates: a known window only rotates to the front.
        match self.0.iter().position(|&known| known == window) {
            Some(at) => self.0[..=at].rotate_right(1),
            None => {
                self.0.truncate(MRU_LIMIT - 1);
                self.0.insert(0, window);
            }
        }
    }

    pub(crate) fn order(&self) -> &[Window] {
        &self.0
    }

    pub(crate) fn prune(&mut self, alive: impl Fn(Window) -> bool) {
        self.0.retain(|&window| alive(window));
    }
}

/// Switcher order: focus history first, then never-focused windows in stacking order (top
/// first). Only `eligible` windows appear, and each appears once.
pub(crate) fn switcher_order(
    mru: &[Window],
    stack_top_first: &[Window],
    eligible: impl Fn(Window) -> bool,
) -> Vec<Window> {
    let mut out: Vec<Window> = mru.iter().copied().filter(|&w| eligible(w)).collect();
    for &window in stack_top_first {
        if eligible(window) && !out.contains(&window) {
            out.push(window);
        }
    }
    out
}

/// Whether a managed normal window belongs in the Alt+Tab list. Minimized windows stay listed:
/// revealing the desktop minimizes them and the next Alt+Tab must still reach every window.
/// The workspace term is the shared `in_switcher_scope` rule, widened by `switcherAllWorkspaces`.
pub(crate) fn switcher_window_eligible(
    kind: WindowKind,
    _minimized: bool,
    sticky: bool,
    workspace: usize,
    current: usize,
    all_workspaces: bool,
) -> bool {
    kind == WindowKind::Normal && in_switcher_scope(all_workspaces, current, workspace, sticky)
}

/// Modifier bits that hold the switcher open. Alt is the default chord; `NumLock` and `CapsLock`
/// never count as part of it.
pub(crate) const CHORD_MODS: u16 = MOD_ALT;

/// Modifiers that anchor an open session to the chord that opened it. Alt wins whenever it was
/// pressed, so an extra Super or Ctrl never changes the default release. Otherwise the chord's own
/// modifiers anchor it (a rebound Super+Tab), except Shift, which only reverses the direction. A
/// bare key falls back to `CHORD_MODS`. Lock bits and mouse-button bits never anchor.
pub(crate) fn chord_anchor(pressed: u16) -> u16 {
    let held = pressed & 0x00ff & !(MOD_LOCK | MOD_NUM_LOCK);
    if held & CHORD_MODS != 0 {
        return CHORD_MODS;
    }
    let anchor = held & !flamewm_x11_desktop::shortcuts::MOD_SHIFT;
    if anchor == 0 { CHORD_MODS } else { anchor }
}

/// True while any modifier in `anchor` is still held. `held` is the server-side modifier state with
/// the lock bits ignored, so `NumLock` or `CapsLock` on a locked keyboard never keeps the switcher open.
pub(crate) fn chord_held(held: u16, anchor: u16) -> bool {
    held & !(MOD_LOCK | MOD_NUM_LOCK) & anchor != 0
}

/// The switcher may open only while the session is unlocked.
pub(crate) fn lock_permits_switcher(locked: bool) -> bool {
    !locked
}

/// Whether a focus move while the switcher is open keeps the session. Focus on a listed window
/// keeps it, and so does focus on no window (`None` or `PointerRoot`); focus on any other window
/// means a client took focus outside the list, which closes the session without a target.
pub(crate) fn focus_keeps_session(windows: &[Window], focus: Window) -> bool {
    const FOCUS_NONE: Window = 0;
    const FOCUS_POINTER_ROOT: Window = 1;
    focus == FOCUS_NONE || focus == FOCUS_POINTER_ROOT || windows.contains(&focus)
}

/// Whether the WM owns the keyboard while the switcher is open.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyboardHold {
    /// No keyboard grab; keys reach the WM only through the raw feed.
    #[default]
    Free,
    /// The WM holds an active keyboard grab: every key, including the chord release, comes to it.
    Held,
    /// The grab was refused (a passive Alt+Tab grab or a client holds the keyboard). Retried on the
    /// next key release.
    Pending,
}

#[derive(Debug, Default)]
pub(crate) struct Switcher {
    session: Option<Session>,
    hold: KeyboardHold,
    /// Result of the DAMAGE version query, asked once per WM lifetime instead of once per window.
    damage_version: Option<bool>,
    /// Modifiers whose release commits the open session (see `chord_anchor`).
    chord: u16,
}

/// Sends one request per item before reading any reply, so a batch costs one round trip instead
/// of one per item. `send` returns `None` when the request could not be sent; `read` turns the
/// cookie into a value. Output order matches `items`.
pub(crate) fn batch_map<I, S, R>(
    items: &[I],
    send: impl FnMut(&I) -> Option<S>,
    mut read: impl FnMut(S) -> Option<R>,
) -> Vec<Option<R>> {
    let pending: Vec<Option<S>> = items.iter().map(send).collect();
    pending
        .into_iter()
        .map(|cookie| cookie.and_then(&mut read))
        .collect()
}

#[derive(Debug)]
struct Session {
    windows: Vec<Window>,
    selected: usize,
    /// Selection presses in this session, the opening one included.
    presses: u32,
}

impl Switcher {
    pub(crate) fn is_open(&self) -> bool {
        self.session.is_some()
    }

    /// Opens on `windows` (MRU order). A forward open selects the previous window, the one
    /// directly behind the active window; a backward open selects the last. Returns false and
    /// stays closed when there is nothing to show.
    pub(crate) fn open(&mut self, windows: Vec<Window>, step: Step) -> bool {
        let len = windows.len();
        if len == 0 {
            return false;
        }
        let selected = match step {
            Step::Next => 1.min(len - 1),
            Step::Prev => len - 1,
        };
        self.session = Some(Session {
            windows,
            selected,
            presses: 1,
        });
        self.chord = CHORD_MODS;
        true
    }

    /// Sets the modifiers whose release commits the session just opened.
    pub(crate) fn set_chord(&mut self, anchor: u16) {
        self.chord = anchor;
    }

    /// Modifiers whose release commits the open session.
    pub(crate) fn chord(&self) -> u16 {
        self.chord
    }

    /// One more selection press. Wraps around the list.
    pub(crate) fn advance(&mut self, step: Step) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let len = session.windows.len();
        if len == 0 {
            return;
        }
        session.selected = match step {
            Step::Next => (session.selected + 1) % len,
            Step::Prev => (session.selected + len - 1) % len,
        };
        session.presses = session.presses.saturating_add(1);
    }

    /// True while a session is open. The overlay shows without the shell's hold delay on every
    /// open and every repeated press, matching the Wayland switcher (`control/switcher.rs`), so the
    /// card with titles appears at once and only the thumbnails arrive later.
    pub(crate) fn immediate(&self) -> bool {
        self.session.is_some()
    }

    pub(crate) fn hold(&self) -> KeyboardHold {
        self.hold
    }

    pub(crate) fn set_hold(&mut self, hold: KeyboardHold) {
        self.hold = hold;
    }

    /// Returns the keyboard hold of the session that just ended and clears it.
    pub(crate) fn take_hold(&mut self) -> KeyboardHold {
        std::mem::take(&mut self.hold)
    }

    /// Ends the session and returns the selected window, if any. The hold is left for `take_hold`.
    pub(crate) fn commit(&mut self) -> Option<Window> {
        self.session
            .take()
            .and_then(|session| session.windows.get(session.selected).copied())
    }

    /// Ends the session without a target. Focus is left alone. The hold is left for `take_hold`.
    pub(crate) fn cancel(&mut self) {
        self.session = None;
    }

    /// Open session's list and selection index, for the overlay snapshot.
    pub(crate) fn view(&self) -> Option<(&[Window], usize)> {
        self.session
            .as_ref()
            .map(|session| (session.windows.as_slice(), session.selected))
    }

    /// Drops listed windows that no longer exist (destroyed or unmapped mid-switch). The Desktop row
    /// is never pruned. The highlight stays on its window when that window survives; otherwise it
    /// clamps into the shorter list. The session closes when no real window is
    /// left, so the Desktop row alone never keeps the overlay open.
    pub(crate) fn prune(&mut self, alive: impl Fn(Window) -> bool) -> PruneOutcome {
        let Some(session) = self.session.as_mut() else {
            return PruneOutcome::Unchanged;
        };
        let before = session.windows.len();
        let highlighted = session.windows.get(session.selected).copied();
        let old_selected = session.selected;
        session
            .windows
            .retain(|&window| window == DESKTOP_ENTRY || alive(window));
        if session.windows.len() == before {
            return PruneOutcome::Unchanged;
        }
        if session
            .windows
            .iter()
            .all(|&window| window == DESKTOP_ENTRY)
        {
            self.session = None;
            return PruneOutcome::Closed;
        }
        let session = self.session.as_mut().expect("checked above");
        session.selected = highlighted
            .and_then(|id| session.windows.iter().position(|&known| known == id))
            .unwrap_or_else(|| {
                let clamped = old_selected.min(session.windows.len() - 1);
                // A lost highlight never lands on the Desktop row while a real window is listed:
                // the row is last, so the nearest real window above it takes the highlight.
                if session.windows[clamped] == DESKTOP_ENTRY && clamped > 0 {
                    clamped - 1
                } else {
                    clamped
                }
            });
        PruneOutcome::Changed
    }
}

/// What `Switcher::prune` changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PruneOutcome {
    Unchanged,
    Changed,
    /// No real window is left; the session closed.
    Closed,
}

/// Maps a keysym to the switcher action it performs while the switcher is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwitcherKey {
    Step(Step),
    Commit,
    Cancel,
    Ignore,
}

/// Tab and the arrows step; Return commits; Escape cancels. `shift` only changes Tab's
/// direction; arrows use their own direction.
pub(crate) fn classify_switcher_key(keysym: u32, shift: bool) -> SwitcherKey {
    match keysym {
        XK_TAB | XK_LEFT_TAB => SwitcherKey::Step(if shift { Step::Prev } else { Step::Next }),
        XK_RIGHT | XK_DOWN => SwitcherKey::Step(Step::Next),
        XK_LEFT | XK_UP => SwitcherKey::Step(Step::Prev),
        XK_RETURN | XK_KP_ENTER => SwitcherKey::Commit,
        XK_ESCAPE => SwitcherKey::Cancel,
        _ => SwitcherKey::Ignore,
    }
}

/// Converts a downscaled X `ZPixmap` buffer (32-bit BGRX, rows packed) to straight RGBA8 with
/// opaque alpha. `None` when the buffer length does not match the declared size.
pub(crate) fn thumb_rgba(width: u32, height: u32, bgrx: &[u8]) -> Option<Vec<u8>> {
    if width > THUMB_MAX_W || height > THUMB_MAX_H {
        return None;
    }
    let len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if bgrx.len() != len {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    for px in bgrx.as_chunks::<4>().0 {
        out.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    Some(out)
}

#[cfg(test)]
mod desktop_row_tests {
    use super::*;

    #[test]
    fn desktop_row_is_last_and_absent_without_windows() {
        assert_eq!(switcher_list(Vec::new()), [] as [u32; 0]);
        assert_eq!(switcher_list(vec![0x10]), vec![0x10, DESKTOP_ENTRY]);
        assert_eq!(
            switcher_list(vec![0x10, 0x20]),
            vec![0x10, 0x20, DESKTOP_ENTRY]
        );
    }

    #[test]
    fn one_window_forward_open_lands_on_the_desktop_row() {
        let mut switcher = Switcher::default();
        assert!(switcher.open(switcher_list(vec![0x10]), Step::Next));
        assert_eq!(switcher.commit(), Some(DESKTOP_ENTRY));
    }

    #[test]
    fn desktop_row_is_reached_by_stepping_and_wraps() {
        let mut switcher = Switcher::default();
        assert!(switcher.open(switcher_list(vec![0x10, 0x20]), Step::Next));
        switcher.advance(Step::Next);
        assert_eq!(switcher.view().map(|(_, s)| s), Some(2));
        switcher.advance(Step::Next);
        assert_eq!(switcher.commit(), Some(0x10));
    }

    #[test]
    fn prune_keeps_highlight_on_its_window_by_identity() {
        // List [10, 20, 30, Desktop]; highlight on 30 (index 2). 10 disappears, so 30 moves to
        // index 1 and stays highlighted, even though the index it had is now the Desktop row's.
        let mut switcher = Switcher::default();
        switcher.open(switcher_list(vec![0x10, 0x20, 0x30]), Step::Next);
        switcher.advance(Step::Next);
        assert_eq!(switcher.view().map(|(_, s)| s), Some(2));
        assert_eq!(switcher.prune(|w| w != 0x10), PruneOutcome::Changed);
        assert_eq!(switcher.view(), Some((&[0x20, 0x30, DESKTOP_ENTRY][..], 1)));
        assert_eq!(switcher.commit(), Some(0x30));
    }

    #[test]
    fn prune_clamps_highlight_when_its_window_is_gone() {
        let mut switcher = Switcher::default();
        switcher.open(vec![0x10, 0x20, 0x30], Step::Prev);
        assert_eq!(switcher.view().map(|(_, s)| s), Some(2));
        assert_eq!(switcher.prune(|w| w != 0x30), PruneOutcome::Changed);
        assert_eq!(switcher.view(), Some((&[0x10, 0x20][..], 1)));
        assert_eq!(switcher.commit(), Some(0x20));
    }

    #[test]
    fn prune_never_removes_the_desktop_row_and_closes_when_only_it_is_left() {
        let mut switcher = Switcher::default();
        switcher.open(switcher_list(vec![0x10, 0x20]), Step::Next);
        assert_eq!(switcher.prune(|_| false), PruneOutcome::Closed);
        assert!(
            !switcher.is_open(),
            "the Desktop row alone never keeps the overlay open"
        );
        assert_eq!(switcher.prune(|_| false), PruneOutcome::Unchanged);
    }

    #[test]
    fn prune_without_changes_reports_unchanged() {
        let mut switcher = Switcher::default();
        switcher.open(switcher_list(vec![0x10, 0x20]), Step::Next);
        assert_eq!(switcher.prune(|_| true), PruneOutcome::Unchanged);
        assert_eq!(switcher.view(), Some((&[0x10, 0x20, DESKTOP_ENTRY][..], 1)));
    }
}

fn closed_signal() -> ControlSignal {
    ControlSignal::WindowSwitcherChanged {
        open: false,
        immediate: false,
        selected: 0,
        entries: Vec::new(),
    }
}

/// Which previews the shell already holds for this switcher session. A window keeps its
/// generation while its pixels are unchanged; the shell resolves the rest from its cache.
#[derive(Debug, Default)]
pub(crate) struct PreviewLedger {
    /// Window -> (content hash, generation) of the pixels last sent for it.
    sent: HashMap<Window, (u64, u64)>,
    last: u64,
}

impl PreviewLedger {
    /// Generation already sent for `window` with this content hash, if any.
    pub(crate) fn current(&self, window: Window, hash: u64) -> Option<u64> {
        self.sent
            .get(&window)
            .filter(|(sent, _)| *sent == hash)
            .map(|(_, generation)| *generation)
    }

    /// Assigns a fresh generation to `window`'s new content. Generations never repeat.
    pub(crate) fn record(&mut self, window: Window, hash: u64) -> u64 {
        self.last += 1;
        self.sent.insert(window, (hash, self.last));
        self.last
    }

    pub(crate) fn forget(&mut self, window: Window) {
        self.sent.remove(&window);
    }

    pub(crate) fn clear(&mut self) {
        self.sent.clear();
    }
}

/// Content hash of one preview's BGRX pixels and size.
pub(crate) fn pixel_hash(width: u32, height: u32, bgrx: &[u8]) -> u64 {
    // Word-at-a-time multiply mix: several times cheaper than SipHash over a 64 KB preview, and
    // equal inputs still hash equal. Size and length are folded in so a resized buffer differs.
    const MIX: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut hash = (u64::from(width) << 32) ^ u64::from(height) ^ (bgrx.len() as u64);
    let (chunks, rest) = bgrx.as_chunks::<8>();
    for chunk in chunks {
        hash = (hash ^ u64::from_le_bytes(*chunk)).wrapping_mul(MIX);
        hash ^= hash >> 29;
    }
    for &byte in rest {
        hash = (hash ^ u64::from(byte)).wrapping_mul(MIX);
    }
    hash ^ (hash >> 32)
}

/// Pixels for references whose generation an unflushed signal still holds. The reactor keeps
/// only the latest signal, so a dropped pixel-bearing signal must not strand its references.
/// The previous signal is consumed, so each carried buffer moves into its reference.
pub(crate) fn carry_pixels(previous: Option<ControlSignal>, entries: &mut [SwitcherEntry]) {
    let Some(ControlSignal::WindowSwitcherChanged {
        entries: old_entries,
        ..
    }) = previous
    else {
        return;
    };
    // Generations are unique per window content, so each buffer is taken at most once.
    let mut carried: HashMap<u64, std::sync::Arc<Vec<u8>>> = old_entries
        .into_iter()
        .filter_map(|entry| entry.thumb)
        .filter(|thumb| thumb.generation != 0 && !thumb.is_reference())
        .map(|thumb| (thumb.generation, thumb.rgba))
        .collect();
    for entry in entries {
        if let Some(thumb) = entry.thumb.as_mut().filter(|t| t.is_reference())
            && let Some(rgba) = carried.remove(&thumb.generation)
        {
            thumb.rgba = rgba;
        }
    }
}

impl<C: Connection> Wm<'_, C> {
    /// Alt+Tab press. Opens the switcher on the first press, steps it on later ones. `pressed` is
    /// the modifier state of the press; it anchors the session when it opens.
    pub(super) fn switcher_step(&mut self, step: Step, pressed: u16) -> Result<(), ReplyError> {
        // Both key feeds land here: a locked session never opens or steps the switcher.
        if !lock_permits_switcher(self.session_is_locked()) {
            return if self.switcher.is_open() {
                self.switcher_cancel()
            } else {
                Ok(())
            };
        }
        if self.switcher.is_open() {
            self.switcher.advance(step);
        } else {
            let windows = switcher_list(self.switcher_candidates()?);
            if !self.switcher.open(windows, step) {
                return Ok(());
            }
            self.switcher.set_chord(chord_anchor(pressed));
            // Thumbnails read each window's redirected pixmap; an unredirected frame cannot be
            // named for that. Restore before the first capture (no-op unless the gate is on).
            self.restore_all_frame_redirects();
            // Visible windows are re-read; minimised or other-workspace ones keep their last frame.
            let current = self.current_workspace;
            let clients = &self.clients;
            let hidden = |window: Window| {
                clients.get(&window).is_some_and(|state| {
                    state.minimized || (!state.sticky && state.workspace != current)
                })
            };
            self.switcher_thumbs.begin_session(hidden);
            // A new session starts with an empty shell cache: every preview goes out again once.
            self.switcher_previews.clear();
            let listed = self
                .switcher
                .view()
                .map(|(windows, _)| windows.to_vec())
                .unwrap_or_default();
            for window in listed.into_iter().filter(|w| *w != DESKTOP_ENTRY) {
                self.watch_switcher_damage(window);
            }
            self.acquire_switcher_keyboard()?;
        }
        self.publish_switcher();
        Ok(())
    }

    /// Takes an active keyboard grab for the session, so the Alt release and the stepping keys
    /// reach the WM even while a fullscreen client runs. A refused grab (the passive Alt+Tab grab
    /// still active, or a client holding the keyboard) is kept as `Pending` and retried on the next
    /// key release; the raw feed keeps the switcher working meanwhile.
    fn acquire_switcher_keyboard(&mut self) -> Result<(), ReplyError> {
        if self.kbd_grab.is_some() {
            // A keyboard move or resize already holds the keyboard.
            self.switcher.set_hold(KeyboardHold::Pending);
            return Ok(());
        }
        let root = self.screen().root;
        let reply = self
            .conn
            .grab_keyboard(false, root, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)?
            .reply()?;
        let hold = if u8::from(reply.status) == u8::from(GrabStatus::SUCCESS) {
            KeyboardHold::Held
        } else {
            KeyboardHold::Pending
        };
        self.switcher.set_hold(hold);
        Ok(())
    }

    /// A client moved focus while the session is open (`NotifyNormal` `FocusOut`). Closes the session
    /// only when the focus target is outside the listed windows; the WM never moves focus itself
    /// while the switcher is open, so a listed target is a self-activating client and keeps it.
    pub(super) fn switcher_focus_moved(&mut self) -> Result<(), ReplyError> {
        let Some((windows, _)) = self.switcher.view() else {
            return Ok(());
        };
        let windows = windows.to_vec();
        let focus = self.conn.get_input_focus()?.reply()?.focus;
        // A focus on an input child or frame counts as its client.
        let focus = self.client_for(focus).unwrap_or(focus);
        if focus_keeps_session(&windows, focus) {
            return Ok(());
        }
        self.switcher_cancel()
    }

    /// Retries a refused switcher grab. Runs on key release, when the passive grab that refused
    /// it has ended. Does nothing once the keyboard is held or the session is closed.
    pub(super) fn retry_switcher_keyboard(&mut self) -> Result<(), ReplyError> {
        if self.switcher.is_open() && self.switcher.hold() == KeyboardHold::Pending {
            self.acquire_switcher_keyboard()?;
        }
        Ok(())
    }

    /// Alt (or the chord modifier) released with the switcher open: commits. `held` is the
    /// modifier state after the release. Both the raw feed and the grab's own `KeyRelease` call this;
    /// the second call finds the session closed.
    pub(super) fn switcher_chord_released(&mut self, held: u16) -> Result<(), ReplyError> {
        if self.switcher.is_open() && !chord_held(held, self.switcher.chord()) {
            return self.switcher_commit();
        }
        Ok(())
    }

    /// Managed normal windows in switcher order: on this workspace (iconic ones included) unless
    /// `switcherAllWorkspaces` lists every workspace.
    fn switcher_candidates(&mut self) -> Result<Vec<Window>, ReplyError> {
        let clients = &self.clients;
        self.mru.prune(|window| clients.contains_key(&window));
        let tree = self.conn.query_tree(self.screen().root)?.reply()?;
        let stack: Vec<Window> = tree
            .children
            .iter()
            .rev()
            .filter_map(|frame| self.frame_to_client.get(frame).copied())
            .collect();
        let current = self.current_workspace;
        let all_workspaces = crate::live_settings::switcher_all_workspaces();
        Ok(switcher_order(self.mru.order(), &stack, |client| {
            self.clients.get(&client).is_some_and(|state| {
                switcher_window_eligible(
                    state.kind,
                    state.minimized,
                    state.sticky,
                    state.workspace,
                    current,
                    all_workspaces,
                )
            })
        }))
    }

    /// Records the overlay snapshot for the next reactor flush.
    pub(super) fn publish_switcher(&mut self) {
        let immediate = self.switcher.immediate();
        let previous = self.switcher_signal.take();
        let Some((windows, selected)) = self.switcher.view().map(|(w, s)| (w.to_vec(), s)) else {
            self.switcher_previews.clear();
            self.switcher_signal = Some(closed_signal());
            return;
        };
        // Every thumbnail's geometry goes out in one batch: one round trip per publish, not one
        // per window (this runs on every Alt+Tab step).
        let thumb_count = windows.len().min(MAX_THUMBS);
        // The Desktop row sends no geometry request: it has no window to read.
        let geoms = batch_map(
            &windows[..thumb_count],
            |window| {
                (*window != DESKTOP_ENTRY)
                    .then(|| self.conn.get_geometry(*window).ok())
                    .flatten()
            },
            |cookie| cookie.reply().ok().map(|g| (g.width, g.height)),
        );
        // Titles never leave the WM while the session is locked.
        let locked = self.session_is_locked();
        let mut entries = Vec::with_capacity(windows.len());
        for (index, window) in windows.iter().enumerate() {
            let mut entry = self.switcher_entry(*window);
            if locked {
                entry.title = String::new();
                entry.app_id = String::new();
            }
            if index < thumb_count && *window != DESKTOP_ENTRY {
                let geom = geoms.get(index).copied().flatten();
                entry.thumb = self.switcher_thumb(*window, geom);
            }
            entries.push(entry);
        }
        carry_pixels(previous, &mut entries);
        self.switcher_signal = Some(ControlSignal::WindowSwitcherChanged {
            open: true,
            immediate,
            selected: u32::try_from(selected).unwrap_or(0),
            entries,
        });
    }

    fn switcher_entry(&self, window: Window) -> SwitcherEntry {
        if window == DESKTOP_ENTRY {
            return SwitcherEntry {
                title: DESKTOP_TITLE.to_owned(),
                app_id: String::new(),
                thumb: None,
                minimised: false,
                other_workspace: false,
            };
        }
        match self.clients.get(&window) {
            Some(state) => SwitcherEntry {
                title: state.title.to_string(),
                app_id: state.wm_class.to_string(),
                thumb: None,
                minimised: state.minimized,
                other_workspace: !state.sticky && state.workspace != self.current_workspace,
            },
            None => SwitcherEntry {
                title: String::new(),
                app_id: String::new(),
                minimised: false,
                other_workspace: false,
                thumb: None,
            },
        }
    }

    /// Ready preview for `window`: the freshest cached frame, or its last frame while a replacement
    /// capture is queued. `None` (with a capture queued) only when the window has never been captured.
    /// Never reads pixels here: `geom` is the batched geometry read (width, height), which yields the
    /// cache key's size.
    fn switcher_thumb(
        &mut self,
        window: Window,
        geom: Option<(u16, u16)>,
    ) -> Option<SwitcherThumb> {
        let (src_w, src_h) = geom?;
        let key = ThumbKey {
            window,
            src_w: u32::from(src_w),
            src_h: u32::from(src_h),
        };
        let Some(thumb) = self.switcher_thumbs.request(key, monotonic_ms()) else {
            self.switcher_previews.forget(window);
            return None;
        };
        // The hash was computed once when the capture was stored; no per-signal rehash.
        let (w, h, hash) = (thumb.width, thumb.height, thumb.hash);
        if let Some(generation) = self.switcher_previews.current(window, hash) {
            return Some(SwitcherThumb {
                width: w,
                height: h,
                generation,
                rgba: std::sync::Arc::new(Vec::new()),
            });
        }
        let rgba = thumb_rgba(w, h, &thumb.pixels)?;
        let generation = self.switcher_previews.record(window, hash);
        Some(SwitcherThumb {
            width: w,
            height: h,
            generation,
            rgba: std::sync::Arc::new(rgba),
        })
    }

    /// Watches `window` for repaints while the switcher is open. Its DAMAGE events arrive on the
    /// WM's existing `DamageNotify` path (see `switcher_damaged`); no new event source.
    pub(super) fn watch_switcher_damage(&mut self, window: Window) {
        if self.switcher_damage.contains_key(&window) {
            return;
        }
        let Ok(id) = self.conn.generate_id() else {
            return;
        };
        let version_ok = if let Some(known) = self.switcher.damage_version {
            known
        } else {
            let known = damage::query_version(&self.conn, 1, 1)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some();
            self.switcher.damage_version = Some(known);
            known
        };
        if version_ok
            && damage::create(&self.conn, id, window, damage::ReportLevel::NON_EMPTY).is_ok()
        {
            // Clear paints from before the watch: NON_EMPTY reports only an empty-to-damaged change.
            let _ = damage::subtract(&self.conn, id, 0u32, 0u32);
            self.switcher_damage.insert(window, id);
        }
    }

    /// A watched window repainted (open or closed): marks its preview stale. The last frame keeps
    /// showing until the recapture lands, so the row never drops back to the icon. The damage region
    /// is not subtracted here; the arm right before the next capture clears it, and `NON_EMPTY` then
    /// reports the following paint. A closed switcher only marks. The republish is deferred to the
    /// next pump, so a burst of DAMAGE events costs one geometry batch, not one per event.
    pub(super) fn switcher_damaged(&mut self, window: Window, _damage_id: u32) {
        self.switcher_thumbs.damage(window);
        if self.switcher.is_open() {
            self.switcher_republish_due = true;
        }
    }

    /// A managed client reported its size (`ConfigureNotify` on the client window). A size change
    /// keeps the cached frame as the last image but marks it stale for a new-size capture; a move
    /// keeps it clean. Minimised windows keep their last frame.
    pub(super) fn switcher_client_configured(&mut self, window: Window, width: u16, height: u16) {
        if self
            .clients
            .get(&window)
            .is_some_and(|state| !state.minimized)
        {
            self.switcher_thumbs
                .source_resized(window, u32::from(width), u32::from(height));
        }
    }

    /// Destroys the watch of an unmanaged window. Watches otherwise live across sessions.
    pub(super) fn release_switcher_damage_for(&mut self, window: Window) {
        if let Some(id) = self.switcher_damage.remove(&window) {
            let _ = damage::destroy(&self.conn, id);
        }
    }

    /// Event-loop hook: runs up to `SWITCHER_CAPTURES_PER_TURN` captures while the switcher is
    /// open. Republishes the snapshot when a preview landed. Returns the thumbnails stored.
    pub(crate) fn pump_switcher_thumbs(&mut self) -> usize {
        // Consumed every turn, open or not, so a damage flag never outlives its session.
        let republish = std::mem::take(&mut self.switcher_republish_due);
        if !self.switcher.is_open() {
            return 0;
        }
        // Windows unmanaged since the last turn (destroyed or unmapped) leave the list first, so
        // no capture or commit ever names them.
        if !self.prune_switcher_gone() {
            return 0;
        }
        self.switcher_budget.begin_turn();
        let clients = &self.clients;
        let iconic = |window: Window| clients.get(&window).is_some_and(|state| state.minimized);
        let redirect = self.redirect_frames;
        let redirected_frame = |window: Window| {
            clients
                .get(&window)
                .filter(|_| redirect)
                .map(|state| state.frame)
        };
        // Arm = clear the window's DAMAGE region, issued right before its capture. Fails (false)
        // when the window has no watch, so its capture is never clean.
        let damage_watches = &self.switcher_damage;
        let conn = self.conn;
        let arm_damage = |window: Window| -> bool {
            damage_watches
                .get(&window)
                .is_some_and(|&id| damage::subtract(conn, id, 0u32, 0u32).is_ok())
        };
        let mut source = X11ThumbSource {
            render: &self.switcher_render,
            conn: self.conn,
            lock_atom: self.atoms.session_locked,
            root: self.conn.setup().roots[self.screen_num].root,
            iconic: &iconic,
            redirected_frame: &redirected_frame,
            arm_damage: &arm_damage,
        };
        let stored = self
            .switcher_thumbs
            .pump(&mut source, &mut self.switcher_budget);
        // One republish covers every damaged window and every capture stored this turn.
        if stored > 0 || republish {
            self.publish_switcher();
        }
        stored
    }

    /// How long the loop may sleep for an open switcher's thumbnails: 1 ms while captures are
    /// queued, otherwise until the earliest throttled replacement is due. `None` when idle.
    pub(crate) fn switcher_thumbs_wait(&self) -> Option<std::time::Duration> {
        if !self.switcher.is_open() {
            return None;
        }
        if self.switcher_thumbs.pending_len() > 0 {
            return Some(std::time::Duration::from_millis(1));
        }
        self.switcher_thumbs
            .next_due_in(monotonic_ms())
            .map(|ms| std::time::Duration::from_millis(ms.max(1)))
    }

    /// Dispatches one key press while the switcher is open. Shared by both key feeds.
    pub(super) fn switcher_key(&mut self, keycode: u8, state: u16) -> Result<(), ReplyError> {
        // Served from the keysym table the keyboard grab already caches: no round trip per key.
        let keysym = self.keymap.first_keysym(self.conn, keycode)?;
        match classify_switcher_key(
            keysym,
            state & flamewm_x11_desktop::shortcuts::MOD_SHIFT != 0,
        ) {
            SwitcherKey::Step(step) => self.switcher_step(step, state),
            SwitcherKey::Commit => self.switcher_commit(),
            SwitcherKey::Cancel => self.switcher_cancel(),
            SwitcherKey::Ignore => Ok(()),
        }
    }

    /// Alt released (or Return): focuses the selected window, un-iconifying it first. A
    /// fullscreen client that keeps the keyboard is stacked below the target instead of being
    /// taken out of fullscreen, so the target can receive keys without a configure storm.
    pub(super) fn switcher_commit(&mut self) -> Result<(), ReplyError> {
        let target = self.switcher.commit();
        self.end_switcher_session()?;
        if target == Some(DESKTOP_ENTRY) {
            return self.reveal_desktop();
        }
        let Some(target) = target.filter(|target| self.clients.contains_key(target)) else {
            return Ok(());
        };
        // A window pick leaves a shown desktop first, so the windows it hid come back. Land the
        // restore flights synchronously so the picked window is focused and raised last.
        if self.show_desktop.is_shown() {
            self.toggle_show_desktop()?;
            self.land_restore_flights()?;
        }
        let others: Vec<Window> = self
            .fullscreen_clients()
            .into_iter()
            .filter(|&client| client != target)
            .collect();
        // A fullscreen client that keeps the keyboard is stacked below the target, not taken out of
        // fullscreen and iconified: leaving fullscreen on pick forces a configure storm on restore.
        // `end_switcher_session` above already took the hold (and ungrabbed if it was Held), so the
        // hold is Free here: the probe is told no WM grab is active, so it can never mistake the
        // WM's own switcher grab for another client's.
        debug_assert_eq!(self.switcher.hold(), KeyboardHold::Free);
        let others_keep_keyboard = !others.is_empty() && self.keyboard_grabbed_by_other(false)?;
        if self
            .clients
            .get(&target)
            .is_some_and(|state| state.minimized)
        {
            // `restore_minimized` maps the frame and then focuses and raises the target itself
            // (or leaves both to the restore flight's end state), so a following `focus` would
            // repeat the configure ABOVE, the root tree read and the active/client-list publishes.
            self.restore_minimized(target)?;
            self.land_restore_flight(target)?;
        } else {
            self.focus(target)?;
        }
        // Stack after the target's raise: a BELOW anchored on the target's pre-raise slot would
        // leave the client under other windows once the target jumps to the top (or under the
        // desktop and docks when that slot was low), not directly under the target. Frames are
        // root siblings, so each one lands directly under the target's frame; a BELOW with no
        // sibling would drop it to the bottom of the whole stack.
        if others_keep_keyboard {
            let anchor = self.clients.get(&target).map(|state| state.frame);
            for client in others {
                let Some(frame) = self.clients.get(&client).map(|state| state.frame) else {
                    continue;
                };
                let mut aux = ConfigureWindowAux::new().stack_mode(StackMode::BELOW);
                if let Some(anchor) = anchor {
                    aux = aux.sibling(anchor);
                }
                self.conn.configure_window(frame, &aux)?;
            }
            // focus/restore published the client list before this restack.
            self.request_client_list_publish();
        }
        Ok(())
    }

    /// Drops windows unmanaged while the switcher is open. Returns `false` once the session has
    /// closed (no real window left), so the caller stops working on it. Publishes only on change.
    pub(super) fn prune_switcher_gone(&mut self) -> bool {
        let clients = &self.clients;
        match self.switcher.prune(|window| clients.contains_key(&window)) {
            PruneOutcome::Unchanged => true,
            PruneOutcome::Changed => {
                self.publish_switcher();
                true
            }
            PruneOutcome::Closed => {
                // The pump has no error channel. The hold is taken before the ungrab, so a failed
                // ungrab is not retried here; the error is dropped rather than stopping the WM.
                let _ = self.end_switcher_session();
                false
            }
        }
    }

    /// Desktop row: shows the desktop through the reversible show-desktop toggle, which hides the
    /// visible windows and keeps them for the next window pick. Nothing is closed. A desktop that
    /// is already shown stays shown.
    fn reveal_desktop(&mut self) -> Result<(), ReplyError> {
        if self.show_desktop.is_shown() {
            return Ok(());
        }
        self.toggle_show_desktop()
    }

    /// Escape: closes the overlay and leaves focus where it was.
    pub(super) fn switcher_cancel(&mut self) -> Result<(), ReplyError> {
        self.switcher.cancel();
        self.end_switcher_session()
    }

    fn end_switcher_session(&mut self) -> Result<(), ReplyError> {
        // Release the keyboard before anything probes it (`keyboard_grabbed_by_other`), or the
        // WM's own grab would read as another client's.
        if self.switcher.take_hold() == KeyboardHold::Held {
            self.conn.ungrab_keyboard(CURRENT_TIME)?;
        }
        // Frames stay in the LRU-bounded provider so hidden windows keep their last frame. The
        // DAMAGE watches stay too: they keep clean frames valid across sessions (see `forget`).
        self.switcher_thumbs.end_session();
        self.switcher_budget = CaptureBudget::new(SWITCHER_CAPTURES_PER_TURN);
        self.switcher_signal = Some(closed_signal());
        // The card is no longer lifted: re-check the managed layers so the stack returns to
        // its normal Below < Normal < Above order (no-op when no layer is set).
        self.enforce_stack_layers()
    }

    /// Takes the overlay snapshot queued by the last switcher change, if any.
    pub(crate) fn take_switcher_signal(&mut self) -> Option<ControlSignal> {
        self.switcher_signal.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_x11_desktop::shortcuts::{MOD_CONTROL, MOD_SHIFT, MOD_SUPER};

    #[test]
    fn batch_map_sends_everything_before_reading_anything() {
        let log = std::cell::RefCell::new(Vec::new());
        let items = [1u32, 2, 3];
        let out = batch_map(
            &items,
            |&i| {
                log.borrow_mut().push(format!("send{i}"));
                Some(i * 10)
            },
            |cookie| {
                log.borrow_mut().push(format!("read{cookie}"));
                Some(cookie + 1)
            },
        );
        assert_eq!(out, vec![Some(11), Some(21), Some(31)]);
        assert_eq!(
            log.into_inner(),
            vec!["send1", "send2", "send3", "read10", "read20", "read30"]
        );
    }

    #[test]
    fn batch_map_keeps_failed_sends_as_none_in_order() {
        let items = [1u32, 2, 3];
        let out = batch_map(
            &items,
            |&i| (i != 2).then_some(i),
            |c| (c != 3).then_some(c * 2),
        );
        assert_eq!(out, vec![Some(2), None, None]);
    }

    #[test]
    fn batch_map_of_nothing_is_nothing() {
        let items: [u32; 0] = [];
        let out: Vec<Option<u32>> = batch_map(&items, |_| Some(0u32), Some);
        assert_eq!(out, [] as [Option<u32>; 0]);
    }

    #[test]
    fn mru_touch_moves_to_front_without_duplicates() {
        let mut mru = Mru::default();
        mru.touch(1);
        mru.touch(2);
        mru.touch(3);
        mru.touch(1);
        assert_eq!(mru.order(), &[1, 3, 2]);
    }

    #[test]
    fn mru_prune_drops_dead_windows() {
        let mut mru = Mru::default();
        mru.touch(5);
        mru.touch(6);
        mru.prune(|window| window != 5);
        assert_eq!(mru.order(), &[6]);
    }

    #[test]
    fn order_is_mru_then_unfocused_stack_and_skips_ineligible() {
        // Stack top first: 9 is never focused and sits on top.
        let order = switcher_order(&[2, 4, 7], &[9, 4, 3, 2], |w| w != 7);
        assert_eq!(order, vec![2, 4, 9, 3]);
    }

    #[test]
    fn minimized_windows_stay_eligible_for_the_switcher() {
        assert!(switcher_window_eligible(
            WindowKind::Normal,
            true,
            false,
            0,
            0,
            false
        ));
        assert!(switcher_window_eligible(
            WindowKind::Normal,
            false,
            false,
            1,
            1,
            false
        ));
        assert!(!switcher_window_eligible(
            WindowKind::Normal,
            false,
            false,
            0,
            1,
            false
        ));
        assert!(!switcher_window_eligible(
            WindowKind::Dock,
            false,
            true,
            0,
            0,
            false
        ));
    }

    // OBSERVABLE: `switcherAllWorkspaces` lists windows of other workspaces; a Dock is never listed.
    // MUTATION: ignoring the flag, or dropping the Normal-kind check, fails here.
    #[test]
    fn all_workspaces_setting_lists_other_workspace_windows() {
        assert!(!switcher_window_eligible(
            WindowKind::Normal,
            false,
            false,
            0,
            1,
            false
        ));
        assert!(switcher_window_eligible(
            WindowKind::Normal,
            false,
            false,
            0,
            1,
            true
        ));
        assert!(!switcher_window_eligible(
            WindowKind::Dock,
            false,
            false,
            0,
            1,
            true
        ));
    }

    #[test]
    fn after_desktop_row_minimizes_every_window_the_next_open_keeps_them() {
        // After the Desktop row minimizes every window, the next open keeps every window.
        let order = switcher_list(switcher_order(&[2, 1], &[1, 2], |_| true));
        assert_eq!(order, vec![2, 1, DESKTOP_ENTRY]);
    }

    #[test]
    fn forward_open_selects_the_previous_window() {
        let mut switcher = Switcher::default();
        assert!(switcher.open(vec![10, 20, 30], Step::Next));
        assert_eq!(switcher.view(), Some((&[10, 20, 30][..], 1)));
    }

    #[test]
    fn backward_open_selects_the_last_window() {
        let mut switcher = Switcher::default();
        assert!(switcher.open(vec![10, 20, 30], Step::Prev));
        assert_eq!(switcher.view(), Some((&[10, 20, 30][..], 2)));
    }

    #[test]
    fn single_window_and_empty_list_select_index_zero_or_stay_closed() {
        let mut switcher = Switcher::default();
        assert!(!switcher.open(Vec::new(), Step::Next));
        assert!(!switcher.is_open());
        assert!(switcher.open(vec![10], Step::Next));
        assert_eq!(switcher.view(), Some((&[10][..], 0)));
    }

    #[test]
    fn cycling_wraps_both_ways() {
        let mut switcher = Switcher::default();
        switcher.open(vec![1, 2, 3], Step::Next);
        switcher.advance(Step::Next);
        assert_eq!(switcher.view().map(|(_, s)| s), Some(2));
        switcher.advance(Step::Next);
        assert_eq!(switcher.view().map(|(_, s)| s), Some(0));
        switcher.advance(Step::Prev);
        assert_eq!(switcher.view().map(|(_, s)| s), Some(2));
    }

    #[test]
    fn quick_tap_commits_the_previous_window_with_an_immediate_card() {
        let mut switcher = Switcher::default();
        switcher.open(vec![1, 2, 3], Step::Next);
        assert!(
            switcher.immediate(),
            "the card shows on open, as in the Wayland switcher"
        );
        assert_eq!(switcher.commit(), Some(2));
        assert!(!switcher.is_open());
    }

    #[test]
    fn every_open_and_repeated_press_is_immediate() {
        let mut switcher = Switcher::default();
        assert!(!switcher.immediate(), "a closed switcher shows nothing");
        switcher.open(vec![1, 2, 3], Step::Next);
        switcher.advance(Step::Next);
        assert!(switcher.immediate());
    }

    #[test]
    fn chord_held_ignores_lock_bits_in_every_combination() {
        let locks = [0, MOD_LOCK, MOD_NUM_LOCK, MOD_LOCK | MOD_NUM_LOCK];
        for lock in locks {
            assert!(
                chord_held(MOD_ALT | lock, CHORD_MODS),
                "alt held with lock {lock:04x}"
            );
            assert!(
                chord_held(MOD_ALT | MOD_SHIFT | lock, CHORD_MODS),
                "alt+shift with lock {lock:04x}"
            );
            assert!(
                !chord_held(lock, CHORD_MODS),
                "lock alone never holds the chord"
            );
            assert!(
                !chord_held(MOD_SHIFT | lock, CHORD_MODS),
                "shift alone is not the chord"
            );
            assert!(
                !chord_held(MOD_CONTROL | lock, CHORD_MODS),
                "ctrl alone is not the chord"
            );
        }
    }

    #[test]
    fn chord_anchor_follows_the_pressed_chord() {
        // Alt+Tab and Alt+Shift+Tab keep the Alt anchor, whatever else is held with it.
        assert_eq!(chord_anchor(MOD_ALT), MOD_ALT);
        assert_eq!(chord_anchor(MOD_ALT | MOD_SHIFT), MOD_ALT);
        assert_eq!(chord_anchor(MOD_ALT | MOD_SUPER), MOD_ALT);
        // A rebound Super+Tab anchors on Super; Shift only reverses the direction.
        assert_eq!(chord_anchor(MOD_SUPER), MOD_SUPER);
        assert_eq!(chord_anchor(MOD_SUPER | MOD_SHIFT), MOD_SUPER);
        assert_eq!(chord_anchor(MOD_CONTROL), MOD_CONTROL);
        // Locks and mouse-button bits never anchor; a bare key falls back to Alt.
        assert_eq!(chord_anchor(MOD_SUPER | MOD_NUM_LOCK | 0x100), MOD_SUPER);
        assert_eq!(chord_anchor(0), CHORD_MODS);
        assert_eq!(chord_anchor(MOD_SHIFT), CHORD_MODS);
        assert_eq!(chord_anchor(MOD_LOCK), CHORD_MODS);
    }

    #[test]
    fn rebound_chord_holds_until_its_own_modifier_is_released() {
        let mut switcher = Switcher::default();
        assert!(switcher.open(vec![1, 2, 3], Step::Next));
        switcher.set_chord(chord_anchor(MOD_SUPER));
        // Releasing Tab while Super is still held keeps the session open.
        assert!(chord_held(MOD_SUPER, switcher.chord()));
        // Alt is not the anchor: Alt alone, with Super let go, does not keep the session open.
        assert!(chord_held(MOD_SUPER | MOD_ALT, switcher.chord()));
        assert!(!chord_held(MOD_ALT, switcher.chord()));
    }

    #[test]
    fn a_new_open_restores_the_alt_anchor() {
        let mut switcher = Switcher::default();
        switcher.open(vec![1, 2], Step::Next);
        switcher.set_chord(MOD_SUPER);
        switcher.cancel();
        assert!(switcher.open(vec![1, 2], Step::Next));
        assert_eq!(switcher.chord(), CHORD_MODS);
    }

    #[test]
    fn keyboard_hold_survives_commit_until_taken_once() {
        let mut switcher = Switcher::default();
        switcher.open(vec![1, 2], Step::Next);
        switcher.set_hold(KeyboardHold::Held);
        assert_eq!(switcher.commit(), Some(2));
        assert_eq!(
            switcher.take_hold(),
            KeyboardHold::Held,
            "the WM must ungrab this"
        );
        assert_eq!(
            switcher.take_hold(),
            KeyboardHold::Free,
            "the hold is released once"
        );
    }

    #[test]
    fn refused_grab_stays_pending_and_cancel_clears_it() {
        let mut switcher = Switcher::default();
        switcher.open(vec![1, 2], Step::Next);
        switcher.set_hold(KeyboardHold::Pending);
        switcher.cancel();
        assert!(!switcher.is_open());
        assert_eq!(switcher.take_hold(), KeyboardHold::Pending);
        assert_eq!(switcher.take_hold(), KeyboardHold::Free);
    }

    #[test]
    fn commit_returns_the_selected_window_and_closes() {
        let mut switcher = Switcher::default();
        switcher.open(vec![1, 2, 3], Step::Next);
        switcher.advance(Step::Next);
        assert_eq!(switcher.commit(), Some(3));
        assert_eq!(switcher.commit(), None, "a closed session commits nothing");
    }

    #[test]
    fn cancel_closes_without_a_target() {
        let mut switcher = Switcher::default();
        switcher.open(vec![1, 2], Step::Next);
        switcher.cancel();
        assert!(!switcher.is_open());
        assert_eq!(switcher.commit(), None);
    }

    #[test]
    fn focus_on_a_listed_window_keeps_the_session() {
        // A self-activating client that is in the list keeps the card open.
        assert!(focus_keeps_session(&[0x10, 0x20, DESKTOP_ENTRY], 0x20));
        // No window at all (None or PointerRoot) is not a client taking focus.
        assert!(focus_keeps_session(&[0x10], 0));
        assert!(focus_keeps_session(&[0x10], 1));
    }

    #[test]
    fn focus_on_an_unlisted_window_closes_the_session() {
        assert!(!focus_keeps_session(&[0x10, 0x20, DESKTOP_ENTRY], 0x99));
    }

    #[test]
    fn locked_session_refuses_to_open() {
        assert!(!lock_permits_switcher(true));
        assert!(lock_permits_switcher(false));
    }

    #[test]
    fn pending_hold_commits_on_alt_release_and_escape_cancels() {
        // Refused grab (Pending): the raw Alt release commits the highlighted window.
        let mut switcher = Switcher::default();
        switcher.open(vec![0x10, 0x20], Step::Next);
        switcher.set_hold(KeyboardHold::Pending);
        assert!(
            !chord_held(0, CHORD_MODS),
            "the released chord ends the session"
        );
        assert_eq!(switcher.commit(), Some(0x20));
        assert_eq!(switcher.take_hold(), KeyboardHold::Pending);

        // Escape with the same Pending hold closes without a target.
        let mut switcher = Switcher::default();
        switcher.open(vec![0x10, 0x20], Step::Next);
        switcher.set_hold(KeyboardHold::Pending);
        switcher.cancel();
        assert!(!switcher.is_open());
        assert_eq!(switcher.commit(), None);
        assert_eq!(switcher.take_hold(), KeyboardHold::Pending);
    }

    #[test]
    fn destroyed_highlighted_window_clamps_off_the_desktop_row() {
        // List [10, 20, 30, Desktop]; open highlights 20, one more press highlights 30. 30 is
        // destroyed: the clamp would land on the Desktop row, so the highlight moves to 20 instead.
        let mut switcher = Switcher::default();
        switcher.open(switcher_list(vec![0x10, 0x20, 0x30]), Step::Next);
        switcher.advance(Step::Next);
        assert_eq!(switcher.prune(|w| w != 0x30), PruneOutcome::Changed);
        assert_eq!(switcher.view(), Some((&[0x10, 0x20, DESKTOP_ENTRY][..], 1)));
        assert_eq!(switcher.commit(), Some(0x20));
    }

    #[test]
    fn preview_ledger_references_unchanged_content_and_renews_on_change() {
        let mut ledger = PreviewLedger::default();
        let first = ledger.record(7, 0xAA);
        assert_eq!(
            ledger.current(7, 0xAA),
            Some(first),
            "same content is a reference"
        );
        assert_eq!(
            ledger.current(7, 0xBB),
            None,
            "changed content must be resent"
        );
        let second = ledger.record(7, 0xBB);
        assert_ne!(first, second, "generations never repeat");
        ledger.clear();
        assert_eq!(
            ledger.current(7, 0xBB),
            None,
            "a new session resends everything"
        );
    }

    #[test]
    fn carry_pixels_fills_references_from_the_unflushed_signal() {
        let pixels = SwitcherThumb {
            width: 1,
            height: 1,
            generation: 4,
            rgba: std::sync::Arc::new(vec![9, 9, 9, 255]),
        };
        let previous = ControlSignal::WindowSwitcherChanged {
            open: true,
            immediate: false,
            selected: 0,
            entries: vec![SwitcherEntry {
                title: String::new(),
                app_id: String::new(),
                minimised: false,
                other_workspace: false,
                thumb: Some(pixels.clone()),
            }],
        };
        let reference = SwitcherThumb {
            rgba: std::sync::Arc::new(Vec::new()),
            ..pixels.clone()
        };
        let mut entries = vec![SwitcherEntry {
            title: String::new(),
            app_id: String::new(),
            minimised: false,
            other_workspace: false,
            thumb: Some(reference),
        }];
        carry_pixels(Some(previous), &mut entries);
        assert_eq!(entries[0].thumb, Some(pixels));
        carry_pixels(None, &mut entries);
    }

    #[test]
    fn thumb_rgba_swaps_bgrx_to_opaque_rgba_and_checks_length() {
        // One BGRX pixel per entry: blue, green, red, padding.
        let bgrx = [1, 2, 3, 0, 4, 5, 6, 0];
        assert_eq!(
            thumb_rgba(2, 1, &bgrx),
            Some(vec![3, 2, 1, 255, 6, 5, 4, 255])
        );
        assert_eq!(thumb_rgba(2, 2, &bgrx), None, "length must match w*h*4");
        assert_eq!(thumb_rgba(THUMB_MAX_W + 1, 1, &[0; 4]), None);
    }

    #[test]
    fn keysyms_map_to_steps_commit_and_cancel() {
        assert_eq!(
            classify_switcher_key(XK_TAB, false),
            SwitcherKey::Step(Step::Next)
        );
        assert_eq!(
            classify_switcher_key(XK_TAB, true),
            SwitcherKey::Step(Step::Prev)
        );
        assert_eq!(
            classify_switcher_key(XK_LEFT_TAB, false),
            SwitcherKey::Step(Step::Next)
        );
        assert_eq!(
            classify_switcher_key(XK_LEFT, false),
            SwitcherKey::Step(Step::Prev)
        );
        assert_eq!(
            classify_switcher_key(XK_DOWN, false),
            SwitcherKey::Step(Step::Next)
        );
        assert_eq!(classify_switcher_key(XK_RETURN, false), SwitcherKey::Commit);
        assert_eq!(classify_switcher_key(XK_ESCAPE, false), SwitcherKey::Cancel);
        assert_eq!(classify_switcher_key(0x61, false), SwitcherKey::Ignore);
    }
}
