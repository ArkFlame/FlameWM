//! The libinput thread.
//!
//! `KWin` runs its libinput connection on a dedicated thread (`.vendor/kwin-master/src/backends/libinput/
//! libinputbackend.cpp:17-21`), drains every pending event in one loop (`connection.cpp:183-198`) and
//! wakes the main thread only when the queue turns non-empty (`connection.cpp:195-197`).
//!
//! Here the libinput context, its dispatch and its device handles live on this thread. Each dispatch's
//! events are copied into owned [`Ev`]s and sent as one batch, in order, over an unbounded calloop
//! channel that wakes the main loop. Device opens and closes cannot run on this thread: the logind
//! session is `Rc`-based, so libinput's `open_restricted` and `close_restricted` become requests the
//! main thread answers (`KWin` calls its session directly from the connection thread, `context.cpp:115`).
//! Suspend, resume, pointer controls, LEDs and shutdown arrive as commands on a second channel.
//!
//! The thread is opt-in (`FLAMEWM_INPUT_THREAD=1`). Any failure to start it falls back to the in-loop
//! path, which is what runs without the variable.

use std::cell::Cell;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::time::Duration;

use calloop::channel::{self, Channel, Sender};
use calloop::generic::Generic;
use calloop::{EventLoop, Interest, Mode, PostAction};
use flamewm_api::pointer_controls::PointerControls;
use smithay::backend::input::{
    AxisRelativeDirection, AxisSource, ButtonState, DeviceCapability, KeyState, ProximityState,
    Switch, SwitchState, TabletToolCapabilities, TabletToolDescriptor, TabletToolTipState,
    TabletToolType,
};
use smithay::backend::session::{AsErrno, Session};
use smithay::input::keyboard::LedState;
use smithay::reexports::input::{
    self as libinput, Device as LibDevice, Libinput, LibinputInterface,
};

// The `input` crate exposes its accessors as traits; each one must be in scope to call it.
use libinput::event::EventTrait;
use libinput::event::gesture::{
    GestureEndEvent, GestureEventCoordinates, GestureEventTrait, GesturePinchEventTrait,
};
use libinput::event::keyboard::KeyboardEventTrait;
use libinput::event::pointer::{Axis as LibAxis, PointerEventTrait, PointerScrollEvent};
use libinput::event::switch::SwitchEventTrait;
use libinput::event::tablet_tool::TabletToolEventTrait;
use libinput::event::touch::{TouchEventPosition, TouchEventTrait};

use super::input_owned::{Dev, DeviceInfo, Ev, Payload, TabletAxes, TabletKind, TouchKind};
// Explicit, not `super::*`: the glob would bring smithay's `Event` trait into scope, which makes
// `device()` on a libinput event ambiguous.
use super::{Drm, input, outputs};
use crate::Stage;
use crate::StageStatus;
use crate::stage_line;
use crate::state::State;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::rustix::fs::OFlags;
use std::cell::RefCell;
use std::rc::Rc;

/// How long libinput waits for the main thread to open a device before it gives up on that device.
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// Messages from the libinput thread to the main loop. One channel carries them all, so an open or a
/// close request is ordered against the events that surround it.
pub enum ToMain {
    /// The seat is assigned and the libinput context is live.
    Ready,
    /// The seat could not be assigned. The thread has exited holding no device.
    SeatFailed,
    /// The events of one dispatch, in libinput order.
    Events(Vec<Ev>),
    /// libinput asks for a device. Open it through the session and answer on `reply`.
    Open {
        path: PathBuf,
        flags: i32,
        reply: SyncSender<Result<OwnedFd, i32>>,
    },
    /// libinput releases a device. Close it through the session.
    Close(OwnedFd),
    /// libinput was suspended. Sent after the last batch that came before the suspend, so the main
    /// loop releases what those events held: the releases never arrive from a closed device.
    Suspended,
}

/// Commands from the main loop to the libinput thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    /// Session paused: suspend libinput, which closes every device.
    Suspend,
    /// Session active again: resume libinput, which reopens them. Ignored unless suspended.
    Resume,
    Pointer(PointerControls),
    Leds(LedState),
    /// Drop the context and exit.
    Stop,
}

