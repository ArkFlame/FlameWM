//! The libseat (seatd) seat backend, for systems without systemd-logind.
//!
//! antiX, Alpine, Void and other non-systemd distributions give the session a seat through `seatd`
//! (or `libseat`'s built-in launcher) and have no `org.freedesktop.login1` on the system bus.
//! [`SeatdBus`] implements the same [`Bus`] the logind code drives, so the session state machine,
//! the pause acknowledgement and the activation gating stay in one place.
//!
//! Mapping:
//! - `TakeDevice` / `ReleaseDevice` are `libseat_open_device` / `libseat_close_device`.
//! - A libseat `Disable` becomes one `pause` per open device. The seat is only disabled
//!   (`libseat_disable_seat`) after every device was acknowledged or released, so scanout stops
//!   before the seat is handed over, exactly like logind's `PauseDeviceComplete`.
//! - A libseat `Enable` becomes `ActivateSession`; DRM keeps its descriptor (libseat re-grants it),
//!   which is the existing kept-descriptor resume path.
//! - There is no sleep, lock or inhibitor signal source on this bus: those stay absent, the
//!   fail-open defaults of [`Bus`].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::rc::Rc;

use libseat::{Device, Seat, SeatEvent};

use super::{Bus, Event, EventQueue, LogindError, PauseKind, SleepQueue};

/// The one synthetic session path every call shares; libseat has a single session per client.
const SESSION: &str = "/seatd/session";
/// The synthetic seat path handed to `switch_to`.
const SEAT_PATH: &str = "/seatd/seat";
/// Upper bound on events handled per `pump`, so a misbehaving seat cannot spin the loop.
const DISPATCH_ROUNDS: usize = 16;

/// A libseat failure with the errno it came from, so the DRM retry classifies it by errno.
fn seat_error(context: &str, errno: impl Into<i32>) -> LogindError {
    let io = std::io::Error::from_raw_os_error(errno.into());
    LogindError {
        text: format!("libseat {context}: {io}"),
        cause: Some(io),
    }
}

/// Events the libseat callback leaves for the next `pump`; the callback itself never touches the
/// session.
#[derive(Default)]
struct Shared {
    events: RefCell<Vec<SeatEvent>>,
}

/// libseat behind the logind [`Bus`] surface.
pub(crate) struct SeatdBus {
    seat: RefCell<Seat>,
    shared: Rc<Shared>,
    seat_name: String,
    active: Cell<bool>,
    /// A `Disable` is waiting for the devices in `awaiting` to be acknowledged or released.
    disabling: Cell<bool>,
    devices: RefCell<BTreeMap<(u32, u32), Device>>,
    awaiting: RefCell<BTreeSet<(u32, u32)>>,
    queue: RefCell<Option<EventQueue>>,
}

impl SeatdBus {
    /// Opens the seat through libseat. `LIBSEAT_BACKEND` selects a backend (`seatd`, `logind`,
    /// `builtin`); without it libseat tries them in its own order.
    pub(crate) fn connect() -> Result<Self, LogindError> {
        let shared = Rc::new(Shared::default());
        let sink = Rc::clone(&shared);
        let mut seat = Seat::open(move |_seat, event| sink.events.borrow_mut().push(event))
            .map_err(|errno| {
                seat_error(
                    "open_seat (is seatd running and is this user allowed?)",
                    errno,
                )
            })?;
        let seat_name = seat.name().to_owned();
        let bus = Self {
            seat: RefCell::new(seat),
            shared,
            seat_name,
            active: Cell::new(false),
            disabling: Cell::new(false),
            devices: RefCell::new(BTreeMap::new()),
            awaiting: RefCell::new(BTreeSet::new()),
            queue: RefCell::new(None),
        };
        // libseat reports the first `Enable` through dispatch, not from `open_seat`.
        bus.dispatch()?;
        Ok(bus)
    }

    /// Runs libseat's dispatch until it has nothing left (bounded), then handles what it queued.
    fn dispatch(&self) -> Result<(), LogindError> {
        for _ in 0..DISPATCH_ROUNDS {
            let handled = self
                .seat
                .borrow_mut()
                .dispatch(0)
                .map_err(|errno| seat_error("dispatch", errno))?;
            if handled <= 0 {
                break;
            }
        }
        self.handle_events();
        Ok(())
    }

    fn push(&self, event: Event) {
        if let Some(queue) = self.queue.borrow().as_ref() {
            queue.push(event);
        }
    }

    fn handle_events(&self) {
        let events: Vec<SeatEvent> = self.shared.events.borrow_mut().drain(..).collect();
        for event in events {
            match event {
                SeatEvent::Enable => {
                    self.active.set(true);
                    self.disabling.set(false);
                    self.awaiting.borrow_mut().clear();
                    self.push(Event::ActivateSession);
                }
                SeatEvent::Disable => {
                    self.active.set(false);
                    let open: Vec<(u32, u32)> = self.devices.borrow().keys().copied().collect();
                    if open.is_empty() {
                        self.finish_disable();
                        continue;
                    }
                    self.disabling.set(true);
                    *self.awaiting.borrow_mut() = open.iter().copied().collect();
                    for (major, minor) in open {
                        self.push(Event::Pause {
                            major,
                            minor,
                            kind: PauseKind::Pause,
                        });
                    }
                }
            }
        }
    }

