use super::*;
use crate::model::occlusion;
use crate::model::{FullscreenPhase, Mode, Rect, WindowId};
use crate::render::{output_millihertz, throttle_for_millihertz};
use crate::startup::{
    MAX_PAGEFLIP_RECOVERIES, PAGEFLIP_STALL, PAGEFLIP_STALL_WINDOW, StallAction, stall_action,
    stall_detail,
};
use crate::state::timer_generation_matches;
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::desktop::layer_map_for_output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{
    SurfaceAttributes, SurfaceData, TraversalAction, with_surface_tree_downward,
};
use smithay::wayland::shell::wlr_layer::Layer;
use std::collections::HashMap;

/// Paints through the shared compositor if it is not already in use.
///
/// Every caller goes through here because the compositor is behind a `RefCell`: a request that
/// finds it borrowed means a paint is already running on this thread, and the request is left in
/// `state`'s dirty flag so that in-flight pass or the next vblank picks it up.
pub(super) fn render_all(state: &mut State, drm: &Rc<RefCell<Drm>>) {
    let _span = crate::profile::render();
    // Pending pointer motion is applied inside `Drm::paint`, only when that paint draws a frame. A
    // motion that arrives while a flip is in flight stays batched for the vblank that draws, so
    // this entry point never sends clients a motion per libinput report.
    let Ok(mut d) = drm.try_borrow_mut() else {
        return;
    };
    d.paint(state, drm);
}

/// The one bounded deadline for the first presented frame fired.
///
/// Nothing else in the backend ends a startup on its own, so this is the only way out of a session
/// that owns DRM master and has nothing on the panel. It names why — `no_first_queue` when not even a
/// flip was queued, `pageflip_timeout` when one was queued and never came back (the black-panel case)
/// — with the counters, the CRTC, the elapsed milliseconds and the last render error, then stops the
/// loop so `main` exits non-zero and the backend is torn down. Input was never started at this point,
/// so the keyboard still reaches the kernel either way.
pub(super) fn on_first_frame_deadline(state: &mut State, drm: &Rc<RefCell<Drm>>) -> TimeoutAction {
    let Ok(mut d) = drm.try_borrow_mut() else {
        // A paint is in flight on this thread; it cannot be, but never block the loop on it.
        return TimeoutAction::Drop;
    };
    d.first_frame_deadline = None;
    if d.first_frame.ready() {
        // The presented frame already cancelled this timer; a late fire changes nothing.
        return TimeoutAction::Drop;
    }
    let elapsed = Duration::from_millis(u64::try_from(elapsed_ms()).unwrap_or(u64::MAX));
    let reason = d.first_frame.failure(elapsed);
    if reason == NO_FAILURE {
        // The session was paused away: that is not a wedged GPU, and a resume arms a fresh deadline.
        return TimeoutAction::Drop;
    }
    let queued = d.first_frame.queued_count();
    let presented = d.first_frame.presented_count();
    let crtc = match d.first_frame.queued_crtc() {
        Some(crtc) => crtc.to_string(),
        None => "none".to_owned(),
    };
    let error = d.first_frame.last_error().unwrap_or("none").to_owned();
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: first frame not presented detail={reason} queued={queued} \
         presented={presented} crtc={crtc} elapsed={}ms last_render_error={error}",
        elapsed.as_millis()
    );
    if queued == 0 {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: nothing reached KMS (session or output unusable); giving the VT back"
        );
    } else {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: the flip was queued and never completed (black panel); giving the VT back"
        );
    }
    // The stage that failed is the frame marker, not `ready`: the event loop did start. A reader (and
    // the session wrapper's failure report) greps the last `status=fail` line for the reason.
    stage_line(
        Stage::Firstframe,
        StageStatus::Fail,
        &d.first_frame.failure_detail(reason, elapsed),
    );
    // The steps that did complete, with `present=none`: this is what a hardware log needs.
    d.timing.emit();
    state.report_startup_failure(reason);
    state.loop_signal.stop();
    TimeoutAction::Drop
}

/// The steady-state pageflip watchdog fired for the output on `crtc`.
///
/// One persistent source serves each output. It is not re-inserted per flip, so it can outlive the flip
/// it was armed for. Its deadline is checked first, and the oldest flip's age is checked against the window
/// before anything is decided: a younger flip moves the deadline to its own window. What is
/// decided is [`stall_action`]: a late vblank clears the flag and nothing happens, a flip still in flight
/// gets a bounded device reset and repaint (logged with the driver), and a run of stalls that survives
/// the budget stops the compositor with [`PAGEFLIP_STALL`] so the session wrapper can fall back.
///
/// The timer also carries the generation that armed it: a stale timer of a disconnected CRTC must
/// never reset a healthy surface that now owns the same CRTC.
pub(super) fn on_pageflip_stall(
    state: &mut State,
    drm: &Rc<RefCell<Drm>>,
    crtc: u32,
    generation: u64,
) -> TimeoutAction {
    let Ok(mut d) = drm.try_borrow_mut() else {
        // A paint is running on this thread: look again once the window of this flip has passed.
        return TimeoutAction::ToDuration(PAGEFLIP_STALL_WINDOW);
    };
    let Some(index) = d
        .surfaces
        .iter()
        .position(|out| u32::from(out.crtc) == crtc)
    else {
        return TimeoutAction::Drop;
    };
    let current = u32::from(d.surfaces[index].crtc);
    let current_generation = d.surfaces[index].generation;
    if !timer_generation_matches((crtc, generation), current, current_generation) {
        // The CRTC was reused by a newer surface: this timer has no authority over it. Only the
        // firing source is dropped; the current surface's token may belong to a live flip.
        return TimeoutAction::Drop;
    }
    let now = Instant::now();
    let out = &mut d.surfaces[index];
    // The persistent source waits for its deadline. Nothing is judged before it passes.
    if let Some(deadline) = out.stall_deadline
        && deadline > now
    {
        return TimeoutAction::ToDuration(deadline.saturating_duration_since(now));
    }
    // The deadline passed, or none was pending: judge the oldest flip, which is the one the next vblank
    // answers. Nothing in flight means nothing to judge: the source is dropped and its token forgotten,
    // so an idle output keeps no 5 s wake and the next flip re-arms it through `arm_stall_watchdog`.
    let Some(oldest) = out.flips.oldest() else {
        out.stall_deadline = None;
        out.stall_token = None;
        return TimeoutAction::Drop;
    };
    let due = oldest.queued_at + PAGEFLIP_STALL_WINDOW;
    if due > now {
        // A younger flip shares this source: move the deadline to the oldest flip's window and wait.
        out.stall_deadline = Some(due);
        return TimeoutAction::ToDuration(due.saturating_duration_since(now));
    }
    // The oldest flip has been in flight for the whole window, so this source is judged and spent.
    let elapsed = now.saturating_duration_since(oldest.queued_at);
    out.stall_deadline = None;
    out.stall_token = None;
    // Kept on the single flag: defer_sync/park can clear it while FIFO entries remain (depth>=2 unverified).
    let in_flight = out.frames.queued;
    let recoveries = out.recoveries;
    let action = stall_action(in_flight, recoveries);
    if action == StallAction::Ignore {
        return TimeoutAction::Drop;
    }
    let driver = driver_name(&d.device);
    flamewm_api::diag_eprintln!("flamewm-wayland: {}", stall_detail(&driver, crtc, elapsed));
    match action {
        StallAction::Ignore => TimeoutAction::Drop,
        StallAction::GiveUp => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: pageflip still stalled after {MAX_PAGEFLIP_RECOVERIES} recoveries; stopping"
            );
            stage_line(
                Stage::Drm,
                StageStatus::Fail,
                &format!("{PAGEFLIP_STALL} driver={driver} crtc={crtc}"),
            );
            state.report_startup_failure(PAGEFLIP_STALL);
            state.loop_signal.stop();
            TimeoutAction::Drop
        }
        StallAction::Recover => {
            d.surfaces[index].recoveries = recoveries + 1;
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: pageflip recovery {}/{MAX_PAGEFLIP_RECOVERIES} detail=reset_state",
                recoveries + 1
            );
            if let Err(error) = d.device.reset_state() {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: pageflip recovery reset failed: {error}"
                );
            }
            // The reset took every flip with it. Fence the generation of each surface: a late vblank of the
            // stalled flip must not present the repaint queued next, and the timers armed for the old
            // flip must not act on the new one. The same fence the other reset paths take.
            let generation = d.next_surface_generation();
            let inner: &mut Drm = &mut d;
            for out in &mut inner.surfaces {
                // The reset took the planes with it, so nothing is in flight; the output is repainted in full.
                out.generation = generation;
                out.frames.park(&mut out.flips);
                out.frames.wake(&mut out.flips);
                out.flips.clear();
                cancel_surface_timers(&inner.handle, out);
                out.vrr_enabled = false;
                out.vrr_candidate = false;
                out.vrr_exit_left = 0;
                if let Err(error) = out.compositor.reset_state() {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: reset failed on {}: {error}",
                        out.output.name()
                    );
                }
            }
            drop(d);
            render_all(state, drm);
            TimeoutAction::Drop
        }
    }
}

/// The primary card was removed and is still gone when its settle window closes (#9).
///
/// The outputs it drove cannot be scanned out any more, so they are dropped, the failure is a stage
/// line, and the loop stops with the wrapper's usual fallback. A card that comes back inside the window
/// never gets here: its `Added` clears the lost mark first.
pub(super) fn on_primary_lost(state: &mut State, drm: &Rc<RefCell<Drm>>) {
    if let Ok(mut d) = drm.try_borrow_mut() {
        drop_outputs(&mut d, state);
        // Every output is gone for good, so no live names: leave fullscreen on all of them.
        reset_fullscreen_on_gone_outputs(state, &[]);
    }
    // No scanout device means no timeline importer: retire the protocol global so clients fall
    // back to implicit sync instead of binding a global whose device is gone.
    state.disable_drm_syncobj();
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: primary GPU removed and not back after the settle window; stopping"
    );
    stage_line(Stage::Drm, StageStatus::Fail, "primary_removed");
    state.loop_signal.stop();
}

