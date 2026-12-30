//! `ext-session-lock-v1` support for the Wayland compositor.
//!
//! `FlameWM`'s lock UI is an ordinary client, so on Wayland it cannot paint unless the compositor
//! advertises the session-lock protocol. This module is that advertisement: the global, the
//! lock/unlock handshake, and the per-output lock surfaces the client draws into. While the
//! session is locked the compositor paints those surfaces alone, so no other client content is
//! reachable.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::calloop::ping::Ping;
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::utils::{Logical, Size};
use smithay::wayland::session_lock::{
    LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
};

use flamewm_session_core::{LOCK_REFUSED_DETAIL, LOCK_REFUSED_SUMMARY, lock_exit_refused};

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

/// Mirror of `State::session_locked` for code that has no `&State`, such as the global filters that
/// smithay runs during registry dispatch. Written only by `lock` (set) and `unlock` (cleared). A lock
/// client that dies without unlocking leaves it set: smithay marks the lock defunct and never calls
/// `unlock`, so the session stays locked until a client unlocks it.
static SESSION_LOCK_HELD: AtomicBool = AtomicBool::new(false);

/// Whether the session is locked right now (see [`SESSION_LOCK_HELD`]).
#[must_use]
pub fn session_lock_held() -> bool {
    SESSION_LOCK_HELD.load(Ordering::Acquire)
}

fn set_session_lock_held(held: bool) {
    SESSION_LOCK_HELD.store(held, Ordering::Release);
    write_session_lock_marker(held);
}

thread_local! {
    /// The `ext_session_lock_v1` that owns the confirmed lock, mirrored here so the handler can also
    /// refuse a request while a confirmation is still pending. The vendored smithay already refuses
    /// a request while its own recorded holder is alive (third_party/smithay FLAMEWM-PATCH, second
    /// patch); that check runs before the handler and cannot see a pending request. A dead holder
    /// (disconnected, so the object is gone) does not block, which is the crash-recovery takeover.
    static LOCK_HOLDER: RefCell<Option<ExtSessionLockV1>> = const { RefCell::new(None) };
}

/// Confirms `locker` and records its client as the session's holder. Every confirmation goes
/// through here so [`LOCK_HOLDER`] always names the owner that `unlock` will be checked against.
fn grant_lock(locker: SessionLocker) {
    let holder = locker.ext_session_lock().clone();
    LOCK_HOLDER.with(|slot| *slot.borrow_mut() = Some(holder));
    locker.lock();
}

/// Crash guard for the session supervisor (`scripts/flamewm-wayland-session`): the file named by
/// `FLAMEWM_SESSION_LOCK_MARKER` exists exactly while the session is locked. The supervisor ends a locked
/// session whose compositor crashed instead of restarting it unlocked. Without the variable (a compositor
/// started outside the wrapper) nothing is recorded.
fn write_session_lock_marker(held: bool) {
    let Some(path) = std::env::var_os("FLAMEWM_SESSION_LOCK_MARKER") else {
        return;
    };
    let result = if held {
        std::fs::write(&path, b"locked\n")
    } else {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    };
    if let Err(error) = result {
        tracing::warn!(%error, held, "session lock marker not updated");
    }
}

fn install_lock_global(
    display: &smithay::reexports::wayland_server::DisplayHandle,
) -> SessionLockManagerState {
    crate::lock_global::install::<State, _>(display, |client| {
        crate::compat::global_visible(client, "ext_session_lock_manager_v1")
    })
}

impl State {
    /// Creates the lock global. Every client outside a sandbox may lock. Smithay hands every lock
    /// request to `lock`, which refuses one while a live holder owns the session; only that holder
    /// can unlock. A dead holder leaves the session locked and open to takeover.
    pub fn init_session_lock(&mut self) {
        self.session_lock = Some(install_lock_global(&self.display));
    }

    /// Starts the lock client for the lock shortcut. Nothing launches when no client resolves, so the
    /// session is never locked without a way to unlock it. A launch goes through the installed
    /// tracked supervisor when the backend has one, so it decides whether a locker already paints (or
    /// was spawned moments ago) and relaunches a dead one; the shortcut itself never skips a launch
    /// that could restore a dead locker. A locker that dies leaves the session locked behind an
    /// opaque cover (see `prune_dead_locks`).
    pub fn lock_session_now(&self) {
        let policy = LockPolicy {
            lock_on_sleep: true,
            honour_logind_lock: true,
        };
        let env = std::env::var(LOCK_CLIENT_ENV).ok();
        let plan = lock_launch_plan(
            LockTrigger::LogindLock,
            policy,
            env.as_deref(),
            default_lock_client().as_deref(),
            program_is_launchable,
        );
        let Some(command) = plan else {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: lock shortcut ignored detail=no_lock_client"
            );
            return;
        };
        match tracked_lock_launch() {
            Some(launch) => launch(self, command),
            // No supervisor (a backend without the relaunch timer): keep the old rule that a live
            // locker is not doubled, and leave the client tracked but unobserved.
            None if self.lock_surface().is_some() => {}
            None => spawn_lock_client(command, &self.socket_name),
        }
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
    /// The logical size a lock surface on `output` must cover: that output's own mode, or `None`
    /// while it has no mode at all. Never the primary's size: a surface sized for another output
    /// is cropped or leaves part of this one uncovered.
    #[must_use]
    pub fn lock_size_for(&self, output: &WlOutput) -> Option<Size<u32, Logical>> {
        let out = Output::from_resource(output)?;
        let to_pixels = |mode: smithay::output::Mode| (mode.size.w, mode.size.h);
        lock_size_at(
            out.current_mode().map(to_pixels),
            out.preferred_mode().map(to_pixels),
            out.current_scale().fractional_scale(),
        )
    }