/// The main thread's handle on the libinput thread.
pub struct InputThread {
    commands: Sender<Command>,
    /// Set when this handle is dropped on purpose, so the thread's exit is not read as a crash.
    retiring: Rc<Cell<bool>>,
}

impl InputThread {
    /// Sends one command. A thread that already exited drops it, which is the same as no thread.
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

impl Drop for InputThread {
    fn drop(&mut self) {
        // Not joined: the thread may be waiting on an open reply that only this loop can send.
        self.retiring.set(true);
        self.send(Command::Stop);
    }
}

/// Whether the libinput thread is requested. Opt-in: only `FLAMEWM_INPUT_THREAD=1` turns it on, so
/// the in-loop path stays the default until the thread is verified on hardware.
#[must_use]
pub(super) fn enabled() -> bool {
    std::env::var("FLAMEWM_INPUT_THREAD").is_ok_and(|value| value == "1")
}

/// Starts the libinput thread for `seat` and registers its messages on the main loop.
///
/// Returns once the thread exists; whether the seat was assigned arrives later as [`ToMain::Ready`] or
/// [`ToMain::SeatFailed`], which the main loop handles.
pub(super) fn spawn(
    drm: &Rc<RefCell<Drm>>,
    handle: &LoopHandle<'static, State>,
    seat: String,
    controls: PointerControls,
    leds: LedState,
) -> Result<InputThread, String> {
    let (to_main, from_thread) = channel::channel::<ToMain>();
    let (commands, from_main) = channel::channel::<Command>();
    std::thread::Builder::new()
        .name("libinput".to_owned())
        .spawn(move || run(&seat, &to_main, from_main, controls, leds))
        .map_err(|error| format!("thread spawn: {error}"))?;
    let drm = Rc::clone(drm);
    let retiring = Rc::new(Cell::new(false));
    let exit_flag = Rc::clone(&retiring);
    handle
        .insert_source(from_thread, move |event, (), state| match event {
            channel::Event::Msg(message) => on_message(state, &drm, message),
            channel::Event::Closed => on_thread_exit(state, &drm, &exit_flag),
        })
        .map_err(|error| format!("source registration: {error}"))?;
    Ok(InputThread { commands, retiring })
}

/// Handles one message on the main loop.
fn on_message(state: &mut State, drm: &Rc<RefCell<Drm>>, message: ToMain) {
    match message {
        ToMain::Ready => stage_line(Stage::Libinput, StageStatus::Ok, "thread"),
        ToMain::SeatFailed => {
            stage_line(Stage::Libinput, StageStatus::Fail, "seat_assign thread");
            drm.borrow_mut().fall_back_to_in_loop_input(drm);
        }
        ToMain::Events(batch) => {
            for event in batch {
                input::handle_owned(state, drm, event);
            }
            // The same power wake commit as the in-loop path, once per batch.
            if state.output_power.has_pending() {
                outputs::commit_power(&mut drm.borrow_mut(), state, None);
            }
        }
        ToMain::Open { path, flags, reply } => {
            let flags = OFlags::from_bits_truncate(flags as u32);
            let result = drm
                .borrow_mut()
                .session
                .open(&path, flags)
                .map_err(|error| error.as_errno().unwrap_or(1));
            // The thread may have timed out and gone; nothing to report then.
            let _ = reply.send(result);
        }
        ToMain::Close(fd) => {
            let _ = drm.borrow_mut().session.close(fd);
        }
        ToMain::Suspended => {
            // Every event from before the suspend has been handled above, so these are the keys and
            // buttons still held when the devices went away.
            state.release_all_pressed_keys();
            state.release_all_pressed_buttons();
        }
    }
}

/// The thread's channel closed. Expected when this loop retired the thread; otherwise the thread
/// died (a panic or a failed loop) and input moves to the in-loop path.
fn on_thread_exit(_state: &mut State, drm: &Rc<RefCell<Drm>>, retiring: &Cell<bool>) {
    if retiring.get() {
        return;
    }
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: libinput thread exited; input moves to the in-loop path"
    );
    drm.borrow_mut().fall_back_to_in_loop_input(drm);
}