/// The kernel driver name of the scanout card, for the stall line. Unknown when the query fails.
fn driver_name(device: &DrmDevice) -> String {
    match device.get_driver() {
        Ok(driver) => driver.name().to_string_lossy().into_owned(),
        Err(_) => "unknown".to_owned(),
    }
}

/// `Instant` of a kernel `CLOCK_MONOTONIC` flip stamp `tv`. The clock is read once, right after
/// `observed` (the wake), so the flip happened `now - tv` before `observed`. `None` for a stamp that
/// is zero, in the future, or more than a second old: such a stamp does not describe this flip.
fn kernel_flip_instant(tv: Duration, observed: std::time::Instant) -> Option<std::time::Instant> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let now = Duration::new(
        u64::try_from(now.tv_sec).ok()?,
        u32::try_from(now.tv_nsec).ok()?,
    );
    let age = now.checked_sub(tv)?;
    if age > Duration::from_secs(1) {
        return None;
    }
    observed.checked_sub(age)
}

pub(super) fn on_drm_event(
    state: &mut State,
    drm: &Rc<RefCell<Drm>>,
    event: DrmEvent,
    vblank: Option<DrmEventMetadata>,
) {
    match event {
        DrmEvent::VBlank(crtc) => {
            let Ok(mut d) = drm.try_borrow_mut() else {
                // A paint is in flight and replans this output itself.
                return;
            };
            // S0 flip telemetry. Off by default: no sample is taken unless FLAMEWM_FLIP_TRACE=1.
            let sample = if super::frame_timing::enabled() {
                vblank.and_then(|m| match m.time {
                    DrmEventTime::Monotonic(tv) => Some((m.sequence, tv)),
                    DrmEventTime::Realtime(_) => None,
                })
            } else {
                None
            };
            // Resize pacing anchors this output's vblank grid on its own last flip (docs/fusion/hunks/
            // resize-pacing.md). The flip instant is the kernel stamp when the event carries a monotonic
            // one, else the wake. Not gated on the flip-trace sample: the anchor must track flips even
            // with telemetry off.
            let observed = std::time::Instant::now();
            let flip_at = vblank
                .and_then(|m| match m.time {
                    DrmEventTime::Monotonic(tv) => kernel_flip_instant(tv, observed),
                    DrmEventTime::Realtime(_) => None,
                })
                .unwrap_or(observed);
            d.on_vblank(state, crtc, drm, vblank);
            if let Some(out) = d.surfaces.iter().find(|out| out.crtc == crtc) {
                state.note_output_flip(&out.output, flip_at);
            }
            if let Some((seq, tv)) = sample
                && let Some(out) = d.surfaces.iter().find(|out| out.crtc == crtc)
            {
                let path = if out.scanout_hold.held() {
                    super::frame_timing::FlipPath::Scanout
                } else {
                    super::frame_timing::FlipPath::Composition
                };
                super::frame_timing::record_flip(
                    u32::from(crtc),
                    &out.output.name(),
                    refresh_interval(&out.output),
                    seq,
                    tv,
                    path,
                    false,
                );
            }
        }
        DrmEvent::Error(error) => {
            let Ok(mut d) = drm.try_borrow_mut() else {
                return;
            };
            if !d.quiesce_error_epoch() {
                return;
            }
            // smithay's notifier returns PostAction::Continue even for DrmEvent::Error, so a
            // log-only handler spins. One structured line, then silence until activation.
            flamewm_api::diag_eprintln!("flamewm-wayland: drm error quiesced: {error}");
            stage_line(Stage::Drm, StageStatus::Fail, "drm_error_quiesced");
            if let Some(token) = d.drm_event_token.take() {
                d.handle.remove(token);
            }
            d.cancel_all_timers();
            for out in &mut d.surfaces {
                out.frames.park(&mut out.flips);
            }
            d.first_frame.pause();
        }
    }
}

/// A quiesced DRM error may be rebuilt once on this activation. Without an error the normal resume
/// path is untouched; a second activation in the same epoch gets no further attempt.
fn activation_unlocks_rebuild(drm: &Rc<RefCell<Drm>>) -> bool {
    let mut d = drm.borrow_mut();
    if !d.error_quiesced {
        return true;
    }
    d.unlock_error_rebuild()
}

/// An activation has work only when the scanout was paused (the seat was taken away) or a DRM error
/// quiesced the outputs. Otherwise the device is live and the kept-fd resume would only reset it.
pub(super) const fn activation_needs_resume(paused: bool, error_quiesced: bool) -> bool {
    paused || error_quiesced
}

/// Restores the notifier, deadline and full redraw after a successful activation. A kept token or
/// deadline makes the corresponding step a no-op.
fn finish_activation(state: &mut State, drm: &Rc<RefCell<Drm>>) {
    {
        let mut d = drm.borrow_mut();
        if let Err(error) = d.rearm_drm_notifier(drm) {
            flamewm_api::diag_eprintln!("flamewm-wayland: drm notifier re-arm failed: {error}");
        }
        d.arm_first_frame_deadline(drm);
    }
    state.request_full_redraw();
}

/// One logind event. Pauses stop scanout and then answer logind; resumes reclaim the device.
pub(super) fn on_logind_event(state: &mut State, drm: &Rc<RefCell<Drm>>, event: LogindEvent) {
    match event {
        LogindEvent::Pause { major, minor, kind } => {
            // The seat is paused: key releases for keys held now will never arrive, so a swallowed-key
            // entry would otherwise eat an unrelated release later.
            state.forget_swallowed_keys();
            crate::input::pointer::forget_swallowed_buttons();
            {
                let mut d = drm.borrow_mut();
                if !pauses_scanout(d.primary_dev, major, minor) {
                    // An input device: logind revokes its evdev descriptor and libinput drops it.
                    // logind also sends `gone` for every `ReleaseDevice`, e.g. each node libinput
                    // opens and closes again while probing the seat, so this must never touch
                    // scanout (wlroots and libseat filter on the DRM device the same way).
                    if kind.needs_ack()
                        && let Err(error) = d.session.ack_pause(major, minor)
                    {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: pause ack {major}:{minor} failed: {error}"
                        );
                    }
                    return;
                }
                // Scanout pause = VT switch away: the chord is consumed, so the releases of held modifiers
                // and buttons never arrive. Release them to clients now so nothing stays latched on return.
                state.release_all_pressed_keys();
                state.release_all_pressed_buttons();
                // A latched sticky modifier from before the switch must not steer the first shortcut after it.
                state.sticky.clear();
                // A compositor move or resize waits for a release that never comes, so it would follow the
                // pointer after the switch back. Cancel it as Escape does (the window returns to its start).
                let _ = state.cancel_pointer_grab();
                State::clear_forwarded_buttons();
                // Still DRM master until the ack below: clear every night-light and client ramp table, so the
                // session we switch to is not tinted. Resume rewrites them.
                if kind.needs_ack() {
                    d.reset_blue_light();
                }
                d.quiesce();
                // The reply is owed only for `pause`: logind waits for it to finish a VT switch,
                // so it has to leave this callback after scanout stopped. `force` and `gone` are
                // already revoked by logind and must not be answered.
                if kind.needs_ack()
                    && let Err(error) = d.session.ack_pause(major, minor)
                {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: pause ack {major}:{minor} failed: {error}"
                    );
                }
                drop_capture_for_pause(state);
                if kind == PauseKind::Gone {
                    drop_outputs(&mut d, state);
                }
            }
        }
        LogindEvent::Resume { major, minor, fd } => {
            if !activation_unlocks_rebuild(drm) {
                return;
            }
            resume_device(state, drm, major, minor, fd);
            state.drop_dead_hidden_cursor();
            state.refresh_capture();
            // Re-applies the pointer target without motion, so a game's pointer constraint reactivates
            // (sync_pointer_constraints) and a desktop pointer is restored at its current position.
            state.apply_pointer_capture();
            finish_activation(state, drm);
        }
        LogindEvent::ActivateSession => {
            // A device that never paused and saw no DRM error holds its master and compositors: a
            // kept-fd resume would reset them for nothing. Checked before the error gate, which consumes
            // its one rebuild per epoch.
            let (paused, error_quiesced) = {
                let d = drm.borrow();
                (d.paused, d.error_quiesced)
            };
            if !activation_needs_resume(paused, error_quiesced) {
                return;
            }
            if !activation_unlocks_rebuild(drm) {
                return;
            }
            let resumed = {
                let mut d = drm.borrow_mut();
                match kept_fd_resume(&mut d, state, drm) {
                    Ok(()) => true,
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: session resume without a new fd failed: {error}"
                        );
                        false
                    }
                }
            };
            if resumed {
                stage_line(Stage::Drm, StageStatus::Ok, "session resumed");
                state.drop_dead_hidden_cursor();
                state.refresh_capture();
                state.apply_pointer_capture();
                finish_activation(state, drm);
                render_all(state, drm);
            } else {
                // The failed resume restored nothing, and the DRM error handler may have removed the
                // notifier. Re-arm it and retry the kept-fd resume on the bounded schedule; every
                // attempt runs only while this session is active, so master is never taken from another VT.
                arm_kept_fd_retry(drm, 1);
            }
        }
    }
}

/// Ends the pointer capture when the seat pauses. Releases the lock or confine, drops a queued lock
/// hint and capture re-sync, and restores the desktop cursor image. The hidden-cursor owner and its
/// released-owner record are kept, so resume re-captures the same window without a new cursor request.
/// The cached capture rect is not cleared here: `capture_rect_cached` rebuilds it once the constraint
/// it depends on is gone, and keeps it for a hidden owner, which holds no constraint.
/// Deliberately not `capture_owner_transition`: that re-captures and re-targets the pointer, which
/// would send client pointer events on a seat we no longer own. Runs from the logind handler, never
/// inside smithay pointer dispatch.
fn drop_capture_for_pause(state: &mut State) {
    // The pointer's lock or confine ends with the seat: release it; the hidden owner stays recorded.
    state.release_pointer_constraint_for_pause();
    state.clear_captured_rect();
    state.capture_resync_pending = None;
    state.lock_hint = None;
    state.client_cursor_status = smithay::input::pointer::CursorImageStatus::default_named();
    state.refresh_cursor_status();
}

