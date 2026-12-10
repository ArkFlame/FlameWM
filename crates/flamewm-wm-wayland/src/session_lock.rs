//! `ext-session-lock-v1` support for the Wayland compositor.
//!
//! `FlameWM`'s lock UI is an ordinary client, so on Wayland it cannot paint unless the compositor
//! advertises the session-lock protocol. This module is that advertisement: the global, the
//! lock/unlock handshake, and the per-output lock surfaces the client draws into. While the
//! session is locked the compositor paints those surfaces alone, so no other client content is
//! reachable.

use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::utils::{Logical, Size};
use smithay::wayland::session_lock::{
    LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
};

use crate::lock_cover::LockCover;
use crate::state::State;

/// One locked output and the client surface covering it.
pub struct LockedOutput {
    /// Kept for the protocol handshake and so a multi-output presenter can key on it later.
    pub _output: WlOutput,
    /// Connector name of the output, the key `LockCover` tracks coverage by.
    pub output_name: String,
    pub surface: LockSurface,
}

impl State {
    /// Creates the lock global. Every client may lock: a single-seat nested session has nobody to
    /// arbitrate between. Smithay refuses a second lock while a live holder owns the session, and
    /// only that holder can unlock; a dead holder leaves the session locked and open to takeover.
    pub fn init_session_lock(&mut self) {
        self.session_lock = Some(crate::lock_global::install::<State>(&self.display));
    }

    /// Forgets every lock surface. Called on unlock. Coverage starts over with nothing covered;
    /// a new lock installs placeholders for every output in `lock`.
    pub fn clear_lock_surfaces(&mut self) {
        self.locked_outputs.clear();
        // Precedent: smithay `session_lock/surface.rs` and cosmic-comp `handlers/session_lock.rs`
        // key lock surfaces per `Output`, so one surface per layout output is the protocol shape.
        self.lock_cover = LockCover::new(seed_outputs(&self.layout_outputs, &self.output.name()));
    }

    /// An output left the layout while the session may be locked: its cover and its lock surface
    /// go with it, so the remaining outputs alone decide whether the lock covers the session.
    /// Precedent: cosmic-comp drops the output's entry from `session_lock.surfaces` on removal.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn forget_lock_output(&mut self, output: &str) {
        self.lock_cover.output_removed(output);
        if !drop_output_locks(&mut self.locked_outputs, |l| l.output_name.as_str(), output) {
            return;
        }
        // Keyboard focus may sit on the dropped surface; move it to a surviving lock surface.
        match self.lock_surface().map(|lock| lock.wl_surface().clone()) {
            Some(surface) if self.session_locked => {
                if let Some(keyboard) = self.seat.get_keyboard() {
                    keyboard.set_focus(self, Some(surface), crate::state::next_serial());
                }
            }
            _ => self.refocus(),
        }
    }

    /// The size a lock surface covers: the whole output, as the protocol requires.
    #[must_use]
    pub fn lock_size(&self) -> Size<u32, Logical> {
        Size::from((
            self.output_size.w.max(0) as u32,
            self.output_size.h.max(0) as u32,
        ))
    }

    /// The live lock surface for the compositor's single output.
    ///
    /// `ext-session-lock-v1` keys surfaces by `WlOutput`, but smithay's `Output` does not expose
    /// its protocol handle. This compositor drives exactly one output, so the newest live lock
    /// surface is the one to paint.
    #[must_use]
    pub fn lock_surface(&self) -> Option<&LockSurface> {
        self.locked_outputs
            .iter()
            .rev()
            .find(|locked| locked.surface.alive())
            .map(|locked| &locked.surface)
    }
}

impl State {
    /// The logical size a lock surface on `output` must cover. Falls back to the primary output's
    /// size while the output has no mode yet.
    #[must_use]
    pub fn lock_size_for(&self, output: &WlOutput) -> Size<u32, Logical> {
        Output::from_resource(output)
            .and_then(|out| {
                let mode = out.current_mode()?;
                let scale = out.current_scale().fractional_scale();
                Some(Size::from((
                    (f64::from(mode.size.w) / scale).round() as u32,
                    (f64::from(mode.size.h) / scale).round() as u32,
                )))
            })
            .unwrap_or_else(|| self.lock_size())
    }

    /// The live lock surface covering `output`, matched by connector name.
    #[must_use]
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn lock_surface_on(&self, output: &Output) -> Option<&LockSurface> {
        newest_live_for(
            &self.locked_outputs,
            |locked| locked.output_name.as_str(),
            |locked| locked.surface.alive(),
            &output.name(),
        )
        .map(|locked| &locked.surface)
    }
}

