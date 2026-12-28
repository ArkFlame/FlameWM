use super::tests::FakeBus;
use super::*;

/// A [`FakeBus`] that captures the `Session.Lock` queue, or refuses the match when asked to.
struct LockBus {
    fake: FakeBus,
    locks: RefCell<Option<SessionLockQueue>>,
    refuse_lock_match: bool,
}

impl Bus for LockBus {
    fn get_session(&self, id: &str) -> Result<String, LogindError> {
        self.fake.get_session(id)
    }
    fn get_session_by_pid(&self, pid: u32) -> Result<String, LogindError> {
        self.fake.get_session_by_pid(pid)
    }
    fn session_seat(&self, session_path: &str) -> Result<(String, String), LogindError> {
        self.fake.session_seat(session_path)
    }
    fn session_class(&self, session_path: &str) -> Result<String, LogindError> {
        self.fake.session_class(session_path)
    }
    fn session_uid(&self, session_path: &str) -> Result<u32, LogindError> {
        self.fake.session_uid(session_path)
    }
    fn session_active(&self, session_path: &str) -> Result<bool, LogindError> {
        self.fake.session_active(session_path)
    }
    fn take_control(&self, session_path: &str) -> Result<(), LogindError> {
        self.fake.take_control(session_path)
    }
    fn release_control(&self, session_path: &str) -> Result<(), LogindError> {
        self.fake.release_control(session_path)
    }
    fn activate_session(&self, session_path: &str) -> Result<(), LogindError> {
        self.fake.activate_session(session_path)
    }
    fn pause_device_complete(
        &self,
        session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(), LogindError> {
        self.fake.pause_device_complete(session_path, major, minor)
    }
    fn take_device(
        &self,
        session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(OwnedFd, bool), LogindError> {
        self.fake.take_device(session_path, major, minor)
    }
    fn release_device(
        &self,
        session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(), LogindError> {
        self.fake.release_device(session_path, major, minor)
    }
    fn switch_to(&self, seat_path: &str, vt: u32) -> Result<(), LogindError> {
        self.fake.switch_to(seat_path, vt)
    }
    fn subscribe(&self, session_path: &str, queue: EventQueue) -> Result<(), LogindError> {
        self.fake.subscribe(session_path, queue)
    }
    fn subscribe_sleep(&self, queue: SleepQueue) -> Result<(), LogindError> {
        self.fake.subscribe_sleep(queue)
    }
    fn subscribe_session_lock(
        &self,
        _session_path: &str,
        queue: SessionLockQueue,
    ) -> Result<(), LogindError> {
        if self.refuse_lock_match {
            return Err(LogindError::plain("Match refused".to_owned()));
        }
        *self.locks.borrow_mut() = Some(queue);
        Ok(())
    }
    fn inhibit_sleep(&self, who: &str, reason: &str) -> Result<OwnedFd, LogindError> {
        self.fake.inhibit_sleep(who, reason)
    }
    fn pump(&self) -> Result<(), LogindError> {
        self.fake.pump()
    }
    fn watch_fd(&self) -> Option<RawFd> {
        self.fake.watch_fd()
    }
}

fn open(refuse_lock_match: bool) -> (LogindSession, Rc<LockBus>) {
    let bus = Rc::new(LockBus {
        fake: FakeBus::new(),
        locks: RefCell::new(None),
        refuse_lock_match,
    });
    let dyn_bus: Rc<dyn Bus> = bus.clone();
    let session =
        LogindSession::open_with_bus(dyn_bus, Some("5"), Some("seat0")).expect("user session");
    (session, bus)
}

#[test]
fn lock_requests_drain_in_order_and_only_once() {
    let (session, bus) = open(false);
    assert_eq!(session.take_session_lock_events().len(), 0);
    let queue = bus.locks.borrow().clone().expect("lock match subscribed");
    queue.push(SessionLockEvent::Lock);
    queue.push(SessionLockEvent::Unlock);
    queue.push(SessionLockEvent::Lock);
    assert_eq!(
        session.take_session_lock_events(),
        vec![
            SessionLockEvent::Lock,
            SessionLockEvent::Unlock,
            SessionLockEvent::Lock
        ]
    );
    assert_eq!(session.take_session_lock_events().len(), 0);
}

#[test]
fn a_refused_lock_match_fails_open_with_no_requests() {
    let (session, bus) = open(true);
    assert!(bus.locks.borrow().is_none());
    assert_eq!(session.take_session_lock_events().len(), 0);
}