/// Waits before each kept-fd retry, in order: 50 ms after the first failure, then 250 ms, 500 ms,
/// 1 s and 2 s. The sum is 3.8 s, which is the old 3.75 s schedule plus 50 ms.
const KEPT_FD_RETRY_DELAYS_MS: [u64; 5] = [50, 250, 500, 1000, 2000];

/// Kept-fd resume attempts per activation, the first one included: one plus one per delay above.
pub(super) const KEPT_FD_RESUME_ATTEMPTS: u32 = 6;

/// Delay between kept-fd attempts once the bounded schedule is spent: the longest step of the schedule.
pub(super) const KEPT_FD_IDLE_RETRY_MS: u64 = 2000;

/// Delay before the next kept-fd resume attempt after `failed` failed ones. `None` once
/// [`KEPT_FD_RESUME_ATTEMPTS`] attempts have failed. Pure, so the bound is tested without a seat.
pub(super) fn kept_fd_retry_delay(failed: u32) -> Option<Duration> {
    if failed == 0 || failed >= KEPT_FD_RESUME_ATTEMPTS {
        return None;
    }
    KEPT_FD_RETRY_DELAYS_MS
        .get(failed as usize - 1)
        .map(|ms| Duration::from_millis(*ms))
}

/// Delay and failure count for the retry after `failed` failed attempts. Past the bounded schedule the
/// chain keeps the idle delay instead of ending, so a paused display with an active session is not left
/// frozen. The count keeps growing rather than clamping, so the exhaustion check in the callers
/// (`failed == KEPT_FD_RESUME_ATTEMPTS`) fires once per chain, not on every idle retry. A new activation
/// starts a chain at 1 again. Shared by the kept-fd and rebuild retry chains.
pub(super) fn next_retry_step(failed: u32) -> (Duration, u32) {
    match kept_fd_retry_delay(failed) {
        Some(delay) => (delay, failed),
        None => (Duration::from_millis(KEPT_FD_IDLE_RETRY_MS), failed),
    }
}

/// Re-arms the notifier on the held fd and schedules the next kept-fd attempt after `failed` failed ones.
/// Once the bounded schedule is spent the attempts continue at the idle delay, and the exhaustion
/// ERROR and Fail stage line are emitted once for the chain. A chain that is already pending is
/// superseded: its timer is removed, so at most one chain runs.
pub(super) fn arm_kept_fd_retry(drm: &Rc<RefCell<Drm>>, failed: u32) {
    let handle = {
        let mut d = drm.borrow_mut();
        if let Err(error) = d.rearm_drm_notifier(drm) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: drm notifier re-arm after failed resume failed: {error}"
            );
        }
        if let Some(token) = d.kept_fd_token.take() {
            d.handle.remove(token);
        }
        d.handle.clone()
    };
    // Past the bounded schedule the chain does not end: a paused display with an active session would
    // stay frozen until the next VT switch. It keeps the longest delay and stops by itself once the
    // device resumes (`on_kept_fd_retry` returns) or the session goes inactive (the next activation re-arms).
    if failed == KEPT_FD_RESUME_ATTEMPTS {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: ERROR session resume failed {failed} times on the kept fd; \
             retrying every {KEPT_FD_IDLE_RETRY_MS}ms while the session is active"
        );
        stage_line(Stage::Drm, StageStatus::Fail, "kept_fd_resume_exhausted");
    }
    let (delay, failed) = next_retry_step(failed);
    let again = Rc::clone(drm);
    match handle.insert_source(Timer::from_duration(delay), move |_, (), state| {
        on_kept_fd_retry(state, &again, failed);
        TimeoutAction::Drop
    }) {
        Ok(token) => {
            drm.borrow_mut().kept_fd_token = Some(token);
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: session resume retry in {}ms detail=kept-fd attempt={}",
                delay.as_millis(),
                failed + 1
            );
        }
        Err(error) => {
            // No timer, so no chain and no spin: the next logind ActivateSession (VT switch back) runs the
            // kept-fd resume again, and a Resume with a new descriptor runs the rebuild.
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: session resume retry could not be armed: {error}; \
                 the next session activation retries"
            );
            stage_line(Stage::Drm, StageStatus::Fail, "kept_fd_retry_unarmed");
        }
    }
}

/// One scheduled kept-fd attempt. It acts only while the device is still paused and our session is
/// active: a device a `ResumeDevice` already rebuilt is left alone, and a session logind took away
/// is never touched, so master stays with whichever VT owns the seat.
fn on_kept_fd_retry(state: &mut State, drm: &Rc<RefCell<Drm>>, failed: u32) {
    let attempt = failed + 1;
    let resumed = {
        let mut d = drm.borrow_mut();
        // This timer has fired and drops itself; its token is no longer live.
        d.kept_fd_token = None;
        if !d.paused {
            return;
        }
        if !d.session.is_active() {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: session resume retry attempt={attempt} skipped: session not active"
            );
            return;
        }
        match kept_fd_resume(&mut d, state, drm) {
            Ok(()) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: session resumed detail=kept-fd retry attempt={attempt}"
                );
                true
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: session resume retry attempt={attempt} failed: {error}"
                );
                false
            }
        }
    };
    if resumed {
        stage_line(Stage::Drm, StageStatus::Ok, "session resumed");
        // The same restore the direct activation runs: a retried resume must not leave the cursor and
        // pointer capture unrestored.
        state.drop_dead_hidden_cursor();
        state.refresh_capture();
        state.apply_pointer_capture();
        finish_activation(state, drm);
        render_all(state, drm);
    } else {
        arm_kept_fd_retry(drm, attempt);
    }
}

/// Callback interval for a window fully covered by one above it (see `send_frame_callbacks`).
const OCCLUDED_FRAME_INTERVAL: Duration = Duration::from_secs(1);

/// Whether occlusion throttling applies. On by default. `FLAMEWM_OCCLUDED_THROTTLE=0` (or `off`/`false`)
/// turns it off, so covered windows keep their output's refresh cadence: an A/B switch for a suspected
/// callback starvation. Read once.
pub(super) fn occluded_throttle_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        occluded_throttle_from_env(std::env::var("FLAMEWM_OCCLUDED_THROTTLE").ok().as_deref())
    })
}

/// Pure parse of the switch: `0`, `off` or `false` (any case) disable it; unset or any other value keeps it on.
pub(super) fn occluded_throttle_from_env(value: Option<&str>) -> bool {
    !value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false"
        )
    })
}

/// Frame-callback throttle for `output`'s own current refresh (see `render::throttle_for_millihertz`).
fn refresh_throttle(output: &smithay::output::Output) -> Duration {
    throttle_for_millihertz(output_millihertz(output))
}

/// Frame-callback throttle for one toplevel: its occluded interval when covered, else its output's
/// refresh pacing. Pure so the per-output choice is testable without a live output.
fn toplevel_throttle(covered: bool, millihertz: i32) -> Option<Duration> {
    Some(if covered {
        OCCLUDED_FRAME_INTERVAL
    } else {
        throttle_for_millihertz(millihertz)
    })
}

/// The primary scan-out output smithay compares a surface against when it sends its callback. A surface on
/// the refresh throttle is visible here, so it is primary on `on` and answered every pass, as before. A
/// surface on the occluded throttle (covered or hidden) has no primary output, so smithay answers it only
/// when `frame_overdue` (the 1 s interval). Keyed on the same flag as `toplevel_throttle`, so the two never
/// disagree. The compositor does not record smithay's `update_surface_primary_scanout_output` anywhere, so
/// reading that record would return `None` for every visible window too.
fn callback_primary(
    limited: bool,
    on: &smithay::output::Output,
) -> Option<smithay::output::Output> {
    (!limited).then(|| on.clone())
}

/// Whether a layer surface on an output gets its callback this pass: the output must be powered on
/// and its rect must be one the pass answers (`answer`: `None` answers every output).
/// Test-only: the send paths inline the same rule so they can skip the rect lookup.
#[cfg(test)]
fn layer_gets_callback(powered_on: bool, rect: Rect, answer: Option<&[Rect]>) -> bool {
    powered_on && answered(Some(rect), answer)
}