/// libinput's device-access interface for the thread: each request is answered by the main loop.
struct Bridge {
    to_main: Sender<ToMain>,
}

impl LibinputInterface for Bridge {
    fn open_restricted(&mut self, path: &Path, flags: i32) -> Result<OwnedFd, i32> {
        let (reply, answer) = sync_channel(1);
        if self
            .to_main
            .send(ToMain::Open {
                path: path.to_owned(),
                flags,
                reply,
            })
            .is_err()
        {
            return Err(libc_eio());
        }
        match answer.recv_timeout(OPEN_TIMEOUT) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => Err(libc_eio()),
        }
    }

    fn close_restricted(&mut self, fd: OwnedFd) {
        let _ = self.to_main.send(ToMain::Close(fd));
    }
}

/// `EIO`, the errno libinput gets when the main loop cannot open a device.
fn libc_eio() -> i32 {
    5
}

/// Suspend and resume state of the thread. A command that changes nothing does nothing, so repeated
/// pause or resume notices from the session never call libinput twice.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Lifecycle {
    suspended: bool,
}

impl Lifecycle {
    /// Whether suspending now changes anything. Marks the thread suspended when it does.
    pub fn suspend(&mut self) -> bool {
        !std::mem::replace(&mut self.suspended, true)
    }

    /// Whether resuming now changes anything. Marks the thread active when it does.
    pub fn resume(&mut self) -> bool {
        std::mem::replace(&mut self.suspended, false)
    }
}

/// One device the thread holds: its libinput handle, the owned identity sent with its events, and
/// the capabilities that decide where its configuration and LEDs go.
struct Known {
    handle: LibDevice,
    dev: Dev,
    keyboard: bool,
    pointer: bool,
}

/// Everything the libinput thread owns.
struct Worker {
    libinput: Libinput,
    to_main: Sender<ToMain>,
    devices: Vec<Known>,
    controls: PointerControls,
    leds: LedState,
    lifecycle: Lifecycle,
    stop: bool,
}

/// The thread body: assign the seat, then dispatch until stopped.
fn run(
    seat: &str,
    to_main: &Sender<ToMain>,
    commands: Channel<Command>,
    controls: PointerControls,
    leds: LedState,
) {
    let realtime = flamewm_integrations_linux::realtime::boost_calling_thread_realtime();
    flamewm_api::diag_eprintln!(
        "flamewm-wayland: libinput thread {}",
        if realtime {
            "realtime"
        } else {
            "normal priority"
        }
    );
    let mut libinput = Libinput::new_with_udev(Bridge {
        to_main: to_main.clone(),
    });
    if libinput.udev_assign_seat(seat).is_err() {
        let _ = to_main.send(ToMain::SeatFailed);
        return;
    }
    let _ = to_main.send(ToMain::Ready);
    let mut event_loop: EventLoop<Worker> = match EventLoop::try_new() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: libinput thread event loop: {error}");
            let _ = to_main.send(ToMain::SeatFailed);
            return;
        }
    };
    let handle = event_loop.handle();
    let fd_source = Generic::new(libinput.clone(), Interest::READ, Mode::Level);
    let mut worker = Worker {
        libinput,
        to_main: to_main.clone(),
        devices: Vec::new(),
        controls,
        leds,
        lifecycle: Lifecycle::default(),
        stop: false,
    };
    if handle
        .insert_source(fd_source, |_, _, worker: &mut Worker| {
            worker.dispatch();
            Ok(PostAction::Continue)
        })
        .is_err()
        || handle
            .insert_source(commands, |event, (), worker: &mut Worker| {
                if let channel::Event::Msg(command) = event {
                    worker.command(command);
                }
            })
            .is_err()
    {
        let _ = to_main.send(ToMain::SeatFailed);
        return;
    }
    while !worker.stop {
        if event_loop.dispatch(None, &mut worker).is_err() {
            break;
        }
    }
    // Dropping the worker drops the context: libinput closes every device through `Bridge`.
}