    /// Hands the seat over once nothing is using a device any more.
    fn finish_disable(&self) {
        self.disabling.set(false);
        if let Err(errno) = self.seat.borrow_mut().disable() {
            flamewm_api::diag_eprintln!("flamewm-wayland: {}", seat_error("disable_seat", errno));
        }
    }

    /// One device left the pause list; disables the seat when it was the last one.
    fn settle(&self, key: (u32, u32)) {
        let was_waiting = self.awaiting.borrow_mut().remove(&key);
        if was_waiting && self.disabling.get() && self.awaiting.borrow().is_empty() {
            self.finish_disable();
        }
    }

    fn device_path(major: u32, minor: u32) -> PathBuf {
        PathBuf::from(format!("/dev/char/{major}:{minor}"))
    }
}

impl Bus for SeatdBus {
    fn get_session(&self, _id: &str) -> Result<String, LogindError> {
        Ok(SESSION.to_owned())
    }

    fn get_session_by_pid(&self, _pid: u32) -> Result<String, LogindError> {
        Ok(SESSION.to_owned())
    }

    fn session_seat(&self, _session_path: &str) -> Result<(String, String), LogindError> {
        Ok((self.seat_name.clone(), SEAT_PATH.to_owned()))
    }

    fn session_class(&self, _session_path: &str) -> Result<String, LogindError> {
        Ok("user".to_owned())
    }

    fn session_uid(&self, _session_path: &str) -> Result<u32, LogindError> {
        Ok(rustix::process::getuid().as_raw())
    }

    fn session_active(&self, _session_path: &str) -> Result<bool, LogindError> {
        self.dispatch()?;
        Ok(self.active.get())
    }

    fn take_control(&self, _session_path: &str) -> Result<(), LogindError> {
        Ok(())
    }

    fn release_control(&self, _session_path: &str) -> Result<(), LogindError> {
        Ok(())
    }

    fn activate_session(&self, _session_path: &str) -> Result<(), LogindError> {
        // libseat activates the session when the seat is ours; nothing to request.
        self.dispatch()
    }

    fn pause_device_complete(
        &self,
        _session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(), LogindError> {
        self.settle((major, minor));
        Ok(())
    }

    fn take_device(
        &self,
        _session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(OwnedFd, bool), LogindError> {
        let path = Self::device_path(major, minor);
        let device = self
            .seat
            .borrow_mut()
            .open_device(&path)
            .map_err(|errno| seat_error(&format!("open_device {}", path.display()), errno))?;
        let fd = device
            .as_fd()
            .try_clone_to_owned()
            .map_err(|error| LogindError::plain(format!("dup device {major}:{minor}: {error}")))?;
        if let Some(previous) = self.devices.borrow_mut().insert((major, minor), device) {
            // A second open of the same node replaces the first record; give the first back.
            let _ = self.seat.borrow_mut().close_device(previous);
        }
        // A device opened while the seat is disabled is paused until the next `Enable`.
        Ok((fd, !self.active.get()))
    }

    fn release_device(
        &self,
        _session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(), LogindError> {
        let device = self.devices.borrow_mut().remove(&(major, minor));
        let result = match device {
            Some(device) => self
                .seat
                .borrow_mut()
                .close_device(device)
                .map_err(|errno| seat_error("close_device", errno)),
            None => Ok(()),
        };
        self.settle((major, minor));
        result
    }

    fn switch_to(&self, _seat_path: &str, vt: u32) -> Result<(), LogindError> {
        let vt = i32::try_from(vt).map_err(|_| LogindError::plain(format!("invalid VT {vt}")))?;
        self.seat
            .borrow_mut()
            .switch_session(vt)
            .map_err(|errno| seat_error("switch_session", errno))
    }

    fn subscribe(&self, _session_path: &str, queue: EventQueue) -> Result<(), LogindError> {
        *self.queue.borrow_mut() = Some(queue);
        Ok(())
    }

    fn subscribe_sleep(&self, _queue: SleepQueue) -> Result<(), LogindError> {
        // No sleep signals on a bare seat manager: the session simply never sees `PrepareForSleep`.
        Ok(())
    }

    fn pump(&self) -> Result<(), LogindError> {
        self.dispatch()
    }

    fn watch_fd(&self) -> Option<RawFd> {
        self.seat
            .borrow_mut()
            .get_fd()
            .ok()
            .map(|fd| fd.as_raw_fd())
    }
}

#[cfg(test)]
mod tests {
    use super::LogindError;

    #[test]
    fn only_an_unreachable_login1_falls_back_to_seatd() {
        // login1 not on the bus, or no session for this pid: the seat can come from seatd.
        assert!(
            LogindError::plain("connect system bus: no such file".to_owned()).login1_unavailable()
        );
        assert!(LogindError::rejected("no-session", "none".to_owned()).login1_unavailable());
        // logind answered and refused: a second broker must not override that.
        for reason in [
            "greeter",
            "wrong-seat",
            "inactive",
            "inactive_after_activate",
        ] {
            assert!(
                !LogindError::rejected(reason, "refused".to_owned()).login1_unavailable(),
                "{reason} must stay a failure"
            );
        }
    }
}