/// Whether two layout rectangles share at least one pixel.
pub(super) fn rects_overlap(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

thread_local! {
    /// Outputs the snap ring was drawn over on the last drawn paint. Like the marquee's record, it is
    /// kept here because `Drm` has no field for it; the ring's old outputs must be repainted when it moves.
    static SNAP_OUTPUTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The layout outputs the visible snap ring overlaps now. Empty while hidden, which leaves only the
/// last-painted outputs to wake, so a hide still repaints the ring's old area.
pub(super) fn snap_outputs(state: &State) -> Vec<String> {
    // Per-piece wake: a ring wakes only the outputs one of its outline pieces touches, not every
    // output its bounding box reaches. Empty while hidden, as before.
    outputs_touching(state, &state.snap_preview.pieces())
}

/// The layout outputs that at least one of `pieces` overlaps, in layout order. The one wake rule for
/// every overlay outline (snap ring, rubber band), so they cannot disagree about an output.
pub(super) fn outputs_touching(
    state: &State,
    pieces: &[crate::snap_preview::Piece],
) -> Vec<String> {
    state
        .layout_outputs
        .iter()
        .filter(|name| {
            let output = state.output_rect_on(name.as_str());
            pieces
                .iter()
                .any(|&(x, y, w, h)| rects_overlap(output, Rect { x, y, w, h }))
        })
        .cloned()
        .collect()
}

/// The names of the outputs whose rect overlaps `frame`, in the order given. Test helper only: the wake
/// paths use `outputs_touching`, which takes the outline pieces.
#[cfg(test)]
fn names_overlapping<'a>(
    frame: Rect,
    outputs: impl Iterator<Item = (&'a str, Rect)>,
) -> Vec<String> {
    outputs
        .filter(|&(_, output)| rects_overlap(output, frame))
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// Whether output `name` is under the snap ring now or was on the last drawn paint. Both count, so
/// a ring that left an output repaints that output and no other output wakes.
pub(super) fn snap_touches(now: &[String], drawn: &[String], name: &str) -> bool {
    now.iter().chain(drawn).any(|n| n == name)
}

/// `snap_touches` against the last drawn paint's record, read in place: a paint copies no name list.
pub(super) fn snap_touches_now_or_drawn(now: &[String], name: &str) -> bool {
    SNAP_OUTPUTS.with(|cell| snap_touches(now, &cell.borrow(), name))
}

/// Whether the snap ring was drawn over any output on the last drawn paint.
pub(super) fn snap_drawn_any() -> bool {
    SNAP_OUTPUTS.with(|cell| !cell.borrow().is_empty())
}

/// Records the outputs the snap ring covers after a drawn paint.
pub(super) fn remember_snap_outputs(names: Vec<String>) {
    SNAP_OUTPUTS.with(|cell| *cell.borrow_mut() = names);
}

/// A window fully inside one window above it is not seen, so its client gets one callback per
/// `OCCLUDED_FRAME_INTERVAL` instead of one per refresh. Computed only when the scene was rebuilt;
/// a cursor-only paint reuses the answer (`Drm::paint`), since the window stack did not change.
pub(super) fn occluded_windows(state: &State) -> Vec<WindowId> {
    if !occluded_throttle_enabled() {
        return Vec::new();
    }
    // Both input lists live in a thread-local scratch, taken for the call and put back after it. Nothing
    // reached from `with_occluded` calls this function again, so the take never finds an empty slot in use.
    let mut scratch = OCCLUSION_INPUT.with(std::cell::RefCell::take);
    scratch.order.clear();
    scratch
        .order
        .extend(state.model.visible_top_first_iter().filter_map(|id| {
            state
                .model
                .get(id)
                .map(|window| (id, window.frame(), window.material.0 >= OPAQUE_PERCENT))
        }));
    scratch.plain.clear();
    scratch
        .plain
        .extend(scratch.order.iter().map(|&(id, rect, _)| (id, rect)));
    let order = &scratch.order;
    let covered_ids = occlusion::with_occluded(&scratch.plain, |covered| {
        // A cover that is translucent does not hide what is under it, so only opaque covers count.
        order
            .iter()
            .enumerate()
            .filter_map(|(index, &(id, rect, _))| {
                (covered.contains(&id) && covered_by_opaque_above(&order[..index], rect))
                    .then_some(id)
            })
            .collect()
    });
    OCCLUSION_INPUT.with(|cell| cell.replace(scratch));
    covered_ids
}

thread_local! {
    /// Reusable input of [`occluded_windows`]: the topmost-first frames with their opacity flag, and the
    /// same frames without it (the shape `occlusion::with_occluded` takes). Both are rebuilt each call.
    static OCCLUSION_INPUT: RefCell<OcclusionInput> = RefCell::new(OcclusionInput::default());
}

#[derive(Default)]
struct OcclusionInput {
    order: Vec<(WindowId, Rect, bool)>,
    plain: Vec<(WindowId, Rect)>,
}

/// Opacity percentage at or above which a window is treated as opaque (`material.0`, 100 by default).
const OPAQUE_PERCENT: u8 = 100;

/// Whether `rect` lies inside one opaque window of `above` (topmost first, `(frame, opaque)`).
/// Translucent, partially overlapping and empty covers do not count. Pure, so it is unit tested.
#[must_use]
fn covered_by_opaque_above(above: &[(WindowId, Rect, bool)], rect: Rect) -> bool {
    above
        .iter()
        .any(|&(_, outer, opaque)| opaque && outer.covers(rect))
}

/// Paints a covered toplevel may go unanswered before it is throttled, so a window that was just
/// uncovered or re-stacked never waits a full occluded interval for its next frame.
const COVER_GRACE_FRAMES: u32 = 30;

/// What the covered-throttle decision sees for one toplevel on this pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ThrottleFacts {
    /// Fully covered by one opaque window above it (see [`occluded_windows`]).
    pub covered: bool,
    /// Fullscreen, or on its way to or from fullscreen: a game or video is never throttled.
    pub fullscreen: bool,
    /// The keyboard-focused toplevel: the user is looking at it.
    pub focused: bool,
    /// A popup is open, or a Top/Overlay layer surface overlaps its frame: those draw over it.
    pub overlay_above: bool,
}

/// One step of the covered-throttle decision for one toplevel. Returns `(throttled, next_streak)`.
/// Any fact that means "visible" resets the streak to zero, which un-throttles at once. A covered
/// window is throttled only after `COVER_GRACE_FRAMES` consecutive covered passes.
#[must_use]
pub(super) fn covered_throttle_step(facts: ThrottleFacts, streak: u32) -> (bool, u32) {
    if !facts.covered || facts.fullscreen || facts.focused || facts.overlay_above {
        return (false, 0);
    }
    let next = streak.saturating_add(1);
    (next > COVER_GRACE_FRAMES, next)
}

thread_local! {
    /// Consecutive covered passes per toplevel, keyed by window. Rebuilt on every pass so an entry for a
    /// window that is gone, hidden or uncovered drops out.
    static COVER_STREAKS: RefCell<HashMap<WindowId, u32>> = RefCell::new(HashMap::new());
}

/// The covered toplevels (managed and X11) that are throttled this pass, after the grace and the
/// visibility exceptions. Updates the per-window streaks, so call it once per pass.
fn covered_throttled_ids(state: &State, covered: &[WindowId]) -> Vec<WindowId> {
    COVER_STREAKS.with(|cell| step_covered_streaks(state, covered, &mut cell.borrow_mut()))
}

/// The streak step behind [`covered_throttled_ids`], on an explicit map so a read-only caller can run it
/// on a copy.
fn step_covered_streaks(
    state: &State,
    covered: &[WindowId],
    streaks: &mut HashMap<WindowId, u32>,
) -> Vec<WindowId> {
    // No covered window: `covered_throttle_step` returns `(false, 0)` for every toplevel, so every streak
    // ends at zero and the map ends empty. Clearing it gives the same result as the full walk below
    // (no popup probe, no id list, no per-window lookup) on the common pass with nothing above a window.
    if covered.is_empty() {
        streaks.clear();
        return Vec::new();
    }
    let popups_open = state.toplevels.iter().any(|(_, top)| {
        PopupManager::popups_for_surface(top.wl_surface())
            .next()
            .is_some()
    });
    let mut ids: Vec<WindowId> = state
        .toplevels
        .iter()
        .map(|(id, _)| *id)
        .chain(state.x11.iter().map(|(id, _)| *id))
        .collect();
    // Sorted once so both the retain and the walk below can binary-search instead of scanning
    // the id list for every streak entry and every covered window.
    ids.sort_unstable();
    // Updated in place: no clone of the previous map per pass. Entries of windows that are gone drop out
    // first, then each visited window is rewritten (or removed when its streak ends).
    streaks.retain(|id, _| ids.binary_search(id).is_ok());
    let mut throttled = Vec::new();
    for id in ids {
        let is_covered = covered.contains(&id);
        let Some(window) = state.model.get(id) else {
            streaks.remove(&id);
            continue;
        };
        let facts = ThrottleFacts {
            covered: is_covered,
            fullscreen: window.mode == Mode::Fullscreen
                || window.fullscreen_phase != FullscreenPhase::Windowed,
            focused: state.focused == Some(id),
            overlay_above: is_covered
                && (popups_open || layer_overlaps_frame(state, window.frame())),
        };
        let streak = streaks.get(&id).copied().unwrap_or(0);
        let (is_throttled, streak) = covered_throttle_step(facts, streak);
        if streak > 0 {
            streaks.insert(id, streak);
        } else {
            streaks.remove(&id);
        }
        if is_throttled {
            throttled.push(id);
        }
    }
    throttled
}

/// Whether a Top or Overlay layer surface on any layout output overlaps `frame` (layout coordinates).
fn layer_overlaps_frame(state: &State, frame: Rect) -> bool {
    layer_outputs(&state.output, state.output_handles.as_slice()).any(|layer_output| {
        let origin = state.output_rect_of_handle(layer_output);
        let map = layer_map_for_output(layer_output);
        map.layers()
            .filter(|layer| matches!(layer.layer(), Layer::Top | Layer::Overlay))
            .any(|surface| {
                map.layer_geometry(surface).is_some_and(|geometry| {
                    rects_overlap(
                        frame,
                        Rect {
                            x: origin.x + geometry.loc.x,
                            y: origin.y + geometry.loc.y,
                            w: geometry.size.w,
                            h: geometry.size.h,
                        },
                    )
                })
            })
    })
}

/// `CLOCK_MONOTONIC` stamp shared with `presentation_scale`'s `wp_presentation` feedback. Wall clock
/// can step backwards and its epoch-ms value wraps the u32 Wayland timestamp every ~49 days.
fn callback_time() -> Duration {
    smithay::utils::Clock::<smithay::utils::Monotonic>::new()
        .now()
        .into()
}

/// Visibility and frame of a window in one callback pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SeenFrame {
    /// Hidden (another workspace, minimised, or over no layout output).
    Hidden,
    /// A window the model does not know, always seen.
    Unknown,
    /// Seen at `frame`.
    At(Rect),
}

/// How one window is answered this pass. `None`: skipped (seen, but this pass does not wake its output).
/// `Some(true)`: hidden (other workspace, minimised, over no output). A hidden client still gets its
/// callback at the occluded cadence, so it stays live without rendering per refresh. `Some(false)`:
/// seen and answered at its output's refresh.
fn pass_answer(state: &State, id: WindowId, home: Rect, answer: Option<&[Rect]>) -> Option<bool> {
    // A known window is answered by its home output's pass, not by any output its frame happens to
    // overlap: `send_frames_surface_tree` only answers a surface on its scan-out output, so a pass
    // for another output must leave the callback for the home one. `home` replaces the frame in the
    // pure plan; an unknown window (`SeenFrame::Unknown`) is still answered by every pass, and a
    // hidden one (`SeenFrame::Hidden`) keeps its occluded-cadence liveness answer.
    let seen = match seen_frame(state, id) {
        SeenFrame::At(_) => SeenFrame::At(home),
        other => other,
    };
    pass_plan(seen, answer)
}

/// Layout rect of `surface`'s home output: the output whose refresh paces its callbacks and whose
/// pass may answer them. An unmapped surface is homed on the primary.
fn home_rect(state: &State, surface: &WlSurface) -> Rect {
    state.output_rect_on(state.output_name_ref(surface))
}

/// Home of an unmanaged X11 entry: the output holding most of the rect it is actually drawn in.
/// X11 surfaces are never tagged in `surface_outputs`, so `output_handle_of` always answers the
/// primary output for them; the drawn geometry is the only truth about where they are.
/// The name is borrowed from the layout (or `primary_name`), so a callback pass allocates nothing.
fn unmanaged_home<'a>(state: &'a State, entry: &crate::xwayland::Unmanaged) -> (&'a str, Rect) {
    let visible = entry.visible_rect();
    let rect = Rect {
        x: visible.loc.x,
        y: visible.loc.y,
        w: visible.size.w,
        h: visible.size.h,
    };
    let name = crate::output_layout::output_name_for_rect(
        &state.pointer_layout,
        &state.layout_outputs,
        rect,
        state.primary_name.as_str(),
    );
    let home = state.output_rect_on(name);
    (name, home)
}

