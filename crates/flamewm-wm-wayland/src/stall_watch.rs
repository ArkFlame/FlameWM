//! Non-fatal stall reporter for the event loop.
//!
//! The loop bumps a progress counter once per iteration (a plain relaxed store) and records the
//! span it is in (a relaxed store in each profiler span helper, and `Poll`/`Handle` around the
//! poll). A dedicated thread samples both once a second. When the counter has not moved for
//! `FLAMEWM_STALL_MS` (default 3000, `0` disables) and the loop is not idle in a poll-family wait,
//! the thread writes where the loop is stuck (phase, main-thread syscall, every thread's state and
//! wchan, futex waiters, kernel stack, memory and pressure) to stderr and fsyncs it. It never
//! aborts or signals anything: the fatal watchdog in [`crate::watchdog`] keeps that job.
//!
//! The same thread emits the periodic `FLAMEWM-HEALTH` line (see [`crate::health`]).

use std::io::Write;
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use smithay::reexports::calloop::{
    self, EventIterator, EventSource, Poll, PostAction, Readiness, Token, TokenFactory,
};

use crate::health;
use crate::watchdog::{self, SyscallState};

/// Default no-progress time before a stall is reported.
pub const DEFAULT_STALL_MS: u64 = 3_000;
/// Env var that overrides the threshold; `0` disables the reporter.
pub const ENV_STALL: &str = "FLAMEWM_STALL_MS";
/// How often the reporter samples the loop while it is busy.
const CHECK_PERIOD: Duration = Duration::from_secs(1);
/// How often it samples after a sample that found the loop idle or suspended. An idle loop cannot
/// stall, and each idle sample restarts the clock anyway, so a longer gap only delays the report of
/// a stall that begins right after the loop goes idle; the report still lands within one gap.
const IDLE_CHECK_PERIOD: Duration = Duration::from_secs(3);
/// While a stall lasts, the full report repeats at this interval.
const REPEAT_MS: u64 = 10_000;

/// Loop iterations so far. Only the loop thread writes it.
static PROGRESS: AtomicU64 = AtomicU64::new(0);
/// The span the loop most recently entered (a [`Phase`] as `u8`).
static PHASE: AtomicU8 = AtomicU8::new(Phase::Start as u8);

/// Where the loop is, as far as the most recent span tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Phase {
    Start = 0,
    Poll = 1,
    Handle = 2,
    WaylandDispatch = 3,
    WaylandFlush = 4,
    Control = 5,
    Input = 6,
    Resize = 7,
    Render = 8,
    Xwayland = 9,
    Timer = 10,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Poll => "poll",
            Self::Handle => "handle_events",
            Self::WaylandDispatch => "wayland_dispatch",
            Self::WaylandFlush => "wayland_flush",
            Self::Control => "control",
            Self::Input => "input",
            Self::Resize => "resize",
            Self::Render => "render",
            Self::Xwayland => "xwayland",
            Self::Timer => "timer",
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Poll,
            2 => Self::Handle,
            3 => Self::WaylandDispatch,
            4 => Self::WaylandFlush,
            5 => Self::Control,
            6 => Self::Input,
            7 => Self::Resize,
            8 => Self::Render,
            9 => Self::Xwayland,
            10 => Self::Timer,
            _ => Self::Start,
        }
    }
}

/// Records that the loop entered `span`. Hot path: one relaxed store.
#[inline]
pub fn phase(span: Phase) {
    PHASE.store(span as u8, Ordering::Relaxed);
}

/// Records one completed loop iteration. Hot path: one relaxed load and store, no read-modify-write.
#[inline]
pub fn progress() {
    PROGRESS.store(
        PROGRESS.load(Ordering::Relaxed).wrapping_add(1),
        Ordering::Relaxed,
    );
}

/// Pre-poll source with no file descriptor. Marks the poll as the loop's span before it blocks and
/// the handling of events after it returns.
pub struct PhaseMarker;

impl EventSource for PhaseMarker {
    type Event = ();
    type Metadata = ();
    type Ret = ();
    type Error = std::io::Error;

    const NEEDS_EXTRA_LIFECYCLE_EVENTS: bool = true;

    fn process_events<F>(
        &mut self,
        _readiness: Readiness,
        _token: Token,
        _callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        Ok(PostAction::Continue)
    }

    fn register(&mut self, _: &mut Poll, _: &mut TokenFactory) -> calloop::Result<()> {
        Ok(())
    }

    fn reregister(&mut self, _: &mut Poll, _: &mut TokenFactory) -> calloop::Result<()> {
        Ok(())
    }

    fn unregister(&mut self, _: &mut Poll) -> calloop::Result<()> {
        Ok(())
    }

    fn before_sleep(&mut self) -> calloop::Result<Option<(Readiness, Token)>> {
        phase(Phase::Poll);
        Ok(None)
    }