impl Worker {
    /// Drains every pending libinput event into one batch, then sends it. `KWin`'s loop works the same
    /// way: `dispatch` until `event` returns nothing, then one notification (`connection.cpp:183-198`).
    fn dispatch(&mut self) {
        if self.libinput.dispatch().is_err() {
            return;
        }
        let mut batch = Vec::new();
        while let Some(event) = self.libinput.next() {
            if let Some(ev) = self.convert(event) {
                batch.push(ev);
            }
        }
        if !batch.is_empty() && self.to_main.send(ToMain::Events(batch)).is_err() {
            // The main loop is gone; nothing left to deliver to.
            self.stop = true;
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Suspend => {
                if self.lifecycle.suspend() {
                    self.libinput.suspend();
                    let _ = self.to_main.send(ToMain::Suspended);
                }
            }
            Command::Resume => {
                if self.lifecycle.resume() && self.libinput.resume().is_err() {
                    flamewm_api::diag_eprintln!("flamewm-wayland: libinput thread resume failed");
                }
            }
            Command::Pointer(controls) => {
                self.controls = controls;
                for known in self.devices.iter_mut().filter(|known| known.pointer) {
                    super::input::apply_pointer_controls(&mut known.handle, &controls);
                }
            }
            Command::Leds(leds) => {
                self.leds = leds;
                for known in self.devices.iter_mut().filter(|known| known.keyboard) {
                    known.handle.led_update(leds.into());
                }
            }
            Command::Stop => self.stop = true,
        }
    }

    /// The owned identity of a known device. Every event is from a device libinput announced, so the
    /// lookup finds it; an unknown one is registered rather than dropped.
    fn dev_for(&mut self, device: &LibDevice) -> Dev {
        if let Some(known) = self.devices.iter().find(|known| known.handle == *device) {
            return known.dev.clone();
        }
        let dev = Dev::new(device_info(device));
        self.devices.push(Known {
            handle: device.clone(),
            dev: dev.clone(),
            keyboard: device.has_capability(libinput::DeviceCapability::Keyboard),
            pointer: device.has_capability(libinput::DeviceCapability::Pointer),
        });
        dev
    }

    /// Converts one libinput event. Device add and remove also do the configuration and bookkeeping
    /// that the in-loop path does, on this thread: pointer settings and LED state are applied before
    /// the seat sees the device.
    #[allow(clippy::collapsible_match)]
    fn convert(&mut self, event: libinput::Event) -> Option<Ev> {
        match event {
            libinput::Event::Device(device_event) => match device_event {
                libinput::event::DeviceEvent::Added(added) => {
                    let mut device = added.device();
                    let dev = Dev::new(device_info(&device));
                    if device.has_capability(libinput::DeviceCapability::Keyboard) {
                        device.led_update(self.leds.into());
                    }
                    if device.has_capability(libinput::DeviceCapability::Pointer) {
                        super::input::apply_pointer_controls(&mut device, &self.controls);
                    }
                    self.devices.retain(|known| known.handle != device);
                    self.devices.push(Known {
                        handle: device.clone(),
                        dev: dev.clone(),
                        keyboard: device.has_capability(libinput::DeviceCapability::Keyboard),
                        pointer: device.has_capability(libinput::DeviceCapability::Pointer),
                    });
                    Some(Ev {
                        device: dev,
                        time_usec: 0,
                        data: Payload::DeviceAdded,
                    })
                }
                libinput::event::DeviceEvent::Removed(removed) => {
                    let device = removed.device();
                    let dev = self.dev_for(&device);
                    self.devices.retain(|known| known.handle != device);
                    Some(Ev {
                        device: dev,
                        time_usec: 0,
                        data: Payload::DeviceRemoved,
                    })
                }
                _ => None,
            },
            libinput::Event::Keyboard(keyboard) => match keyboard {
                libinput::event::KeyboardEvent::Key(key) => {
                    let dev = self.dev_for(&key.device());
                    Some(Ev {
                        device: dev,
                        time_usec: key.time_usec(),
                        data: Payload::Key {
                            code: key.key(),
                            state: match key.key_state() {
                                libinput::event::keyboard::KeyState::Pressed => KeyState::Pressed,
                                libinput::event::keyboard::KeyState::Released => KeyState::Released,
                            },
                            count: key.seat_key_count(),
                        },
                    })
                }
                _ => None,
            },
            libinput::Event::Pointer(pointer) => self.convert_pointer(pointer),
            libinput::Event::Touch(touch) => self.convert_touch(touch),
            libinput::Event::Gesture(gesture) => self.convert_gesture(gesture),
            libinput::Event::Tablet(tablet) => self.convert_tablet(tablet),
            libinput::Event::Switch(libinput::event::SwitchEvent::Toggle(toggle)) => {
                let dev = self.dev_for(&toggle.device());
                let switch = match toggle.switch() {
                    Some(libinput::event::switch::Switch::Lid) => Some(Switch::Lid),
                    Some(libinput::event::switch::Switch::TabletMode) => Some(Switch::TabletMode),
                    _ => None,
                };
                let state = match toggle.switch_state() {
                    libinput::event::switch::SwitchState::Off => SwitchState::Off,
                    libinput::event::switch::SwitchState::On => SwitchState::On,
                };
                Some(Ev {
                    device: dev,
                    time_usec: toggle.time_usec(),
                    data: Payload::Switch { switch, state },
                })
            }
            // Tablet pad events are not surfaced, as smithay's libinput backend does not surface them.
            _ => None,
        }
    }

