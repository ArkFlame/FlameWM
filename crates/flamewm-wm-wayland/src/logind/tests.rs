use super::*;

use std::cell::Cell;
use std::os::fd::AsRawFd;

pub(super) const SESSION: &str = "/org/freedesktop/login1/session/_32";
pub(super) const SEAT: &str = "/org/freedesktop/login1/seat/seat0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Call {
    GetSession(String),
    GetSessionByPid(u32),
    Class,
    Active,
    TakeControl,
    ReleaseControl,
    Activate,
    SwitchTo(u32),
    PauseDeviceComplete(u32, u32),
    Subscribe,
    SubscribeSleep,
    /// `Manager.Inhibit("sleep", ...)`, one per delay inhibitor taken.
    Inhibit,
    ReleaseDevice(u32, u32),
}

/// Records every call and can inject the signals logind would send.
pub(super) struct FakeBus {
    /// Message returned by the next `pump` call (then cleared). Models a bus that fails mid-session.
    pub(super) pump_fault: RefCell<Option<String>>,
    pub(super) pump_calls: Cell<usize>,
    /// Makes `ReleaseDevice` fail, to check that a failed release is logged and not fatal.
    pub(super) release_fails: Cell<bool>,
    pub(super) sleep_queue: RefCell<Option<SleepQueue>>,
    /// Makes `Manager.Inhibit` fail, to check the fail-open path.
    pub(super) inhibit_fails: Cell<bool>,
    /// Descriptor reported by `watch_fd`; `None` models a bus without one.
    pub(super) watch_fd_value: Cell<Option<RawFd>>,
    pub(super) session: RefCell<Option<String>>,
    pub(super) by_pid: RefCell<Option<String>>,
    pub(super) class: RefCell<String>,
    pub(super) active: Cell<bool>,
    /// Whether `org.freedesktop.login1.Session.Activate` makes the fake report the session
    /// active. `false` models a session logind refuses to activate (the fail-closed case).
    pub(super) activates: Cell<bool>,
    /// Read counter at which `Active` starts reporting true, for the activation wait.
    pub(super) active_after: Cell<Option<usize>>,
    pub(super) active_reads: Cell<usize>,
    pub(super) take_device_paused: Cell<bool>,
    pub(super) seat: RefCell<String>,
    /// Owner uid reported for every session; `None` means the test process own uid.
    pub(super) uid: Cell<Option<u32>>,
    pub(super) calls: RefCell<Vec<Call>>,
    pub(super) queue: RefCell<Option<EventQueue>>,
}

impl FakeBus {
    pub(super) fn new() -> Self {
        Self {
            pump_fault: RefCell::new(None),
            pump_calls: Cell::new(0),
            release_fails: Cell::new(false),
            sleep_queue: RefCell::new(None),
            inhibit_fails: Cell::new(false),
            watch_fd_value: Cell::new(None),
            session: RefCell::new(Some(SESSION.to_owned())),
            by_pid: RefCell::new(Some(SESSION.to_owned())),
            class: RefCell::new("user".to_owned()),
            active: Cell::new(true),
            activates: Cell::new(true),
            active_after: Cell::new(None),
            active_reads: Cell::new(0),
            take_device_paused: Cell::new(false),
            seat: RefCell::new("seat0".to_owned()),
            uid: Cell::new(None),
            calls: RefCell::new(Vec::new()),
            queue: RefCell::new(None),
        }
    }

    pub(super) fn record(&self, call: Call) {
        self.calls.borrow_mut().push(call);
    }