    fn before_handle_events(&mut self, _events: EventIterator<'_>) {
        crate::loop_turn::begin();
        phase(Phase::Handle);
    }
}

/// Parses `FLAMEWM_STALL_MS`: unset or invalid gives [`DEFAULT_STALL_MS`], `0` disables.
pub fn threshold_from_env(value: Option<&str>) -> u64 {
    value
        .map(str::trim)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_STALL_MS)
}

/// True when a main-thread syscall state means the loop is idle, not stuck: blocked in a
/// poll-family wait. An unreadable state is treated as idle too, so an unreadable `/proc` never
/// produces a report on its own; the fatal watchdog still covers real freezes.
pub fn is_idle_wait(state: &SyscallState) -> bool {
    matches!(state, SyscallState::Unreadable) || watchdog::is_poll_wait(state)
}

/// What one sample decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The counter moved since the last sample.
    Progressing,
    /// No progress yet, but below the threshold.
    Waiting,
    /// No progress, and the loop is idle in a poll. Not a stall; the clock restarts.
    Idle,
    /// No progress, but the session is intentionally suspended. Not a stall; the clock restarts.
    Suspended,
    /// No progress for at least the threshold. `report` is true when the full report is due.
    Stalled { stalled_ms: u64, report: bool },
    /// Progress resumed after a reported stall.
    Recovered { stalled_ms: u64 },
}

/// Pure stall state machine over periodic samples. Times are milliseconds on one clock.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Tracker {
    seen: Option<u64>,
    since_ms: u64,
    reported_at_ms: Option<u64>,
}

impl Tracker {
    pub fn observe(
        &mut self,
        now_ms: u64,
        progress: u64,
        threshold_ms: u64,
        idle: bool,
        suspended: bool,
    ) -> Verdict {
        if self.seen != Some(progress) {
            self.seen = Some(progress);
            let recovered = self
                .reported_at_ms
                .take()
                .map(|_| now_ms.saturating_sub(self.since_ms));
            self.since_ms = now_ms;
            return match recovered {
                Some(stalled_ms) => Verdict::Recovered { stalled_ms },
                None => Verdict::Progressing,
            };
        }
        if suspended || idle {
            self.since_ms = now_ms;
            self.reported_at_ms = None;
            return if suspended {
                Verdict::Suspended
            } else {
                Verdict::Idle
            };
        }
        let stalled_ms = now_ms.saturating_sub(self.since_ms);
        if stalled_ms < threshold_ms {
            return Verdict::Waiting;
        }
        let report = self
            .reported_at_ms
            .is_none_or(|at| now_ms.saturating_sub(at) >= REPEAT_MS);
        if report {
            self.reported_at_ms = Some(now_ms);
        }
        Verdict::Stalled { stalled_ms, report }
    }
}

/// Gap before the next sample, given the previous verdict (`None` before the first sample).
/// Pure, so the cadence rule is testable without a thread.
fn sample_period_after(previous: Option<Verdict>) -> Duration {
    match previous {
        Some(Verdict::Idle | Verdict::Suspended) => IDLE_CHECK_PERIOD,
        _ => CHECK_PERIOD,
    }
}

/// Starts the reporter thread. Call on the event loop thread, once the loop is about to run.
/// Does nothing when the threshold is zero.
pub fn start() {
    let threshold = threshold_from_env(std::env::var(ENV_STALL).ok().as_deref());
    if threshold == 0 {
        return;
    }
    let main_tid = watchdog::current_tid();
    let spawned = std::thread::Builder::new()
        .name("flamewm-stall".to_owned())
        .spawn(move || run(threshold, main_tid));
    if let Err(error) = spawned {
        let _ = writeln!(
            std::io::stderr(),
            "flamewm-stall: thread not started ({error}); no stall report this session"
        );
    }
}

fn run(threshold_ms: u64, main_tid: u64) {
    let epoch = Instant::now();
    let mut tracker = Tracker::default();
    let mut previous = None;
    loop {
        std::thread::sleep(sample_period_after(previous));
        let now = Instant::now();
        // The health line piggybacks on this thread's wake-up; it prints only when something painted.
        if let Some(line) = health::emit_if_due(now) {
            let _ = writeln!(std::io::stderr(), "{line}");
        }
        let now_ms = u64::try_from(now.duration_since(epoch).as_millis()).unwrap_or(u64::MAX);
        let span = Phase::from_u8(PHASE.load(Ordering::Relaxed));
        // Only a loop that claims to be in its poll can be idle; the syscall read happens only then.
        let idle = span == Phase::Poll && is_idle_wait(&watchdog::syscall_state_of(main_tid));
        let verdict = tracker.observe(
            now_ms,
            PROGRESS.load(Ordering::Relaxed),
            threshold_ms,
            idle,
            watchdog::is_suspended(),
        );
        previous = Some(verdict);
        match verdict {
            Verdict::Stalled {
                stalled_ms,
                report: true,
            } => report(main_tid, span, stalled_ms, threshold_ms),
            Verdict::Recovered { stalled_ms } => {
                let _ = writeln!(
                    std::io::stderr(),
                    "FLAMEWM-STALL recovered after_ms={stalled_ms}"
                );
            }
            Verdict::Progressing
            | Verdict::Waiting
            | Verdict::Idle
            | Verdict::Suspended
            | Verdict::Stalled { report: false, .. } => {}
        }
    }
}