    fn convert_pointer(&mut self, pointer: libinput::event::PointerEvent) -> Option<Ev> {
        use libinput::event::PointerEvent;
        match pointer {
            PointerEvent::Motion(motion) => {
                let dev = self.dev_for(&motion.device());
                Some(Ev {
                    device: dev,
                    time_usec: motion.time_usec(),
                    data: Payload::Motion {
                        dx: motion.dx(),
                        dy: motion.dy(),
                        udx: motion.dx_unaccelerated(),
                        udy: motion.dy_unaccelerated(),
                    },
                })
            }
            PointerEvent::MotionAbsolute(absolute) => {
                let dev = self.dev_for(&absolute.device());
                Some(Ev {
                    device: dev,
                    time_usec: absolute.time_usec(),
                    // Normalized: width and height 1 give the raw fraction, as smithay's conversion does.
                    data: Payload::Absolute {
                        x: absolute.absolute_x_transformed(1),
                        y: absolute.absolute_y_transformed(1),
                    },
                })
            }
            PointerEvent::Button(button) => {
                let dev = self.dev_for(&button.device());
                Some(Ev {
                    device: dev,
                    time_usec: button.time_usec(),
                    data: Payload::Button {
                        code: button.button(),
                        state: match button.button_state() {
                            libinput::event::pointer::ButtonState::Pressed => ButtonState::Pressed,
                            libinput::event::pointer::ButtonState::Released => {
                                ButtonState::Released
                            }
                        },
                        count: button.seat_button_count(),
                    },
                })
            }
            PointerEvent::ScrollWheel(scroll) => {
                Some(self.axis_event(&scroll, AxisSource::Wheel, |axis| {
                    Some(scroll.scroll_value_v120(axis))
                }))
            }
            PointerEvent::ScrollFinger(scroll) => {
                Some(self.axis_event(&scroll, AxisSource::Finger, |_| None))
            }
            PointerEvent::ScrollContinuous(scroll) => {
                Some(self.axis_event(&scroll, AxisSource::Continuous, |_| None))
            }
            _ => None,
        }
    }

    /// One scroll report. Axis values follow smithay's `PointerScrollAxis`: an axis is `Some` only when
    /// the device reports it, and the v120 value exists only for a wheel (`v120`).
    fn axis_event<E>(
        &mut self,
        scroll: &E,
        source: AxisSource,
        v120: impl Fn(LibAxis) -> Option<f64>,
    ) -> Ev
    where
        E: PointerScrollEvent + PointerEventTrait + EventTrait,
    {
        let device = scroll.device();
        let natural = device.config_scroll_natural_scroll_enabled();
        let mut amount = [None; 2];
        let mut wheel_v120 = [None; 2];
        let mut direction = [AxisRelativeDirection::Identical; 2];
        for (index, axis) in [LibAxis::Horizontal, LibAxis::Vertical]
            .into_iter()
            .enumerate()
        {
            if scroll.has_axis(axis) {
                amount[index] = Some(scroll.scroll_value(axis));
                wheel_v120[index] = v120(axis);
            }
            direction[index] = if natural {
                AxisRelativeDirection::Inverted
            } else {
                AxisRelativeDirection::Identical
            };
        }
        Ev {
            device: self.dev_for(&device),
            time_usec: scroll.time_usec(),
            data: Payload::Axis {
                amount,
                v120: wheel_v120,
                source,
                direction,
            },
        }
    }

