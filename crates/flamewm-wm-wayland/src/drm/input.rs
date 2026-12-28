//! libinput events: pointer motion, pointer acceleration, keyboard routing and the VT switch chord.

use super::input_owned::Ev;
use super::input_thread::Command;
use super::*;
use flamewm_api::pointer_controls::PointerControls;
use smithay::backend::input::InputBackend;
use smithay::reexports::input::{
    AccelProfile, Device, DeviceCapability, DeviceConfigResult, ScrollMethod,
};

/// Relative pointer motion accumulated between frames.
///
/// Libinput delivers one event per device report (up to ~1 kHz). Summing them and applying the total
/// once per frame gives clients at most one `wl_pointer.motion` per frame, which is what a 60 Hz
/// display can show anyway. The sum is exact: no delta is dropped, only merged.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct MotionBatch {
    dx: f64,
    dy: f64,
    /// Unaccelerated device delta (libinput `delta_*_unaccel`), summed the same way. A relative
    /// pointer lock needs this: games read the device motion, not the accelerated cursor motion.
    udx: f64,
    udy: f64,
    time: u32,
    pending: bool,
}

/// One flushed batch: accelerated cursor delta, unaccelerated device delta and the newest time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    pub dx: f64,
    pub dy: f64,
    pub udx: f64,
    pub udy: f64,
    pub time: u32,
}

/// Relative device motion is in global logical coordinates. The shared motion
/// path constrains the result to the complete output layout and any capture.
fn relative_motion_target(
    base: smithay::utils::Point<f64, smithay::utils::Logical>,
    motion: Motion,
) -> smithay::utils::Point<f64, smithay::utils::Logical> {
    (base.x + motion.dx, base.y + motion.dy).into()
}

impl MotionBatch {
    /// Adds one relative report; `time` is the newest timestamp in the batch.
    pub fn push(&mut self, dx: f64, dy: f64, udx: f64, udy: f64, time: u32) {
        self.dx += dx;
        self.dy += dy;
        self.udx += udx;
        self.udy += udy;
        self.time = time;
        self.pending = true;
    }

    /// Whether reports are waiting for the next flush, so a caller can tell the first report of a
    /// batch from the rest.
    pub fn is_pending(&self) -> bool {
        self.pending
    }

    /// Takes the accumulated motion if any is pending, leaving the batch empty.
    pub fn take(&mut self) -> Option<Motion> {
        if !self.pending {
            return None;
        }
        let taken = Motion {
            dx: self.dx,
            dy: self.dy,
            udx: self.udx,
            udy: self.udy,
            time: self.time,
        };
        *self = Self::default();
        Some(taken)
    }
}

/// Whether an event must first flush pending motion. Every non-motion event does: a button, key,
/// axis or device change must reach clients after the motion that preceded it in time.
pub(super) fn must_flush_before(event_is_motion: bool) -> bool {
    !event_is_motion
}

/// Whether a relative report must schedule the end-of-dispatch flush. Only the first report of a batch
/// does: the idle callback it queues runs after the libinput dispatch that delivered the batch, so one
/// idle serves every report of that dispatch (`KWin` applies pointer motion per dispatch, not per paint).
pub(super) fn schedules_dispatch_flush(batch_was_pending: bool) -> bool {
    !batch_was_pending
}

/// Applies the accumulated pointer motion to the scene, once. A no-op when nothing is pending or the
/// backend is mid-borrow (the batch then waits for the next flush point, never drops).
pub(super) fn flush_pending_motion(state: &mut State, drm: &Rc<RefCell<Drm>>) {
    // Relative reports live in the state, not behind the drm borrow, so they flush even when the
    // absolute batch has to wait for the next flush point. With an absolute batch to send, `apply_motion`
    // sends the relative batch in the same frame instead.
    let Ok(mut d) = drm.try_borrow_mut() else {
        state.flush_relative_motion();
        return;
    };
    let Some(motion) = d.motion.take() else {
        drop(d);
        state.flush_relative_motion();
        return;
    };
    drop(d);
    apply_motion(state, motion);
}