/// Writes the stall report and fsyncs it. Never aborts and never signals.
fn report(main_tid: u64, span: Phase, stalled_ms: u64, threshold_ms: u64) {
    use std::fmt::Write as _;

    let mut text = String::with_capacity(4_096);
    let _ = writeln!(
        text,
        "FLAMEWM-STALL frozen phase={} stalled_ms={stalled_ms} threshold_ms={threshold_ms} action=report-only",
        span.label()
    );
    let _ = writeln!(
        text,
        "FLAMEWM-STALL main tid={main_tid} syscall={}",
        watchdog::format_syscall(&watchdog::syscall_state_of(main_tid))
    );
    let (total, tids) = watchdog::list_tids(main_tid);
    let snapshots: Vec<watchdog::ThreadSnapshot> = tids
        .iter()
        .map(|tid| watchdog::snapshot_thread(*tid))
        .collect();
    for snapshot in &snapshots {
        let role = if snapshot.tid == main_tid {
            "main"
        } else {
            "worker"
        };
        let _ = writeln!(
            text,
            "FLAMEWM-STALL thread tid={} role={role} comm={} state={} wchan={} syscall={}",
            snapshot.tid,
            snapshot.comm,
            snapshot.state,
            snapshot.wchan,
            watchdog::format_syscall(&snapshot.syscall)
        );
    }
    let _ = writeln!(
        text,
        "FLAMEWM-STALL threads listed={total} dumped={}",
        tids.len()
    );
    for (uaddr, waiters) in watchdog::futex_groups(&snapshots) {
        let _ = writeln!(text, "{}", watchdog::format_futex_group(uaddr, &waiters));
    }
    match std::fs::read_to_string(format!("/proc/self/task/{main_tid}/stack")) {
        Ok(stack) => {
            for line in stack.lines() {
                let _ = writeln!(text, "FLAMEWM-STALL stack {line}");
            }
        }
        Err(error) => {
            // Kernel stacks are root-only on most systems; the syscall line above is the fallback.
            let _ = writeln!(text, "FLAMEWM-STALL stack unreadable ({error})");
        }
    }
    let _ = writeln!(text, "FLAMEWM-STALL memory {}", memory_text());
    for resource in ["cpu", "memory", "io"] {
        if let Some(line) = watchdog::read_trimmed(&format!("/proc/pressure/{resource}"))
            .and_then(|text| text.lines().next().map(str::to_owned))
        {
            let _ = writeln!(text, "FLAMEWM-STALL psi {resource} {line}");
        }
    }
    write_and_sync(&text);
}

/// Memory of this process and the machine, in KiB where the source gives KiB.
fn memory_text() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let field = |text: &str, key: &str, source: fn(&str, &str) -> Option<u64>| {
        source(text, key).map_or_else(|| "unknown".to_owned(), |v| v.to_string())
    };
    format!(
        "rss_kib={} hwm_kib={} swap_kib={} mem_available_kib={}",
        field(&status, "VmRSS:", health::kib_field),
        field(&status, "VmHWM:", health::kib_field),
        field(&status, "VmSwap:", health::kib_field),
        field(&meminfo, "MemAvailable:", health::kib_field),
    )
}