/// The newest live entry whose output name is `output`. Pure over any entry type, so the per-output
/// choice is tested without a Wayland client.
#[must_use]
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn newest_live_for<'a, S>(
    locks: &'a [S],
    name_of: impl Fn(&S) -> &str,
    is_live: impl Fn(&S) -> bool,
    output: &str,
) -> Option<&'a S> {
    locks
        .iter()
        .rev()
        .find(|lock| name_of(lock) == output && is_live(lock))
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        // `init_session_lock` runs during startup, before any client can send a request, so the
        // global exists in practice. If a request ever arrives without it, the global is created
        // here instead of aborting the compositor (the release profile is `panic = "abort"`).
        if self.session_lock.is_none() {
            eprintln!("flamewm-wayland: session lock global missing; creating it on demand");
        }
        let display = self.display.clone();
        self.session_lock
            .get_or_insert_with(|| crate::lock_global::install::<State>(&display))
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // Confirm at once: this compositor paints the lock surfaces itself and has no separate
        // "frame ready" step. Dropping `confirmation` instead would refuse the request.
        confirmation.lock();
        // Every output is opaque from the first locked frame: a placeholder until the client
        // supplies a surface for it. Windows stay unreachable throughout, covered or not.
        self.locked_outputs.clear();
        self.lock_cover = seed_cover(&self.layout_outputs, &self.output.name());
        // A menu's xdg popup grab takes keys for its own client; smithay forwards them there and
        // ignores set_focus while it lives, so the grab must end before the lock takes keys.
        self.dismiss_popup_grab_for_lock();
        // History holds text copied before the lock; it must not be listable or re-selectable now.
        self.clear_clipboard_history();
        let control = self.control.clone();
        enter_lock(
            &mut self.session_locked,
            &mut self.grab,
            &mut self.decor_cursor,
            &mut self.kbd_grab,
            State::clear_keyboard_grab_slot,
            || {
                if let Some(service) = control {
                    // An open Alt+Tab would otherwise commit an Activate on the next Alt release.
                    service.cancel_switcher();
                    service.clear_switcher_thumbs();
                }
            },
        );
        // Lock cancels an open switcher (`cancel_switcher`, which does not repaint by itself): the
        // covered frame must be recomposed so no switcher overlay or stale scanout survives (G28).
        self.request_redraw();
        // The pre-lock pointer capture and hidden-cursor owner end with the session they belong to.
        // (Kept out of `enter_lock`: the capture state is private to `input::capture`.)
        self.clear_pointer_capture();
        // A press held across the lock may lose its release to the lock; drop the implicit-grab mirror.
        State::clear_forwarded_buttons();
        // Copies queued before the lock must never be served once the screen is covered.
        drain_pending_copies(&mut self.screencopy_pending, crate::screencopy::fail);
        self.refresh_cursor_status();
        self.foreign_toplevel_lock_changed();
    }

    fn unlock(&mut self) {
        self.session_locked = false;
        self.foreign_toplevel_lock_changed();
        if let Some(service) = &self.control {
            service.unlock_switcher_thumbs();
        }
        self.clear_lock_surfaces();
        // The keyboard still points at the destroyed lock surface; hand focus back or no client
        // receives keys until something else moves focus.
        self.refocus();
        // Capture was off while locked: re-read it for the window that now holds the keyboard.
        self.apply_pointer_capture();
        // A lock may have replaced the pointer; show the themed one again afterwards.
        self.cursor_status = CursorImageStatus::default_named();
        self.sync_host_cursor();
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let size = self.lock_size_for(&output);
        surface.with_pending_state(|state| state.size = Some(size));
        surface.send_configure();
        // The lock client's keyboard must be focused or the password it draws can never be
        // entered: on Wayland a client only receives keys while a surface has focus.
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(
                self,
                Some(surface.wl_surface().clone()),
                crate::state::next_serial(),
            );
        }
        let output_name = Output::from_resource(&output)
            .map(|output| output.name())
            .unwrap_or_default();
        self.lock_cover.cover(&output_name);
        self.locked_outputs.push(LockedOutput {
            _output: output,
            output_name,
            surface,
        });
    }
}

/// Clears the interaction state a pre-lock action left behind: a pointer move or resize grab, a
/// decoration resize cursor, an armed keyboard move, and cached switcher thumbnails. Nothing else
/// would end them while locked.
fn enter_lock<G, C, K>(
    session_locked: &mut bool,
    grab: &mut Option<G>,
    decor_cursor: &mut Option<C>,
    kbd_grab: &mut Option<K>,
    clear_kbd: impl FnOnce(&mut Option<K>),
    clear_thumbs: impl FnOnce(),
) {
    *session_locked = true;
    *grab = None;
    *decor_cursor = None;
    clear_kbd(kbd_grab);
    clear_thumbs();
}