/// Home of a managed `XWayland` toplevel: the output holding most of its frame, read from the geometry it is
/// drawn at. Its surface is never tagged in `surface_outputs`, so `home_rect` would name the primary output for
/// a window on any other one (two outputs, or a secondary-output window at fractional scale). Falls back to
/// `home_rect` when the window is not in the model.
fn managed_x11_home<'a>(state: &'a State, id: WindowId, surface: &WlSurface) -> (&'a str, Rect) {
    let name = match state.model.get(id) {
        Some(window) => crate::output_layout::output_name_for_rect(
            &state.pointer_layout,
            &state.layout_outputs,
            window.frame(),
            state.primary_name.as_str(),
        ),
        None => state.output_name_ref(surface),
    };
    (name, state.output_rect_on(name))
}

/// The pure half of `pass_answer`: `seen` is `seen_frame`'s answer with a known window's frame
/// replaced by its home output rect.
fn pass_plan(seen: SeenFrame, answer: Option<&[Rect]>) -> Option<bool> {
    match seen {
        SeenFrame::Hidden => Some(true),
        SeenFrame::Unknown => answered(None, answer).then_some(false),
        SeenFrame::At(frame) => answered(Some(frame), answer).then_some(false),
    }
}

/// The frame a window is seen at this pass.
///
/// Visible means overlapping any layout output, not only the primary one: the send path answers each
/// surface on its home output, so a window on a second output still needs its callbacks. Hidden
/// windows are skipped because a frame callback unblocks the client's next commit, so an off-screen
/// window would keep rasterising every refresh.
fn seen_frame(state: &State, id: WindowId) -> SeenFrame {
    let current = state.model.current_workspace();
    let Some(window) = state.model.get(id) else {
        return SeenFrame::Unknown;
    };
    if window.minimized || window.workspace != current {
        return SeenFrame::Hidden;
    }
    let frame = window.frame();
    let on_screen = if state.pointer_layout.is_empty() {
        rects_overlap(frame, state.output_rect())
    } else {
        state
            .pointer_layout
            .iter()
            .any(|layout| rects_overlap(frame, *layout))
    };
    if on_screen {
        SeenFrame::At(frame)
    } else {
        SeenFrame::Hidden
    }
}

/// The primary output, then every secondary one: the outputs whose layer shells get frame callbacks.
fn layer_outputs<'a, T>(primary: &'a T, secondary: &'a [T]) -> impl Iterator<Item = &'a T> {
    std::iter::once(primary).chain(secondary.iter())
}

/// Whether a seen frame is answered by a pass whose woken outputs are `answer` (`None`: every output).
/// A window with no known frame is answered by every pass.
fn answered(frame: Option<Rect>, answer: Option<&[Rect]>) -> bool {
    match (frame, answer) {
        (Some(frame), Some(rects)) => rects.iter().any(|rect| rects_overlap(frame, *rect)),
        _ => true,
    }
}

/// True while a client's frame callback is queued on `surface` or one of its subsurfaces. Pending
/// means `frame_callbacks` in the committed state: the same list `send_frames_surface_tree` drains.
fn has_pending_frame_callback(surface: &WlSurface) -> bool {
    let mut pending = false;
    with_surface_tree_downward(
        surface,
        (),
        |_, states, &()| {
            if surface_unmapped(states) {
                TraversalAction::SkipChildren
            } else {
                TraversalAction::DoChildren(())
            }
        },
        |_, states, &()| {
            if !pending && !surface_unmapped(states) {
                let mut guard = states.cached_state.get::<SurfaceAttributes>();
                pending = !guard.current().frame_callbacks.is_empty();
            }
        },
        |_, _, &()| true,
    );
    pending
}

/// Smithay's own unmapped test (`desktop/wayland/utils.rs`, `surface_is_unmapped`). Smithay never sends
/// a callback to an unmapped surface, so a callback queued on one must not count as owed: the output
/// would otherwise be woken by every cursor paint for a callback that is never answered.
fn surface_unmapped(states: &SurfaceData) -> bool {
    states
        .data_map
        .get::<RendererSurfaceStateUserData>()
        .is_some_and(|data| data.lock().is_ok_and(|data| data.view().is_none()))
}

/// A toplevel or its popups owe a callback this pass.
fn owes_frame_callback(surface: &WlSurface) -> bool {
    has_pending_frame_callback(surface)
        || PopupManager::popups_for_surface(surface)
            .any(|(popup, _)| has_pending_frame_callback(popup.wl_surface()))
}

/// Every seen window that still holds a frame callback, as its home output's rect (`None`: unknown
/// window, which counts as overlapping every output). A scoped paint asks this so an output that is
/// otherwise asleep is woken for exactly the callbacks it owes, and no other reason. Uses the same
/// visibility and ownership rules as `send_frame_callbacks`, so the owed set and the answered set
/// always agree.
pub(super) fn pending_callback_frames(state: &State) -> Vec<Option<Rect>> {
    let mut owed = Vec::new();
    for (id, top) in &state.toplevels {
        if !owes_frame_callback(top.wl_surface()) {
            continue;
        }
        let frame = match seen_frame(state, *id) {
            SeenFrame::Hidden => continue,
            SeenFrame::Unknown => None,
            SeenFrame::At(_) => Some(home_rect(state, top.wl_surface())),
        };
        // Wake the output that will answer it, not every output its frame overlaps: the send
        // path answers a surface only on its home output (`home_rect`).
        owed.push(frame);
    }
    for (id, window) in &state.x11 {
        let Some(surface) = window.wl_surface() else {
            continue;
        };
        if !owes_frame_callback(&surface) {
            continue;
        }
        let frame = match seen_frame(state, *id) {
            SeenFrame::Hidden => continue,
            SeenFrame::Unknown => None,
            SeenFrame::At(_) => Some(managed_x11_home(state, *id, &surface).1),
        };
        owed.push(frame);
    }
    // Unmanaged windows are answered on the output they are actually drawn on. Their surface is
    // never tagged in `surface_outputs`, so `home_rect` would say primary; the visible rect names
    // the real output, and that is the one the send path wakes and paces.
    for entry in &state.unmanaged {
        if entry
            .surface
            .wl_surface()
            .is_some_and(|surface| owes_frame_callback(&surface))
        {
            owed.push(Some(unmanaged_home(state, entry).1));
        }
    }
    // Layer shells on every output and session-lock surfaces. A layer on an otherwise-idle secondary
    // output owes its callback too, so that output is woken for it; its rect is the output's own.
    for layer_output in layer_outputs(&state.output, state.output_handles.as_slice()) {
        let name = layer_output.name();
        let owes = layer_map_for_output(layer_output)
            .layers()
            .any(|layer| owes_frame_callback(layer.layer_surface().wl_surface()));
        if owes && output_callbacks_allowed(state, &name) {
            owed.push(Some(state.output_rect_on(&name)));
        }
    }
    for locked in &state.locked_outputs {
        let owes = owes_frame_callback(locked.surface.wl_surface());
        if owes && output_callbacks_allowed(state, &locked.output_name) {
            owed.push(Some(state.output_rect_on(&locked.output_name)));
        }
    }
    owed
}

/// The wake frame a layer or lock surface adds: its output's rect when the output may receive
/// callbacks and the surface owes one, else nothing. Pure so the rule is testable without outputs.
/// Test-only: the send paths inline the rule so an unowed output never looks its rect up.
#[cfg(test)]
fn owed_output_frame(powered_on: bool, owes: bool, rect: Rect) -> Option<Rect> {
    (powered_on && owes).then_some(rect)
}

/// Whether an output's layer shells and lock surfaces may get callbacks: powered on, or with no power
/// state tracked for it (a powered-off output gets none).
fn output_callbacks_allowed(state: &State, name: &str) -> bool {
    state.output_power.applied_mode(name).is_none() || state.output_power.frame_allowed(name)
}

