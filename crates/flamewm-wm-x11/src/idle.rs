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
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use calloop::RegistrationToken;
use flamewm_reactor::Reactor;
use x11rb::connection::Connection as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::sync::{ConnectionExt as _, CreateAlarmAux, Int64, TESTTYPE, VALUETYPE};
use x11rb::protocol::xproto::{ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

use crate::inhibit;

/// Lower bound on the delay to the next idle check.
const MIN_IDLE_RECHECK: Duration = Duration::from_secs(1);
/// Upper bound on the delay to the next idle check; also used while a lock
/// request is latched, so input resets and resume are observed within this.
const MAX_IDLE_RECHECK: Duration = Duration::from_secs(30);
/// Slow safety recheck while the `XSync` alarms are armed. It re-queries the
/// counter and re-runs the idle policy, covering resume if the alarms missed it.
const ALARM_WATCHDOG_RECHECK: Duration = Duration::from_secs(300);
/// Delay before a failed lock start is tried again while the idle threshold is still passed. Each
/// attempt connects to the lock helper, which can hold the WM loop for up to `LOCK_HELPER_TIMEOUT`,
/// so the retry stays slow.
const LOCK_RETRY: Duration = Duration::from_secs(60);

/// Maximum queued alarm edges. When full, the oldest edge is dropped.
const EDGE_CAP: usize = 8;

/// Alarm ids currently armed (0 when none). Set by `publish_pair`.
static POSITIVE_ALARM: AtomicU32 = AtomicU32::new(0);
static NEGATIVE_ALARM: AtomicU32 = AtomicU32::new(0);
/// Alarm ids of edges seen in the event stream, oldest first, drained by the
/// next `alarm_turn`. Ids are resolved to edges at drain time, not at push time.
static EDGES: Mutex<Vec<u32>> = Mutex::new(Vec::new());

static LIVE_LOCK_TIMEOUT_MINUTES: AtomicU16 = AtomicU16::new(0);

/// Publishes the live `lockTimeoutMinutes` value (0 means manual lock only).
pub(crate) fn set_live_lock_timeout(minutes: u16) {
    LIVE_LOCK_TIMEOUT_MINUTES.store(minutes, Ordering::Relaxed);
}

fn live_lock_timeout() -> u16 {
    LIVE_LOCK_TIMEOUT_MINUTES.load(Ordering::Relaxed)
}

/// The lock timeout in force this turn. A held inhibition (a fullscreen video, a call) reads as a
/// zero timeout: nothing is armed, and the latch clears the same way it does when the timeout is off.
/// When the last inhibition goes, the timeout is set again and the alarm pair is re-armed from the
/// real idle time.
pub(crate) fn effective_lock_timeout(configured: u16, inhibited: bool) -> u16 {
    if inhibited { 0 } else { configured }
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

/// Delay to the next check. While the last lock start failed, the check waits `LOCK_RETRY` instead
/// of `normal`, so the start is retried without a helper connection on every turn.
pub(crate) fn lock_check_delay(lock_retry: bool, normal: Duration) -> Duration {
    if lock_retry { LOCK_RETRY } else { normal }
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

/// Alias of `idle_decision`, used for the check right after arming. Alarms do not
/// fire for a counter already past the threshold at creation, so this decides
/// the state that already exists.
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

/// Pure resolution of a queued alarm id against the armed pair. Ids matching
/// neither alarm (stale, destroyed, or re-created since queueing) resolve to `None`.
pub(crate) fn resolve_edge(alarm: u32, positive: u32, negative: u32) -> Option<AlarmEdge> {
    match alarm {
        0 => None,
        id if id == positive => Some(AlarmEdge::Positive),
        id if id == negative => Some(AlarmEdge::Negative),
        _ => None,
    }
}

/// Pure drain policy: the decision for each edge, in order, with the latch
/// threaded through as `apply` does. `[Positive, Negative]` yields
/// `[RequestLock, Rearm]`, so the lock is requested before the latch clears.
pub(crate) fn drain_decisions(lock_requested: bool, edges: &[AlarmEdge]) -> Vec<IdleDecision> {
    let mut latched = lock_requested;
    edges
        .iter()
        .map(|&edge| {
            let decision = alarm_action(latched, edge);
            match decision {
                IdleDecision::RequestLock => latched = true,
                IdleDecision::Rearm => latched = false,
                IdleDecision::Nothing => {}
            }
            decision
        })
        .collect()
}

fn lock_edges() -> MutexGuard<'static, Vec<u32>> {
    EDGES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Records an alarm event from the event stream. Ids that are not the currently
/// armed pair are ignored here; the queue is bounded at `EDGE_CAP`.
pub(crate) fn note_alarm_notify(alarm: u32) {
    if alarm == 0
        || (alarm != POSITIVE_ALARM.load(Ordering::Relaxed)
            && alarm != NEGATIVE_ALARM.load(Ordering::Relaxed))
    {
        return;
    }
    let mut edges = lock_edges();
    if edges.len() == EDGE_CAP {
        edges.remove(0);
    }
    edges.push(alarm);
}

/// Drains every queued id, oldest first, resolving each against the pair armed
/// now. Ids that resolve to nothing are dropped.
fn take_edges() -> Vec<AlarmEdge> {
    let queued = std::mem::take(&mut *lock_edges());
    let positive = POSITIVE_ALARM.load(Ordering::Relaxed);
    let negative = NEGATIVE_ALARM.load(Ordering::Relaxed);
    queued
        .into_iter()
        .filter_map(|alarm| resolve_edge(alarm, positive, negative))
        .collect()
}

fn publish_pair(pair: Option<AlarmPair>) {
    let (positive, negative) = pair.map_or((0, 0), |p| (p.positive, p.negative));
    POSITIVE_ALARM.store(positive, Ordering::Relaxed);
    NEGATIVE_ALARM.store(negative, Ordering::Relaxed);
}

/// Returns the SYNC `IDLETIME` counter id, or `None` when the extension or the
/// counter is missing. Any request error is returned to the caller.
pub(crate) fn probe_idle_counter(conn: &RustConnection) -> Result<Option<u32>, Box<dyn Error>> {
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

pub(crate) fn query_counter_ms(conn: &RustConnection, counter: u32) -> Result<u64, Box<dyn Error>> {
    let value = conn.sync_query_counter(counter)?.reply()?.counter_value;
    Ok(int64_ms(value.hi, value.lo))
}

fn alarm_aux(counter: u32, timeout_minutes: u16, test: TESTTYPE) -> CreateAlarmAux {
    CreateAlarmAux::new()
        .counter(counter)
        .value_type(VALUETYPE::ABSOLUTE)
        .value(threshold_int64(timeout_minutes))
        .test_type(test)
        .delta(Int64 { hi: 0, lo: 0 })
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
pub(crate) fn destroy_pair(conn: &RustConnection, pair: AlarmPair) {
    for id in [pair.positive, pair.negative] {
        if let Ok(cookie) = conn.sync_destroy_alarm(id) {
            let _ = cookie.check();
        }
    }
}

/// Creates the positive and negative transition alarms. On any error both ids
/// are destroyed, so a partial pair is never left armed.
pub(crate) fn arm_pair(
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
pub(crate) struct AlarmPair {
    pub(crate) timeout: u16,
    pub(crate) positive: u32,
    pub(crate) negative: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    /// The SYNC probe has not run yet.
    Unprobed,
    /// SYNC and `IDLETIME` are available. `pair` is `None` until the first arm.
    Alarms {
        counter: u32,
        pair: Option<AlarmPair>,
    },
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
    /// One lock is requested per idle episode. Set only once a lock start succeeded.
    lock_requested: bool,
    /// The last lock start failed; the next check comes after `LOCK_RETRY`.
    lock_retry: bool,
    /// Set when a timer cannot be registered. Cleared when the live timeout changes.
    disabled: bool,
    /// Timeout seen by the previous turn, to detect a change.
    seen_timeout: u16,
    backend: Backend,
}

impl IdleLock {
    pub(crate) fn new() -> Self {
        Self {
            timer: None,
            due: Rc::new(Cell::new(false)),
            lock_requested: false,
            lock_retry: false,
            disabled: false,
            seen_timeout: 0,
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
        let timeout = effective_lock_timeout(live_lock_timeout(), inhibit::is_inhibited());
        if timeout != self.seen_timeout {
            // A new timeout is a new request: a path disabled under the old value retries.
            self.seen_timeout = timeout;
            self.disabled = false;
        }
        if timeout == 0 {
            self.stop_timer(reactor);
            self.due.set(false);
            self.lock_requested = false;
            self.lock_retry = false;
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
        let edges = take_edges();
        let stale = pair.map(|p| p.timeout) != Some(timeout);
        if !(watchdog_fired || stale || !edges.is_empty()) {
            if self.timer.is_none() {
                self.start_timer(
                    reactor,
                    lock_check_delay(self.lock_retry, ALARM_WATCHDOG_RECHECK),
                );
            }
            return true;
        }
        // Applied in arrival order: a lock request is always issued before a
        // later rearm clears the latch.
        for decision in drain_decisions(self.lock_requested, &edges) {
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
        self.start_timer(
            reactor,
            lock_check_delay(self.lock_retry, ALARM_WATCHDOG_RECHECK),
        );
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
                // A transient query error is retried on the max recheck. Disabling here would leave the
                // session without auto-lock until the timeout setting changes.
                eprintln!("flamewm: idle lock check failed, retrying: {error}");
                self.start_timer(reactor, MAX_IDLE_RECHECK);
                return;
            }
        };
        let decision = idle_decision(timeout, idle_ms, self.lock_requested);
        self.apply(decision);
        // A retry only matters while the threshold is passed; input before it drops the retry.
        if idle_ms < u64::from(timeout) * 60_000 {
            self.lock_retry = false;
        }
        let delay = lock_check_delay(
            self.lock_retry,
            next_check_delay(timeout, idle_ms, self.lock_requested),
        );
        self.start_timer(reactor, delay);
    }

    fn apply(&mut self, decision: IdleDecision) {
        match decision {
            IdleDecision::Nothing => {}
            IdleDecision::Rearm => {
                self.lock_requested = false;
                self.lock_retry = false;
            }
            IdleDecision::RequestLock => {
                // A lock that is already running (manual lock, or an earlier idle lock) satisfies
                // the request; starting another would only fail and reconnect to the helper.
                if flamewm_x11_desktop::lock_session_active() {
                    self.lock_requested = true;
                    self.lock_retry = false;
                    return;
                }
                // The request is latched only once the lock actually started. A failed start is
                // retried, instead of leaving this idle episode unlocked.
                match flamewm_x11_desktop::start_lock_screen() {
                    Ok(()) => {
                        self.lock_requested = true;
                        self.lock_retry = false;
                    }
                    Err(error) => {
                        eprintln!(
                            "flamewm: idle lock could not start the lock screen, retrying: {error}"
                        );
                        self.lock_retry = true;
                    }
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
        assert_eq!(
            alarm_action(false, AlarmEdge::Negative),
            IdleDecision::Rearm
        );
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
    fn drain_positive_then_negative_requests_lock_before_rearm() {
        assert_eq!(
            drain_decisions(false, &[AlarmEdge::Positive, AlarmEdge::Negative]),
            vec![IdleDecision::RequestLock, IdleDecision::Rearm]
        );
    }

    #[test]
    fn drain_negative_then_positive_rearms_before_lock() {
        assert_eq!(
            drain_decisions(false, &[AlarmEdge::Negative, AlarmEdge::Positive]),
            vec![IdleDecision::Rearm, IdleDecision::RequestLock]
        );
    }

    #[test]
    fn drain_latched_positive_is_absorbed() {
        assert_eq!(
            drain_decisions(true, &[AlarmEdge::Positive, AlarmEdge::Negative]),
            vec![IdleDecision::Nothing, IdleDecision::Rearm]
        );
    }

    #[test]
    fn resolve_drops_stale_and_zero_ids() {
        assert_eq!(resolve_edge(3, 3, 4), Some(AlarmEdge::Positive));
        assert_eq!(resolve_edge(4, 3, 4), Some(AlarmEdge::Negative));
        assert_eq!(resolve_edge(9, 3, 4), None);
        assert_eq!(resolve_edge(0, 0, 0), None);
    }

    #[test]
    fn an_inhibition_reads_the_lock_timeout_as_off() {
        assert_eq!(effective_lock_timeout(5, true), 0);
        assert_eq!(effective_lock_timeout(5, false), 5);
        assert_eq!(effective_lock_timeout(0, false), 0);
        // Under an inhibition no lock is requested, however long the user has been idle.
        assert_eq!(
            idle_decision(effective_lock_timeout(1, true), 10 * MINUTE_MS, false),
            IdleDecision::Nothing
        );
    }

    #[test]
    fn failed_lock_start_is_retried_on_the_retry_interval() {
        assert_eq!(lock_check_delay(true, ALARM_WATCHDOG_RECHECK), LOCK_RETRY);
        assert_eq!(lock_check_delay(false, MIN_IDLE_RECHECK), MIN_IDLE_RECHECK);
    }
}
