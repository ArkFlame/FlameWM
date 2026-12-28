use super::tests::{Call, session};
use super::*;

#[test]
fn backoff_doubles_from_one_second_and_caps() {
    let mut backoff = Backoff::default();
    assert_eq!(backoff.delay(), Duration::ZERO);
    let mut waits = Vec::new();
    for _ in 0..8 {
        backoff.failed();
        waits.push(backoff.delay());
    }
    assert_eq!(
        waits,
        vec![
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
            Duration::from_secs(16),
            RECONNECT_MAX,
            RECONNECT_MAX,
            RECONNECT_MAX,
        ]
    );
}

#[test]
fn backoff_budget_is_bounded() {
    let mut backoff = Backoff::default();
    for _ in 0..RECONNECT_ATTEMPTS - 1 {
        backoff.failed();
    }
    assert!(!backoff.exhausted());
    backoff.failed();
    assert!(backoff.exhausted());
}

#[test]
fn reconnect_generation_bump_is_monotonic_and_saturating() {
    assert_eq!(bump_generation(0), 1);
    assert_eq!(bump_generation(41), 42);
    assert_eq!(bump_generation(u64::MAX), u64::MAX);
}

#[test]
fn reconnect_waits_between_attempts() {
    let now = Instant::now();
    let mut state = Reconnect::new(now, LogindError::plain("bus down".to_owned()));
    assert!(state.due(now), "the first attempt is immediate");
    state.failed(now, LogindError::plain("still down".to_owned()));
    assert!(!state.due(now));
    assert_eq!(state.wait(now), Duration::from_secs(1));
    assert!(state.due(now + Duration::from_secs(1)));
}

/// The state machine rebuilds subscriptions, control, activation and the inhibitor on a fresh
/// bus, and swaps it in only after every step succeeded.
#[test]
fn reconnect_reestablishes_the_session_on_a_fresh_bus() {
    let (session, old) = session();
    let fresh = Rc::new(super::tests::FakeBus::new());
    fresh.active.set(false);
    let fresh_bus: Rc<dyn Bus> = fresh.clone();
    session.inner.borrow_mut().reconnect_bus = Some(Rc::new(move || Ok(fresh_bus.clone())));

    *old.pump_fault.borrow_mut() = Some("connection closed".to_owned());
    session.pump();
    assert!(session.reconnecting());
    assert!(
        session.bus_error().is_none(),
        "a retry is not a terminal failure"
    );
    assert!(
        session.bus_fd().is_none(),
        "the dead descriptor is withdrawn"
    );

    assert_eq!(session.reconnect_generation(), 0);
    assert!(session.reconnect(), "the first attempt is immediate");
    assert!(!session.reconnecting());
    assert_eq!(
        session.reconnect_generation(),
        1,
        "a swapped-in bus bumps the generation"
    );
    assert_eq!(fresh.count(&Call::Subscribe), 1);
    assert_eq!(fresh.count(&Call::SubscribeSleep), 1);
    assert_eq!(fresh.count(&Call::TakeControl), 1);
    assert_eq!(fresh.count(&Call::Inhibit), 1);
    assert!(!session.is_active_flag(), "Active is re-read from logind");
}

/// A refused reconnect keeps the session in the retry state, and device acquisition stays
/// closed until it succeeds.
#[test]
fn device_acquisition_is_refused_while_reconnecting() {
    let (session, old) = session();
    let refused: BusFactory = Rc::new(|| Err(LogindError::plain("logind down".to_owned())));
    session.inner.borrow_mut().reconnect_bus = Some(refused);
    *old.pump_fault.borrow_mut() = Some("lost".to_owned());
    session.pump();
    assert!(session.ensure_bus().is_err());
    assert!(!session.reconnect(), "the daemon is still down");
    assert!(session.reconnecting());
    assert!(session.ensure_bus().is_err());
}

/// Without a factory the old behavior is kept: the first failure is terminal.
#[test]
fn failure_without_a_factory_stays_terminal() {
    let (session, old) = session();
    *old.pump_fault.borrow_mut() = Some("connection closed".to_owned());
    session.pump();
    assert!(!session.reconnecting());
    assert_eq!(session.bus_error().as_deref(), Some("connection closed"));
}

/// A resume that is drained while the bus is reconnecting must not lose the sleep inhibitor: the
/// re-take is recorded and the reconnect takes the inhibitor on the fresh bus.
#[test]
fn resume_during_reconnect_retakes_the_sleep_inhibitor_on_the_fresh_bus() {
    let (session, old) = session();
    let fresh = Rc::new(super::tests::FakeBus::new());
    let fresh_bus: Rc<dyn Bus> = fresh.clone();
    session.inner.borrow_mut().reconnect_bus = Some(Rc::new(move || Ok(fresh_bus.clone())));

    assert!(session.release_sleep_inhibitor(), "released for suspend");
    *old.pump_fault.borrow_mut() = Some("connection closed".to_owned());
    session.pump();
    assert!(session.reconnecting());

    session.retake_sleep_inhibitor();
    assert!(!session.holds_sleep_inhibitor(), "no bus to ask yet");
    assert!(session.reconnect(), "the first attempt is immediate");
    assert!(session.holds_sleep_inhibitor());
    assert_eq!(fresh.count(&Call::Inhibit), 1);
}