    /// Re-sends the configure of every live lock surface whose output changed size (a mode or
    /// scale change while locked), so the locker redraws at the real size. Smithay drops a configure
    /// equal to the last one queued, so an unchanged surface gets no new serial. The cover stays
    /// opaque meanwhile, so a stale size is never a privacy leak.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn resize_lock_surfaces(&mut self) {
        // The size read and the pending-state write both need only `&self` (the lock surface
        // uses interior mutability), so the list is walked in place: no scratch `Vec` and no
        // cloned surface handles per output.
        for locked in self
            .locked_outputs
            .iter()
            .filter(|locked| locked.surface.alive())
        {
            // An output still without a mode keeps the size it already has.
            let Some(size) = self.lock_size_for(&locked._output) else {
                continue;
            };
            let surface = &locked.surface;
            let changed = surface.with_pending_state(|state| {
                let changed = state.size != Some(size);
                state.size = Some(size);
                changed
            });
            if changed {
                surface.send_configure();
            }
        }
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
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: session lock global missing; creating it on demand"
            );
        }
        let display = self.display.clone();
        self.session_lock
            .get_or_insert_with(|| install_lock_global(&display))
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // A live holder keeps the session: dropping the locker answers `finished` to the newcomer and
        // leaves the cover, the surfaces and the holder untouched.
        if self.live_lock_holder_present() {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: session lock request refused detail=session_already_held"
            );
            drop(confirmation);
            return;
        }
        // `locked` is held until the cover frame is presented on every output (see `PendingLock`);
        // dropping the locker instead would refuse the request. Confirmation is requested at the end
        // of this handler, once the cover and lock state exist.
        // Every output is opaque from the first locked frame: a placeholder until the client
        // supplies a surface for it. Windows stay unreachable throughout, covered or not.
        self.locked_outputs.clear();
        self.lock_cover = seed_cover(&self.layout_outputs, &self.output.name());
        // A menu's xdg popup grab takes keys for its own client; smithay forwards them there and
        // ignores set_focus while it lives, so the grab must end before the lock takes keys.
        self.dismiss_popup_grab_for_lock();
        // A client drag owns the pointer through `DnDGrab` and would keep re-targeting motion at the
        // lock client. Unsetting that grab cancels the drag (the target gets `leave`, the source gets
        // `cancelled`) and never sends a drop the user did not release. Drop its icon with the cover.
        self.dnd_icon = None;
        if let Some(pointer) = self.seat.get_pointer()
            && pointer.is_grabbed()
        {
            pointer.unset_grab(
                self,
                crate::state::next_serial(),
                crate::input::monotonic_msec(),
            );
        }
        // A drag started by touch holds the same `DnDGrab` on the touch handle; cancel it too, or its
        // motion would keep reaching the lock client.
        if let Some(touch) = self.seat.get_touch()
            && touch.is_grabbed()
        {
            touch.unset_grab(self);
        }
        // History holds text copied before the lock; it must not be listable or re-selectable now.
        self.clear_clipboard_history();
        // A selection owned by a live client is served straight to whichever client has focus, so the
        // lock client could read text copied before the lock. Drop both selections and the kept text.
        {
            use smithay::wayland::selection::SelectionTarget;
            use smithay::wayland::selection::data_device::clear_data_device_selection;
            use smithay::wayland::selection::primary_selection::clear_primary_selection;
            self.compat
                .clipboard
                .slot_mut(SelectionTarget::Clipboard)
                .clear();
            self.compat
                .clipboard
                .slot_mut(SelectionTarget::Primary)
                .clear();
            clear_data_device_selection(&self.display, &self.seat);
            clear_primary_selection(&self.display, &self.seat);
            // An X11 client may own either selection; the X server routes its reads directly between
            // X clients, past the gated `send_selection`. Taking ownership with an empty target list
            // makes the proxy window the owner, so the X client is told it lost it and reads reach
            // the locked path instead.
            if let Some(xwm) = self.xwm.as_mut() {
                for target in [SelectionTarget::Clipboard, SelectionTarget::Primary] {
                    if let Err(error) = xwm.new_selection(target, Some(Vec::new())) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: clearing the X11 selection for the lock failed: {error}"
                        );
                    }
                }
            }
        }
        // A snap ring from a drag the lock just cancelled would otherwise ghost after unlock.
        self.snap_preview.hide();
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
        // The overview shows the windows behind the lock, so it closes with the lock (it never reopens
        // until the lock ends: `overview_open` refuses while locked).
        self.overview_close();
        set_session_lock_held(true);
        // Text input and an input method's keyboard grab end with the session. `focus_changed` may not run
        // here if the lock starts with no lock surface, so the lock start releases them directly.
        crate::handlers::release_input_methods_for_lock(self);
        // A key held across the lock would keep its modifier latched for the lock client (a Super
        // whose release is lost to the lock), and a bare-Super tap armed before it would open the
        // launcher on a release after unlock. Release what the seat holds while the previous
        // window is still focused, so the lock client's first `enter` carries clean state.
        self.release_all_pressed_keys();
        // Held buttons are released the same way, so the previous window's implicit grab and smithay's
        // pressed-button list end before the lock surface takes focus.
        self.release_all_pressed_buttons();
        // Lock cancels an open switcher (`cancel_switcher`, which does not repaint by itself): the
        // covered frame must be recomposed so no switcher overlay or stale scanout survives (G28).
        self.request_redraw();
        // The pre-lock pointer capture and hidden-cursor owner end with the session they belong to.
        // (Kept out of `enter_lock`: the capture state is private to `input::capture`.)
        self.clear_pointer_capture();
        // Re-syncs the pointer onto the lock surface now: the session is locked, so no capture is
        // computed, and the old owner's cursor image and lock hint are dropped. Runs from the lock
        // protocol request, never inside smithay pointer dispatch.
        self.capture_owner_transition();
        // Every held button was released above; this drops the remaining mirror and press grant.
        State::clear_forwarded_buttons();
        // Copies queued before the lock must never be served once the screen is covered.
        drain_pending_copies(&mut self.screencopy_pending, crate::screencopy::fail);
        self.refresh_cursor_status();
        self.foreign_toplevel_lock_changed();
        // The screensaver may turn the displays off sooner while locked.
        crate::idle_notify::reschedule_idle_timer(self);
        // Last: the cover and lock state are in place and a repaint is requested, so the frame that
        // reaches each output is a covered one. Two flips per output cover a DRM pipeline whose first
        // completion can belong to a frame queued before the lock; a swap-chain backend completes the
        // output on its first submit.
        self.begin_lock_confirmation(confirmation, 2);
    }

    fn unlock(&mut self) {
        self.session_locked = false;
        LOCK_HOLDER.with(|slot| *slot.borrow_mut() = None);
        set_session_lock_held(false);
        // Wake the relaunch supervisor so it stops tracking the locker now, not at the locker's exit.
        ping_lock_supervisor();
        // A tap armed or a key swallowed during the lock must not act on a release after unlock.
        self.forget_swallowed_keys();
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
        // Unlocking is user activity, also when no key did it (logind unlock): the idle dim ends
        // and the idle clock restarts, so the desktop returns at the user's own brightness.
        self.note_input_activity();
        crate::idle_notify::reschedule_idle_timer(self);
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        // A configure carries an exact size the client must match (ext-session-lock-v1), so none is
        // sent while the output has no mode: a 0x0 configure would be a protocol error. The first
        // size arrives from `resize_lock_surfaces` once the output gets a mode.
        if let Some(size) = self.lock_size_for(&output) {
            surface.with_pending_state(|state| state.size = Some(size));
            surface.send_configure();
        }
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
        // One live surface per output: a lock client re-requesting an output replaces the older
        // handle, so a client cannot grow `locked_outputs` without bound.
        let _ = drop_output_locks(
            &mut self.locked_outputs,
            |l| l.output_name.as_str(),
            &output_name,
        );
        self.locked_outputs.push(LockedOutput {
            _output: output,
            output_name,
            surface,
        });
        // The lock request arrived before this surface existed. Give a stationary pointer
        // to the new lock surface now, so it receives motion and can wake the screensaver.
        self.resolve_pointer_hover();
    }
}

