//! Idle-to-lock trigger.
//!
//! Preferred path (SYNC extension present, `IDLETIME` counter found): two `XSync`
//! alarms on the `IDLETIME` counter. The positive-transition alarm fires when
//! idle time reaches the threshold (lock), the negative-transition alarm fires
//! on the next input (clear the latch). Alarms are destroyed and re-created on
//! every change so a counter that is already past the threshold is re-checked
//! by an explicit query instead of relying on `ChangeAlarm` re-activation
//! semantics, which were not verified.
//!
//! Fallback path (no SYNC, no counter, or any setup request error): the original
//! MIT-SCREEN-SAVER poll on a one-shot reactor timer, armed for the time left
//! until the threshold and bounded by `MAX_IDLE_RECHECK`.
//!
//! Both paths keep a timer alive only while `lockTimeoutMinutes` is non-zero.
//! Alarm mode uses a slow 300 s watchdog instead of the 30 s recheck. That
//! recheck was what covered suspend/resume when the monotonic clock skipped the
//! transition, so the watchdog re-queries the counter and re-runs `idle_decision`
//! to lock within 5 minutes of a resume that the alarms miss.

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::rc::Rc;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU8, Ordering};
use std::time::Duration;

use calloop::RegistrationToken;
use flamewm_reactor::Reactor;
use x11rb::connection::Connection as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::sync::{ConnectionExt as _, CreateAlarmAux, Int64, TESTTYPE, VALUETYPE};
use x11rb::protocol::xproto::{ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

/// Lower bound on the delay to the next idle check.
const MIN_IDLE_RECHECK: Duration = Duration::from_secs(1);
/// Upper bound on the delay to the next idle check; also used while a lock
/// request is latched, so input resets and resume are observed within this.
const MAX_IDLE_RECHECK: Duration = Duration::from_secs(30);
/// Slow safety recheck while the `XSync` alarms are armed. It re-queries the
/// counter and re-runs the idle policy, covering resume if the alarms missed it.
const ALARM_WATCHDOG_RECHECK: Duration = Duration::from_secs(300);

const EDGE_NONE: u8 = 0;
const EDGE_POSITIVE: u8 = 1;
const EDGE_NEGATIVE: u8 = 2;

/// Alarm ids currently armed (0 when none). Set by `publish_pair`.
static POSITIVE_ALARM: AtomicU32 = AtomicU32::new(0);
static NEGATIVE_ALARM: AtomicU32 = AtomicU32::new(0);
/// Last alarm edge seen in the event stream, consumed by the next `turn`.
static LAST_EDGE: AtomicU8 = AtomicU8::new(EDGE_NONE);

static LIVE_LOCK_TIMEOUT_MINUTES: AtomicU16 = AtomicU16::new(0);

/// Publishes the live `lockTimeoutMinutes` value (0 means manual lock only).
pub(crate) fn set_live_lock_timeout(minutes: u16) {
    LIVE_LOCK_TIMEOUT_MINUTES.store(minutes, Ordering::Relaxed);
}

fn live_lock_timeout() -> u16 {
    LIVE_LOCK_TIMEOUT_MINUTES.load(Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdleDecision {
    Nothing,
    RequestLock,
    Rearm,
}

/// Pure idle policy. `lock_requested` latches one lock per idle episode; it
/// is cleared (`Rearm`) only once input drops idle time below the threshold.
pub(crate) fn idle_decision(
    timeout_minutes: u16,
    idle_ms: u64,
    lock_requested: bool,
) -> IdleDecision {
    let threshold_ms = u64::from(timeout_minutes) * 60_000;
    if timeout_minutes == 0 || idle_ms < threshold_ms {
        if lock_requested {
            IdleDecision::Rearm
        } else {
            IdleDecision::Nothing
        }
    } else if lock_requested {
        IdleDecision::Nothing
    } else {
        IdleDecision::RequestLock
    }
}

/// Pure deadline policy: delay until the next idle check. Armed for the time
/// remaining until the threshold, clamped to `[MIN_IDLE_RECHECK, MAX_IDLE_RECHECK]`.
/// A latched request or a disabled timeout uses the max re-check.
pub(crate) fn next_check_delay(
    timeout_minutes: u16,
    idle_ms: u64,
    lock_requested: bool,
) -> Duration {
    if timeout_minutes == 0 || lock_requested {
        return MAX_IDLE_RECHECK;
    }
    let threshold_ms = u64::from(timeout_minutes) * 60_000;
    Duration::from_millis(threshold_ms.saturating_sub(idle_ms))
        .clamp(MIN_IDLE_RECHECK, MAX_IDLE_RECHECK)
}

fn query_idle_ms(conn: &RustConnection, root: Window) -> Result<u64, Box<dyn std::error::Error>> {
    let reply = conn.screensaver_query_info(root)?.reply()?;
    Ok(u64::from(reply.ms_since_user_input))
}

/// Edge reported by an `XSync` alarm. Positive: idle reached the threshold.
/// Negative: input dropped idle time below it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AlarmEdge {
    Positive,
    Negative,
}

/// Pure alarm policy. A positive edge requests a lock once per idle episode; a
/// negative edge (activity) clears the latch.
pub(crate) fn alarm_action(lock_requested: bool, edge: AlarmEdge) -> IdleDecision {
    match edge {
        AlarmEdge::Negative => IdleDecision::Rearm,
        AlarmEdge::Positive if lock_requested => IdleDecision::Nothing,
        AlarmEdge::Positive => IdleDecision::RequestLock,
    }
}

/// Pure check run on the counter value read right after arming. Alarms do not
/// fire for a counter that is already past the threshold at creation, so this
/// is the decision for the state that already exists.
pub(crate) fn initial_check(
    timeout_minutes: u16,
    idle_ms: u64,
    lock_requested: bool,
) -> IdleDecision {
    idle_decision(timeout_minutes, idle_ms, lock_requested)
}

/// Builds the `XSync` `Int64` threshold for `timeout_minutes` in milliseconds.
/// Zero yields zero; the caller destroys the alarms instead of arming them.
pub(crate) fn threshold_int64(timeout_minutes: u16) -> Int64 {
    let ms = u64::from(timeout_minutes) * 60_000;
    Int64 {
        hi: i32::try_from(ms >> 32).unwrap_or(i32::MAX),
        lo: u32::try_from(ms & u64::from(u32::MAX)).unwrap_or(u32::MAX),
    }
}

/// Converts an `XSync` `Int64` counter value to milliseconds, clamping negatives to 0.
pub(crate) fn int64_ms(hi: i32, lo: u32) -> u64 {
    let value = (i64::from(hi) << 32) | i64::from(lo);
    u64::try_from(value).unwrap_or(0)
}

/// Records an alarm event from the event stream. Ids that are not the currently
/// armed pair (stale, destroyed, or foreign) are ignored.
pub(crate) fn note_alarm_notify(alarm: u32) {
    if alarm == 0 {
        return;
    }
    let code = if alarm == POSITIVE_ALARM.load(Ordering::Relaxed) {
        EDGE_POSITIVE
    } else if alarm == NEGATIVE_ALARM.load(Ordering::Relaxed) {
        EDGE_NEGATIVE
    } else {
        return;
    };
    LAST_EDGE.store(code, Ordering::Relaxed);
}

fn take_edge() -> Option<AlarmEdge> {
    match LAST_EDGE.swap(EDGE_NONE, Ordering::Relaxed) {
        EDGE_POSITIVE => Some(AlarmEdge::Positive),
        EDGE_NEGATIVE => Some(AlarmEdge::Negative),
        _ => None,
    }
}

fn publish_pair(pair: Option<AlarmPair>) {
    let (positive, negative) = pair.map_or((0, 0), |p| (p.positive, p.negative));
    POSITIVE_ALARM.store(positive, Ordering::Relaxed);
    NEGATIVE_ALARM.store(negative, Ordering::Relaxed);
}

/// Returns the SYNC `IDLETIME` counter id, or `None` when the extension or the
/// counter is missing. Any request error is returned to the caller.
fn probe_idle_counter(conn: &RustConnection) -> Result<Option<u32>, Box<dyn Error>> {
    if !conn.query_extension(b"SYNC")?.reply()?.present {
        return Ok(None);
    }
    conn.sync_initialize(3, 1)?.reply()?;
    let counters = conn.sync_list_system_counters()?.reply()?;
    Ok(counters
        .counters
        .iter()
        .find(|counter| counter.name == b"IDLETIME")
        .map(|counter| counter.counter))
}

fn query_counter_ms(conn: &RustConnection, counter: u32) -> Result<u64, Box<dyn Error>> {
    let value = conn.sync_query_counter(counter)?.reply()?.counter_value;
    Ok(int64_ms(value.hi, value.lo))
}

fn alarm_aux(counter: u32, timeout_minutes: u16, test: TESTTYPE) -> CreateAlarmAux {
    CreateAlarmAux::new()
        .counter(counter)
        .value_type(VALUETYPE::ABSOLUTE)
        .value(threshold_int64(timeout_minutes))
        .test_type(test)
        .events(1_u32)
}

fn create_alarm(
    conn: &RustConnection,
    id: u32,
    counter: u32,
    timeout_minutes: u16,
    test: TESTTYPE,
) -> Result<(), Box<dyn Error>> {
    conn.sync_create_alarm(id, &alarm_aux(counter, timeout_minutes, test))?
        .check()?;
    Ok(())
}

/// Best-effort destroy. A stale or never-created id returns `BadAlarm`, which is ignored.
fn destroy_pair(conn: &RustConnection, pair: AlarmPair) {
    for id in [pair.positive, pair.negative] {
        if let Ok(cookie) = conn.sync_destroy_alarm(id) {
            let _ = cookie.check();
        }
    }
}

/// Creates the positive and negative transition alarms. On any error both ids
/// are destroyed, so a partial pair is never left armed.
fn arm_pair(
    conn: &RustConnection,
    counter: u32,
    timeout_minutes: u16,
) -> Result<AlarmPair, Box<dyn Error>> {
    let pair = AlarmPair {
        timeout: timeout_minutes,
        positive: conn.generate_id()?,
        negative: conn.generate_id()?,
    };
    let created = create_alarm(
        conn,
        pair.positive,
        counter,
        timeout_minutes,
        TESTTYPE::POSITIVE_TRANSITION,
    )
    .and_then(|()| {
        create_alarm(
            conn,
            pair.negative,
            counter,
            timeout_minutes,
            TESTTYPE::NEGATIVE_TRANSITION,
        )
    });
    match created {
        Ok(()) => Ok(pair),
        Err(error) => {
            destroy_pair(conn, pair);
            Err(error)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AlarmPair {
    timeout: u16,
    positive: u32,
    negative: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    /// The SYNC probe has not run yet.
    Unprobed,
    /// SYNC and `IDLETIME` are available. `pair` is `None` until the first arm.
    Alarms { counter: u32, pair: Option<AlarmPair> },
    /// MIT-SCREEN-SAVER polling fallback (the original path).
    Polling,
}

fn probe_backend(conn: &RustConnection) -> Backend {
    match probe_idle_counter(conn) {
        Ok(Some(counter)) => Backend::Alarms {
            counter,
            pair: None,
        },
        Ok(None) => Backend::Polling,
        Err(error) => {
            eprintln!("flamewm: idle alarms probe failed, using polling: {error}");
            Backend::Polling
        }
    }
}

pub(crate) struct IdleLock {
    timer: Option<RegistrationToken>,
    due: Rc<Cell<bool>>,
    lock_requested: bool,
    disabled: bool,
    backend: Backend,
}

impl IdleLock {
    pub(crate) fn new() -> Self {
        Self {
            timer: None,
            due: Rc::new(Cell::new(false)),
            lock_requested: false,
            disabled: false,
            backend: Backend::Unprobed,
        }
    }

    /// Called once per reactor turn, after event dispatch. Keeps a timer armed
    /// only while the timeout is set: a 300 s watchdog in alarm mode, or the
    /// polling deadline in fallback mode.
    pub(crate) fn turn(
        &mut self,
        reactor: &Rc<RefCell<Reactor>>,
        conn: &RustConnection,
        root: Window,
    ) {
        let timeout = live_lock_timeout();
        if timeout == 0 {
            self.stop_timer(reactor);
            self.due.set(false);
            self.lock_requested = false;
            self.drop_alarms(conn);
            return;
        }
        if self.disabled {
            self.stop_timer(reactor);
            return;
        }
        if matches!(self.backend, Backend::Unprobed) {
            self.backend = probe_backend(conn);
        }
        if let Backend::Alarms { counter, pair } = self.backend
            && self.alarm_turn(reactor, conn, timeout, counter, pair)
        {
            return;
        }
        self.poll_turn(reactor, conn, root, timeout);
    }

    /// Alarm-mode turn. Re-arms when the timeout changed, an alarm edge arrived,
    /// or the watchdog fired. Returns `false` after falling back to polling.
    fn alarm_turn(
        &mut self,
        reactor: &Rc<RefCell<Reactor>>,
        conn: &RustConnection,
        timeout: u16,
        counter: u32,
        pair: Option<AlarmPair>,
    ) -> bool {
        let watchdog_fired = self.due.replace(false);
        if watchdog_fired {
            // The one-shot has fired and its source is gone; forget the token.
            self.timer = None;
        }
        let edge = take_edge();
        let stale = pair.map(|p| p.timeout) != Some(timeout);
        if !(watchdog_fired || stale || edge.is_some()) {
            if self.timer.is_none() {
                self.start_timer(reactor, ALARM_WATCHDOG_RECHECK);
            }
            return true;
        }
        if let Some(edge) = edge {
            let decision = alarm_action(self.lock_requested, edge);
            self.apply(decision);
        }
        self.drop_alarms(conn);
        let new_pair = match arm_pair(conn, counter, timeout) {
            Ok(new_pair) => new_pair,
            Err(error) => {
                self.fall_back(reactor, conn, &*error);
                return false;
            }
        };
        // Read the counter after the alarms exist: a crossing in between fires the
        // alarm, and the duplicate decision is absorbed by the latch.
        let idle_ms = match query_counter_ms(conn, counter) {
            Ok(idle_ms) => idle_ms,
            Err(error) => {
                destroy_pair(conn, new_pair);
                self.fall_back(reactor, conn, &*error);
                return false;
            }
        };
        publish_pair(Some(new_pair));
        self.backend = Backend::Alarms {
            counter,
            pair: Some(new_pair),
        };
        self.apply(initial_check(timeout, idle_ms, self.lock_requested));
        self.stop_timer(reactor);
        self.start_timer(reactor, ALARM_WATCHDOG_RECHECK);
        true
    }

    /// Polling fallback. Identical to the original MIT-SCREEN-SAVER path.
    fn poll_turn(
        &mut self,
        reactor: &Rc<RefCell<Reactor>>,
        conn: &RustConnection,
        root: Window,
        timeout: u16,
    ) {
        if self.timer.is_none() && !self.due.get() {
            self.start_timer(reactor, MIN_IDLE_RECHECK);
            return;
        }
        if !self.due.replace(false) {
            return;
        }
        // The one-shot has fired and its source is gone; forget the token.
        self.timer = None;
        let idle_ms = match query_idle_ms(conn, root) {
            Ok(idle_ms) => idle_ms,
            Err(error) => {
                eprintln!("flamewm: idle lock disabled, MIT-SCREEN-SAVER query failed: {error}");
                self.disabled = true;
                self.stop_timer(reactor);
                return;
            }
        };
        let decision = idle_decision(timeout, idle_ms, self.lock_requested);
        self.apply(decision);
        let delay = next_check_delay(timeout, idle_ms, self.lock_requested);
        self.start_timer(reactor, delay);
    }

    fn apply(&mut self, decision: IdleDecision) {
        match decision {
            IdleDecision::Nothing => {}
            IdleDecision::Rearm => self.lock_requested = false,
            IdleDecision::RequestLock => {
                self.lock_requested = true;
                if let Err(error) = flamewm_x11_desktop::start_lock_screen() {
                    eprintln!("flamewm: idle lock could not start the lock screen: {error}");
                }
            }
        }
    }

    /// Destroys the armed pair, if any, and clears the published ids.
    fn drop_alarms(&mut self, conn: &RustConnection) {
        if let Backend::Alarms {
            counter,
            pair: Some(pair),
        } = self.backend
        {
            destroy_pair(conn, pair);
            self.backend = Backend::Alarms {
                counter,
                pair: None,
            };
        }
        publish_pair(None);
    }

    /// Switches to the polling path for good after a setup or query error.
    fn fall_back(
        &mut self,
        reactor: &Rc<RefCell<Reactor>>,
        conn: &RustConnection,
        error: &dyn Error,
    ) {
        eprintln!("flamewm: idle alarms unavailable, polling MIT-SCREEN-SAVER: {error}");
        self.drop_alarms(conn);
        self.backend = Backend::Polling;
        self.stop_timer(reactor);
        self.due.set(false);
    }

    fn start_timer(&mut self, reactor: &Rc<RefCell<Reactor>>, delay: Duration) {
        let due = Rc::clone(&self.due);
        match reactor
            .borrow_mut()
            .register_timer(delay, false, move || due.set(true))
        {
            Ok(token) => self.timer = Some(token),
            Err(error) => {
                eprintln!("flamewm: idle lock timer not registered: {error}");
                self.disabled = true;
            }
        }
    }

    fn stop_timer(&mut self, reactor: &Rc<RefCell<Reactor>>) {
        if let Some(token) = self.timer.take() {
            let _ = reactor.borrow_mut().remove(token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE_MS: u64 = 60_000;

    #[test]
    fn zero_timeout_never_requests_lock() {
        assert_eq!(idle_decision(0, 0, false), IdleDecision::Nothing);
        assert_eq!(idle_decision(0, u64::MAX / 2, false), IdleDecision::Nothing);
    }

    #[test]
    fn zero_timeout_rearms_a_pending_request() {
        assert_eq!(idle_decision(0, 10 * MINUTE_MS, true), IdleDecision::Rearm);
    }

    #[test]
    fn threshold_boundary_is_inclusive() {
        assert_eq!(
            idle_decision(1, MINUTE_MS - 1, false),
            IdleDecision::Nothing
        );
        assert_eq!(
            idle_decision(1, MINUTE_MS, false),
            IdleDecision::RequestLock
        );
    }

    #[test]
    fn request_is_latched_until_activity() {
        assert_eq!(idle_decision(1, 2 * MINUTE_MS, true), IdleDecision::Nothing);
        assert_eq!(idle_decision(1, 0, true), IdleDecision::Rearm);
        assert_eq!(idle_decision(1, 0, false), IdleDecision::Nothing);
    }

    #[test]
    fn rearm_then_idle_again_requests_once_more() {
        assert_eq!(idle_decision(1, 0, true), IdleDecision::Rearm);
        assert_eq!(idle_decision(1, 0, false), IdleDecision::Nothing);
        assert_eq!(
            idle_decision(1, MINUTE_MS, false),
            IdleDecision::RequestLock
        );
    }

    #[test]
    fn deadline_is_remaining_time_within_bounds() {
        // 1 min threshold, 40 s idle -> 20 s remaining, inside the bounds.
        assert_eq!(next_check_delay(1, 40_000, false), Duration::from_secs(20));
        // Nearly idle -> clamped up to the minimum re-check.
        assert_eq!(next_check_delay(1, 59_500, false), MIN_IDLE_RECHECK);
        // Fresh input on a long timeout -> clamped down to the max re-check.
        assert_eq!(next_check_delay(10, 0, false), MAX_IDLE_RECHECK);
    }

    #[test]
    fn deadline_at_or_past_threshold_uses_minimum() {
        assert_eq!(next_check_delay(1, MINUTE_MS, false), MIN_IDLE_RECHECK);
        assert_eq!(next_check_delay(1, 5 * MINUTE_MS, false), MIN_IDLE_RECHECK);
    }

    #[test]
    fn deadline_latched_or_disabled_uses_max_recheck() {
        assert_eq!(next_check_delay(1, 5 * MINUTE_MS, true), MAX_IDLE_RECHECK);
        assert_eq!(next_check_delay(0, 5 * MINUTE_MS, false), MAX_IDLE_RECHECK);
    }

    #[test]
    fn deadline_never_exceeds_max_recheck_for_large_timeouts() {
        assert_eq!(next_check_delay(u16::MAX, 0, false), MAX_IDLE_RECHECK);
        assert_eq!(
            next_check_delay(u16::MAX, u64::MAX, false),
            MIN_IDLE_RECHECK
        );
    }

    #[test]
    fn u16_max_timeout_does_not_overflow() {
        let threshold = u64::from(u16::MAX) * MINUTE_MS;
        assert_eq!(
            idle_decision(u16::MAX, threshold - 1, false),
            IdleDecision::Nothing
        );
        assert_eq!(
            idle_decision(u16::MAX, threshold, false),
            IdleDecision::RequestLock
        );
        assert_eq!(
            idle_decision(u16::MAX, u64::from(u32::MAX), true),
            IdleDecision::Nothing
        );
        assert_eq!(idle_decision(u16::MAX, 0, true), IdleDecision::Rearm);
    }

    #[test]
    fn positive_edge_requests_lock_once_per_episode() {
        assert_eq!(
            alarm_action(false, AlarmEdge::Positive),
            IdleDecision::RequestLock
        );
        assert_eq!(
            alarm_action(true, AlarmEdge::Positive),
            IdleDecision::Nothing
        );
    }

    #[test]
    fn negative_edge_clears_latch_whatever_its_state() {
        assert_eq!(alarm_action(true, AlarmEdge::Negative), IdleDecision::Rearm);
        assert_eq!(alarm_action(false, AlarmEdge::Negative), IdleDecision::Rearm);
    }

    #[test]
    fn threshold_int64_converts_minutes_to_milliseconds() {
        let zero = threshold_int64(0);
        assert_eq!((zero.hi, zero.lo), (0, 0));
        let one = threshold_int64(1);
        assert_eq!((one.hi, one.lo), (0, 60_000));
        let max_timeout = threshold_int64(240);
        assert_eq!((max_timeout.hi, max_timeout.lo), (0, 14_400_000));
        // u16::MAX minutes is about 3.9e9 ms: fits in the low word, no overflow.
        let largest = threshold_int64(u16::MAX);
        assert_eq!((largest.hi, largest.lo), (0, 65_535 * 60_000));
    }

    #[test]
    fn int64_ms_round_trips_and_clamps_negative() {
        assert_eq!(int64_ms(0, 60_000), 60_000);
        assert_eq!(int64_ms(1, 0), 1 << 32);
        assert_eq!(int64_ms(-1, u32::MAX), 0);
    }

    #[test]
    fn initial_check_matches_polling_policy_on_queried_counter() {
        for &(timeout, idle_ms, latched) in &[
            (1_u16, 0_u64, false),
            (1, MINUTE_MS, false),
            (1, MINUTE_MS, true),
            (1, 2 * MINUTE_MS, true),
            (0, 5 * MINUTE_MS, false),
            (5, 0, true),
        ] {
            assert_eq!(
                initial_check(timeout, idle_ms, latched),
                idle_decision(timeout, idle_ms, latched)
            );
        }
    }
}