    pub(super) fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }

    pub(super) fn count(&self, wanted: &Call) -> usize {
        self.calls
            .borrow()
            .iter()
            .filter(|call| *call == wanted)
            .count()
    }

    pub(super) fn pause_acks(&self) -> Vec<(u32, u32)> {
        self.calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                Call::PauseDeviceComplete(major, minor) => Some((*major, *minor)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn signal(&self, event: Event) {
        self.queue
            .borrow()
            .as_ref()
            .expect("session subscribed first")
            .push(event);
    }

    pub(super) fn signal_pause(&self, major: u32, minor: u32, kind: PauseKind) {
        self.signal(Event::Pause { major, minor, kind });
    }

    /// Delivers `PrepareForSleep(starting)` as logind would.
    pub(super) fn signal_sleep(&self, starting: bool) {
        self.sleep_queue
            .borrow()
            .as_ref()
            .expect("sleep subscribed first")
            .push(SleepEvent::from_signal(starting));
    }
}

impl Bus for FakeBus {
    fn get_session(&self, id: &str) -> Result<String, LogindError> {
        self.record(Call::GetSession(id.to_owned()));
        self.session
            .borrow()
            .clone()
            .ok_or_else(|| LogindError::plain(format!("GetSession({id}) unknown")))
    }

    fn get_session_by_pid(&self, pid: u32) -> Result<String, LogindError> {
        self.record(Call::GetSessionByPid(pid));
        self.by_pid
            .borrow()
            .clone()
            .ok_or_else(|| LogindError::plain(format!("GetSessionByPID({pid}) unknown")))
    }

    fn session_seat(&self, _session_path: &str) -> Result<(String, String), LogindError> {
        Ok((self.seat.borrow().clone(), SEAT.to_owned()))
    }

    fn session_uid(&self, _session_path: &str) -> Result<u32, LogindError> {
        Ok(self
            .uid
            .get()
            .unwrap_or_else(|| rustix::process::getuid().as_raw()))
    }

    fn session_class(&self, _session_path: &str) -> Result<String, LogindError> {
        self.record(Call::Class);
        Ok(self.class.borrow().clone())
    }

    fn session_active(&self, _session_path: &str) -> Result<bool, LogindError> {
        self.record(Call::Active);
        let reads = self.active_reads.get() + 1;
        self.active_reads.set(reads);
        Ok(match self.active_after.get() {
            Some(after) => self.active.get() || reads > after,
            None => self.active.get(),
        })
    }

    fn take_control(&self, _session_path: &str) -> Result<(), LogindError> {
        self.record(Call::TakeControl);
        Ok(())
    }

    fn release_control(&self, _session_path: &str) -> Result<(), LogindError> {
        self.record(Call::ReleaseControl);
        Ok(())
    }

    fn activate_session(&self, _session_path: &str) -> Result<(), LogindError> {
        self.record(Call::Activate);
        if self.activates.get() {
            self.active.set(true);
        }
        Ok(())
    }

    fn pause_device_complete(
        &self,
        _session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(), LogindError> {
        self.record(Call::PauseDeviceComplete(major, minor));
        Ok(())
    }

    fn take_device(
        &self,
        _session_path: &str,
        _major: u32,
        _minor: u32,
    ) -> Result<(OwnedFd, bool), LogindError> {
        let fd = File::open("/dev/null").map_err(|error| LogindError::plain(format!("{error}")))?;
        Ok((OwnedFd::from(fd), self.take_device_paused.get()))
    }

    fn release_device(
        &self,
        _session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(), LogindError> {
        self.record(Call::ReleaseDevice(major, minor));
        if self.release_fails.get() {
            return Err(LogindError::plain("ReleaseDevice refused".to_owned()));
        }
        Ok(())
    }

    fn switch_to(&self, _seat_path: &str, vt: u32) -> Result<(), LogindError> {
        self.record(Call::SwitchTo(vt));
        Ok(())
    }

    fn subscribe(&self, _session_path: &str, queue: EventQueue) -> Result<(), LogindError> {
        self.record(Call::Subscribe);
        *self.queue.borrow_mut() = Some(queue);
        Ok(())
    }

    fn subscribe_sleep(&self, queue: SleepQueue) -> Result<(), LogindError> {
        self.record(Call::SubscribeSleep);
        *self.sleep_queue.borrow_mut() = Some(queue);
        Ok(())
    }

    fn inhibit_sleep(&self, _who: &str, _reason: &str) -> Result<OwnedFd, LogindError> {
        self.record(Call::Inhibit);
        if self.inhibit_fails.get() {
            return Err(LogindError::plain("Inhibit refused".to_owned()));
        }
        // A real descriptor, so dropping it in the session is an honest close.
        Ok(std::fs::File::open("/dev/null")
            .expect("open /dev/null")
            .into())
    }

    fn pump(&self) -> Result<(), LogindError> {
        self.pump_calls.set(self.pump_calls.get() + 1);
        match self.pump_fault.borrow_mut().take() {
            Some(message) => Err(LogindError::plain(message)),
            None => Ok(()),
        }
    }

    fn watch_fd(&self) -> Option<RawFd> {
        self.watch_fd_value.get()
    }
}

pub(super) fn session() -> (LogindSession, Rc<FakeBus>) {
    let fake = Rc::new(FakeBus::new());
    let bus: Rc<dyn Bus> = fake.clone();
    let session =
        LogindSession::open_with_bus(bus, Some("5"), Some("seat0")).expect("user session");
    (session, fake)
}

#[test]
pub(super) fn active_user_session_takes_control_and_subscribes() {
    let (session, fake) = session();
    assert_eq!(session.path(), SESSION);
    assert_eq!(fake.count(&Call::TakeControl), 1);
    assert_eq!(fake.count(&Call::Subscribe), 1);
    assert!(session.is_active_flag());
}

#[test]
pub(super) fn session_lookup_falls_back_to_get_session_by_pid() {
    let fake = Rc::new(FakeBus::new());
    *fake.session.borrow_mut() = None; // XDG_SESSION_ID set but logind rejects it
    let bus: Rc<dyn Bus> = fake.clone();
    let session = LogindSession::open_with_bus(bus, Some("5"), None).expect("fallback session");
    assert_eq!(session.path(), SESSION);
    let calls = fake.calls();
    assert!(
        calls.contains(&Call::GetSession("5".to_owned())),
        "{calls:?}"
    );
    assert!(
        calls.contains(&Call::GetSessionByPid(std::process::id())),
        "{calls:?}"
    );
}

#[test]
pub(super) fn session_lookup_falls_back_to_the_hint_when_pid_lookup_fails() {
    let fake = Rc::new(FakeBus::new());
    *fake.by_pid.borrow_mut() = None; // process outside any login1 scope
    let bus: Rc<dyn Bus> = fake.clone();
    let session = LogindSession::open_with_bus(bus, Some("5"), None).expect("hinted session");
    assert_eq!(session.path(), SESSION);
    let calls = fake.calls();
    assert!(
        calls.contains(&Call::GetSession("5".to_owned())),
        "{calls:?}"
    );
}

/// L01: the process's own session wins over a stale `XDG_SESSION_ID`.
#[test]
pub(super) fn own_session_wins_over_stale_session_hint() {
    let fake = Rc::new(FakeBus::new());
    *fake.session.borrow_mut() = Some("/org/freedesktop/login1/session/_1".to_owned()); // greeter
    let bus: Rc<dyn Bus> = fake.clone();
    let session = LogindSession::open_with_bus(bus, Some("1"), None).expect("session");
    assert_eq!(session.path(), SESSION);
}

/// L02: a hint-only session owned by another uid is rejected.
#[test]
pub(super) fn hinted_foreign_session_is_rejected() {
    let fake = Rc::new(FakeBus::new());
    *fake.by_pid.borrow_mut() = None;
    fake.uid
        .set(Some(rustix::process::getuid().as_raw().wrapping_add(1)));
    let bus: Rc<dyn Bus> = fake.clone();
    let error = LogindSession::open_with_bus(bus, Some("5"), None)
        .err()
        .expect("rejected");
    assert_eq!(error.reason(), Some("foreign-session"));
    assert_eq!(fake.count(&Call::TakeControl), 0);
}

#[test]
pub(super) fn no_session_at_all_is_reported() {
    let fake = Rc::new(FakeBus::new());
    *fake.by_pid.borrow_mut() = None;
    let bus: Rc<dyn Bus> = fake.clone();
    let error = LogindSession::open_with_bus(bus, None, None)
        .err()
        .expect("rejected");
    assert_eq!(error.reason(), Some("no-session"));
}
#[test]
pub(super) fn greeter_session_is_rejected_before_take_control() {
    let fake = Rc::new(FakeBus::new());
    *fake.class.borrow_mut() = "greeter".to_owned();
    let bus: Rc<dyn Bus> = fake.clone();
    let error = LogindSession::open_with_bus(bus, Some("5"), None)
        .err()
        .expect("rejected");
    assert_eq!(error.reason(), Some("greeter"));
    assert_eq!(fake.count(&Call::TakeControl), 0);
    assert_eq!(fake.count(&Call::Subscribe), 0);
}

#[test]
pub(super) fn inactive_session_of_another_user_is_rejected() {
    // Defence in depth: validation itself still refuses an inactive session that GetSessionByPID
    // says is not ours, even though resolution now only returns our own session.
    let fake = Rc::new(FakeBus::new());
    fake.active.set(false);
    *fake.by_pid.borrow_mut() = Some("/org/freedesktop/login1/session/_99".to_owned());
    let error = validate_session(fake.as_ref(), SESSION, None, ActiveWait::IMMEDIATE)
        .err()
        .expect("rejected");
    assert_eq!(error.reason(), Some("inactive"));
    assert_eq!(fake.count(&Call::TakeControl), 0);
}

/// A display manager starts us before the VT is ours: the session has to be activated explicitly
/// (`Session.Activate`, after `TakeControl`) and it then opens once logind reports `Active`.
#[test]
pub(super) fn inactive_own_session_is_activated_then_taken_over() {
    let fake = Rc::new(FakeBus::new());
    fake.active.set(false);
    let bus: Rc<dyn Bus> = fake.clone();
    let session = LogindSession::open_with_bus_waiting(
        bus,
        Some("5"),
        Some("seat0"),
        ActiveWait::IMMEDIATE,
        ActiveWait::IMMEDIATE,
        None,
    )
    .expect("own inactive session is activated and taken over");
    assert_eq!(fake.count(&Call::Activate), 1, "{:?}", fake.calls());
    assert_eq!(fake.count(&Call::TakeControl), 1);
    assert_eq!(fake.count(&Call::Subscribe), 1);
    // No VT in the environment: no `Seat.SwitchTo`.
    assert!(
        !fake
            .calls()
            .iter()
            .any(|call| matches!(call, Call::SwitchTo(_))),
        "{:?}",
        fake.calls()
    );
    assert!(session.is_active_flag());
    // Activation is requested only once, and only after control was taken.
    let calls = fake.calls();
    let control = calls.iter().position(|c| *c == Call::TakeControl);
    let activate = calls.iter().position(|c| *c == Call::Activate);
    assert!(
        matches!((control, activate), (Some(control), Some(activate)) if control < activate),
        "{calls:?}"
    );
    // A later `Activate` signal still only confirms what the property already said.
    fake.signal(Event::ActivateSession);
    assert!(matches!(
        session.take_events().as_slice(),
        [Event::ActivateSession]
    ));
    assert!(session.is_active_flag());
    assert_eq!(fake.count(&Call::Activate), 1, "{calls:?}");
}

/// With a VT the activation also asks the seat to switch to it.
#[test]
pub(super) fn activation_switches_to_the_session_vt() {
    let fake = Rc::new(FakeBus::new());
    fake.active.set(false);
    let bus: Rc<dyn Bus> = fake.clone();
    let session = LogindSession::open_with_bus_waiting(
        bus,
        Some("5"),
        None,
        ActiveWait::IMMEDIATE,
        ActiveWait::IMMEDIATE,
        Some(2),
    )
    .expect("activated on VT 2");
    assert!(session.is_active_flag());
    let calls = fake.calls();
    assert_eq!(fake.count(&Call::Activate), 1, "{calls:?}");
    assert!(
        calls.contains(&Call::SwitchTo(2)),
        "expected Seat.SwitchTo(2): {calls:?}"
    );
}

/// The production pre-activation check is a single read, so an inactive session is activated at once
/// instead of after a multi-second poll. Validation reads `Active` once and the probe adds one more.
#[test]
pub(super) fn inactive_session_is_activated_without_a_validation_poll() {
    let fake = Rc::new(FakeBus::new());
    fake.active.set(false);
    let bus: Rc<dyn Bus> = fake.clone();
    LogindSession::open_with_bus_waiting(
        bus,
        Some("5"),
        None,
        ActiveWait::PROBE,
        ActiveWait::IMMEDIATE,
        Some(2),
    )
    .expect("activated without a validation poll");
    let calls = fake.calls();
    let first_activate = calls
        .iter()
        .position(|call| *call == Call::Activate)
        .expect("Session.Activate was called");
    let reads_before = calls[..first_activate]
        .iter()
        .filter(|call| **call == Call::Active)
        .count();
    assert!(
        reads_before <= 2,
        "expected at most two reads before Activate: {calls:?}"
    );
}

/// Fail closed: a session logind will not activate must not be taken over, and control goes back.
#[test]
pub(super) fn still_inactive_after_activation_fails_closed() {
    let fake = Rc::new(FakeBus::new());
    fake.active.set(false);
    fake.activates.set(false); // logind refuses to activate this session
    let bus: Rc<dyn Bus> = fake.clone();
    let error = LogindSession::open_with_bus_waiting(
        bus,
        Some("5"),
        Some("seat0"),
        ActiveWait::IMMEDIATE,
        ActiveWait::IMMEDIATE,
        Some(3),
    )
    .err()
    .expect("refused to continue inactive");
    assert_eq!(error.reason(), Some("inactive_after_activate"));
    // One request per activation round, each followed by `Seat.SwitchTo` on the session VT.
    assert_eq!(
        fake.count(&Call::Activate),
        ACTIVATE_ROUNDS,
        "{:?}",
        fake.calls()
    );
    assert_eq!(
        fake.count(&Call::SwitchTo(3)),
        ACTIVATE_ROUNDS,
        "{:?}",
        fake.calls()
    );
    assert_eq!(fake.count(&Call::TakeControl), 1);
    // The guard released control instead of leaving logind holding a session nobody uses.
    assert_eq!(fake.count(&Call::ReleaseControl), 1, "{:?}", fake.calls());
}

/// An already active session is not activated again: no `Activate`, no `SwitchTo`.
#[test]
pub(super) fn active_session_is_not_activated() {
    let (session, fake) = session();
    assert!(session.is_active_flag());
    let calls = fake.calls();
    assert_eq!(fake.count(&Call::Activate), 0, "{calls:?}");
    assert!(
        !calls.iter().any(|call| matches!(call, Call::SwitchTo(_))),
        "{calls:?}"
    );
}

#[test]
pub(super) fn vt_number_parsing() {
    assert_eq!(parse_vt(Some("2")), Some(2));
    assert_eq!(parse_vt(Some(" 7 ")), Some(7));
    assert_eq!(parse_vt(Some("0")), None);
    assert_eq!(parse_vt(Some("-1")), None);
    assert_eq!(parse_vt(Some("tty1")), None);
    assert_eq!(parse_vt(Some("")), None);
    assert_eq!(parse_vt(None), None);
}

#[test]
pub(super) fn activation_during_the_wait_reports_waited_for_active() {
    let fake = Rc::new(FakeBus::new());
    fake.active.set(false);
    // Reads 1..=3 are inactive, the fourth is active.
    fake.active_after.set(Some(3));
    let validated = validate_session(fake.as_ref(), SESSION, Some("seat0"), ActiveWait::IMMEDIATE)
        .expect("validated");
    assert!(validated.active);
    assert_eq!(validated.note, Some("waited_for_active"));
}

/// Validation no longer has a "continue inactive" note: the open activates or fails.
#[test]
pub(super) fn activation_after_the_wait_leaves_the_session_inactive() {
    let fake = Rc::new(FakeBus::new());
    fake.active.set(false);
    let validated =
        validate_session(fake.as_ref(), SESSION, None, ActiveWait::IMMEDIATE).expect("validated");
    assert!(!validated.active);
    assert_eq!(validated.note, None);
}

#[test]
pub(super) fn session_on_another_seat_is_rejected() {
    let fake = Rc::new(FakeBus::new());
    *fake.seat.borrow_mut() = "seat7".to_owned();
    let bus: Rc<dyn Bus> = fake.clone();
    let error = LogindSession::open_with_bus(bus, Some("5"), Some("seat0"))
        .err()
        .expect("rejected");
    assert_eq!(error.reason(), Some("wrong-seat"));
    assert_eq!(fake.count(&Call::TakeControl), 0);
}

#[test]
pub(super) fn pause_is_not_acked_before_the_consumer_acknowledges() {
    let (session, fake) = session();
    fake.signal_pause(1, 2, PauseKind::Pause);
    session.pump();
    // Queued, not acked: the callback never talks to logind.
    assert!(fake.pause_acks().is_empty(), "{:?}", fake.calls());
    let events = session.take_events();
    assert!(
        matches!(
            events.as_slice(),
            [Event::Pause {
                major: 1,
                minor: 2,
                kind: PauseKind::Pause
            }]
        ),
        "{events:?}"
    );
    assert!(fake.pause_acks().is_empty(), "{:?}", fake.calls());
    assert_eq!(session.pending_devices(), vec![(1, 2)]);
}

#[test]
pub(super) fn ack_pause_sends_pause_device_complete_exactly_once() {
    let (session, fake) = session();
    fake.signal_pause(1, 2, PauseKind::Pause);
    assert_eq!(session.take_events().len(), 1);
    session.ack_pause(1, 2).expect("first ack");
    assert_eq!(fake.pause_acks(), vec![(1, 2)]);
    assert!(session.ack_pause(1, 2).is_err());
    assert_eq!(fake.pause_acks(), vec![(1, 2)]);
    assert_eq!(session.pending_devices().len(), 0);
}

#[test]
pub(super) fn force_and_gone_send_no_ack() {
    let (session, fake) = session();
    fake.signal_pause(1, 2, PauseKind::Force);
    fake.signal_pause(3, 4, PauseKind::Gone);
    assert_eq!(session.take_events().len(), 2);
    assert!(fake.pause_acks().is_empty(), "{:?}", fake.calls());
    assert_eq!(session.pending_devices().len(), 0);
    assert!(session.ack_pause(1, 2).is_err());
    assert_eq!(fake.pause_acks().len(), 0);
}

#[test]
pub(super) fn two_paused_devices_get_two_acks() {
    let (session, fake) = session();
    fake.signal_pause(1, 2, PauseKind::Pause);
    fake.signal_pause(3, 4, PauseKind::Pause);
    assert_eq!(session.take_events().len(), 2);
    assert_eq!(session.pending_devices(), vec![(1, 2), (3, 4)]);
    session.ack_pause(3, 4).expect("ack second device");
    session.ack_pause(1, 2).expect("ack first device");
    assert_eq!(fake.pause_acks(), vec![(3, 4), (1, 2)]);
    assert_eq!(session.pending_devices().len(), 0);
}

#[test]
pub(super) fn resume_carries_the_received_fd() {
    let (session, fake) = session();
    let file = File::open("/dev/null").expect("/dev/null");
    let raw = file.as_raw_fd();
    fake.signal(Event::Resume {
        major: 226,
        minor: 0,
        fd: OwnedFd::from(file),
    });
    let events = session.take_events();
    match events.as_slice() {
        [Event::Resume { major, minor, fd }] => {
            assert_eq!((*major, *minor), (226, 0));
            // The fd survived the hand-off: the session never closed it.
            assert_eq!(fd.as_raw_fd(), raw);
            assert!(
                File::from(fd.try_clone().expect("open fd"))
                    .metadata()
                    .is_ok()
            );
        }
        other => panic!("expected one Resume event, got {other:?}"),
    }
    // A resume never needs a pause reply.
    assert_eq!(fake.pause_acks().len(), 0);
}

/// A per-device pause (keyboard, touchpad) is per-device state: it must never clear session
/// activation, and the ack handshake must keep working exactly as before.
#[test]
pub(super) fn device_pause_does_not_clear_session_activation() {
    let (session, fake) = session();
    assert!(session.is_active_flag());
    fake.signal_pause(13, 5, PauseKind::Force); // keyboard
    fake.signal_pause(13, 6, PauseKind::Pause); // touchpad, logind waits for the reply
    assert_eq!(session.take_events().len(), 2);
    assert!(
        session.is_active_flag(),
        "a device pause must not deactivate the session"
    );
    assert_eq!(session.paused_devices(), vec![(13, 5), (13, 6)]);
    session.ack_pause(13, 6).expect("ack the paused touchpad");
    assert_eq!(fake.pause_acks(), vec![(13, 6)]);
    assert_eq!(session.pending_devices().len(), 0);
    assert_eq!(session.paused_devices(), vec![(13, 5), (13, 6)]);
}

#[test]
pub(super) fn resume_drops_paused_device_state_without_reactivating_a_session() {
    let (session, fake) = session();
    // Startup requires an active session now, so the inactive state a VT switch away produces is
    // simulated directly: what this test pins down is that a device resume never sets it.
    session.clear_active_flag();
    assert!(!session.is_active_flag());
    fake.signal_pause(13, 5, PauseKind::Force);
    session.take_events();
    assert_eq!(session.paused_devices(), vec![(13, 5)]);
    assert!(!session.is_active_flag());
    fake.signal(Event::Resume {
        major: 13,
        minor: 5,
        fd: OwnedFd::from(File::open("/dev/null").expect("/dev/null")),
    });
    session.take_events();
    assert_eq!(session.paused_devices().len(), 0);
    assert!(
        !session.is_active_flag(),
        "a device resume is not a session activation"
    );
    fake.signal(Event::ActivateSession);
    session.take_events();
    assert!(session.is_active_flag());
}

/// A `gone` device left the seat, so it never becomes paused bookkeeping and never needs an ack.
#[test]
pub(super) fn gone_devices_are_not_tracked_as_paused() {
    let (session, fake) = session();
    fake.signal_pause(226, 0, PauseKind::Gone);
    session.take_events();
    assert_eq!(session.paused_devices().len(), 0);
    assert!(session.is_active_flag());
    assert!(fake.pause_acks().is_empty(), "{:?}", fake.calls());
}

/// `TakeDevice` reporting `paused` is about that descriptor, not about the session.
#[cfg(feature = "drm")]
#[test]
pub(super) fn paused_take_device_does_not_clear_session_activation() {
    use smithay::backend::session::Session;
    use smithay::reexports::rustix::fs::OFlags;

    let (mut session, fake) = session();
    fake.take_device_paused.set(true);
    let fd = session
        .open(Path::new("/dev/null"), OFlags::RDWR)
        .expect("device opened");
    drop(fd);
    assert!(
        session.is_active(),
        "a paused device is not an inactive session"
    );
    // /dev/null is 1:3, so that is the key logind paused.
    assert_eq!(session.paused_devices(), vec![(1, 3)]);
}

#[test]
pub(super) fn release_control_is_idempotent() {
    let (session, fake) = session();
    session.release_control().expect("release");
    session.release_control().expect("release again");
    assert_eq!(fake.count(&Call::ReleaseControl), 1);
}

#[test]
pub(super) fn dropping_the_session_releases_control() {
    let fake = Rc::new(FakeBus::new());
    let bus: Rc<dyn Bus> = fake.clone();
    {
        let _session = LogindSession::open_with_bus(bus, None, None).expect("session");
        assert_eq!(fake.count(&Call::ReleaseControl), 0);
    }
    assert_eq!(fake.count(&Call::ReleaseControl), 1);
}

#[test]
pub(super) fn pause_kinds_carry_their_ack_requirement() {
    assert!(PauseKind::from_signal("whatever").is_none());
    assert!(PauseKind::from_signal("pause").expect("pause").needs_ack());
    assert!(!PauseKind::from_signal("force").expect("force").needs_ack());
    assert!(!PauseKind::from_signal("gone").expect("gone").needs_ack());
    assert_eq!(PauseKind::Gone.name(), "gone");
}

/// P2/c: a failed `GetSessionByPID` is not "ours" by default. An inactive session whose owner is
/// another uid is rejected with a precise reason, and nothing is taken over.
#[test]
pub(super) fn failed_pid_lookup_does_not_make_a_foreign_session_ours() {
    let fake = Rc::new(FakeBus::new());
    fake.active.set(false);
    *fake.by_pid.borrow_mut() = None;
    fake.uid
        .set(Some(rustix::process::getuid().as_raw().wrapping_add(1)));
    let error = validate_session(fake.as_ref(), SESSION, None, ActiveWait::IMMEDIATE)
        .err()
        .expect("rejected");
    assert_eq!(error.reason(), Some("foreign-session"), "{error}");
    assert_eq!(fake.count(&Call::TakeControl), 0);
}

/// P2/c: with the PID lookup failing, the hint counts as ours only when the uid matches and the
/// class is `user` (checked by validation before this point).
#[test]
pub(super) fn failed_pid_lookup_accepts_a_verified_user_hint() {
    let fake = Rc::new(FakeBus::new());
    fake.active.set(false);
    *fake.by_pid.borrow_mut() = None;
    let validated = validate_session(fake.as_ref(), SESSION, None, ActiveWait::IMMEDIATE)
        .expect("verified hint is ours");
    assert!(!validated.active, "still inactive: the caller activates it");
}

/// P2/c: an unknown owner after a failed PID lookup is a precise `no-session`, not "ours".
#[test]
pub(super) fn failed_pid_lookup_with_unknown_owner_is_no_session() {
    struct NoOwner(FakeBus);
    impl Bus for NoOwner {
        fn get_session(&self, id: &str) -> Result<String, LogindError> {
            self.0.get_session(id)
        }
        fn get_session_by_pid(&self, pid: u32) -> Result<String, LogindError> {
            self.0.get_session_by_pid(pid)
        }
        fn session_seat(&self, p: &str) -> Result<(String, String), LogindError> {
            self.0.session_seat(p)
        }
        fn session_uid(&self, _: &str) -> Result<u32, LogindError> {
            Err(LogindError::plain("no owner property".to_owned()))
        }
        fn session_class(&self, p: &str) -> Result<String, LogindError> {
            self.0.session_class(p)
        }
        fn session_active(&self, p: &str) -> Result<bool, LogindError> {
            self.0.session_active(p)
        }
        fn take_control(&self, p: &str) -> Result<(), LogindError> {
            self.0.take_control(p)
        }
        fn release_control(&self, p: &str) -> Result<(), LogindError> {
            self.0.release_control(p)
        }
        fn activate_session(&self, p: &str) -> Result<(), LogindError> {
            self.0.activate_session(p)
        }
        fn pause_device_complete(&self, p: &str, a: u32, b: u32) -> Result<(), LogindError> {
            self.0.pause_device_complete(p, a, b)
        }
        fn take_device(&self, p: &str, a: u32, b: u32) -> Result<(OwnedFd, bool), LogindError> {
            self.0.take_device(p, a, b)
        }
        fn release_device(&self, p: &str, a: u32, b: u32) -> Result<(), LogindError> {
            self.0.release_device(p, a, b)
        }
        fn switch_to(&self, p: &str, vt: u32) -> Result<(), LogindError> {
            self.0.switch_to(p, vt)
        }
        fn subscribe(&self, p: &str, queue: EventQueue) -> Result<(), LogindError> {
            self.0.subscribe(p, queue)
        }
        fn subscribe_sleep(&self, queue: SleepQueue) -> Result<(), LogindError> {
            self.0.subscribe_sleep(queue)
        }
        fn pump(&self) -> Result<(), LogindError> {
            self.0.pump()
        }
    }
    let fake = FakeBus::new();
    fake.active.set(false);
    *fake.by_pid.borrow_mut() = None;
    let error = validate_session(&NoOwner(fake), SESSION, None, ActiveWait::IMMEDIATE)
        .err()
        .expect("rejected");
    assert_eq!(error.reason(), Some("no-session"), "{error}");
}

/// P3: a D-Bus `AccessDenied` or `System.Error.EBUSY` carries its errno to the classifier, through
/// `AsErrno` and the `source()` chain; permanent names carry none.
#[cfg(feature = "drm")]
#[test]
pub(super) fn dbus_names_carry_errno_to_the_classifier() {
    use crate::drm::acquire::{Failure, classify};
    use smithay::backend::session::AsErrno;
    let denied = LogindError::from(dbus::Error::new_custom(
        "org.freedesktop.DBus.Error.AccessDenied",
        "Not authorized",
    ));
    assert_eq!(denied.as_errno(), Some(13));
    assert_eq!(classify(&denied), Failure::Transient);
    let busy = LogindError::from(dbus::Error::new_custom("System.Error.EBUSY", "busy"));
    assert_eq!(busy.as_errno(), Some(16));
    assert_eq!(classify(&busy), Failure::Transient);
    let perm = LogindError::from(dbus::Error::new_custom("System.Error.EPERM", "denied"));
    assert_eq!(perm.as_errno(), None);
    assert_eq!(classify(&perm), Failure::Permanent);
}

/// `dev_t` for a device number pair, in the Linux encoding for small numbers (`226:0` is card0).
fn rdev(major: u64, minor: u64) -> u64 {
    (major << 8) | minor
}

/// A bus failure is typed, kept, and ends pumping: the descriptor is withdrawn so the caller stops
/// waiting on it, and the bus is not pumped again (no spin on a dead connection).
#[test]
pub(super) fn bus_failure_is_recorded_once_and_stops_pumping() {
    let (session, fake) = session();
    fake.watch_fd_value.set(Some(7));
    session.pump();
    assert_eq!(fake.pump_calls.get(), 1);
    assert_eq!(session.bus_fd(), Some(7));
    assert!(session.bus_error().is_none());

    *fake.pump_fault.borrow_mut() = Some("connection closed".to_owned());
    session.pump();
    assert_eq!(session.bus_error().as_deref(), Some("connection closed"));
    assert_eq!(session.bus_fd(), None, "a failed bus offers no descriptor");
    assert!(!session.bus_wants_write());

    session.pump();
    session.pump();
    assert_eq!(fake.pump_calls.get(), 2, "a failed bus is not pumped again");
}

/// Events logind delivered before the failure are still handed out, in order.
#[test]
pub(super) fn events_queued_before_a_bus_failure_are_still_delivered() {
    let (session, fake) = session();
    fake.signal_pause(226, 0, PauseKind::Pause);
    *fake.pump_fault.borrow_mut() = Some("lost".to_owned());
    session.pump();
    let events = session.take_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(matches!(
        events[0],
        Event::Pause {
            major: 226,
            minor: 0,
            kind: PauseKind::Pause
        }
    ));
    assert_eq!(session.pending_devices(), vec![(226, 0)]);
}

/// `PrepareForSleep` arrives as its own queue, in order, and leaves device pauses and the active
/// flag untouched; the pause handshake still acks exactly once afterwards.
#[test]
pub(super) fn prepare_for_sleep_is_queued_apart_from_device_events() {
    let (session, fake) = session();
    assert_eq!(fake.count(&Call::SubscribeSleep), 1);
    fake.signal_sleep(true);
    fake.signal_sleep(false);
    assert_eq!(
        session.take_sleep_events(),
        vec![SleepEvent::Prepare, SleepEvent::Resumed]
    );
    assert_eq!(session.take_sleep_events(), [] as [SleepEvent; 0]);
    assert_eq!(session.take_events().len(), 0);
    assert!(session.is_active_flag());
    assert_eq!(fake.pause_acks(), [] as [(u32, u32); 0]);

    fake.signal_pause(1, 2, PauseKind::Pause);
    session.take_events();
    session.ack_pause(1, 2).expect("ack");
    assert_eq!(fake.pause_acks(), vec![(1, 2)]);
}

/// The sleep delay inhibitor is taken as soon as the session opens, so logind waits for a suspend.
#[test]
pub(super) fn sleep_inhibitor_is_held_from_open() {
    let (session, fake) = session();
    assert_eq!(fake.count(&Call::Inhibit), 1);
    assert!(session.holds_sleep_inhibitor());
}

/// Release gives the inhibitor up for suspend (once); resume re-takes it, and a re-take while one is
/// held does not ask logind again.
#[test]
pub(super) fn sleep_inhibitor_is_released_for_suspend_and_retaken_on_resume() {
    let (session, fake) = session();
    fake.signal_sleep(true);
    assert_eq!(session.take_sleep_events(), vec![SleepEvent::Prepare]);
    assert!(session.release_sleep_inhibitor());
    assert!(!session.holds_sleep_inhibitor());
    assert!(
        !session.release_sleep_inhibitor(),
        "a second release has nothing to give up"
    );

    fake.signal_sleep(false);
    assert_eq!(session.take_sleep_events(), vec![SleepEvent::Resumed]);
    session.retake_sleep_inhibitor();
    assert!(session.holds_sleep_inhibitor());
    assert_eq!(fake.count(&Call::Inhibit), 2);
    session.retake_sleep_inhibitor();
    assert_eq!(
        fake.count(&Call::Inhibit),
        2,
        "a re-take while held is a no-op"
    );
}

/// A refused `Inhibit` never blocks the session: it still opens without an inhibitor, and the next
/// resume tries again.
#[test]
pub(super) fn refused_sleep_inhibitor_fails_open() {
    let fake = Rc::new(FakeBus::new());
    fake.inhibit_fails.set(true);
    let bus: Rc<dyn Bus> = fake.clone();
    let session =
        LogindSession::open_with_bus(bus, Some("5"), Some("seat0")).expect("session still opens");
    assert_eq!(fake.count(&Call::Inhibit), 1);
    assert!(!session.holds_sleep_inhibitor());
    assert!(session.is_active_flag());

    fake.inhibit_fails.set(false);
    session.retake_sleep_inhibitor();
    assert!(session.holds_sleep_inhibitor());
    assert_eq!(fake.count(&Call::Inhibit), 2);
}

/// A discarded or failed card is handed back to logind by its `dev_t`.
#[test]
pub(super) fn released_device_is_handed_back_to_logind_by_dev_t() {
    let (session, fake) = session();
    session.release_device(rdev(226, 0)).expect("release card0");
    assert_eq!(fake.count(&Call::ReleaseDevice(226, 0)), 1);
    assert_eq!(fake.count(&Call::ReleaseControl), 0);
}

/// A refused `ReleaseDevice` is an error the caller can log; the session keeps its control.
#[test]
pub(super) fn refused_release_is_reported_and_keeps_the_session() {
    let (session, fake) = session();
    fake.release_fails.set(true);
    let error = session.release_device(rdev(226, 128)).expect_err("refused");
    assert!(error.to_string().contains("refused"), "{error}");
    assert_eq!(fake.count(&Call::ReleaseDevice(226, 128)), 1);
    assert!(session.is_active_flag());
}

/// Real-IPC regression for the 0.2.0 abort (exit 134): `SystemBus` must hand out a usable bus
/// descriptor. Before the fix `watch_fd` unwrapped watch state that was never enabled and aborted the
/// compositor right after output init. This talks to an isolated `dbus-daemon`, not a mock.
#[cfg(feature = "drm")]
mod real_bus {
    use super::super::system::SystemBus;
    use dbus::channel::Channel;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};

    struct Daemon(Child);
    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn daemon() -> Option<(Daemon, String)> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut address = String::new();
        BufReader::new(child.stdout.take()?)
            .read_line(&mut address)
            .ok()?;
        Some((Daemon(child), address.trim().to_owned()))
    }

    #[test]
    fn system_bus_exposes_a_watch_descriptor_on_a_real_daemon() {
        let Some((_daemon, address)) = daemon() else {
            flamewm_api::diag_eprintln!("dbus-daemon unavailable: real-bus regression skipped");
            return;
        };
        let mut channel = Channel::open_private(&address).expect("open private bus");
        channel.register().expect("register on bus");
        let bus = SystemBus::from_channel(channel).expect("watchable bus");
        let fd = super::super::Bus::watch_fd(&bus).expect("watch descriptor");
        assert!(fd >= 0, "descriptor must be a real fd, got {fd}");
    }

    fn private_channel(address: &str) -> Channel {
        let mut channel = Channel::open_private(address).expect("open private bus");
        channel.register().expect("register on bus");
        channel
    }

    /// A second connection that owns the logind name on the private daemon. Its signals match the
    /// same sender rule the system bus uses, so the real `subscribe` path is exercised end to end.
    fn logind_stand_in(address: &str) -> dbus::blocking::Connection {
        let conn = dbus::blocking::Connection::from(private_channel(address));
        conn.request_name(super::super::system::LOGIN, false, false, true)
            .expect("own the logind name on the private daemon");
        conn
    }

    /// `PrepareForSleep` from a real connection reaches the sleep queue, in order.
    #[test]
    fn prepare_for_sleep_reaches_the_queue_on_a_real_daemon() {
        use super::super::system::{MANAGER_IF, MANAGER_PATH};
        use dbus::Message;
        use std::time::Duration;

        let Some((_daemon, address)) = daemon() else {
            flamewm_api::diag_eprintln!("dbus-daemon unavailable: real-bus regression skipped");
            return;
        };
        let bus = SystemBus::from_channel(private_channel(&address)).expect("watchable bus");
        let queue: super::super::SleepQueue = super::super::Queue::new();
        super::super::Bus::subscribe_sleep(&bus, queue.clone()).expect("subscribe");
        let stand_in = logind_stand_in(&address);
        for starting in [true, false] {
            let message = Message::new_signal(MANAGER_PATH, MANAGER_IF, "PrepareForSleep")
                .expect("signal")
                .append1(starting);
            stand_in.channel().send(message).expect("send signal");
            stand_in.channel().flush();
        }
        let mut seen = Vec::new();
        for _ in 0..16 {
            bus.conn
                .process(Duration::from_secs(2))
                .expect("dispatch on the live daemon");
            seen.extend(queue.drain());
            if seen.len() == 2 {
                break;
            }
        }
        assert_eq!(
            seen,
            vec![
                super::super::SleepEvent::Prepare,
                super::super::SleepEvent::Resumed
            ]
        );
    }

    /// A daemon that dies is a typed failure of the next pump, not a silent break and not a spin.
    #[test]
    fn dead_daemon_is_a_typed_bus_failure() {
        let Some((daemon, address)) = daemon() else {
            flamewm_api::diag_eprintln!("dbus-daemon unavailable: real-bus regression skipped");
            return;
        };
        let bus = SystemBus::from_channel(private_channel(&address)).expect("watchable bus");
        super::super::Bus::pump(&bus).expect("a healthy bus pumps");
        drop(daemon);
        let error = super::super::Bus::pump(&bus).expect_err("a dead daemon fails the pump");
        assert_ne!(error.to_string(), "");
    }

    /// `release_control` only queues `ReleaseControl`, and the compositor exits right after it, which
    /// drops anything still queued in libdbus. The flush must put the message on the wire before the
    /// call returns; a stand-in logind on the private daemon has to read it back.
    #[test]
    fn release_control_is_on_the_wire_before_the_call_returns() {
        use std::time::{Duration, Instant};

        let Some((_daemon, address)) = daemon() else {
            flamewm_api::diag_eprintln!("dbus-daemon unavailable: real-bus regression skipped");
            return;
        };
        let session = "/org/freedesktop/login1/session/_3";
        let bus = SystemBus::from_channel(private_channel(&address)).expect("watchable bus");
        let stand_in = logind_stand_in(&address);
        super::super::Bus::release_control(&bus, session).expect("queue ReleaseControl");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = false;
        while !seen && Instant::now() < deadline {
            if let Some(message) = stand_in
                .channel()
                .blocking_pop_message(Duration::from_millis(200))
                .expect("stand-in reads the bus")
            {
                seen = message.member().map(|member| member.to_string()).as_deref()
                    == Some("ReleaseControl");
            }
        }
        assert!(seen, "ReleaseControl never reached logind");
    }
}