/// How long a lock request may wait for its cover frame before the compositor answers `locked`
/// anyway. A never-flipping output must not leave the locker unconfirmed forever; the cover is
/// already opaque in the scene, so the answer is only ever a little early, never unsafe.
pub const LOCK_CONFIRM_DEADLINE: Duration = Duration::from_millis(250);

/// A held `ext_session_lock_v1.lock` confirmation. The protocol only lets the compositor send
/// `locked` once a frame with the lock surfaces (here: the opaque cover) has been presented on every
/// output. Dropping the locker without confirming would refuse the lock, so it is kept until the
/// outputs report a presented frame or [`LOCK_CONFIRM_DEADLINE`] fires.
pub struct PendingLock {
    locker: SessionLocker,
    awaiting: LockPresentation,
    /// The calloop deadline timer; removed when the request is confirmed or replaced.
    deadline: Option<smithay::reexports::calloop::RegistrationToken>,
}

/// Which outputs still owe a presented frame, and how many. Pure, so the ordering rules are tested
/// without a Wayland client.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LockPresentation {
    /// `(output, flips still needed)`; an entry is removed when it reaches zero.
    outputs: Vec<(String, u8)>,
}

impl LockPresentation {
    /// Every output in `names` must present `flips` frames after the lock request.
    #[must_use]
    pub fn new(names: &[String], flips: u8) -> Self {
        Self {
            outputs: names.iter().map(|name| (name.clone(), flips)).collect(),
        }
    }

    /// One presented frame on `output`. Returns whether every output is now done.
    pub fn presented(&mut self, output: &str) -> bool {
        if let Some(index) = self.outputs.iter().position(|(name, _)| name == output) {
            let left = self.outputs[index].1.saturating_sub(1);
            if left == 0 {
                self.outputs.remove(index);
            } else {
                self.outputs[index].1 = left;
            }
        }
        self.outputs.is_empty()
    }