/// Sends the frame callbacks this pass owes. `answer` is the set of output rects a scoped paint woke
/// (`None`: every output, the full mirror). A window homed on an output outside `answer` keeps its
/// callback: that output is not woken for it, and the callback is answered by its own output's pass
/// (`pending_callback_frames` wakes it for exactly this). Layer surfaces and the cursor frame are per
/// primary output and always answered.
pub(super) fn send_frame_callbacks(
    state: &State,
    covered: &[WindowId],
    answer: Option<&[Rect]>,
) -> ThrottleSkips {
    let throttled = covered_throttled_ids(state, covered);
    send_frame_callbacks_with(state, &throttled, answer, callback_time())
}

/// Covered callbacks a pass left pending on the covered throttle, one entry per output (`(output name,
/// wait)`). Empty, and allocation-free, when the pass held nothing back.
pub(super) type ThrottleSkips = Vec<(String, Duration)>;

/// Folds the skips of one send into `into`, keeping one entry per output (the first wins). An empty `from`
/// is a no-op that allocates nothing, so the default path, which holds nothing back, pays no cost here.
pub(super) fn merge_throttle_skips(into: &mut ThrottleSkips, from: ThrottleSkips) {
    for (name, wait) in from {
        if !into.iter().any(|(known, _)| *known == name) {
            into.push((name, wait));
        }
    }
}

/// `FLAMEWM_EARLY_CALLBACK` path: answers the callbacks owed by the outputs in `answer` at the vblank
/// `time` (`None`: now), before that output's paint. The covered-streak map is only read here, on a
/// copy, because the paint pass that follows is the one that advances it: a vblank must not count as a
/// second pass. A callback sent here is consumed, so the paint pass cannot send it again.
pub(super) fn send_frame_callbacks_at_vblank(
    state: &State,
    covered: &[WindowId],
    answer: &[Rect],
    time: Option<Duration>,
) -> ThrottleSkips {
    let mut streaks = COVER_STREAKS.with(|cell| cell.borrow().clone());
    let throttled = step_covered_streaks(state, covered, &mut streaks);
    send_frame_callbacks_with(
        state,
        &throttled,
        Some(answer),
        time.unwrap_or_else(callback_time),
    )
}

/// Records a covered callback still pending after a send on `on`. Only a covered (`limited`) surface is ever
/// held back by the throttle, and smithay answers it again once `OCCLUDED_FRAME_INTERVAL` has passed.
fn note_if_throttled(
    skips: &mut ThrottleSkips,
    on: &smithay::output::Output,
    limited: bool,
    surface: &WlSurface,
) {
    if !limited || !has_pending_frame_callback(surface) {
        return;
    }
    let name = on.name();
    if !skips.iter().any(|(known, _)| *known == name) {
        skips.push((name, OCCLUDED_FRAME_INTERVAL));
    }
}

/// Sends this pass's callbacks. `throttled` is sorted by id (`step_covered_streaks` walks the
/// sorted id list), so membership is a binary search instead of a scan per window.
fn send_frame_callbacks_with(
    state: &State,
    throttled: &[WindowId],
    answer: Option<&[Rect]>,
    time: Duration,
) -> ThrottleSkips {
    let output = &state.output;
    let mut skips = ThrottleSkips::new();
    cadence_diag::note_callback_send();
    // Each surface is answered against the output it is homed on, paced by that output's own
    // refresh: `send_frames_surface_tree` only answers surfaces whose scan-out output equals the
    // output passed in, so a secondary-output window must not be sent against the primary.
    for (id, top) in &state.toplevels {
        let surface = top.wl_surface();
        // A toplevel (or popup) that holds no callback is not answered: skip the home/output
        // resolution and refresh read for it.
        if !owes_frame_callback(surface) {
            continue;
        }
        let home = home_rect(state, surface);
        let Some(hidden) = pass_answer(state, *id, home, answer) else {
            continue;
        };
        let on = state.output_handle_of(surface);
        let limited = hidden || throttled.binary_search(id).is_ok();
        let throttle = toplevel_throttle(limited, output_millihertz(&on));
        cadence_diag::note_throttled(|| limited && has_pending_frame_callback(surface));
        // Only a surface that owes a callback is visited: smithay stamps its throttle `last` on every
        // surface it walks, so an unowed visit would push back the next owed callback.
        if has_pending_frame_callback(surface) {
            send_frames_surface_tree(surface, &on, time, throttle, |_, _| {
                callback_primary(limited, &on)
            });
            note_if_throttled(&mut skips, &on, limited, surface);
        }
        // A popup is owned by the toplevel at the root of its parent chain, which is exactly the
        // surface its tree is enumerated from here: answer and pace it on this toplevel's current
        // home and output, never on the popup's own creation-time `surface_outputs` tag, which can
        // go stale after the toplevel moves output.
        for (popup, _) in PopupManager::popups_for_surface(surface) {
            if has_pending_frame_callback(popup.wl_surface()) {
                send_frames_surface_tree(popup.wl_surface(), &on, time, throttle, |_, _| {
                    callback_primary(limited, &on)
                });
                note_if_throttled(&mut skips, &on, limited, popup.wl_surface());
            }
        }
    }
    let managed_x11 = state.x11.iter().filter_map(|(id, window)| {
        let surface = window.wl_surface()?;
        // The consumer only answers a surface that still holds a callback; resolving its home and
        // output for an idle one was per-window work on every pass.
        if !has_pending_frame_callback(&surface) {
            return None;
        }
        let (name, home) = managed_x11_home(state, *id, &surface);
        let hidden = pass_answer(state, *id, home, answer)?;
        let on = state.output_handle_ref(name).clone();
        Some((
            hidden || throttled.binary_search(id).is_ok(),
            surface,
            home,
            on,
        ))
    });
    // A Dock or below-window the scene hides under a fullscreen cover (`walk_scene_on` skips them once the
    // walk stops at the cover) gets the occluded cadence. The set is `handlers::surface_is_hidden`'s, and it
    // needs a cover on every output: an entry is painted on any output the walk does not cover. Menus and
    // tooltips stay visible above the cover and keep the refresh cadence. Desktop entries are left as they
    // are: `xwayland_occlusion` suspends them. Computed only when an unmanaged entry exists.
    let cover_gate = occluded_throttle_enabled() && !state.unmanaged.is_empty();
    let docks_covered = cover_gate && crate::scene::docks_covered_on_every_output(state);
    let all_covered = cover_gate && crate::scene::covered_on_every_output(state);
    let unmanaged_x11 = state.unmanaged.iter().filter_map(|entry| {
        let surface = entry.surface.wl_surface()?;
        // Only a surface that still holds a callback is answered below.
        if !has_pending_frame_callback(&surface) {
            return None;
        }
        let (name, home) = unmanaged_home(state, entry);
        let hidden = (entry.kind == crate::xwayland::Kind::Dock && docks_covered)
            || (entry.below && all_covered);
        Some((hidden, surface, home, state.output_handle(name)))
    });
    for (is_covered, surface, home, on) in managed_x11.chain(unmanaged_x11) {
        // A visible managed or unmanaged surface is answered only on its home output's pass. A
        // covered one keeps the occluded-cadence liveness answer on every pass, as a hidden window
        // does. Both are paced by the output they are actually on: an X11 surface carries no
        // `surface_outputs` tag, so its output comes from where it is drawn, not from
        // `output_handle_of`.
        if !is_covered && !answered(Some(home), answer) {
            continue;
        }
        if !has_pending_frame_callback(&surface) {
            continue;
        }
        let throttle = toplevel_throttle(is_covered, output_millihertz(&on));
        send_frames_surface_tree(&surface, &on, time, throttle, |_, _| {
            callback_primary(is_covered, &on)
        });
        note_if_throttled(&mut skips, &on, is_covered, &surface);
    }
    // Every output's layer shells, not only the primary's: a panel or background on a second output
    // (`state.output_handles`) needs its callbacks too. Each layer is sent against its own output, since
    // `send_frames_surface_tree` only answers surfaces whose primary scan-out output is that output, and
    // paced by that output's own refresh. A powered-off output gets none, and a scoped pass answers only
    // the outputs it woke (`answer`). Each map lock is scoped to its loop body.
    for layer_output in layer_outputs(output, state.output_handles.as_slice()) {
        let layer_name = layer_output.name();
        // Same rule as `layer_gets_callback`, with the rect lookup only reached for a powered
        // output: a dark output costs no layout scan.
        if !output_callbacks_allowed(state, &layer_name)
            || !answered(Some(state.output_rect_on(&layer_name)), answer)
        {
            continue;
        }
        // Only a genuinely opaque cover hides the lower layers visually. A translucent fullscreen
        // surface still needs those layers' normal callback cadence so their content can keep moving.
        // A Top layer is hidden only by the active cover (its panels paint above an unfocused game).
        let opaque_cover = occluded_throttle_enabled()
            && crate::scene::walk_cover_on(state, layer_output)
                .is_some_and(|cover| super::surface_opaque(state, cover));
        let opaque_top_cover = occluded_throttle_enabled()
            && crate::scene::walk_active_cover_on(state, layer_output)
                .is_some_and(|cover| super::surface_opaque(state, cover));
        // One refresh read for every layer of this output.
        let millihertz = output_millihertz(layer_output);
        let map = layer_map_for_output(layer_output);
        for layer in map.layers() {
            let surface = layer.layer_surface().wl_surface();
            if !has_pending_frame_callback(surface) {
                continue;
            }
            let hidden = match layer.layer() {
                Layer::Top => opaque_top_cover,
                Layer::Bottom | Layer::Background => opaque_cover,
                Layer::Overlay => false,
            };
            let throttle = toplevel_throttle(hidden, millihertz);
            send_frames_surface_tree(surface, layer_output, time, throttle, |_, _| {
                callback_primary(hidden, layer_output)
            });
            note_if_throttled(&mut skips, layer_output, hidden, surface);
        }
    }
    // Session-lock surfaces: the locker draws on each locked output and needs its callbacks while locked.
    // Gated like the layers above (powered, and answered by this pass), paced by its own output.
    for locked in &state.locked_outputs {
        let lock_output = state.output_handle_ref(&locked.output_name);
        // Same rule as `layer_gets_callback`, with the rect lookup reached only for a powered output.
        if !output_callbacks_allowed(state, &locked.output_name)
            || !answered(Some(state.output_rect_on(&locked.output_name)), answer)
        {
            continue;
        }
        let surface = locked.surface.wl_surface();
        if !has_pending_frame_callback(surface) {
            continue;
        }
        let lock_refresh = Some(refresh_throttle(lock_output));
        send_frames_surface_tree(surface, lock_output, time, lock_refresh, |_, _| {
            Some(lock_output.clone())
        });
    }
    render::send_cursor_frame(state, time);
    skips
}