/// Writes the text to stderr, then fsyncs stderr. A file survives a hard reset this way; a pipe
/// or socket rejects fsync, which is ignored.
fn write_and_sync(text: &str) {
    let mut err = std::io::stderr();
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
    if let Ok(fd) = std::io::stderr().as_fd().try_clone_to_owned() {
        let _ = std::fs::File::from(fd).sync_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_parsing() {
        assert_eq!(threshold_from_env(None), DEFAULT_STALL_MS);
        assert_eq!(threshold_from_env(Some("0")), 0);
        assert_eq!(threshold_from_env(Some(" 1500 ")), 1_500);
        assert_eq!(threshold_from_env(Some("soon")), DEFAULT_STALL_MS);
    }

    #[test]
    fn phase_round_trips_through_its_byte() {
        for value in 0..=10u8 {
            assert_eq!(Phase::from_u8(value) as u8, value);
        }
        assert_eq!(Phase::from_u8(200), Phase::Start);
    }

    #[test]
    fn idle_wait_is_poll_or_unreadable_only() {
        assert!(is_idle_wait(&SyscallState::Unreadable));
        assert!(!is_idle_wait(&SyscallState::Running));
        assert!(!is_idle_wait(&SyscallState::Idle));
    }

    #[test]
    fn moving_counter_is_progress() {
        let mut tracker = Tracker::default();
        assert_eq!(
            tracker.observe(0, 1, 3_000, false, false),
            Verdict::Progressing
        );
        assert_eq!(
            tracker.observe(1_000, 2, 3_000, false, false),
            Verdict::Progressing
        );
    }

    #[test]
    fn stall_is_reported_once_at_threshold_then_on_repeat() {
        let mut tracker = Tracker::default();
        tracker.observe(0, 5, 3_000, false, false);
        assert_eq!(
            tracker.observe(2_000, 5, 3_000, false, false),
            Verdict::Waiting
        );
        assert_eq!(
            tracker.observe(3_000, 5, 3_000, false, false),
            Verdict::Stalled {
                stalled_ms: 3_000,
                report: true
            }
        );
        assert_eq!(
            tracker.observe(4_000, 5, 3_000, false, false),
            Verdict::Stalled {
                stalled_ms: 4_000,
                report: false
            }
        );
        assert_eq!(
            tracker.observe(13_000, 5, 3_000, false, false),
            Verdict::Stalled {
                stalled_ms: 13_000,
                report: true
            }
        );
    }

    #[test]
    fn progress_after_a_report_recovers() {
        let mut tracker = Tracker::default();
        tracker.observe(0, 5, 3_000, false, false);
        tracker.observe(3_000, 5, 3_000, false, false);
        assert_eq!(
            tracker.observe(5_000, 6, 3_000, false, false),
            Verdict::Recovered { stalled_ms: 5_000 }
        );
        assert_eq!(
            tracker.observe(6_000, 6, 3_000, false, false),
            Verdict::Waiting
        );
    }

    #[test]
    fn idle_poll_never_reports_and_restarts_the_clock() {
        let mut tracker = Tracker::default();
        tracker.observe(0, 5, 3_000, false, false);
        assert_eq!(
            tracker.observe(10_000, 5, 3_000, true, false),
            Verdict::Idle
        );
        // Busy again without progress: the clock starts from the last idle sample.
        assert_eq!(
            tracker.observe(11_000, 5, 3_000, false, false),
            Verdict::Waiting
        );
        assert_eq!(
            tracker.observe(14_000, 5, 3_000, false, false),
            Verdict::Stalled {
                stalled_ms: 4_000,
                report: true
            }
        );
    }

    #[test]
    fn suspended_session_never_reports() {
        let mut tracker = Tracker::default();
        tracker.observe(0, 5, 3_000, false, false);
        assert_eq!(
            tracker.observe(60_000, 5, 3_000, false, true),
            Verdict::Suspended
        );
        assert_eq!(
            tracker.observe(61_000, 5, 3_000, false, false),
            Verdict::Waiting
        );
    }

    #[test]
    fn only_idle_or_suspended_samples_use_the_slower_gap() {
        assert_eq!(sample_period_after(None), CHECK_PERIOD);
        assert_eq!(
            sample_period_after(Some(Verdict::Progressing)),
            CHECK_PERIOD
        );
        assert_eq!(sample_period_after(Some(Verdict::Waiting)), CHECK_PERIOD);
        assert_eq!(
            sample_period_after(Some(Verdict::Stalled {
                stalled_ms: 4_000,
                report: true
            })),
            CHECK_PERIOD
        );
        assert_eq!(
            sample_period_after(Some(Verdict::Recovered { stalled_ms: 4_000 })),
            CHECK_PERIOD
        );
        assert_eq!(sample_period_after(Some(Verdict::Idle)), IDLE_CHECK_PERIOD);
        assert_eq!(
            sample_period_after(Some(Verdict::Suspended)),
            IDLE_CHECK_PERIOD
        );
    }

    #[test]
    fn stall_right_after_idle_is_reported_at_the_next_slow_sample() {
        // Idle sample at t=1s, the reporter sleeps one idle gap (3s), and the loop is busy and stuck
        // from just after t=1s. The sample at t=4s sees the clock restarted at t=1s and reports.
        let mut tracker = Tracker::default();
        tracker.observe(0, 5, 3_000, false, false);
        assert_eq!(tracker.observe(1_000, 5, 3_000, true, false), Verdict::Idle);
        assert_eq!(
            tracker.observe(4_000, 5, 3_000, false, false),
            Verdict::Stalled {
                stalled_ms: 3_000,
                report: true
            }
        );
    }
}