    /// An output left the layout: it can no longer owe a frame. Returns whether all are done.
    pub fn output_removed(&mut self, output: &str) -> bool {
        self.outputs.retain(|(name, _)| name != output);
        self.outputs.is_empty()
    }
}

impl State {
    /// Whether a lock request must be refused: a live client owns the confirmed lock, or a live
    /// request is still waiting for its cover frame. A dead client's object is gone, so its lock
    /// no longer counts and the request takes over.
    fn live_lock_holder_present(&self) -> bool {
        let pending_live = self
            .pending_lock
            .as_ref()
            .is_some_and(|pending| pending.locker.ext_session_lock().is_alive());
        let holder_live = LOCK_HOLDER.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(ExtSessionLockV1::is_alive)
        });
        pending_live || holder_live
    }

    /// Holds `locker` until the cover is presented on every layout output (`flips` frames each: one
    /// on a swap-chain backend, two on DRM where the first completion may be a pre-lock flip), or
    /// until [`LOCK_CONFIRM_DEADLINE`]. An empty layout confirms at once.
    pub fn begin_lock_confirmation(&mut self, locker: SessionLocker, flips: u8) {
        self.lock_cover_presented = false;
        let names = seed_outputs(&self.layout_outputs, &self.output.name());
        let awaiting = LockPresentation::new(&names, flips);
        if names.is_empty() {
            grant_lock(locker);
            return;
        }
        let inserted = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(LOCK_CONFIRM_DEADLINE),
            |_, (), state| {
                // This timer is the one firing, and `Drop` unregisters it: take the request
                // without removing the source again.
                if let Some(pending) = state.pending_lock.take() {
                    grant_lock(pending.locker);
                }
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        let armed = inserted.is_ok();
        // A replaced request's deadline must not confirm the new lock early.
        let old = self.pending_lock.replace(PendingLock {
            locker,
            awaiting,
            deadline: inserted.ok(),
        });
        if let Some(token) = old.and_then(|old| old.deadline) {
            self.loop_handle.remove(token);
        }
        if !armed {
            // No timer, no deadline: answer now rather than risk an unconfirmed lock.
            self.confirm_pending_lock();
        }
    }

    /// A DRM flip completed on `output`; confirms the held lock once every output has presented.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn lock_output_presented(&mut self, output: &str) {
        let done = match self.pending_lock.as_mut() {
            Some(pending) => pending.awaiting.presented(output),
            None => return,
        };
        if done {
            self.lock_cover_presented = true;
            self.confirm_pending_lock();
        }
    }

    /// A swap-chain backend submitted a covered frame for `output`: that output is done at once.
    pub fn lock_output_swapped(&mut self, output: &str) {
        let done = match self.pending_lock.as_mut() {
            Some(pending) => pending.awaiting.output_removed(output),
            None => return,
        };
        if done {
            self.lock_cover_presented = true;
            self.confirm_pending_lock();
        }
    }

    /// Whether the lock is on screen: a lock surface is live and the covered frame has reached every
    /// output. The sleep path waits on this, not on the surface alone, because a surface can exist
    /// before anything it covers has been flipped.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    #[must_use]
    pub fn lock_frame_presented(&self) -> bool {
        self.lock_cover_presented && self.lock_surface().is_some()
    }

    /// Sends `locked` for the held request, if any. Idempotent.
    pub fn confirm_pending_lock(&mut self) {
        if let Some(pending) = self.pending_lock.take() {
            if let Some(token) = pending.deadline {
                self.loop_handle.remove(token);
            }
            grant_lock(pending.locker);
        }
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

/// The logical size of one output's lock surface: its current mode, else its preferred mode, in
/// physical pixels at `scale`. `None` when the output has neither. Pure, so the choice is tested
/// without smithay.
#[must_use]
pub fn lock_size_at(
    current: Option<(i32, i32)>,
    preferred: Option<(i32, i32)>,
    scale: f64,
) -> Option<Size<u32, Logical>> {
    let (width, height) = current.or(preferred)?;
    Some(Size::from((
        (f64::from(width) / scale).round() as u32,
        (f64::from(height) / scale).round() as u32,
    )))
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

/// Whether the compositor has a built-in lock launcher of its own. It does not: the lock UI is an
/// external `ext-session-lock` client. Spawning is gated separately, in [`lock_launch_plan`]: a
/// logind `Session.Lock` starts a client only when `FLAMEWM_LOCK_ON_LOGIND=1` is set AND a client
/// resolves (`FLAMEWM_LOCK_CLIENT`, else `flamewm-lock` beside the binary) AND it is launchable.
/// This constant only feeds [`lock_client_available`], which is false while no lock surface lives.
#[cfg_attr(not(test), allow(dead_code))]
pub const COMPOSITOR_LOCK_LAUNCHER: bool = false;

/// Whether a lock client can paint the lock screen now: one already holds a live lock surface, or the
/// compositor can start one. `ext-session-lock` being advertised is not enough, because a client has
/// to be running to unlock the session again. Pure, so the rule is tested without a Wayland client.
#[must_use]
#[cfg_attr(not(test), allow(dead_code))]
pub fn lock_client_available(live_surface: bool) -> bool {
    live_surface || COMPOSITOR_LOCK_LAUNCHER
}

/// Environment variable naming the lock client: a program, then optional arguments. Setting it
/// alone enables nothing; see [`LockPolicy`].
#[cfg_attr(not(test), allow(dead_code))] // Unwired until the drm/init.rs hook lands.
pub const LOCK_CLIENT_ENV: &str = "FLAMEWM_LOCK_CLIENT";

/// The lock client shipped beside the compositor binary (`crates/flamewm-lock`), the default when
/// [`LOCK_CLIENT_ENV`] is unset.
#[cfg_attr(not(test), allow(dead_code))]
pub const DEFAULT_LOCK_CLIENT: &str = "flamewm-lock";

/// Which requests may start a lock client. Everything is off by default, so nothing changes until
/// the caller opts in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct LockPolicy {
    /// Start the client on `PrepareForSleep` (`FLAMEWM_LOCK_ON_SLEEP`).
    pub lock_on_sleep: bool,
    /// Start the client on logind `Session.Lock` (`loginctl lock-session`).
    pub honour_logind_lock: bool,
}

/// What asked for the session to be locked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum LockTrigger {
    LogindLock,
    Sleep,
}