/// Applies one flushed batch to the pointer, its focus and any relative lock. Called from
/// `flush_pending_motion` before non-motion input, and from `Drm::paint` once per drawn frame, so
/// clients get one `wl_pointer.motion` per frame however many libinput reports arrived.
pub(super) fn apply_motion(state: &mut State, motion: Motion) {
    apply_motion_body(state, motion);
    // The relative batch went out in this frame, so the absolute motion above should have closed it.
    // Close it here when no absolute motion was sent (locked, clamped, or redundant).
    state.close_open_relative_frame();
}

fn apply_motion_body(state: &mut State, motion: Motion) {
    crate::pointer_stats::bump(crate::pointer_stats::Event::MotionApplied);
    // The relative batch goes out before the lock check, unframed so the absolute motion below joins
    // its frame: a locked game still needs its counts, and the absolute path is skipped under a lock.
    state.flush_relative_motion_joining_frame();
    // A capture change deferred out of smithay's pointer dispatch must be in force before this
    // motion reads the constraint and clamps.
    state.drain_capture_resync();
    // A queued report can outlive the lock it was taken under. Under an active lock the cursor is
    // frozen and the device reports already reached the client in `handle_input`.
    // One constraint read serves both the locked early-out and the lock/confine behaviour of the
    // absolute path below. Nothing mutates the constraint between the two uses, so this is the same
    // answer `pointer_locked()` followed by a second `motion_constraint()` call gave.
    let constrained = state.motion_constraint();
    if constrained
        .as_ref()
        .is_some_and(|(_, constraint)| constraint.is_locked())
    {
        return;
    }
    // A lock that just ended may owe the cursor its committed position hint: settle that before the
    // delta is applied, so this motion starts from the hinted cursor, as the client expects. The
    // motion path below no longer settles it a second time.
    state.settle_lock_hint();
    // A captured-cursor owner that changed inside smithay's pointer dispatch re-syncs here.
    state.drain_capture_resync();
    // The primary output size is not the desktop bounds. Let on_motion_resolved
    // constrain this point against the full layout, including negative origins.
    let target = relative_motion_target(state.pointer, motion);
    state.on_motion_resolved(target, motion.time, constrained);
}

/// One libinput event on the main thread (the in-loop path). The libinput device lists that LEDs and
/// pointer controls write to are kept here; the thread path keeps its own on the thread.
pub(super) fn handle_input(
    state: &mut State,
    drm: &Rc<RefCell<Drm>>,
    event: InputEvent<LibinputInputBackend>,
) {
    let event = match event {
        InputEvent::DeviceAdded { mut device } => {
            if device.has_capability(DeviceCapability::Keyboard) {
                let mut d = drm.borrow_mut();
                device.led_update(d.leds.into());
                d.keyboards.push(device.clone());
            }
            // Every pointer is configured before the seat sees it, and a device that rejects a setting
            // still registers: each failure is a diagnostic.
            if device.has_capability(DeviceCapability::Pointer) {
                apply_pointer_controls(&mut device, &state.pointer_controls);
                drm.borrow_mut().pointers.push(device.clone());
            }
            InputEvent::DeviceAdded { device }
        }
        InputEvent::DeviceRemoved { device } => {
            {
                let mut d = drm.borrow_mut();
                d.keyboards.retain(|known| *known != device);
                d.pointers.retain(|known| *known != device);
            }
            InputEvent::DeviceRemoved { device }
        }
        other => other,
    };
    dispatch_event(state, drm, event);
}

/// One owned event from the libinput thread. The thread already kept the device lists and applied
/// the pointer controls, so only the seat's handling runs here.
pub(super) fn handle_owned(state: &mut State, drm: &Rc<RefCell<Drm>>, event: Ev) {
    dispatch_event(state, drm, event.into_input_event());
}