thread_local! {
    /// The covered-callback recheck armed per CRTC: its token, the instant it is due and the surface generation
    /// it was armed under. At most one per output (see `arm_throttle_recheck`). Kept here rather than on
    /// `OutputSurface`, as `SNAP_OUTPUTS` is.
    static THROTTLE_RECHECKS: RefCell<HashMap<u32, (RegistrationToken, Instant, u64)>> =
        RefCell::new(HashMap::new());
}

/// Removes the covered-callback recheck armed for `crtc`, if one is.
pub(super) fn cancel_throttle_recheck(handle: &LoopHandle<'static, State>, crtc: u32) {
    if let Some((token, _, _)) = THROTTLE_RECHECKS.with(|cell| cell.borrow_mut().remove(&crtc)) {
        handle.remove(token);
    }
}

/// The wait a pass recorded for output `name`, if that pass skipped one of its covered callbacks.
fn skip_for(skips: &[(String, Duration)], name: &str) -> Option<Duration> {
    skips
        .iter()
        .find(|(known, _)| known == name)
        .map(|(_, wait)| *wait)
}

/// Arms the one-shot recheck of `crtc`'s covered callbacks, due `wait` from now. One per CRTC: a recheck already
/// armed for a time no later than this one stays, a later one is replaced, so no timers stack.
fn arm_throttle_recheck(
    handle: &LoopHandle<'static, State>,
    drm: &Rc<RefCell<Drm>>,
    crtc: u32,
    generation: u64,
    wait: Duration,
) {
    let due = Instant::now() + wait;
    // Only a recheck of the same surface generation can stand in for this one: an older generation's source
    // would be dropped unread when it fires, so it is replaced.
    let armed_sooner = THROTTLE_RECHECKS.with(|cell| {
        cell.borrow()
            .get(&crtc)
            .is_some_and(|(_, armed, armed_gen)| *armed_gen == generation && *armed <= due)
    });
    if armed_sooner {
        return;
    }
    cancel_throttle_recheck(handle, crtc);
    let again = Rc::clone(drm);
    match handle.insert_source(Timer::from_duration(wait), move |_, (), state| {
        on_throttle_recheck(state, &again, crtc, generation)
    }) {
        Ok(token) => THROTTLE_RECHECKS.with(|cell| {
            cell.borrow_mut().insert(crtc, (token, due, generation));
        }),
        Err(error) => flamewm_api::diag_eprintln!(
            "flamewm-wayland: covered callback recheck unavailable: {error}"
        ),
    }
}

/// The recheck's firing. It sends the callbacks the output still owes through the callback pass alone, with no
/// paint, and re-arms only while a covered callback is still held back. A stale generation or a dark output
/// drops out without a pass.
fn on_throttle_recheck(
    state: &mut State,
    drm: &Rc<RefCell<Drm>>,
    crtc: u32,
    generation: u64,
) -> TimeoutAction {
    // This source is consumed by its firing: the token is dropped by returning `Drop`. Its map entry goes first, on
    // every path, so a consumed token is never handed to `handle.remove` and a fired source never blocks a later
    // arm for the same CRTC.
    THROTTLE_RECHECKS.with(|cell| cell.borrow_mut().remove(&crtc));
    let Ok(d) = drm.try_borrow_mut() else {
        // Busy with a paint on this thread: re-run from an idle callback (which cannot find the
        // device borrowed) instead of re-arming a 1 ms timer.
        let again = Rc::clone(drm);
        state.loop_handle.insert_idle(move |state| {
            let _ = on_throttle_recheck(state, &again, crtc, generation);
        });
        return TimeoutAction::Drop;
    };
    let Some(index) = d.surfaces.iter().position(|out| {
        u32::from(out.crtc) == crtc
            && timer_generation_matches((crtc, generation), u32::from(out.crtc), out.generation)
    }) else {
        return TimeoutAction::Drop;
    };
    let name = d.surfaces[index].output.name();
    if d.paused || !output_callbacks_allowed(state, &name) {
        return TimeoutAction::Drop;
    }
    let rect = state.output_rect_on(&name);
    let covered = d.occluded.as_deref().unwrap_or_default();
    let skips = send_frame_callbacks(state, covered, Some(&[rect]));
    if let Some(wait) = skip_for(&skips, &name) {
        arm_throttle_recheck(&d.handle, drm, crtc, generation, wait);
    }
    TimeoutAction::Drop
}