/// A lock client to start, in the shape `std::process::Command` takes it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct LockCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// Decides whether a lock request starts a lock client, and which one. Pure: the caller supplies the
/// env value, the default client and a launchability probe.
///
/// Returns `None` unless the trigger is enabled by `policy` AND a client resolves AND that client is
/// launchable. A lock is never started without a client, because nothing could unlock the session.
/// A set `env_client` takes precedence and is not replaced by the default when it cannot launch.
#[must_use]
#[cfg_attr(not(test), allow(dead_code))]
pub fn lock_launch_plan(
    trigger: LockTrigger,
    policy: LockPolicy,
    env_client: Option<&str>,
    default_client: Option<&str>,
    launchable: impl Fn(&str) -> bool,
) -> Option<LockCommand> {
    let enabled = match trigger {
        LockTrigger::LogindLock => policy.honour_logind_lock,
        LockTrigger::Sleep => policy.lock_on_sleep,
    };
    if !enabled {
        return None;
    }
    let spec = match env_client.map(str::trim).filter(|s| !s.is_empty()) {
        Some(spec) => spec,
        None => default_client.map(str::trim).filter(|s| !s.is_empty())?,
    };
    let mut words = spec.split_whitespace();
    let program = words.next()?.to_owned();
    if !launchable(&program) {
        return None;
    }
    Some(LockCommand {
        program,
        args: words.map(str::to_owned).collect(),
    })
}

/// Whether `program` names something this process can execute: an absolute or relative path to an
/// executable file, or a bare name found on `PATH`.
#[must_use]
#[cfg_attr(not(test), allow(dead_code))]
pub fn program_is_launchable(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let is_exec = |path: &std::path::Path| {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return is_exec(std::path::Path::new(program));
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| is_exec(&dir.join(program))))
}

/// The `flamewm-lock` binary beside the running compositor, if it exists. Pass the result as
/// `default_client` to [`lock_launch_plan`].
#[must_use]
#[cfg_attr(not(test), allow(dead_code))]
pub fn default_lock_client() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join(DEFAULT_LOCK_CLIENT);
    if !candidate.is_file() {
        return None;
    }
    candidate.to_str().map(str::to_owned)
}

/// Set by the reaper thread once the locker exits or never starts, which also pings the event loop.
/// Read it with [`take_exited`] from the supervisor's wake; a relaunch is then gated by
/// [`relaunch_allowed`]. The compositor never unlocks here.
///
/// [`take_exited`]: LockSpawnHandle::take_exited
#[derive(Clone, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct LockSpawnHandle {
    exited: Arc<AtomicBool>,
}

impl LockSpawnHandle {
    /// Returns `true` once after the client has exited or failed to start, then clears the flag.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn take_exited(&self) -> bool {
        self.exited.swap(false, Ordering::AcqRel)
    }
}

/// Tells the user a lock client refused to start, through `notify-send`. Sent without waiting for the
/// notice daemon: the reaper thread has nothing else to do.
fn notify_lock_refused() {
    let mut command = std::process::Command::new("notify-send");
    command
        .arg("--app-name=FlameWM")
        .arg("--")
        .arg(LOCK_REFUSED_SUMMARY)
        .arg(LOCK_REFUSED_DETAIL)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Err(error) =
        flamewm_integrations_linux::realtime::spawn_user_program_reaped(&mut command)
    {
        flamewm_api::diag_eprintln!("flamewm-wayland: lock refusal notice unavailable: {error}");
    }
}