/// Handles one event from either backend. Everything that changes the seat, the pointer or the VT
/// runs here, so both paths behave the same.
fn dispatch_event<B: InputBackend>(state: &mut State, drm: &Rc<RefCell<Drm>>, event: InputEvent<B>)
where
    B::KeyboardKeyEvent: KeyboardKeyEvent<B>,
    B::PointerMotionEvent: PointerMotionEvent<B>,
{
    let is_motion = matches!(event, InputEvent::PointerMotion { .. });
    if crate::input_trace::enabled()
        && let InputEvent::PointerAxis { event: axis } = &event
    {
        use smithay::backend::input::{Axis, Event as _, PointerAxisEvent as _};
        crate::input_trace::arrival(
            axis.time_msec(),
            axis.amount(Axis::Vertical),
            axis.amount(Axis::Horizontal),
        );
    }
    // Classified on the whole event, before the match moves it, through the shared activity rule.
    let counts_activity = crate::input::activity::counts_as_activity_event(&event);
    sync_pointer_controls(state, drm);
    if must_flush_before(is_motion) {
        flush_pending_motion(state, drm);
    }
    match event {
        InputEvent::PointerMotion { event } => {
            crate::pointer_stats::bump(crate::pointer_stats::Event::MotionIn);
            // Relative motion never reaches `process_input`, so the idle clocks and DPMS wake are noted
            // here. Zero-delta reports are filtered by the shared classifier; the rest share one note
            // per window, and any report while an output is idle-off notes at once.
            if counts_activity {
                state.note_relative_input_activity();
            }
            let delta: smithay::utils::Point<f64, smithay::utils::Logical> =
                (event.delta_x(), event.delta_y()).into();
            let unaccel: smithay::utils::Point<f64, smithay::utils::Logical> =
                (event.delta_x_unaccel(), event.delta_y_unaccel()).into();
            // Relative reports join the state's batch. The batch is sent by its age timer
            // (`RELATIVE_MAX_AGE_MS` after its first report, armed in `on_device_report`), when it
            // changes surface, or at the next flush point (`apply_motion`, non-motion input). The timer
            // needs no paint, so a deferred flip never holds game motion for a frame.
            if state.relative_batch_due(event.time()) {
                flush_pending_motion(state, drm);
            }
            let locked = state.on_device_report(delta, unaccel, event.time());
            if locked {
                // A batch queued before the lock must not move the cursor after it is released.
                if let Ok(mut d) = drm.try_borrow_mut() {
                    let _ = d.motion.take();
                }
                return;
            }
            // Accumulate; the paint that draws the cursor applies the batch (`Drm::paint`). Requesting
            // only a cursor repaint keeps the scene untouched until that paint decides what changed.
            if let Ok(mut d) = drm.try_borrow_mut() {
                // Reports arrive at device rate but the batch is applied once per frame: only the
                // first report of a batch needs to wake the loop (the ping is a syscall). A paint
                // that consumed the redraw without applying the batch (a deferred output) leaves
                // the batch pending with no wake, so that case pings again.
                let idle = schedules_dispatch_flush(d.motion.is_pending());
                d.motion.push(
                    event.delta_x(),
                    event.delta_y(),
                    event.delta_x_unaccel(),
                    event.delta_y_unaccel(),
                    event.time_msec(),
                );
                drop(d);
                if idle {
                    // Apply the batch when this libinput dispatch finishes, not at the next paint: a deferred
                    // output no longer holds the pointer back by a vblank. A flush that finds the drm borrowed
                    // leaves the batch pending, and the paint still applies it.
                    let flush_drm = Rc::clone(drm);
                    state.loop_handle.insert_idle(move |state| {
                        flush_pending_motion(state, &flush_drm);
                    });
                }
                if idle || !state.redraw_pending() {
                    state.request_cursor_paint();
                }
            }
        }
        InputEvent::Keyboard { event } => {
            // Ctrl+Alt+Fn is consumed here: the session switches and the key never reaches clients.
            if let Some(vt) = vt_for_key(state, &event) {
                // The VT-switch branch never reaches `process_input`, so note the key here.
                state.note_input_activity();
                if let Err(error) = drm.borrow_mut().session.change_vt(vt) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: VT switch to {vt} failed: {error}"
                    );
                }
            } else {
                state.process_input::<B>(InputEvent::Keyboard { event });
                sync_leds(state, drm);
            }
        }
        InputEvent::DeviceRemoved { device } => {
            let was_keyboard = smithay::backend::input::Device::has_capability(
                &device,
                smithay::backend::input::DeviceCapability::Keyboard,
            );
            if was_keyboard {
                // Smithay's pressed-key set is seat-wide, not per device, so the unplugged board's
                // held keys stay latched while another keyboard is attached. Release them all now,
                // so no modifier stays latched and no pending swallow outlives its key; a key still
                // held on a remaining board only loses its repeat.
                state.release_all_pressed_keys();
                // A sticky latch the unplugged board armed or locked is dropped the same way: a locked
                // Super would otherwise keep steering every later shortcut, as after a VT switch.
                state.sticky.clear();
            }
            state.process_input::<B>(InputEvent::DeviceRemoved { device });
        }
        other => state.process_input(other),
    }
}