/// Brings each output's recheck in line with the callback pass that just ran over `answer` (`None`: every
/// output). A skipped output arms its recheck. An output the pass visited with no skip drops one. A dark
/// output drops its own. An output outside `answer` keeps its recheck, since that pass did not reach it.
pub(super) fn settle_throttle_rechecks(
    handle: &LoopHandle<'static, State>,
    drm: &Rc<RefCell<Drm>>,
    surfaces: &[OutputSurface],
    state: &State,
    answer: Option<&[Rect]>,
    skips: &[(String, Duration)],
) {
    if skips.is_empty() && THROTTLE_RECHECKS.with(|cell| cell.borrow().is_empty()) {
        return;
    }
    for out in surfaces {
        let name = out.output.name();
        let crtc = u32::from(out.crtc);
        if !output_callbacks_allowed(state, &name) {
            cancel_throttle_recheck(handle, crtc);
            continue;
        }
        if let Some(wait) = skip_for(skips, &name) {
            arm_throttle_recheck(handle, drm, crtc, out.generation, wait);
        } else {
            let visited = answer.is_none_or(|rects| rects.contains(&state.output_rect_on(&name)));
            if visited {
                cancel_throttle_recheck(handle, crtc);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        OCCLUDED_FRAME_INTERVAL, answered, callback_time, layer_gets_callback, layer_outputs,
        throttle_for_millihertz, toplevel_throttle,
    };
    use crate::model::Rect;
    use std::time::Duration;

    /// A toplevel on a 144 Hz secondary is paced by that output's period, not the 60 Hz primary's,
    /// and a covered toplevel keeps the occluded interval whatever its output's refresh.
    #[test]
    fn toplevel_throttle_is_per_output_and_occlusion_wins() {
        assert_eq!(
            toplevel_throttle(false, 144_000),
            Some(throttle_for_millihertz(144_000))
        );
        assert_eq!(
            toplevel_throttle(false, 60_000),
            Some(throttle_for_millihertz(60_000))
        );
        assert!(toplevel_throttle(false, 144_000) < toplevel_throttle(false, 60_000));
        assert_eq!(
            toplevel_throttle(true, 144_000),
            Some(OCCLUDED_FRAME_INTERVAL)
        );
        assert_eq!(
            toplevel_throttle(true, 60_000),
            Some(OCCLUDED_FRAME_INTERVAL)
        );
    }

    /// `FLAMEWM_OCCLUDED_THROTTLE` is on unless set to 0, off or false, in any case, with surrounding space.
    #[test]
    fn occluded_throttle_switch_parses_off_values_only() {
        use super::occluded_throttle_from_env as parse;
        assert!(parse(None));
        assert!(parse(Some("1")));
        assert!(parse(Some("on")));
        assert!(parse(Some("")));
        assert!(!parse(Some("0")));
        assert!(!parse(Some(" OFF ")));
        assert!(!parse(Some("False")));
    }

    /// A secondary 144 Hz output is paced by its own vblank, not the 60 Hz primary's; 90% of a period.
    #[test]
    fn layer_throttle_follows_each_outputs_own_refresh() {
        assert_eq!(
            throttle_for_millihertz(60_000),
            Duration::from_nanos(14_999_999)
        );
        assert_eq!(
            throttle_for_millihertz(144_000),
            Duration::from_nanos(6_249_999)
        );
        assert!(throttle_for_millihertz(144_000) < throttle_for_millihertz(60_000));
    }

    /// A powered-off output's layers get no callback, and a scoped pass skips layers on outputs it did
    /// not wake, while a full mirror answers them.
    #[test]
    fn layer_callbacks_respect_power_and_the_answered_set() {
        let rect = Rect {
            x: 1920,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let woken_primary = [Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        }];
        assert!(!layer_gets_callback(false, rect, None), "powered off");
        assert!(layer_gets_callback(true, rect, None), "full mirror");
        assert!(
            !layer_gets_callback(true, rect, Some(&woken_primary[..])),
            "output not woken"
        );
        assert!(layer_gets_callback(true, rect, Some(&[rect][..])));
    }

    /// A ring spanning two outputs wakes both; a ring left of the second output wakes only the first;
    /// a ring that just touches an output edge does not wake it; a ring that left an output still wakes it.
    #[test]
    fn snap_ring_wakes_only_the_outputs_it_touches_now_or_last_paint() {
        let left = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let right = Rect { x: 1920, ..left };
        let outputs = [("DP-1", left), ("DP-2", right)];
        let names = |frame: Rect| super::names_overlapping(frame, outputs.iter().copied());
        let spanning = Rect {
            x: 1900,
            y: 100,
            w: 200,
            h: 200,
        };
        assert_eq!(names(spanning), ["DP-1", "DP-2"]);
        let inside_left = Rect {
            x: 100,
            w: 300,
            ..spanning
        };
        assert_eq!(names(inside_left), ["DP-1"]);
        let edge_only = Rect {
            x: 1920 - 50,
            w: 50,
            ..spanning
        };
        assert_eq!(
            names(edge_only),
            ["DP-1"],
            "touching the shared edge is not overlap"
        );

        let now = vec!["DP-2".to_owned()];
        let drawn = vec!["DP-1".to_owned()];
        assert!(
            super::snap_touches(&now, &drawn, "DP-2"),
            "current ring output"
        );
        assert!(
            super::snap_touches(&now, &drawn, "DP-1"),
            "ring left this output"
        );
        assert!(
            !super::snap_touches(&now, &drawn, "DP-3"),
            "untouched output stays asleep"
        );
        assert!(
            !super::snap_touches(&[], &[], "DP-1"),
            "no ring, nothing woken"
        );
        assert!(
            names(Rect {
                x: 5000,
                ..spanning
            })
            .is_empty(),
            "off every output"
        );
    }

    /// Every secondary output's layer shells are visited, after the primary, in order.
    #[test]
    fn layer_callbacks_reach_secondary_outputs() {
        let secondary = [2, 3];
        let visited: Vec<i32> = layer_outputs(&1, &secondary).copied().collect();
        assert_eq!(visited, vec![1, 2, 3]);
        let alone: Vec<i32> = layer_outputs(&1, &[]).copied().collect();
        assert_eq!(alone, vec![1]);
    }

    /// A callback over a sleeping output waits for its own pass; the woken output's callbacks and any
    /// window the model does not know are still answered.
    #[test]
    fn scoped_pass_answers_only_the_woken_outputs() {
        let woken = [Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        }];
        let answer: Option<&[Rect]> = Some(&woken[..]);
        let on_woken = Rect {
            x: 100,
            y: 100,
            w: 400,
            h: 300,
        };
        let on_asleep = Rect {
            x: 2000,
            y: 100,
            w: 400,
            h: 300,
        };
        assert!(answered(Some(on_woken), answer));
        assert!(
            !answered(Some(on_asleep), answer),
            "sleeping output keeps its callback"
        );
        assert!(
            answered(Some(on_asleep), None),
            "full mirror answers every output"
        );
        assert!(answered(None, answer), "unknown window is always answered");
    }

    #[test]
    fn frame_callback_time_is_monotonic_and_not_wall_clock_epoch() {
        let first = callback_time();
        let second = callback_time();
        assert!(second >= first, "monotonic clock never steps backwards");
        assert!(first > std::time::Duration::ZERO);
    }

    /// A layer or lock surface wakes its own output only when that output is powered and the surface owes
    /// a callback; a powered-off output or a surface owing nothing wakes nothing.
    #[test]
    fn layer_and_lock_surfaces_wake_only_their_powered_owing_output() {
        let rect = Rect {
            x: 1920,
            y: 0,
            w: 1920,
            h: 1080,
        };
        assert_eq!(super::owed_output_frame(true, true, rect), Some(rect));
        assert_eq!(super::owed_output_frame(true, false, rect), None);
        assert_eq!(
            super::owed_output_frame(false, true, rect),
            None,
            "powered off"
        );
    }
}

#[cfg(test)]
mod cover_throttle_tests {
    use super::{
        COVER_GRACE_FRAMES, SeenFrame, ThrottleFacts, covered_by_opaque_above,
        covered_throttle_step, pass_plan,
    };
    use crate::model::Rect;

    const BIG: Rect = Rect::new(0, 0, 1000, 800);
    const SMALL: Rect = Rect::new(100, 100, 200, 200);

    #[test]
    fn hidden_window_is_answered_every_pass_for_liveness() {
        // Hidden is answered even by a scoped pass that woke no output for it.
        let elsewhere = [Rect::new(5000, 5000, 10, 10)];
        assert_eq!(pass_plan(SeenFrame::Hidden, Some(&elsewhere)), Some(true));
        assert_eq!(pass_plan(SeenFrame::Hidden, None), Some(true));
    }

    #[test]
    fn visible_window_follows_the_scoped_answer() {
        let woken = [SMALL];
        assert_eq!(pass_plan(SeenFrame::At(BIG), Some(&woken)), Some(false));
        let elsewhere = [Rect::new(5000, 5000, 10, 10)];
        assert_eq!(pass_plan(SeenFrame::At(BIG), Some(&elsewhere)), None);
        // An unknown window is always answered.
        assert_eq!(pass_plan(SeenFrame::Unknown, Some(&elsewhere)), Some(false));
    }

    fn covered_facts() -> ThrottleFacts {
        ThrottleFacts {
            covered: true,
            fullscreen: false,
            focused: false,
            overlay_above: false,
        }
    }

    /// Runs `facts` for `passes` consecutive passes from streak zero and returns the last decision.
    fn run(facts: ThrottleFacts, passes: u32) -> (bool, u32) {
        let mut streak = 0;
        let mut last = (false, 0);
        for _ in 0..passes {
            last = covered_throttle_step(facts, streak);
            streak = last.1;
        }
        last
    }

    #[test]
    fn uncovered_window_is_never_throttled_and_keeps_no_streak() {
        let facts = ThrottleFacts {
            covered: false,
            ..covered_facts()
        };
        assert_eq!(run(facts, 500), (false, 0));
    }

    #[test]
    fn covered_window_gets_the_full_grace_before_throttling() {
        let facts = covered_facts();
        let mut streak = 0;
        for pass in 1..=COVER_GRACE_FRAMES {
            let (throttled, next) = covered_throttle_step(facts, streak);
            assert!(!throttled, "pass {pass} is still inside the grace");
            streak = next;
        }
        let (throttled, _) = covered_throttle_step(facts, streak);
        assert!(throttled, "the pass after the grace is throttled");
    }

    #[test]
    fn fullscreen_is_never_throttled_even_when_covered() {
        let facts = ThrottleFacts {
            fullscreen: true,
            ..covered_facts()
        };
        assert_eq!(run(facts, 500), (false, 0));
    }

    #[test]
    fn focused_window_is_never_throttled_even_when_covered() {
        let facts = ThrottleFacts {
            focused: true,
            ..covered_facts()
        };
        assert_eq!(run(facts, 500), (false, 0));
    }

    #[test]
    fn focus_un_throttles_at_once_and_clears_the_streak() {
        // Deep into the throttle, the window takes focus: the very next pass is unthrottled.
        let (throttled, streak) = run(covered_facts(), COVER_GRACE_FRAMES + 50);
        assert!(throttled);
        let focused = ThrottleFacts {
            focused: true,
            ..covered_facts()
        };
        assert_eq!(covered_throttle_step(focused, streak), (false, 0));
    }

    #[test]
    fn overlay_above_disables_the_throttle() {
        let facts = ThrottleFacts {
            overlay_above: true,
            ..covered_facts()
        };
        assert_eq!(run(facts, 500), (false, 0));
    }

    #[test]
    fn a_window_that_is_raised_again_restarts_its_grace() {
        let (throttled, streak) = run(covered_facts(), COVER_GRACE_FRAMES + 5);
        assert!(throttled);
        let raised = ThrottleFacts {
            covered: false,
            ..covered_facts()
        };
        assert_eq!(covered_throttle_step(raised, streak), (false, 0));
        // Covered again: the grace counts from zero, not from the old streak.
        assert_eq!(covered_throttle_step(covered_facts(), 0), (false, 1));
    }

    #[test]
    fn translucent_cover_does_not_count_as_covering() {
        let above = [(1, BIG, false)];
        assert!(!covered_by_opaque_above(&above, SMALL));
    }

    #[test]
    fn opaque_cover_counts_and_partial_overlap_does_not() {
        assert!(covered_by_opaque_above(&[(1, BIG, true)], SMALL));
        let poking = Rect::new(900, 100, 200, 200);
        assert!(!covered_by_opaque_above(&[(1, BIG, true)], poking));
    }

    #[test]
    fn a_translucent_cover_above_an_opaque_one_still_leaves_the_opaque_cover() {
        let above = [(1, SMALL, false), (2, BIG, true)];
        assert!(covered_by_opaque_above(&above, Rect::new(150, 150, 50, 50)));
    }
}

#[cfg(test)]
mod kept_fd_retry_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn kept_fd_retry_schedule_is_bounded_at_six_attempts() {
        assert_eq!(kept_fd_retry_delay(0), None);
        assert_eq!(kept_fd_retry_delay(1), Some(Duration::from_millis(50)));
        assert_eq!(kept_fd_retry_delay(2), Some(Duration::from_millis(250)));
        assert_eq!(kept_fd_retry_delay(3), Some(Duration::from_millis(500)));
        assert_eq!(kept_fd_retry_delay(4), Some(Duration::from_secs(1)));
        assert_eq!(kept_fd_retry_delay(5), Some(Duration::from_secs(2)));
        assert_eq!(kept_fd_retry_delay(6), None);
        assert_eq!(kept_fd_retry_delay(7), None);
        assert_eq!(
            KEPT_FD_RETRY_DELAYS_MS.len() as u32 + 1,
            KEPT_FD_RESUME_ATTEMPTS
        );
    }

    #[test]
    fn kept_fd_retry_schedule_is_monotonic_within_the_old_budget() {
        let delays: Vec<Duration> = (1..).map_while(kept_fd_retry_delay).collect();
        assert_eq!(delays.len(), 5);
        assert!(delays.windows(2).all(|pair| pair[0] < pair[1]));
        let total: Duration = delays.iter().sum();
        // Old schedule: 250+500+1000+2000 = 3750 ms. The new one may add at most 50 ms.
        assert!(total <= Duration::from_millis(3750 + 50));
    }

    /// A session activation on a device that is live (never paused, no DRM error) must not reach the
    /// kept-fd resume. A pause or a quiesced error still must.
    #[test]
    fn activation_resumes_only_a_paused_or_quiesced_device() {
        assert!(!activation_needs_resume(false, false));
        assert!(activation_needs_resume(true, false));
        assert!(activation_needs_resume(false, true));
        assert!(activation_needs_resume(true, true));
    }
}