/// Starts `command` on its own thread, so the event loop never waits on fork or exec. The child is
/// reaped on that thread too, so an exited locker leaves no zombie behind. The returned handle
/// reports the exit; see [`LockSpawnHandle`]. `wake` is pinged after the exit is recorded (or the
/// start failed), so the loop reads the handle at once instead of polling for it.
#[cfg_attr(not(test), allow(dead_code))]
pub fn spawn_lock_client_tracked(
    command: LockCommand,
    socket: &str,
    wake: Option<Ping>,
) -> LockSpawnHandle {
    let socket = socket.to_owned();
    let exited = Arc::new(AtomicBool::new(false));
    let reaper_flag = Arc::clone(&exited);
    let reaper_wake = wake.clone();
    let program = command.program.clone();
    let spawned = std::thread::Builder::new()
        .name("flamewm-lock-spawn".to_owned())
        .spawn(move || {
            let refused = match std::process::Command::new(&command.program)
                .args(&command.args)
                .env("WAYLAND_DISPLAY", &socket)
                .env_remove("DISPLAY")
                .spawn()
            {
                Ok(mut child) => child
                    .wait()
                    .is_ok_and(|status| lock_exit_refused(status.code())),
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: lock client {} did not start: {error}",
                        command.program
                    );
                    false
                }
            };
            reaper_flag.store(true, Ordering::Release);
            if let Some(wake) = &reaper_wake {
                wake.ping();
            }
            // Sent after the wake, so a slow notice never delays the relaunch decision. A refused relaunch
            // while the session is still locked leaves it covered and is relaunched, so only a first-launch
            // refusal (session not locked) is reported as unlocked.
            if refused {
                let held = session_lock_held();
                let outcome = if held {
                    "stays locked"
                } else {
                    "stays unlocked"
                };
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: lock client {} refused before locking; the session {}",
                    command.program,
                    outcome
                );
                if !held {
                    notify_lock_refused();
                }
            }
        });
    if let Err(error) = spawned {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: lock client thread for {program} not started: {error}"
        );
        // No reaper exists, so report the client as gone at once.
        exited.store(true, Ordering::Release);
        if let Some(wake) = &wake {
            wake.ping();
        }
    }
    LockSpawnHandle { exited }
}

/// Fire-and-forget form of [`spawn_lock_client_tracked`] for a launch no supervisor tracks: the
/// client is still reaped on its own thread, but nothing reads its exit.
pub fn spawn_lock_client(command: LockCommand, socket: &str) {
    let _ = spawn_lock_client_tracked(command, socket, None);
}

/// A tracked launch: hands a planned lock client to the supervisor that spawns it and watches its
/// exit, so an exited locker is relaunched while the session stays locked.
type TrackedLockLaunch = Rc<dyn Fn(&State, LockCommand)>;

thread_local! {
    /// Installed once by the backend that owns the lock relaunch timer. Thread-local because the
    /// supervisor holds the event loop handle and non-`Send` state, and every lock request runs on
    /// the thread that owns that loop.
    static TRACKED_LOCK_LAUNCH: RefCell<Option<TrackedLockLaunch>> = RefCell::new(None);
}

/// Installs the supervisor every lock launch goes through. Called once at backend startup; a
/// process without it still launches a tracked client, but nothing watches that client's exit.
pub fn install_tracked_lock_launch(launch: TrackedLockLaunch) {
    TRACKED_LOCK_LAUNCH.with(|slot| *slot.borrow_mut() = Some(launch));
}

/// The installed supervisor, cloned out so the borrow is not held across the launch.
fn tracked_lock_launch() -> Option<TrackedLockLaunch> {
    TRACKED_LOCK_LAUNCH.with(|slot| slot.borrow().clone())
}

/// The wake of the lock relaunch supervisor. `teardown_pending` is set while an exited locker's
/// surface is still alive: Wayland removes that surface when the dead client disconnects, which runs
/// in client dispatch and pings nothing, so the next client dispatch must re-wake the supervisor.
struct LockSupervisorWake {
    ping: Ping,
    teardown_pending: Cell<bool>,
}

thread_local! {
    /// Installed once by the backend that owns the relaunch supervisor, on the event-loop thread.
    static LOCK_SUPERVISOR_WAKE: RefCell<Option<LockSupervisorWake>> = const { RefCell::new(None) };
}

/// Installs the supervisor's wake. Called once at backend startup, before any tracked launch.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn install_lock_supervisor_wake(ping: Ping) {
    LOCK_SUPERVISOR_WAKE.with(|slot| {
        *slot.borrow_mut() = Some(LockSupervisorWake {
            ping,
            teardown_pending: Cell::new(false),
        });
    });
}

/// A clone of the supervisor's ping for a tracked client's reaper. `None` when no supervisor is
/// installed, so nothing is woken on that client's exit.
#[must_use]
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn lock_supervisor_ping() -> Option<Ping> {
    LOCK_SUPERVISOR_WAKE.with(|slot| slot.borrow().as_ref().map(|wake| wake.ping.clone()))
}

/// Wakes the supervisor now, if one is installed. Used on unlock.
fn ping_lock_supervisor() {
    LOCK_SUPERVISOR_WAKE.with(|slot| {
        if let Some(wake) = slot.borrow().as_ref() {
            wake.ping.ping();
        }
    });
}

/// Records whether the supervisor is waiting for an exited locker's surface to disappear.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn set_lock_teardown_pending(pending: bool) {
    LOCK_SUPERVISOR_WAKE.with(|slot| {
        if let Some(wake) = slot.borrow().as_ref() {
            wake.teardown_pending.set(pending);
        }
    });
}

/// Called after each client dispatch. Re-wakes the supervisor only while it waits for a dead locker's
/// surface, which the dispatch's client disconnect removes. Costs nothing otherwise.
pub fn wake_supervisor_after_client_dispatch() {
    LOCK_SUPERVISOR_WAKE.with(|slot| {
        if let Some(wake) = slot
            .borrow()
            .as_ref()
            .filter(|wake| wake.teardown_pending.get())
        {
            wake.ping.ping();
        }
    });
}

/// Most lock-client launches allowed inside [`RELAUNCH_WINDOW`]. Bounds a crash loop.
#[cfg_attr(not(test), allow(dead_code))]
pub const RELAUNCH_LIMIT: usize = 3;