    fn convert_touch(&mut self, touch: libinput::event::TouchEvent) -> Option<Ev> {
        use libinput::event::TouchEvent;
        use libinput::event::touch::TouchEventSlot;
        let (kind, device, time_usec, slot, x, y) = match touch {
            TouchEvent::Down(down) => (
                TouchKind::Down,
                down.device(),
                down.time_usec(),
                down.slot(),
                down.x_transformed(1),
                down.y_transformed(1),
            ),
            TouchEvent::Motion(motion) => (
                TouchKind::Motion,
                motion.device(),
                motion.time_usec(),
                motion.slot(),
                motion.x_transformed(1),
                motion.y_transformed(1),
            ),
            TouchEvent::Up(up) => (
                TouchKind::Up,
                up.device(),
                up.time_usec(),
                up.slot(),
                0.0,
                0.0,
            ),
            TouchEvent::Cancel(cancel) => (
                TouchKind::Cancel,
                cancel.device(),
                cancel.time_usec(),
                cancel.slot(),
                0.0,
                0.0,
            ),
            TouchEvent::Frame(frame) => (
                TouchKind::Frame,
                frame.device(),
                frame.time_usec(),
                None,
                0.0,
                0.0,
            ),
            _ => return None,
        };
        let dev = self.dev_for(&device);
        Some(Ev {
            device: dev,
            time_usec,
            data: Payload::Touch { kind, slot, x, y },
        })
    }

    fn convert_gesture(&mut self, gesture: libinput::event::GestureEvent) -> Option<Ev> {
        use super::input_owned::GestureKind;
        use libinput::event::GestureEvent;
        use libinput::event::gesture::{GestureHoldEvent, GesturePinchEvent, GestureSwipeEvent};
        let gesture_payload =
            |kind, fingers, cancelled, dx, dy, scale, rotation| Payload::Gesture {
                kind,
                fingers,
                cancelled,
                dx,
                dy,
                scale,
                rotation,
            };
        let (device, time_usec, data) = match gesture {
            GestureEvent::Swipe(GestureSwipeEvent::Begin(event)) => (
                event.device(),
                event.time_usec(),
                gesture_payload(
                    GestureKind::SwipeBegin,
                    event.finger_count() as u32,
                    false,
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ),
            ),
            GestureEvent::Swipe(GestureSwipeEvent::Update(event)) => (
                event.device(),
                event.time_usec(),
                gesture_payload(
                    GestureKind::SwipeUpdate,
                    0,
                    false,
                    event.dx(),
                    event.dy(),
                    1.0,
                    0.0,
                ),
            ),
            GestureEvent::Swipe(GestureSwipeEvent::End(event)) => (
                event.device(),
                event.time_usec(),
                gesture_payload(
                    GestureKind::SwipeEnd,
                    0,
                    event.cancelled(),
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ),
            ),
            GestureEvent::Pinch(GesturePinchEvent::Begin(event)) => (
                event.device(),
                event.time_usec(),
                gesture_payload(
                    GestureKind::PinchBegin,
                    event.finger_count() as u32,
                    false,
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ),
            ),
            GestureEvent::Pinch(GesturePinchEvent::Update(event)) => (
                event.device(),
                event.time_usec(),
                gesture_payload(
                    GestureKind::PinchUpdate,
                    0,
                    false,
                    event.dx(),
                    event.dy(),
                    event.scale(),
                    event.angle_delta(),
                ),
            ),
            GestureEvent::Pinch(GesturePinchEvent::End(event)) => (
                event.device(),
                event.time_usec(),
                gesture_payload(
                    GestureKind::PinchEnd,
                    0,
                    event.cancelled(),
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ),
            ),
            GestureEvent::Hold(GestureHoldEvent::Begin(event)) => (
                event.device(),
                event.time_usec(),
                gesture_payload(
                    GestureKind::HoldBegin,
                    event.finger_count() as u32,
                    false,
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ),
            ),
            GestureEvent::Hold(GestureHoldEvent::End(event)) => (
                event.device(),
                event.time_usec(),
                gesture_payload(
                    GestureKind::HoldEnd,
                    0,
                    event.cancelled(),
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ),
            ),
            _ => return None,
        };
        let dev = self.dev_for(&device);
        Some(Ev {
            device: dev,
            time_usec,
            data,
        })
    }