/// Writes the keyboard's Caps/Num/Scroll Lock state to every libinput keyboard when it changed. The
/// kernel no longer drives these LEDs once logind switched the VT keyboard off.
fn sync_leds(state: &State, drm: &Rc<RefCell<Drm>>) {
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    let leds = keyboard.led_state();
    let mut guard = drm.borrow_mut();
    let d = &mut *guard;
    if d.leds == leds {
        return;
    }
    d.leds = leds;
    match d.input_thread.as_ref() {
        Some(thread) => thread.send(Command::Leds(leds)),
        None => {
            for device in &mut d.keyboards {
                device.led_update(leds.into());
            }
        }
    }
}

/// Pushes the live pointer controls (set by the settings sync) to every attached libinput pointer
/// when they changed. A pointer attached later gets them at `DeviceAdded`.
fn sync_pointer_controls(state: &State, drm: &Rc<RefCell<Drm>>) {
    let Ok(mut guard) = drm.try_borrow_mut() else {
        return;
    };
    let d = &mut *guard;
    if d.pointer_controls == Some(state.pointer_controls) {
        return;
    }
    d.pointer_controls = Some(state.pointer_controls);
    match d.input_thread.as_ref() {
        Some(thread) => thread.send(Command::Pointer(state.pointer_controls)),
        None => {
            for device in &mut d.pointers {
                apply_pointer_controls(device, &state.pointer_controls);
            }
        }
    }
}

/// Reads the pointer controls from `path`, with the product defaults when the file is missing or
/// rejected. Test-only: the runtime read goes through `startup_settings`.
#[cfg(test)]
pub(crate) fn pointer_input_at(path: &std::path::Path) -> PointerControls {
    let settings = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| {
            flamewm_platform::settings::ConfigStore::default()
                .parse_snapshot(&text)
                .ok()
        })
        .map_or_else(
            flamewm_platform::settings::ProductSettings::default,
            |settings| settings.effective(),
        );
    crate::input::aids::pointer_from_settings(&settings)
}

/// libinput's normalized acceleration speed for a `pointerSpeed` percent value.
///
/// libinput takes `[-1.0, 1.0]` with `0.0` at the device default, which is exactly `percent / 100.0`
/// for the accepted `-100..=100`. The result is clamped rather than wrapped, so a value that ever
/// leaves the schema's range (a hand-edited file, a future wider bound) still cannot put libinput
/// outside the range it accepts: the device gets the slowest or fastest setting instead of an error.
fn libinput_speed(percent: i64) -> f64 {
    (percent as f64 / 100.0).clamp(-1.0, 1.0)
}

/// libinput acceleration profile for `pointerRawInput`.
///
/// `Flat` is libinput's "flat" acceleration profile: it applies one constant, device-specific
/// factor to pointer motion instead of the speed-dependent curve, so the pointer does not get
/// progressively faster with motion speed. `Adaptive` is the speed-dependent default of most
/// devices. See [`apply_pointer_controls`] for what this deliberately does not do.
fn accel_profile(raw_input: bool) -> AccelProfile {
    if raw_input {
        AccelProfile::Flat
    } else {
        AccelProfile::Adaptive
    }
}