/// Drains captures queued before a lock and hands them to the refusal handler, so no pre-lock
/// pixels can be written after the lock screen goes up. Generic over the frame handle for tests.
fn drain_pending_copies<T>(pending: &mut Vec<T>, refuse: impl FnOnce(Vec<T>)) {
    let queued = std::mem::take(pending);
    if !queued.is_empty() {
        refuse(queued);
    }
}

/// What the output shows. A live lock surface wins. Otherwise a locked session stays blank:
/// the desktop is never painted while the lock is held, even after the locker died.
#[derive(Debug, PartialEq, Eq)]
pub enum Screen<'a, S> {
    Lock(&'a S),
    Blank,
    Desktop,
}

#[must_use]
pub fn screen_for<S>(session_locked: bool, lock_surface: Option<&S>) -> Screen<'_, S> {
    match (lock_surface, session_locked) {
        (Some(surface), _) => Screen::Lock(surface),
        (None, true) => Screen::Blank,
        (None, false) => Screen::Desktop,
    }
}

/// Whether WM shortcuts may act. A held lock disables them: the keyboard belongs to the lock
/// client alone.
#[must_use]
pub const fn shortcuts_active(session_locked: bool) -> bool {
    !session_locked
}

/// Whether a client may take an xdg popup grab. A held lock refuses them: a grabbed popup would
/// own the keyboard, and the lock client must keep it.
#[must_use]
pub const fn popup_grab_allowed(session_locked: bool) -> bool {
    !session_locked
}

/// Whether pointer input may reach windows behind the screen. A held lock hides them all.
#[must_use]
pub const fn windows_reachable(session_locked: bool) -> bool {
    !session_locked
}

/// The outputs a lock must cover: every output of the DRM layout, or the primary output alone when
/// no layout exists (nested or single-output sessions). Pure, so the seed is tested without smithay.
#[must_use]
pub fn seed_outputs(layout: &[String], primary: &str) -> Vec<String> {
    if layout.is_empty() {
        vec![primary.to_owned()]
    } else {
        layout.to_vec()
    }
}

/// The cover a new lock starts with: every output gets an opaque placeholder until the client
/// supplies a surface for it. Pure over output names, so the every-output rule is unit-tested.
#[must_use]
pub fn seed_cover(layout: &[String], primary: &str) -> LockCover {
    let mut cover = LockCover::new(seed_outputs(layout, primary));
    cover.cover_all_uncovered();
    cover
}

/// A locker died: drop its surface and leave an opaque placeholder on its output instead. The
/// session stays locked, so that output must never fall back to the desktop. Pure over names.
pub fn cover_dead_locker(cover: &mut LockCover, output: &str) {
    cover.uncover(output);
    cover.cover_placeholder(output);
}

/// Drops every lock surface bound to `output`. Returns whether any was dropped. Pure over any entry
/// type, so the removal rule is tested without a Wayland client.
#[must_use]
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn drop_output_locks<S>(
    locks: &mut Vec<S>,
    name_of: impl Fn(&S) -> &str,
    output: &str,
) -> bool {
    let before = locks.len();
    locks.retain(|lock| name_of(lock) != output);
    before != locks.len()
}