    fn convert_tablet(&mut self, tablet: libinput::event::TabletToolEvent) -> Option<Ev> {
        use libinput::event::TabletToolEvent;
        let (device, time_usec, tool, kind, axes) = match tablet {
            TabletToolEvent::Axis(event) => {
                let kind = TabletKind::Axis;
                (
                    event.device(),
                    event.time_usec(),
                    event.tool(),
                    kind,
                    tablet_axes(&event),
                )
            }
            TabletToolEvent::Proximity(event) => {
                let state = match event.proximity_state() {
                    libinput::event::tablet_tool::ProximityState::In => ProximityState::In,
                    libinput::event::tablet_tool::ProximityState::Out => ProximityState::Out,
                };
                (
                    event.device(),
                    event.time_usec(),
                    event.tool(),
                    TabletKind::Proximity(state),
                    tablet_axes(&event),
                )
            }
            TabletToolEvent::Tip(event) => {
                let state = match event.tip_state() {
                    libinput::event::tablet_tool::TipState::Up => TabletToolTipState::Up,
                    libinput::event::tablet_tool::TipState::Down => TabletToolTipState::Down,
                };
                (
                    event.device(),
                    event.time_usec(),
                    event.tool(),
                    TabletKind::Tip(state),
                    tablet_axes(&event),
                )
            }
            TabletToolEvent::Button(event) => {
                let kind = TabletKind::Button {
                    button: event.button(),
                    seat_count: event.seat_button_count(),
                    state: match event.button_state() {
                        libinput::event::pointer::ButtonState::Pressed => ButtonState::Pressed,
                        libinput::event::pointer::ButtonState::Released => ButtonState::Released,
                    },
                };
                (
                    event.device(),
                    event.time_usec(),
                    event.tool(),
                    kind,
                    tablet_axes(&event),
                )
            }
            _ => return None,
        };
        let dev = self.dev_for(&device);
        Some(Ev {
            device: dev,
            time_usec,
            data: Payload::Tablet {
                tool: tablet_descriptor(&tool),
                axes,
                kind,
            },
        })
    }
}

/// The tablet tool axes of one event, as smithay's `TabletToolEvent` impl reads them.
fn tablet_axes<E>(event: &E) -> TabletAxes
where
    E: libinput::event::tablet_tool::TabletToolEventTrait + libinput::event::EventTrait,
{
    use libinput::event::tablet_tool::TabletToolEventTrait as T;
    TabletAxes {
        x: T::x_transformed(event, 1),
        y: T::y_transformed(event, 1),
        delta_x: T::dx(event),
        delta_y: T::dy(event),
        distance: T::distance(event),
        distance_changed: T::distance_has_changed(event),
        pressure: T::pressure(event),
        pressure_changed: T::pressure_has_changed(event),
        slider: T::slider_position(event),
        slider_changed: T::slider_has_changed(event),
        tilt_x: T::tilt_x(event),
        tilt_x_changed: T::tilt_x_has_changed(event),
        tilt_y: T::tilt_y(event),
        tilt_y_changed: T::tilt_y_has_changed(event),
        rotation: T::rotation(event),
        rotation_changed: T::rotation_has_changed(event),
        wheel_delta: T::wheel_delta(event),
        wheel_delta_discrete: T::wheel_delta_discrete(event) as i32,
        wheel_changed: T::wheel_has_changed(event),
    }
}