/// Applies [`PointerControls`] to one libinput device.
///
/// `pointerRawInput` is **not** a raw/unaccelerated device mode: libinput exposes no such switch,
/// and neither the kernel evdev node nor libinput's filter chain can be bypassed from here. What is
/// set is the acceleration *profile*: `Flat` (one constant factor per device, no speed-dependent
/// curve) instead of `Adaptive`. Acceleration is still applied, and `pointerSpeed` keeps working on
/// top of either profile.
///
/// Each setting is guarded by the device's own support check, so a device without that feature (no
/// tapping, no second finger, no middle emulation, no disable-while-typing) keeps its state rather
/// than failing. Failures are logged and never propagated: a device that rejects its configuration
/// must still be handed to `process_input`, and this runs inside event delivery, where a panic would
/// take the session down with it.
pub(super) fn apply_pointer_controls(device: &mut Device, controls: &PointerControls) {
    if device.config_accel_is_available() {
        let profile = accel_profile(controls.raw_input);
        if device.config_accel_profiles().contains(&profile) {
            log_config(
                &format!("acceleration profile {profile:?}"),
                device.config_accel_set_profile(profile),
            );
        } else {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: device does not offer the {profile:?} acceleration profile; \
                 keeping its current one"
            );
        }
        let speed = libinput_speed(i64::from(controls.speed));
        log_config(
            &format!("acceleration speed {speed}"),
            device.config_accel_set_speed(speed),
        );
    }
    if device.config_scroll_has_natural_scroll() {
        log_config(
            "natural scrolling",
            device.config_scroll_set_natural_scroll_enabled(controls.natural_scroll),
        );
    }
    if device.config_left_handed_is_available() {
        log_config(
            "left-handed mode",
            device.config_left_handed_set(controls.left_handed),
        );
    }
    if device.config_middle_emulation_is_available() {
        log_config(
            "middle-button emulation",
            device.config_middle_emulation_set_enabled(controls.middle_emulation),
        );
    }
    if device.config_tap_finger_count() > 0 {
        log_config(
            "tap to click",
            device.config_tap_set_enabled(controls.tap_to_click),
        );
    }
    apply_scroll_method(device, controls.two_finger_scroll);
    if device.config_dwt_is_available() {
        log_config(
            "disable while typing",
            device.config_dwt_set_enabled(controls.disable_while_typing),
        );
    }
}

/// Two-finger scrolling on or off. Off hands a two-finger device to edge scrolling when the device
/// has it, and to no scrolling otherwise. Devices that never offered two-finger scrolling (a mouse)
/// are left as they are.
fn apply_scroll_method(device: &mut Device, two_finger: bool) {
    let methods = device.config_scroll_methods();
    if !methods.contains(&ScrollMethod::TwoFinger) {
        return;
    }
    let current = device.config_scroll_method();
    let method = if two_finger {
        ScrollMethod::TwoFinger
    } else if current != Some(ScrollMethod::TwoFinger) {
        return;
    } else if methods.contains(&ScrollMethod::Edge) {
        ScrollMethod::Edge
    } else {
        ScrollMethod::NoScroll
    };
    log_config(
        &format!("scroll method {method:?}"),
        device.config_scroll_set_method(method),
    );
}

/// Logs a libinput configuration failure. A success is silent.
fn log_config(what: &str, result: DeviceConfigResult) {
    if let Err(error) = result {
        flamewm_api::diag_eprintln!("flamewm-wayland: libinput {what} not applied: {error:?}");
    }
}

/// Ctrl+Alt+F1..F12 (evdev `KEY_F1..KEY_F12`) select virtual terminals 1..12.
fn vt_for_key<B: InputBackend>(state: &State, event: &impl KeyboardKeyEvent<B>) -> Option<i32> {
    if event.state() != KeyState::Pressed {
        return None;
    }
    // xkb keycodes are evdev codes plus 8. The keycode decides first: most presses are not a VT
    // chord, so their keyboard and modifier state are never read.
    let code = event.key_code().raw().checked_sub(8)?;
    let vt = match code {
        59..=68 => (code - 58) as i32,
        87 => 11,
        88 => 12,
        _ => return None,
    };
    let keyboard = state.seat.get_keyboard()?;
    let mods = keyboard.modifier_state();
    (mods.ctrl && mods.alt).then_some(vt)
}

#[cfg(test)]
mod motion_batch_tests {
    use super::*;