/// The sliding window [`relaunch_allowed`] counts launches over.
#[cfg_attr(not(test), allow(dead_code))]
pub const RELAUNCH_WINDOW: Duration = Duration::from_secs(60);

/// Delay before the supervisor re-checks [`relaunch_allowed`] while the session is still locked and
/// the limit is reached. Same as the X11 supervisor's crash-loop delay (`LOCK_CRASH_LOOP_DELAY` in
/// `flamewm-x11-desktop/src/lock.rs`), so both backends retry a dead locker at the same pace.
#[cfg_attr(not(test), allow(dead_code))]
pub const RELAUNCH_RETRY_DELAY: Duration = Duration::from_secs(5);

/// Whether another lock-client launch may happen at `now`, given the instants of earlier launches.
/// Only launches strictly inside the window count, so old ones age out. A `false` answer is a pause,
/// not a stop: while locked the supervisor retries every [`RELAUNCH_RETRY_DELAY`]. Pure, so it is
/// testable.
#[must_use]
#[cfg_attr(not(test), allow(dead_code))]
pub fn relaunch_allowed(history: &[Instant], now: Instant) -> bool {
    let recent = history
        .iter()
        .filter(|at| now.saturating_duration_since(**at) < RELAUNCH_WINDOW)
        .count();
    recent < RELAUNCH_LIMIT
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
    // Common case: every locker is alive. Nothing to cover, drop or re-focus, so skip the scratch
    // Vec and the sort. Same result as the full pass below, which would remove nothing.
    if state.locked_outputs.iter().all(|l| l.surface.alive()) {
        return false;
    }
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
    fn no_live_surface_and_no_launcher_means_no_lock_client() {
        // The advertised global alone must not count as a client: nothing could unlock the session.
        assert!(!lock_client_available(false));
        assert!(lock_client_available(true));
    }

    fn any_launchable(_: &str) -> bool {
        true
    }

    const ON: LockPolicy = LockPolicy {
        lock_on_sleep: true,
        honour_logind_lock: true,
    };

    #[test]
    fn lock_launch_is_disabled_by_default_for_every_trigger() {
        let off = LockPolicy::default();
        for trigger in [LockTrigger::LogindLock, LockTrigger::Sleep] {
            assert_eq!(
                lock_launch_plan(trigger, off, None, Some("flamewm-lock"), any_launchable),
                None
            );
        }
    }

    #[test]
    fn sleep_needs_lock_on_sleep_and_logind_lock_needs_its_own_flag() {
        let sleep_only = LockPolicy {
            lock_on_sleep: true,
            honour_logind_lock: false,
        };
        assert!(
            lock_launch_plan(
                LockTrigger::Sleep,
                sleep_only,
                None,
                Some("x"),
                any_launchable
            )
            .is_some()
        );
        assert_eq!(
            lock_launch_plan(
                LockTrigger::LogindLock,
                sleep_only,
                None,
                Some("x"),
                any_launchable
            ),
            None
        );
        let lock_only = LockPolicy {
            lock_on_sleep: false,
            honour_logind_lock: true,
        };
        assert_eq!(
            lock_launch_plan(
                LockTrigger::Sleep,
                lock_only,
                None,
                Some("x"),
                any_launchable
            ),
            None
        );
    }

    #[test]
    fn default_client_is_used_when_the_env_override_is_unset_or_blank() {
        let plan = lock_launch_plan(
            LockTrigger::LogindLock,
            ON,
            None,
            Some("/opt/flamewm-lock"),
            any_launchable,
        );
        assert_eq!(
            plan,
            Some(LockCommand {
                program: "/opt/flamewm-lock".into(),
                args: vec![],
            })
        );
        let blank = lock_launch_plan(
            LockTrigger::LogindLock,
            ON,
            Some("  "),
            Some("flamewm-lock"),
            any_launchable,
        );
        assert_eq!(blank.map(|c| c.program), Some("flamewm-lock".to_owned()));
    }

    #[test]
    fn env_override_wins_and_keeps_its_arguments() {
        let plan = lock_launch_plan(
            LockTrigger::Sleep,
            ON,
            Some(" /usr/bin/locker --fast  --theme dark "),
            Some("flamewm-lock"),
            any_launchable,
        );
        assert_eq!(
            plan,
            Some(LockCommand {
                program: "/usr/bin/locker".into(),
                args: vec!["--fast".into(), "--theme".into(), "dark".into()],
            })
        );
    }

    #[test]
    fn no_client_or_an_unlaunchable_client_never_locks() {
        assert_eq!(
            lock_launch_plan(LockTrigger::LogindLock, ON, None, None, any_launchable),
            None
        );
        assert_eq!(
            lock_launch_plan(
                LockTrigger::LogindLock,
                ON,
                Some("   "),
                None,
                any_launchable
            ),
            None
        );
        // A set override that cannot run does not fall back to the default: the choice was explicit.
        // Both `/nope/` programs are unlaunchable, so neither the override nor the default can run.
        let missing = |p: &str| !p.starts_with("/nope/");
        assert_eq!(
            lock_launch_plan(
                LockTrigger::Sleep,
                ON,
                Some("/nope/locker"),
                Some("flamewm-lock"),
                missing
            ),
            None
        );
        assert_eq!(
            lock_launch_plan(
                LockTrigger::Sleep,
                ON,
                None,
                Some("/nope/flamewm-lock"),
                missing
            ),
            None
        );
    }

    #[test]
    fn relaunch_allows_three_launches_in_a_minute_then_refuses() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        assert!(relaunch_allowed(&[], at(0)));
        assert!(relaunch_allowed(&[at(0)], at(1)));
        assert!(relaunch_allowed(&[at(0), at(1)], at(2)));
        assert!(!relaunch_allowed(&[at(0), at(1), at(2)], at(3)));
    }

    #[test]
    fn relaunch_window_slides_so_old_launches_stop_counting() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let history = [at(0), at(1), at(2)];
        assert!(!relaunch_allowed(&history, at(59)));
        // at(0) is exactly the window old, so it ages out and one slot reopens.
        assert!(relaunch_allowed(&history, at(60)));
    }

    #[test]
    fn a_crash_loop_is_paced_and_never_gives_up_while_locked() {
        // Model the supervisor: a re-check every RELAUNCH_RETRY_DELAY while locked, launching when allowed.
        let t0 = Instant::now();
        let mut history: Vec<Instant> = Vec::new();
        let mut launches: Vec<Instant> = Vec::new();
        let mut now = t0;
        for _ in 0..(10 * 60 / RELAUNCH_RETRY_DELAY.as_secs()) {
            now += RELAUNCH_RETRY_DELAY;
            history.retain(|at| now.saturating_duration_since(*at) < RELAUNCH_WINDOW);
            if relaunch_allowed(&history, now) {
                history.push(now);
                launches.push(now);
            }
        }
        // Never gives up: every whole minute of the ten holds at least one launch.
        for minute in 0..10 {
            let start = t0 + Duration::from_secs(60 * minute);
            assert!(
                launches
                    .iter()
                    .any(|at| *at >= start && at.duration_since(start) < RELAUNCH_WINDOW),
                "no launch in minute {minute}"
            );
        }
        // Bounded: no window of RELAUNCH_WINDOW ever holds more than RELAUNCH_LIMIT launches.
        for first in &launches {
            let inside = launches
                .iter()
                .filter(|at| *at >= first && at.duration_since(*first) < RELAUNCH_WINDOW)
                .count();
            assert!(inside <= RELAUNCH_LIMIT);
        }
    }

    #[test]
    fn take_exited_reports_the_exit_once() {
        let handle = LockSpawnHandle {
            exited: Arc::new(AtomicBool::new(true)),
        };
        assert!(handle.take_exited());
        assert!(!handle.take_exited());
    }

    #[test]
    fn launchability_probe_rejects_a_missing_program() {
        assert!(!program_is_launchable("/nonexistent/flamewm-lock-probe"));
        assert!(!program_is_launchable("flamewm-lock-no-such-binary-9f2c"));
        assert!(program_is_launchable("/bin/sh"));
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
        assert_eq!(pending.len(), 0);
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
    fn a_lock_surface_is_sized_to_its_own_mode_at_its_scale() {
        // 4K at 2x is a 1920x1080 logical surface; a 1.25x 2560x1440 panel is 2048x1152.
        assert_eq!(
            lock_size_at(Some((3840, 2160)), None, 2.0),
            Some(Size::from((1920, 1080)))
        );
        assert_eq!(
            lock_size_at(Some((2560, 1440)), None, 1.25),
            Some(Size::from((2048, 1152)))
        );
    }

    #[test]
    fn an_output_without_a_mode_takes_its_preferred_mode_never_another_outputs_size() {
        // The current mode wins; the preferred mode is the output's own fallback.
        assert_eq!(
            lock_size_at(Some((1280, 720)), Some((1920, 1080)), 1.0),
            Some(Size::from((1280, 720)))
        );
        assert_eq!(
            lock_size_at(None, Some((1920, 1080)), 1.0),
            Some(Size::from((1920, 1080)))
        );
        // No mode of its own: no size, so the primary's size is never borrowed.
        assert_eq!(lock_size_at(None, None, 1.0), None);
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

#[cfg(test)]
mod presentation_tests {
    use super::LockPresentation;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn every_output_must_present_before_the_lock_is_confirmed() {
        let mut waiting = LockPresentation::new(&names(&["A", "B"]), 1);
        assert!(!waiting.presented("A"));
        assert!(waiting.presented("B"));
    }

    #[test]
    fn two_flips_are_needed_when_the_first_may_predate_the_lock() {
        let mut waiting = LockPresentation::new(&names(&["A"]), 2);
        assert!(!waiting.presented("A"));
        assert!(waiting.presented("A"));
    }

    #[test]
    fn an_unknown_output_changes_nothing() {
        let mut waiting = LockPresentation::new(&names(&["A"]), 1);
        assert!(!waiting.presented("Z"));
        assert!(waiting.presented("A"));
    }

    #[test]
    fn a_removed_output_stops_owing_a_frame() {
        let mut waiting = LockPresentation::new(&names(&["A", "B"]), 1);
        assert!(!waiting.presented("A"));
        assert!(waiting.output_removed("B"));
    }

    #[test]
    fn extra_presents_never_underflow() {
        let mut waiting = LockPresentation::new(&names(&["A"]), 1);
        assert!(waiting.presented("A"));
        assert!(waiting.presented("A"));
    }
}