/// The smithay descriptor of a libinput tablet tool. Mirrors smithay's `libinput/tablet.rs` mapping.
fn tablet_descriptor(tool: &libinput::event::tablet_tool::TabletTool) -> TabletToolDescriptor {
    use libinput::event::tablet_tool::TabletToolType as Lib;
    let tool_type = match tool.tool_type() {
        Some(Lib::Pen) => TabletToolType::Pen,
        Some(Lib::Eraser) => TabletToolType::Eraser,
        Some(Lib::Brush) => TabletToolType::Brush,
        Some(Lib::Pencil) => TabletToolType::Pencil,
        Some(Lib::Airbrush) => TabletToolType::Airbrush,
        Some(Lib::Mouse) => TabletToolType::Mouse,
        Some(Lib::Lens) => TabletToolType::Lens,
        Some(Lib::Totem) => TabletToolType::Totem,
        _ => TabletToolType::Unknown,
    };
    let mut capabilities = TabletToolCapabilities::empty();
    capabilities.set(TabletToolCapabilities::TILT, tool.has_tilt());
    capabilities.set(TabletToolCapabilities::PRESSURE, tool.has_pressure());
    capabilities.set(TabletToolCapabilities::DISTANCE, tool.has_distance());
    capabilities.set(TabletToolCapabilities::ROTATION, tool.has_rotation());
    capabilities.set(TabletToolCapabilities::SLIDER, tool.has_slider());
    capabilities.set(TabletToolCapabilities::WHEEL, tool.has_wheel());
    TabletToolDescriptor {
        tool_type,
        hardware_serial: tool.serial(),
        hardware_id_wacom: tool.tool_id(),
        capabilities,
    }
}

/// The identity and capabilities of a libinput device, as the seat reads them.
fn device_info(device: &LibDevice) -> DeviceInfo {
    let mut info = DeviceInfo {
        id: device.sysname().to_owned(),
        name: device.name().to_owned(),
        caps: 0,
        usb_id: Some((device.id_product(), device.id_vendor())),
        // smithay resolves the syspath through udev, which needs `unsafe`; the seat does not read it.
        syspath: None,
    };
    for (libinput_cap, seat_cap) in [
        (
            libinput::DeviceCapability::Keyboard,
            DeviceCapability::Keyboard,
        ),
        (
            libinput::DeviceCapability::Pointer,
            DeviceCapability::Pointer,
        ),
        (libinput::DeviceCapability::Touch, DeviceCapability::Touch),
        (
            libinput::DeviceCapability::TabletTool,
            DeviceCapability::TabletTool,
        ),
        (
            libinput::DeviceCapability::TabletPad,
            DeviceCapability::TabletPad,
        ),
        (
            libinput::DeviceCapability::Gesture,
            DeviceCapability::Gesture,
        ),
        (libinput::DeviceCapability::Switch, DeviceCapability::Switch),
    ] {
        if device.has_capability(libinput_cap) {
            info = info.with_capability(seat_cap);
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspend_and_resume_act_only_on_a_change() {
        let mut lifecycle = Lifecycle::default();
        assert!(
            !lifecycle.resume(),
            "resume before any suspend changes nothing"
        );
        assert!(lifecycle.suspend());
        assert!(
            !lifecycle.suspend(),
            "a second pause does not suspend libinput again"
        );
        assert!(lifecycle.suspended);
        assert!(lifecycle.resume());
        assert!(
            !lifecycle.resume(),
            "a second activation does not resume libinput again"
        );
        assert!(!lifecycle.suspended);
    }

    /// A stalled main loop: the thread sends many batches while nothing dispatches the channel. Every
    /// batch must arrive, in the order it was sent. The unbounded channel is what makes this a no-loss
    /// guarantee rather than a best effort.
    #[test]
    fn stalled_consumer_loses_no_batch_and_keeps_order() {
        let (sender, channel) = channel::channel::<u32>();
        let mut event_loop: EventLoop<Vec<u32>> = EventLoop::try_new().expect("event loop");
        let handle = event_loop.handle();
        handle
            .insert_source(channel, |event, (), received: &mut Vec<u32>| {
                if let channel::Event::Msg(value) = event {
                    received.push(value);
                }
            })
            .expect("source");
        for value in 0..5000 {
            sender.send(value).expect("send without a consumer");
        }
        let mut received = Vec::new();
        while received.len() < 5000 {
            event_loop
                .dispatch(Some(Duration::from_millis(50)), &mut received)
                .expect("dispatch");
        }
        assert_eq!(received, (0..5000).collect::<Vec<u32>>());
    }
}