    /// One libinput dispatch of motion, button, motion, motion: the end-of-dispatch flush is scheduled
    /// once for the first report only, and the button flushes the motion that preceded it before it
    /// is delivered. A model of `handle_input`'s order using the same predicates.
    #[test]
    fn dispatch_schedules_one_flush_and_button_flushes_motion_first() {
        #[derive(Clone, Copy)]
        enum Ev {
            Motion(f64),
            Button,
        }
        let mut batch = MotionBatch::default();
        let mut scheduled = 0;
        let mut delivered: Vec<&str> = Vec::new();
        let mut total = 0.0;
        for ev in [
            Ev::Motion(1.0),
            Ev::Motion(2.0),
            Ev::Button,
            Ev::Motion(4.0),
            Ev::Motion(8.0),
        ] {
            match ev {
                Ev::Motion(dx) => {
                    if schedules_dispatch_flush(batch.is_pending()) {
                        scheduled += 1;
                    }
                    batch.push(dx, 0.0, dx, 0.0, 1);
                }
                Ev::Button => {
                    if must_flush_before(false)
                        && let Some(motion) = batch.take()
                    {
                        total += motion.dx;
                        delivered.push("motion");
                    }
                    delivered.push("button");
                }
            }
        }
        // The dispatch's idle flush takes the trailing batch.
        if let Some(motion) = batch.take() {
            total += motion.dx;
            delivered.push("motion");
        }
        assert_eq!(
            scheduled, 2,
            "one schedule per batch: the first report and the one after the button"
        );
        assert_eq!(delivered, ["motion", "button", "motion"]);
        assert_eq!(total, 15.0, "no delta is dropped, only merged");
    }

    /// Deltas are merged exactly: nothing is lost, only combined into one flush.
    #[test]
    fn deltas_sum_exactly_into_one_flush() {
        let mut batch = MotionBatch::default();
        batch.push(1.5, -2.0, 3.0, -4.0, 10);
        batch.push(0.25, 4.0, 0.5, 1.0, 11);
        batch.push(-0.75, 0.5, -1.0, 0.25, 12);
        assert_eq!(
            batch.take(),
            Some(Motion {
                dx: 1.0,
                dy: 2.5,
                udx: 2.5,
                udy: -2.75,
                time: 12,
            })
        );
        assert_eq!(batch.take(), None);
    }

    /// Simulated second at 1 kHz: 1000 libinput reports become exactly one flush, and the total is
    /// the sum of all reports.
    #[test]
    fn one_second_of_reports_flushes_once_per_frame_not_per_report() {
        let mut batch = MotionBatch::default();
        let mut flushes = 0u32;
        let mut total = (0.0f64, 0.0f64);
        // Frames at 60 Hz: 16 or 17 reports per frame, flushed once at each frame boundary.
        for frame in 0..60u32 {
            let reports = if frame % 3 == 0 { 17 } else { 16 };
            for step in 0..reports {
                batch.push(1.0, 0.5, 1.0, 0.5, step);
            }
            if let Some(motion) = batch.take() {
                flushes += 1;
                total.0 += motion.dx;
                total.1 += motion.dy;
            }
        }
        assert_eq!(flushes, 60, "one flush per frame");
        let reports: u32 = (0..60u32)
            .map(|frame| if frame % 3 == 0 { 17 } else { 16 })
            .sum();
        assert_eq!(total, (f64::from(reports), f64::from(reports) * 0.5));
    }

    /// Ordering: a button (or key, axis, device) event always flushes pending motion first, so the
    /// motion that preceded it in time is delivered before it. Motion never flushes itself.
    #[test]
    fn non_motion_events_flush_pending_motion_first() {
        assert!(must_flush_before(false), "button/key/axis must flush first");
        assert!(!must_flush_before(true), "motion accumulates");

        // Replay: motion, motion, button, motion. The button sees a flush of the first two.
        let mut batch = MotionBatch::default();
        let mut delivered: Vec<Option<(f64, f64, u32)>> = Vec::new();
        for event in [
            Some((2.0, 0.0, 1)),
            Some((3.0, 0.0, 2)),
            None,
            Some((1.0, 0.0, 3)),
        ] {
            if let Some((dx, dy, time)) = event {
                batch.push(dx, dy, dx, dy, time);
            } else {
                if must_flush_before(false) {
                    delivered.push(batch.take().map(|m| (m.dx, m.dy, m.time)));
                }
                delivered.push(Some((0.0, 0.0, 0)));
            }
        }
        delivered.push(batch.take().map(|m| (m.dx, m.dy, m.time)));
        assert_eq!(
            delivered,
            vec![
                Some((5.0, 0.0, 2)),
                Some((0.0, 0.0, 0)),
                Some((1.0, 0.0, 3)),
            ]
        );
    }