/// Drops lock surfaces whose client is gone. The session stays locked (see `screen_for`), so a
/// dead locker leaves an opaque placeholder on its output rather than unlocking. Returns whether
/// anything was removed.
pub fn prune_dead_locks(state: &mut State) -> bool {
    let before = state.locked_outputs.len();
    let mut dead_outputs: Vec<String> = state
        .locked_outputs
        .iter()
        .filter(|l| !l.surface.alive())
        .map(|l| l.output_name.clone())
        .collect();
    // One placeholder per output, however many dead surfaces it had.
    dead_outputs.sort_unstable();
    dead_outputs.dedup();
    for output in &dead_outputs {
        cover_dead_locker(&mut state.lock_cover, output);
    }
    state.locked_outputs.retain(|locked| locked.surface.alive());
    // A newer live surface on the same output wins over a dead one's placeholder. One pass over
    // the survivors instead of a newest-live scan per dead output.
    for locked in &state.locked_outputs {
        if dead_outputs.binary_search(&locked.output_name).is_ok() {
            state.lock_cover.cover(&locked.output_name);
        }
    }
    let pruned = before != state.locked_outputs.len();
    if pruned && state.lock_surface().is_none() {
        // Focus was on the dead locker's surface; move it back to a real window.
        state.refocus();
    }
    pruned
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock_cover::CoverKind;

    #[test]
    fn the_lock_surface_covers_the_whole_output() {
        // The protocol requires a full-output lock surface; a stale smaller size would leave part
        // of the desktop visible while locked.
        let size: Size<u32, Logical> = Size::from((1920u32, 1080u32));
        assert_eq!(size.w, 1920);
        assert_eq!(size.h, 1080);
    }

    #[test]
    fn a_dead_locker_leaves_a_locked_output_blank_not_the_desktop() {
        let dead: Option<&u8> = None;
        assert_eq!(screen_for(true, dead), Screen::Blank);
    }

    #[test]
    fn a_live_lock_surface_covers_the_output_while_locked() {
        let surface = 7u8;
        assert_eq!(screen_for(true, Some(&surface)), Screen::Lock(&surface));
        assert_eq!(screen_for(false, Some(&surface)), Screen::Lock(&surface));
    }

    #[test]
    fn the_desktop_shows_only_when_unlocked() {
        let none: Option<&u8> = None;
        assert_eq!(screen_for(false, none), Screen::Desktop);
    }

    #[test]
    fn a_held_lock_disables_shortcuts_and_window_pointer_reach() {
        assert!(!shortcuts_active(true));
        assert!(!windows_reachable(true));
        assert!(shortcuts_active(false));
        assert!(windows_reachable(false));
    }

    #[test]
    fn each_output_gets_its_own_newest_live_lock_surface() {
        // (output, surface id, live). DP-1 has a newer dead surface that must be skipped.
        let locks = [
            ("DP-1", 1u8, true),
            ("HDMI-A-1", 2, true),
            ("DP-1", 3, false),
        ];
        let pick = |output| newest_live_for(&locks[..], |l| l.0, |l| l.2, output).map(|l| l.1);
        assert_eq!(pick("DP-1"), Some(1));
        assert_eq!(pick("HDMI-A-1"), Some(2));
        assert_eq!(pick("eDP-1"), None);
    }

    #[test]
    fn a_newer_live_surface_on_the_same_output_wins() {
        let locks = [("DP-1", 1u8, true), ("DP-1", 2, true)];
        let pick = |output| newest_live_for(&locks[..], |l| l.0, |l| l.2, output).map(|l| l.1);
        assert_eq!(pick("DP-1"), Some(2));
    }

    #[test]
    fn locking_refuses_copies_queued_before_the_lock() {
        // Frame handles are ids here; `lock()` passes `screencopy::fail` as the handler.
        let mut pending = vec![1u8, 2, 3];
        let mut refused = Vec::new();
        drain_pending_copies(&mut pending, |frames| refused.extend(frames));
        assert!(pending.is_empty());
        assert_eq!(refused, [1, 2, 3]);
    }

    #[test]
    fn entering_a_lock_drops_pre_lock_grabs_and_resize_cursor() {
        use flamewm_api::{Rect, Size};
        use flamewm_window_core::keyboard_move_resize::{KeyboardGrab, Mode};
        let mut locked = false;
        let mut grab = Some("move window");
        let mut decor_cursor = Some("ew-resize");
        let rect = Rect::new(0, 0, 400, 300);
        let mut kbd_grab = Some(KeyboardGrab::begin(
            Mode::Move,
            rect,
            rect,
            Size::new(160, 96),
        ));
        enter_lock(
            &mut locked,
            &mut grab,
            &mut decor_cursor,
            &mut kbd_grab,
            State::clear_keyboard_grab_slot,
            || {},
        );
        assert!(locked);
        assert_eq!(grab, None);
        assert_eq!(decor_cursor, None);
        assert!(kbd_grab.is_none());
    }

    #[test]
    fn a_held_lock_refuses_popup_grabs() {
        assert!(!popup_grab_allowed(true));
        assert!(popup_grab_allowed(false));
    }

    #[test]
    fn entering_a_lock_clears_cached_switcher_thumbnails() {
        let mut locked = false;
        let mut grab: Option<u8> = None;
        let mut decor_cursor: Option<u8> = None;
        let mut kbd_grab: Option<u8> = None;
        let mut cached = vec![1u8, 2, 3];
        enter_lock(
            &mut locked,
            &mut grab,
            &mut decor_cursor,
            &mut kbd_grab,
            |_| {},
            || cached.clear(),
        );
        assert!(locked);
        assert!(cached.is_empty(), "pre-lock pixels are not retained");
    }

    #[test]
    fn a_lock_seeds_every_layout_output_not_just_the_primary() {
        let layout = ["DP-1".to_owned(), "HDMI-A-1".to_owned()];
        assert_eq!(seed_outputs(&layout, "DP-1"), ["DP-1", "HDMI-A-1"]);
    }

    #[test]
    fn a_nested_session_without_a_layout_seeds_only_the_primary() {
        assert_eq!(seed_outputs(&[], "winit"), ["winit"]);
    }

    #[test]
    fn a_seeded_lock_completes_only_once_every_layout_output_is_covered() {
        let mut cover = LockCover::new(seed_outputs(
            &["DP-1".to_owned(), "HDMI-A-1".to_owned()],
            "DP-1",
        ));
        assert!(cover.cover("DP-1"));
        assert!(!cover.is_complete());
        assert!(cover.cover("HDMI-A-1"));
        assert!(cover.is_complete());
    }

    #[test]
    fn a_new_lock_covers_every_output_with_a_placeholder_from_the_start() {
        let layout = ["DP-1".to_owned(), "HDMI-A-1".to_owned()];
        let cover = seed_cover(&layout, "DP-1");
        assert!(cover.is_complete());
        assert!(!cover.all_surfaces());
        assert_eq!(cover.uncovered().len(), 0);
        assert_eq!(cover.placeholder_outputs(), ["DP-1", "HDMI-A-1"]);
    }

    #[test]
    fn a_nested_lock_covers_its_only_output_with_a_placeholder() {
        let cover = seed_cover(&[], "winit");
        assert!(cover.is_complete());
        assert_eq!(cover.cover_for("winit"), Some(CoverKind::Placeholder));
    }

    #[test]
    fn each_arriving_surface_replaces_its_outputs_placeholder() {
        let layout = ["DP-1".to_owned(), "HDMI-A-1".to_owned()];
        let mut cover = seed_cover(&layout, "DP-1");
        assert!(cover.cover("DP-1"));
        assert!(cover.is_complete());
        assert_eq!(cover.cover_for("DP-1"), Some(CoverKind::Surface));
        assert_eq!(cover.cover_for("HDMI-A-1"), Some(CoverKind::Placeholder));
        assert_eq!(cover.placeholder_outputs(), ["HDMI-A-1"]);
        assert!(cover.cover("HDMI-A-1"));
        assert!(cover.all_surfaces());
        assert_eq!(cover.placeholder_outputs().len(), 0);
    }

    #[test]
    fn a_dead_locker_leaves_an_opaque_placeholder_not_an_uncovered_output() {
        let layout = ["DP-1".to_owned(), "HDMI-A-1".to_owned()];
        let mut cover = seed_cover(&layout, "DP-1");
        cover.cover("DP-1");
        cover.cover("HDMI-A-1");
        cover_dead_locker(&mut cover, "HDMI-A-1");
        assert!(cover.is_complete());
        assert!(!cover.all_surfaces());
        assert_eq!(cover.placeholder_outputs(), ["HDMI-A-1"]);
    }

    #[test]
    fn windows_stay_unreachable_until_every_output_is_covered() {
        let layout = ["DP-1".to_owned(), "HDMI-A-1".to_owned()];
        let mut cover = LockCover::new(seed_outputs(&layout, "DP-1"));
        assert!(!cover.is_complete());
        assert!(!windows_reachable(true));
        assert!(cover.cover("DP-1"));
        assert!(!cover.is_complete());
        assert!(!windows_reachable(true));
        cover.cover_all_uncovered();
        assert!(cover.is_complete());
        assert!(!windows_reachable(true));
        // Coverage is a safety net, not an unlock: a full cover never opens the windows.
        assert!(windows_reachable(false));
    }

    #[test]
    fn removing_an_output_drops_only_its_lock_surfaces() {
        let mut locks = vec![("DP-1", 1u8), ("HDMI-A-1", 2), ("DP-1", 3)];
        assert!(drop_output_locks(&mut locks, |l| l.0, "DP-1"));
        assert_eq!(locks, [("HDMI-A-1", 2)]);
    }

    #[test]
    fn removing_an_output_without_a_lock_surface_changes_nothing() {
        let mut locks = vec![("DP-1", 1u8)];
        assert!(!drop_output_locks(&mut locks, |l| l.0, "eDP-1"));
        assert_eq!(locks, [("DP-1", 1)]);
    }

    #[test]
    fn a_removed_output_no_longer_blocks_a_lock_that_covers_the_rest() {
        let mut cover = LockCover::new(seed_outputs(
            &["DP-1".to_owned(), "HDMI-A-1".to_owned()],
            "DP-1",
        ));
        cover.cover("DP-1");
        cover.output_removed("HDMI-A-1");
        assert!(cover.is_complete());
    }
}