    /// One thing the loop receives: a flushed motion total or one discrete event.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Delivered {
        Motion(Motion),
        Discrete(u32),
    }

    /// A main-loop stall loses no input. Reports keep arriving while nothing flushes, and a discrete
    /// event closes every 97th report. The oracle is the segment each discrete event closes: the
    /// motion summed since the previous one, delivered before it. The batch must reproduce those
    /// segments exactly, on the accelerated and the unaccelerated path, and the totals must equal the
    /// sum of every injected report.
    #[test]
    fn stalled_loop_keeps_total_displacement_and_discrete_order() {
        const REPORTS: u32 = 5000;
        const EVERY: u32 = 97;
        let mut batch = MotionBatch::default();
        let mut delivered = Vec::new();
        let mut oracle = Vec::new();
        let mut segment = Motion {
            dx: 0.0,
            dy: 0.0,
            udx: 0.0,
            udy: 0.0,
            time: 0,
        };
        let mut segment_reports = 0u32;
        for step in 0..REPORTS {
            // Integer deltas in -3..=3: every sum below is exact in f64.
            let d = f64::from(step % 7) - 3.0;
            batch.push(d, -d, 2.0 * d, -2.0 * d, step);
            segment.dx += d;
            segment.dy -= d;
            segment.udx += 2.0 * d;
            segment.udy -= 2.0 * d;
            segment.time = step;
            segment_reports += 1;
            if step % EVERY == EVERY - 1 {
                // A discrete event flushes the motion before it, as `handle_input` does.
                if must_flush_before(false)
                    && let Some(motion) = batch.take()
                {
                    delivered.push(Delivered::Motion(motion));
                }
                delivered.push(Delivered::Discrete(step));
                oracle.push(Delivered::Motion(segment));
                oracle.push(Delivered::Discrete(step));
                segment_reports = 0;
                segment.dx = 0.0;
                segment.dy = 0.0;
                segment.udx = 0.0;
                segment.udy = 0.0;
            }
        }
        if let Some(motion) = batch.take() {
            delivered.push(Delivered::Motion(motion));
        }
        if segment_reports > 0 {
            oracle.push(Delivered::Motion(segment));
        }

        assert_eq!(
            delivered, oracle,
            "every segment and discrete event, in order"
        );
        let discrete = delivered
            .iter()
            .filter(|item| matches!(item, Delivered::Discrete(_)))
            .count();
        assert_eq!(
            discrete,
            (REPORTS / EVERY) as usize,
            "no discrete event lost"
        );
        let motions = delivered.len() - discrete;
        assert_eq!(
            motions,
            discrete + 1,
            "the stall coalesces: one motion per discrete event plus the trailing batch"
        );

        let (mut dx, mut dy, mut udx, mut udy) = (0.0, 0.0, 0.0, 0.0);
        for item in &delivered {
            if let Delivered::Motion(motion) = item {
                dx += motion.dx;
                dy += motion.dy;
                udx += motion.udx;
                udy += motion.udy;
            }
        }
        let expected_dx: f64 = (0..REPORTS).map(|step| f64::from(step % 7) - 3.0).sum();
        assert_eq!(
            (dx, dy, udx, udy),
            (
                expected_dx,
                -expected_dx,
                2.0 * expected_dx,
                -2.0 * expected_dx
            ),
            "total displacement equals the sum of every injected report"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{Motion, accel_profile, libinput_speed, pointer_input_at, relative_motion_target};
    use crate::input::aids::pointer_from_settings;
    use flamewm_api::pointer_controls::PointerControls;
    use flamewm_platform::settings::ProductSettings;
    use smithay::reexports::input::AccelProfile;

    #[test]
    fn relative_motion_crosses_primary_edges_into_other_outputs() {
        use crate::{model::Rect, output_layout::clamp_point_to_layout};
        let layout = [
            Rect::new(0, 0, 100, 100),
            Rect::new(100, 0, 80, 100),
            Rect::new(-80, 0, 80, 100),
        ];
        for (base, dx, expected) in [
            ((99.0, 40.0), 8.0, (107.0, 40.0)),
            ((1.0, 40.0), -8.0, (-7.0, 40.0)),
            ((107.0, 40.0), -12.0, (95.0, 40.0)),
        ] {
            let target = relative_motion_target(
                base.into(),
                Motion {
                    dx,
                    dy: 0.0,
                    udx: dx,
                    udy: 0.0,
                    time: 0,
                },
            );
            assert_eq!(clamp_point_to_layout(target.x, target.y, &layout), expected);
        }
    }

    /// The percent setting maps onto libinput's normalized range, with 0 as the device default.
    #[test]
    fn speed_percent_maps_onto_libinputs_normalized_range() {
        assert_eq!(libinput_speed(0), 0.0);
        assert_eq!(libinput_speed(100), 1.0);
        assert_eq!(libinput_speed(-100), -1.0);
        assert_eq!(libinput_speed(50), 0.5);
        assert_eq!(libinput_speed(-50), -0.5);
        assert_eq!(libinput_speed(1), 0.01);
    }

    /// The clamp is a boundary, not a wrap: an out-of-range value saturates and never leaves
    /// libinput's accepted `[-1.0, 1.0]`.
    #[test]
    fn speed_mapping_clamps_both_ends_instead_of_leaving_the_range() {
        assert_eq!(libinput_speed(101), 1.0);
        assert_eq!(libinput_speed(-101), -1.0);
        assert_eq!(libinput_speed(i64::MAX), 1.0);
        assert_eq!(libinput_speed(i64::MIN), -1.0);
        for percent in [i64::MIN, -1000, -101, 101, 1000, i64::MAX] {
            let speed = libinput_speed(percent);
            assert!(
                (-1.0..=1.0).contains(&speed),
                "percent {percent} escaped libinput's range with {speed}"
            );
        }
    }

    /// `pointerRawInput` selects libinput's flat profile; off keeps the adaptive default.
    #[test]
    fn raw_input_selects_the_flat_profile_and_off_keeps_adaptive() {
        assert_eq!(accel_profile(true), AccelProfile::Flat);
        assert_eq!(accel_profile(false), AccelProfile::Adaptive);
    }

    /// The readers must reach a real settings file, not only a string. A missing file and a file
    /// whose value the schema rejects both fall back to the product defaults.
    #[test]
    fn pointer_settings_come_from_a_real_file_and_fall_back_to_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-wayland-pointer-settings-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let defaults = PointerControls::default();
        let path = dir.join("settings.toml");
        std::fs::write(&path, "pointerSpeed=-50\npointerRawInput=false\n").unwrap();
        let read = pointer_input_at(&path);
        assert_eq!((read.speed, read.raw_input), (-50, false));

        assert_eq!(pointer_input_at(&dir.join("absent.toml")), defaults);
        let invalid = dir.join("invalid.toml");
        std::fs::write(&invalid, "pointerSpeed=101\n").unwrap();
        assert_eq!(pointer_input_at(&invalid), defaults);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// The shipped defaults use neutral speed and adaptive acceleration.
    #[test]
    fn shipped_pointer_defaults_are_neutral_and_adaptive() {
        let defaults = pointer_from_settings(&ProductSettings::default());
        assert_eq!(defaults, PointerControls::default());
        assert_eq!(defaults.speed, 0);
        assert!(!defaults.raw_input, "adaptive profile");
        assert!(!defaults.disable_while_typing);
        assert_eq!(defaults.scroll_speed, 100);
        assert_eq!(defaults.double_click_ms, 400);
    }
}
