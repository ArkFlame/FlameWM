//! Main-loop heartbeat watchdog.
//!
//! The event loop stores a monotonic millisecond heartbeat once per dispatch iteration (a single
//! relaxed atomic store). A dedicated thread checks it every quarter of the limit (1..=10 s).
//! When the heartbeat is older than the limit while the session is not intentionally suspended, the
//! loop is declared *not responding*: one stderr line, and the health file the session wrapper reads
//! to draw a "`FlameWM` has not responded" countdown. A loop that catches up is never touched. Only a
//! loop still stalled after [`RESTART_WAIT_MS`] is aborted, which releases DRM master and the logind
//! session so the session wrapper can restart the compositor (or end the session after its retries).
//!
//! A slow compositor is not a frozen one: every iteration that completes, however late, clears the
//! declaration and is logged as recovered.
//!
//! A loop whose main thread sits in uninterruptible sleep (state `D`: a page fault waiting on swap,
//! a DRM buffer allocation, disk I/O) is waiting on the kernel, which returns the thread on its own.
//! Killing it would not help, so the watchdog holds without declaring until the stale time reaches
//! [`UNINTERRUPTIBLE_MAX_MS`]; past that bound the normal declaration and abort apply.
//!
//! `FLAMEWM_WATCHDOG_MS` overrides the limit in milliseconds; `0` disables the watchdog.
//! `FLAMEWM_SESSION_HEALTH_FILE` names the health file (unset: no file, stderr only).

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use smithay::reexports::calloop::{
    self, EventIterator, EventSource, Poll, PostAction, Readiness, Token, TokenFactory,
};

/// Stale heartbeat limit used when `FLAMEWM_WATCHDOG_MS` is unset or unparsable. Past it the loop is
/// declared not responding (a warning, not a kill); see [`RESTART_WAIT_MS`] for the kill.
pub const DEFAULT_LIMIT_MS: u64 = 15_000;
/// How long a declared stall gets to recover before the process aborts. The session wrapper counts
/// this down on the VT, so the user sees the wait and a loop that catches up is never killed.
pub const RESTART_WAIT_MS: u64 = 30_000;
/// Longest stale time the watchdog holds for a main thread in uninterruptible sleep (state `D`).
/// Generous on purpose: a swapping machine can keep a page fault pending for tens of seconds.
pub const UNINTERRUPTIBLE_MAX_MS: u64 = 120_000;
/// Env var naming the health file the session wrapper reads while the loop is not responding.
pub const ENV_HEALTH_FILE: &str = "FLAMEWM_SESSION_HEALTH_FILE";
/// Set once by [`start`]; the health file is written and removed only when this is set.
static HEALTH_FILE: OnceLock<PathBuf> = OnceLock::new();
/// Fallback beat cadence: the event loop timer that refreshes the heartbeat while idle, used only
/// when the parked path is unavailable (no readable syscall probe). It is not the watchdog
/// thread's period; see [`check_period_for`].
pub const CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// Thread check period bounds, in milliseconds.
pub const MIN_CHECK_PERIOD_MS: u64 = 1_000;
pub const MAX_CHECK_PERIOD_MS: u64 = 10_000;
/// Env var that overrides the limit; `0` disables the watchdog.
pub const ENV_LIMIT: &str = "FLAMEWM_WATCHDOG_MS";

/// Stored as `elapsed_ms + 1`, so `0` means no iteration has run yet.
static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
/// Set while the session is intentionally paused (VT switched away or logind inactive).
static SUSPENDED: AtomicBool = AtomicBool::new(false);
/// Set by [`ParkedMarker`] just before the loop polls, cleared as soon as the poll returns
/// (before the events are handled) and again after each dispatch.
static PARKED: AtomicBool = AtomicBool::new(false);
/// Thread id of the event loop thread, recorded when the watchdog starts.
static MAIN_TID: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<Instant> = OnceLock::new();

fn elapsed_ms() -> u64 {
    EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

/// Records one main-loop iteration. Hot path: one clock read and one relaxed store.
#[inline]
pub fn beat() {
    HEARTBEAT.store(elapsed_ms().saturating_add(1), Ordering::Relaxed);
}

/// Marks the session as intentionally suspended (or resumed). A suspended session never trips
/// the watchdog.
pub fn set_suspended(suspended: bool) {
    SUSPENDED.store(suspended, Ordering::Relaxed);
}

/// True while the session is intentionally suspended. Read by the non-fatal stall reporter.
pub(crate) fn is_suspended() -> bool {
    SUSPENDED.load(Ordering::Relaxed)
}

/// What one check decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The limit is zero: the watchdog is off.
    Disabled,
    /// No iteration has run yet (startup).
    NoBeatYet,
    /// The session is intentionally suspended.
    Suspended,
    /// The last beat is within the limit.
    Fresh,
    /// The last beat is in the future relative to now. Not a freeze; the check is skipped.
    ClockRegressed,
    /// The last beat is older than the limit and the loop is not parked: not responding.
    Stale { stale_ms: u64 },
    /// The last beat is older than the limit, the loop is parked, and the main thread is in a
    /// poll-family wait: an idle loop, not a stall.
    Parked { stale_ms: u64 },
    /// The last beat is older than the limit, the loop is parked, and the main thread is not in
    /// a poll-family wait (or its syscall state is unreadable). Declared not responding only after
    /// [`PARKED_STRIKES_TO_ABORT`] consecutive samples.
    ParkedStale { stale_ms: u64 },
}

/// Consecutive [`Verdict::ParkedStale`] samples before the loop is declared not responding. With check
/// period `P` and limit `L`, the first strike lands in `(L, L + P]` and the declaration in `(L + P, L + 2P]`.
pub const PARKED_STRIKES_TO_ABORT: u8 = 2;

/// Pure staleness decision.
///
/// `last_beat` is the raw stored heartbeat (`elapsed_ms + 1`, `0` for none), `now_ms` is the
/// current elapsed milliseconds on the same clock. `parked` is the pre-poll flag. `main_wait` is
/// called only when the beat is stale and the loop is parked.
pub fn evaluate(
    now_ms: u64,
    last_beat: u64,
    limit_ms: u64,
    suspended: bool,
    parked: bool,
    main_wait: impl FnOnce() -> SyscallState,
) -> Verdict {
    if limit_ms == 0 {
        return Verdict::Disabled;
    }
    if suspended {
        return Verdict::Suspended;
    }
    if last_beat == 0 {
        return Verdict::NoBeatYet;
    }
    let beat_ms = last_beat - 1;
    if beat_ms > now_ms {
        return Verdict::ClockRegressed;
    }
    let stale_ms = now_ms - beat_ms;
    if stale_ms <= limit_ms {
        return Verdict::Fresh;
    }
    if !parked {
        return Verdict::Stale { stale_ms };
    }
    // An unreadable syscall file is not proof of an idle poll: it strikes like any non-poll state.
    if is_poll_wait(&main_wait()) {
        Verdict::Parked { stale_ms }
    } else {
        Verdict::ParkedStale { stale_ms }
    }
}

/// True when the thread is blocked in a poll-family wait: an idle, healthy event loop.
pub fn is_poll_wait(state: &SyscallState) -> bool {
    matches!(
        state,
        SyscallState::Blocked { nr, .. }
            if matches!(
                syscall_name(*nr),
                Some(
                    "poll"
                        | "ppoll"
                        | "select"
                        | "pselect6"
                        | "epoll_wait"
                        | "epoll_pwait"
                        | "epoll_pwait2"
                )
            )
    )
}

/// True when a stale main thread should be held instead of declared: its kernel state is `D`
/// (uninterruptible sleep) and the loop has been stale for less than [`UNINTERRUPTIBLE_MAX_MS`].
/// `state` is the letter from `/proc/<tid>/stat`.
pub fn uninterruptible_hold(state: char, stale_ms: u64) -> bool {
    state == 'D' && stale_ms < UNINTERRUPTIBLE_MAX_MS
}

/// Counts consecutive [`Verdict::ParkedStale`] samples; any other verdict resets the count.
pub fn next_strikes(previous: u8, verdict: Verdict) -> u8 {
    if matches!(verdict, Verdict::ParkedStale { .. }) {
        previous.saturating_add(1)
    } else {
        0
    }
}

/// Sets the parked flag: `true` right before a poll, `false` after each dispatch.
pub fn set_parked(parked: bool) {
    PARKED.store(parked, Ordering::Relaxed);
}

/// Pre-poll source with no file descriptor. calloop calls [`EventSource::before_sleep`] before
/// every poll (calloop-0.14.4 `src/loop_logic.rs:445-465`; registration through
/// `src/sources/mod.rs:341-343`, opt-in via `NEEDS_EXTRA_LIFECYCLE_EVENTS` at `:175`).
pub struct ParkedMarker;

impl EventSource for ParkedMarker {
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
        set_parked(true);
        Ok(None)
    }

    // calloop calls this once the poll returns, before any event is handled (`loop_logic.rs`,
    // after the poll). Without it, a stall inside a dispatch would still read as parked.
    fn before_handle_events(&mut self, _events: EventIterator<'_>) {
        set_parked(false);
    }
}

/// Reads the syscall state of thread `tid` of this process. The probe and the runtime reader
/// both go through here, so a readable probe means the runtime reader can read too.
pub(crate) fn syscall_state_of(tid: u64) -> SyscallState {
    std::fs::read_to_string(format!("/proc/self/task/{tid}/syscall"))
        .map_or(SyscallState::Unreadable, |text| parse_syscall(&text))
}

/// True when this thread's syscall state can be read from `/proc`. Checked once at startup, on the
/// loop thread: the parked path replaces the 1 Hz heartbeat timer only when this holds.
pub fn parked_probe_available() -> bool {
    if !cfg!(any(
        target_arch = "x86_64",
        target_arch = "x86",
        target_arch = "aarch64"
    )) {
        return false;
    }
    syscall_state_of(current_tid()) != SyscallState::Unreadable
}

/// Reads the loop thread's syscall state, using the tid recorded by [`start`].
fn main_thread_wait() -> SyscallState {
    syscall_state_of(MAIN_TID.load(Ordering::Relaxed))
}

/// Reads the kernel state letter of thread `tid` from `/proc/self/task/<tid>/stat`; `?` when unreadable.
pub(crate) fn thread_state_of(tid: u64) -> char {
    std::fs::read_to_string(format!("/proc/self/task/{tid}/stat"))
        .map_or('?', |stat| parse_stat_state(&stat))
}

/// Thread check period for a stale `limit_ms`: a quarter of the limit, clamped to 1..=10 s. A
/// freeze is seen within `limit + period`, so a quarter caps the overshoot at 25 percent.
pub fn check_period_for(limit_ms: u64) -> Duration {
    Duration::from_millis((limit_ms / 4).clamp(MIN_CHECK_PERIOD_MS, MAX_CHECK_PERIOD_MS))
}

/// Parses `FLAMEWM_WATCHDOG_MS`: unset or invalid gives [`DEFAULT_LIMIT_MS`], `0` disables.
pub fn limit_from_env(value: Option<&str>) -> u64 {
    value
        .map(str::trim)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_LIMIT_MS)
}

/// Starts the watchdog thread. Call on the event loop thread, just before the loop runs.
/// Does nothing when the limit is zero.
pub fn start() {
    let limit = limit_from_env(std::env::var(ENV_LIMIT).ok().as_deref());
    if limit == 0 {
        return;
    }
    if let Some(path) = std::env::var_os(ENV_HEALTH_FILE).filter(|path| !path.is_empty()) {
        let _ = HEALTH_FILE.set(PathBuf::from(path));
    }
    MAIN_TID.store(current_tid(), Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name("flamewm-watchdog".to_owned())
        .spawn(move || run_checks(limit));
    if let Err(error) = spawned {
        let _ = writeln!(
            std::io::stderr(),
            "flamewm-watchdog: thread not started ({error}); no freeze recovery this session"
        );
    }
}

fn run_checks(limit: u64) {
    let period = check_period_for(limit);
    let mut strikes = 0;
    // Elapsed ms at which the loop was declared not responding; `None` while it is responsive.
    let mut stalled_since: Option<u64> = None;
    // True while a stale loop is held because its main thread is in uninterruptible sleep.
    let mut holding = false;
    loop {
        std::thread::sleep(period);
        let verdict = evaluate(
            elapsed_ms(),
            HEARTBEAT.load(Ordering::Relaxed),
            limit,
            SUSPENDED.load(Ordering::Relaxed),
            PARKED.load(Ordering::Relaxed),
            main_thread_wait,
        );
        strikes = next_strikes(strikes, verdict);
        let stale = match verdict {
            Verdict::Stale { stale_ms } => Some(stale_ms),
            Verdict::ParkedStale { stale_ms } if strikes >= PARKED_STRIKES_TO_ABORT => {
                Some(stale_ms)
            }
            _ => None,
        };
        // A kernel wait is not a freeze: no declaration, no countdown, no abort, up to the bound.
        let held = stale.filter(|&stale_ms| {
            uninterruptible_hold(thread_state_of(MAIN_TID.load(Ordering::Relaxed)), stale_ms)
        });
        if let Some(stale_ms) = held {
            if !holding {
                let _ = writeln!(
                    std::io::stderr(),
                    "FLAMEWM-WATCHDOG hold thread=main state=D stale_ms={stale_ms} limit_ms={limit} bound_ms={UNINTERRUPTIBLE_MAX_MS} action=wait-kernel"
                );
            }
            holding = true;
            if stalled_since.take().is_some() {
                clear_health_file();
            }
            continue;
        }
        holding = false;
        if let Some(stale_ms) = stale {
            let since = if let Some(since) = stalled_since {
                since
            } else {
                let now = elapsed_ms();
                declare_not_responding(stale_ms, limit);
                stalled_since = Some(now);
                now
            };
            if restart_due(elapsed_ms().saturating_sub(since)) {
                abort_frozen(stale_ms, limit);
            }
        } else if stalled_since.is_some() && !matches!(verdict, Verdict::ParkedStale { .. }) {
            // Any verdict that is not a stall, once the loop is responsive again, ends the declaration.
            // A single unclassified parked sample keeps it: that is not evidence either way.
            stalled_since = None;
            recover_responsive();
        }
    }
}

/// True once a declared stall has lasted the whole restart wait: the process is then aborted.
pub fn restart_due(stalled_for_ms: u64) -> bool {
    stalled_for_ms >= RESTART_WAIT_MS
}

/// Milliseconds since boot from `/proc/uptime`. The health file stores its deadline on this clock, so the
/// session wrapper (a separate process) can count down without sharing this process's start time.
pub fn uptime_ms() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    let seconds: f64 = text.split_whitespace().next()?.parse().ok()?;
    Some((seconds * 1000.0) as u64)
}

/// Health file body for a declared stall: the absolute restart deadline on the uptime clock.
pub fn health_line(deadline_uptime_ms: u64, limit_ms: u64) -> String {
    format!(
        "not_responding deadline_uptime_ms={deadline_uptime_ms} wait_ms={RESTART_WAIT_MS} limit_ms={limit_ms}\n"
    )
}

/// Announces a stalled main loop without touching the process: one stderr line and the health file. The
/// abort comes only after [`RESTART_WAIT_MS`] more. Silent when no health file is configured.
fn declare_not_responding(stale_ms: u64, limit_ms: u64) {
    let _ = writeln!(
        std::io::stderr(),
        "FLAMEWM-WATCHDOG not_responding thread=main stale_ms={stale_ms} limit_ms={limit_ms} restart_in_ms={RESTART_WAIT_MS} action=wait"
    );
    let Some(path) = HEALTH_FILE.get() else {
        return;
    };
    if let Some(now_uptime) = uptime_ms() {
        let deadline = now_uptime.saturating_add(RESTART_WAIT_MS);
        let _ = std::fs::write(path, health_line(deadline, limit_ms));
    }
}

/// The loop made progress after a declaration: log it and remove the health file, so the wrapper drops the
/// countdown.
fn recover_responsive() {
    let _ = writeln!(
        std::io::stderr(),
        "FLAMEWM-WATCHDOG recovered thread=main action=none"
    );
    clear_health_file();
}

fn clear_health_file() {
    if let Some(path) = HEALTH_FILE.get() {
        let _ = std::fs::remove_file(path);
    }
}

/// Most threads listed in one abort dump. Threads beyond the cap are counted, not listed.
pub const MAX_DUMPED_THREADS: usize = 64;

/// What `/proc/<pid>/task/<tid>/syscall` says about a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyscallState {
    /// The file could not be read (permissions or the thread exited).
    Unreadable,
    /// The thread is running user code.
    Running,
    /// The thread is not inside a system call (`-1 ...` line).
    Idle,
    /// The thread is blocked in system call `nr`; `args` holds the first three arguments.
    Blocked { nr: i64, args: [u64; 3] },
}

/// One thread's state as read from `/proc` during an abort.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadSnapshot {
    pub tid: u64,
    pub comm: String,
    /// Kernel state letter from `stat` (`R`, `S`, `D`, ...), `?` when unreadable.
    pub state: char,
    pub wchan: String,
    pub syscall: SyscallState,
}

/// Extracts the state letter from `/proc/<tid>/stat`. The command name may contain spaces and
/// parentheses, so the state is the first field after the last `)`.
pub fn parse_stat_state(stat: &str) -> char {
    stat.rfind(')')
        .and_then(|end| stat[end + 1..].trim_start().chars().next())
        .unwrap_or('?')
}

/// Parses the `Threads:` count from `/proc/<pid>/status`.
pub fn parse_status_threads(status: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"))
        .and_then(|value| value.trim().parse().ok())
}

fn parse_hex(field: &str) -> Option<u64> {
    u64::from_str_radix(field.trim_start_matches("0x"), 16).ok()
}

/// Parses `/proc/<tid>/syscall`: `running`, or `nr arg0 arg1 ... sp pc`, or `-1 sp pc` when idle.
pub fn parse_syscall(text: &str) -> SyscallState {
    let text = text.trim();
    if text == "running" {
        return SyscallState::Running;
    }
    let mut fields = text.split_whitespace();
    let Some(first) = fields.next() else {
        return SyscallState::Unreadable;
    };
    let Ok(nr) = first.parse::<i64>() else {
        return SyscallState::Unreadable;
    };
    if nr < 0 {
        return SyscallState::Idle;
    }
    let mut args = [0u64; 3];
    for (slot, field) in args.iter_mut().zip(fields) {
        *slot = parse_hex(field).unwrap_or(0);
    }
    SyscallState::Blocked { nr, args }
}

/// Names the system calls that matter for a stalled main loop. Numbers differ per architecture.
pub fn syscall_name(nr: i64) -> Option<&'static str> {
    #[cfg(target_arch = "x86_64")]
    const TABLE: &[(i64, &str)] = &[
        (0, "read"),
        (1, "write"),
        (7, "poll"),
        (23, "select"),
        (202, "futex"),
        (232, "epoll_wait"),
        (270, "pselect6"),
        (271, "ppoll"),
        (281, "epoll_pwait"),
        (441, "epoll_pwait2"),
    ];
    #[cfg(target_arch = "x86")]
    const TABLE: &[(i64, &str)] = &[
        (3, "read"),
        (4, "write"),
        (7, "poll"),
        (82, "select"),
        (240, "futex"),
        (256, "epoll_wait"),
        (308, "pselect6"),
        (309, "ppoll"),
        (319, "epoll_pwait"),
        (441, "epoll_pwait2"),
    ];
    #[cfg(target_arch = "aarch64")]
    const TABLE: &[(i64, &'static str)] = &[
        (63, "read"),
        (64, "write"),
        (73, "ppoll"),
        (22, "epoll_pwait"),
        (72, "pselect6"),
        (98, "futex"),
        (441, "epoll_pwait2"),
    ];
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86", target_arch = "aarch64")))]
    const TABLE: &[(i64, &'static str)] = &[];
    TABLE
        .iter()
        .find(|(number, _)| *number == nr)
        .map(|(_, name)| *name)
}

/// Renders a syscall state for the dump line. Futex calls show the address, op and value.
pub fn format_syscall(state: &SyscallState) -> String {
    match state {
        SyscallState::Unreadable => "unreadable".to_owned(),
        SyscallState::Running => "running".to_owned(),
        SyscallState::Idle => "idle".to_owned(),
        SyscallState::Blocked { nr, args } => match syscall_name(*nr) {
            Some("futex") => format!(
                "futex(uaddr=0x{:x},op=0x{:x},val=0x{:x})",
                args[0], args[1], args[2]
            ),
            Some(name) => format!("{name}(0x{:x},0x{:x},0x{:x})", args[0], args[1], args[2]),
            None => format!("nr={nr}(0x{:x},0x{:x},0x{:x})", args[0], args[1], args[2]),
        },
    }
}

/// One dump line per thread: tid, role, name, state letter, wchan and syscall.
pub fn format_thread_line(snapshot: &ThreadSnapshot, main_tid: u64) -> String {
    let role = if snapshot.tid == main_tid {
        "main"
    } else {
        "worker"
    };
    format!(
        "FLAMEWM-WATCHDOG thread tid={} role={role} comm={} state={} wchan={} syscall={}",
        snapshot.tid,
        snapshot.comm,
        snapshot.state,
        snapshot.wchan,
        format_syscall(&snapshot.syscall)
    )
}

/// Groups threads blocked on the same futex word. Two threads listed under one `uaddr` are
/// waiting on the same lock. Returns `(uaddr, tids)` sorted by address.
pub fn futex_groups(threads: &[ThreadSnapshot]) -> Vec<(u64, Vec<u64>)> {
    let mut pairs: Vec<(u64, u64)> = threads
        .iter()
        .filter_map(|thread| match &thread.syscall {
            SyscallState::Blocked { nr, args } if syscall_name(*nr) == Some("futex") => {
                Some((args[0], thread.tid))
            }
            _ => None,
        })
        .collect();
    pairs.sort_unstable();
    let mut groups: Vec<(u64, Vec<u64>)> = Vec::new();
    for (uaddr, tid) in pairs {
        match groups.last_mut() {
            Some((addr, tids)) if *addr == uaddr => tids.push(tid),
            _ => groups.push((uaddr, vec![tid])),
        }
    }
    groups
}

/// One line per shared futex word, listing the waiting tids.
pub fn format_futex_group(uaddr: u64, tids: &[u64]) -> String {
    use std::fmt::Write as _;

    // Written in place: the previous `Vec<String>` plus `join` allocated one String per waiter.
    let mut line = String::with_capacity(40 + tids.len() * 6);
    let _ = write!(line, "FLAMEWM-WATCHDOG futex uaddr=0x{uaddr:x} waiters=");
    for (index, tid) in tids.iter().enumerate() {
        if index > 0 {
            line.push(',');
        }
        let _ = write!(line, "{tid}");
    }
    line
}

pub(crate) fn read_trimmed(path: &str) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

pub(crate) fn snapshot_thread(tid: u64) -> ThreadSnapshot {
    let base = format!("/proc/self/task/{tid}");
    ThreadSnapshot {
        tid,
        comm: read_trimmed(&format!("{base}/comm")).unwrap_or_else(|| "unreadable".to_owned()),
        state: thread_state_of(tid),
        wchan: read_trimmed(&format!("{base}/wchan")).unwrap_or_else(|| "unreadable".to_owned()),
        syscall: std::fs::read_to_string(format!("{base}/syscall"))
            .map_or(SyscallState::Unreadable, |text| parse_syscall(&text)),
    }
}

/// Lists thread ids of this process, main thread first, capped at [`MAX_DUMPED_THREADS`].
/// Returns the total thread count alongside the listed ids.
pub(crate) fn list_tids(main_tid: u64) -> (usize, Vec<u64>) {
    let mut tids: Vec<u64> = std::fs::read_dir("/proc/self/task")
        .map(|dir| {
            dir.filter_map(Result::ok)
                .filter_map(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .and_then(|n| n.parse::<u64>().ok())
                })
                .collect()
        })
        .unwrap_or_default();
    let total = tids.len();
    tids.sort_unstable_by_key(|tid| (*tid != main_tid, *tid));
    tids.truncate(MAX_DUMPED_THREADS);
    (total, tids)
}

/// Writes the state of every thread, then aborts so DRM master and the logind session are
/// released by the kernel and the supervisor takes over. The abort keeps a core dump. Only reached
/// after the loop stayed stalled for the whole [`RESTART_WAIT_MS`].
fn abort_frozen(stale_ms: u64, limit_ms: u64) -> ! {
    clear_health_file();
    let main_tid = MAIN_TID.load(Ordering::Relaxed);
    let mut err = std::io::stderr();
    let _ = writeln!(
        err,
        "FLAMEWM-WATCHDOG frozen thread=main tid={main_tid} stale_ms={stale_ms} limit_ms={limit_ms} action=abort"
    );
    let status_threads = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| parse_status_threads(&status));
    let (total, tids) = list_tids(main_tid);
    let _ = match status_threads {
        Some(count) => writeln!(
            err,
            "FLAMEWM-WATCHDOG threads status={count} listed={} dumped={}",
            total,
            tids.len()
        ),
        None => writeln!(
            err,
            "FLAMEWM-WATCHDOG threads status=unknown listed={} dumped={}",
            total,
            tids.len()
        ),
    };
    let snapshots: Vec<ThreadSnapshot> = tids.iter().map(|tid| snapshot_thread(*tid)).collect();
    for snapshot in &snapshots {
        let _ = writeln!(err, "{}", format_thread_line(snapshot, main_tid));
    }
    for (uaddr, waiters) in futex_groups(&snapshots) {
        let _ = writeln!(err, "{}", format_futex_group(uaddr, &waiters));
    }
    match std::fs::read_to_string(format!("/proc/self/task/{main_tid}/stack")) {
        Ok(stack) => {
            for line in stack.lines() {
                let _ = writeln!(err, "FLAMEWM-WATCHDOG stack {line}");
            }
        }
        Err(error) => {
            // Kernel stacks are root-only on most systems; the per-thread syscall line above
            // is the fallback that identifies the blocker.
            let _ = writeln!(err, "FLAMEWM-WATCHDOG stack unreadable ({error})");
        }
    }
    let _ = writeln!(
        err,
        "FLAMEWM-WATCHDOG hint=coredumpctl info flamewm-wayland (or coredumpctl gdb flamewm-wayland)"
    );
    let _ = err.flush();
    std::process::abort()
}

/// Thread id of the calling thread, read from `/proc/thread-self` (`PID/task/TID`).
pub(crate) fn current_tid() -> u64 {
    std::fs::read_link("/proc/thread-self")
        .ok()
        .and_then(|link| link.file_name()?.to_str()?.parse::<u64>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> SyscallState {
        SyscallState::Running
    }

    fn blocked(nr: i64) -> SyscallState {
        SyscallState::Blocked { nr, args: [0; 3] }
    }

    /// Architecture-specific poll syscall number.
    #[cfg(target_arch = "aarch64")]
    fn poll_nr() -> i64 {
        73
    }

    #[cfg(target_arch = "x86_64")]
    fn poll_nr() -> i64 {
        7
    }
    #[cfg(target_arch = "x86")]
    fn poll_nr() -> i64 {
        7
    }

    #[test]
    fn fresh_beat_within_limit() {
        // Beat 2 s ago, limit 8 s.
        assert_eq!(
            evaluate(10_000, 8_001, 8_000, false, false, running),
            Verdict::Fresh
        );
    }

    #[test]
    fn stale_beat_past_limit_reports_age() {
        // Beat at 1 ms (stored 2), now 9_002 ms: stale 9_001 ms > 8_000.
        assert_eq!(
            evaluate(9_002, 2, 8_000, false, false, running),
            Verdict::Stale { stale_ms: 9_001 }
        );
    }

    #[test]
    fn exactly_at_limit_is_fresh() {
        assert_eq!(
            evaluate(8_000, 1, 8_000, false, false, running),
            Verdict::Fresh
        );
        assert_eq!(
            evaluate(8_001, 1, 8_000, false, false, running),
            Verdict::Stale { stale_ms: 8_001 }
        );
    }

    #[test]
    fn suspended_session_never_trips() {
        assert_eq!(
            evaluate(60_000, 2, 8_000, true, false, running),
            Verdict::Suspended
        );
        assert_eq!(
            evaluate(60_000, 2, 8_000, true, true, running),
            Verdict::Suspended
        );
    }

    #[test]
    fn zero_limit_disables() {
        assert_eq!(
            evaluate(60_000, 2, 0, false, false, running),
            Verdict::Disabled
        );
        assert_eq!(
            evaluate(60_000, 2, 0, true, false, running),
            Verdict::Disabled
        );
    }

    #[test]
    fn no_beat_yet_during_startup() {
        assert_eq!(
            evaluate(60_000, 0, 8_000, false, false, running),
            Verdict::NoBeatYet
        );
    }

    #[test]
    fn clock_regression_is_not_a_freeze() {
        // Beat stored as 5_001 (beat at 5_000 ms) but the clock reads 4_000 ms.
        assert_eq!(
            evaluate(4_000, 5_001, 8_000, false, false, running),
            Verdict::ClockRegressed
        );
    }

    #[test]
    fn unparked_stale_beat_is_a_freeze_whatever_the_syscall() {
        // Stale 9_001 ms, not parked: abort path even if the thread reads as polling.
        assert_eq!(
            evaluate(9_002, 2, 8_000, false, false, || blocked(poll_nr())),
            Verdict::Stale { stale_ms: 9_001 }
        );
    }

    #[test]
    fn parked_stale_in_poll_is_idle_not_frozen() {
        // Stale 9_001 ms, parked, thread in poll: healthy idle loop.
        assert_eq!(
            evaluate(9_002, 2, 8_000, false, true, || blocked(poll_nr())),
            Verdict::Parked { stale_ms: 9_001 }
        );
    }

    #[test]
    fn parked_stale_with_unreadable_syscall_strikes() {
        // An unreadable syscall file is not proof of an idle poll: it strikes like a non-poll wait.
        let first = evaluate(9_002, 2, 8_000, false, true, || SyscallState::Unreadable);
        assert_eq!(first, Verdict::ParkedStale { stale_ms: 9_001 });
        assert_eq!(next_strikes(0, first), 1);
    }

    #[test]
    fn parked_stale_outside_poll_strikes_and_aborts_on_second_sample() {
        // Futex (202 on x86_64, 98 on aarch64) and read: not a poll-family wait.
        let futex = if cfg!(target_arch = "aarch64") {
            98
        } else {
            202
        };
        let first = evaluate(9_002, 2, 8_000, false, true, || blocked(futex));
        assert_eq!(first, Verdict::ParkedStale { stale_ms: 9_001 });
        let strikes = next_strikes(0, first);
        assert_eq!(strikes, 1);
        assert!(strikes < PARKED_STRIKES_TO_ABORT);
        let second = evaluate(11_002, 2, 8_000, false, true, running);
        let strikes = next_strikes(strikes, second);
        assert_eq!(strikes, 2);
        assert!(strikes >= PARKED_STRIKES_TO_ABORT);
    }

    #[test]
    fn a_poll_sample_resets_the_strikes() {
        let strikes = next_strikes(1, Verdict::Parked { stale_ms: 9_001 });
        assert_eq!(strikes, 0);
        assert_eq!(next_strikes(strikes, Verdict::Fresh), 0);
    }

    #[test]
    fn poll_family_waits_are_recognised() {
        assert!(!is_poll_wait(&SyscallState::Running));
        assert!(!is_poll_wait(&SyscallState::Idle));
        assert!(!is_poll_wait(&SyscallState::Unreadable));
        assert!(!is_poll_wait(&blocked(-5)));
        // epoll_pwait2 is 441 on both architectures.
        assert!(is_poll_wait(&blocked(441)), "epoll_pwait2");
        assert_eq!(syscall_name(441), Some("epoll_pwait2"));
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn x86_64_poll_family_numbers() {
        for nr in [7, 23, 232, 270, 271, 281, 441] {
            assert!(is_poll_wait(&blocked(nr)), "nr {nr}");
        }
        assert!(!is_poll_wait(&blocked(202)), "futex is not a poll wait");
        assert!(!is_poll_wait(&blocked(0)), "read is not a poll wait");
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn aarch64_poll_family_numbers() {
        for nr in [73, 22, 72, 441] {
            assert!(is_poll_wait(&blocked(nr)), "nr {nr}");
        }
        assert!(!is_poll_wait(&blocked(98)), "futex is not a poll wait");
        assert!(!is_poll_wait(&blocked(63)), "read is not a poll wait");
    }

    #[test]
    fn syscall_probe_fixtures() {
        assert_eq!(parse_syscall("running"), SyscallState::Running);
        assert_eq!(parse_syscall("-1 0x7ffd 0x4010"), SyscallState::Idle);
        assert_eq!(parse_syscall("   "), SyscallState::Unreadable);
        assert_eq!(parse_syscall("x 0x1"), SyscallState::Unreadable);
        assert_eq!(
            parse_syscall("7 0x3 0x7ffe 0x20 0x0 0x0 0x0 0x7ffd 0x4010"),
            SyscallState::Blocked {
                nr: 7,
                args: [0x3, 0x7ffe, 0x20],
            }
        );
    }

    #[test]
    fn env_limit_parsing() {
        assert_eq!(limit_from_env(None), DEFAULT_LIMIT_MS);
        assert_eq!(limit_from_env(Some("0")), 0);
        assert_eq!(limit_from_env(Some(" 2500 ")), 2_500);
        assert_eq!(limit_from_env(Some("soon")), DEFAULT_LIMIT_MS);
        assert_eq!(limit_from_env(Some("-1")), DEFAULT_LIMIT_MS);
    }

    #[test]
    fn check_period_is_a_quarter_of_the_limit_clamped_to_one_to_ten_seconds() {
        assert_eq!(check_period_for(8_000), Duration::from_secs(2));
        assert_eq!(check_period_for(2_500), Duration::from_secs(1));
        assert_eq!(check_period_for(1), Duration::from_secs(1));
        assert_eq!(check_period_for(0), Duration::from_secs(1));
        assert_eq!(check_period_for(40_000), Duration::from_secs(10));
        assert_eq!(check_period_for(u64::MAX), Duration::from_secs(10));
    }

    #[test]
    fn stat_state_survives_parentheses_in_comm() {
        assert_eq!(parse_stat_state("2682 (flamewm (main)) S 1 2682"), 'S');
        assert_eq!(parse_stat_state("12 (worker) R 1 12"), 'R');
        assert_eq!(parse_stat_state("13 (flamewm (x)) D 1 13"), 'D');
        assert_eq!(parse_stat_state("garbage"), '?');
    }

    #[test]
    fn uninterruptible_sleep_is_held_only_within_the_bound() {
        // Stale for 60 s in D (swap-in or allocation wait): held, not declared.
        assert!(uninterruptible_hold('D', 60_000));
        // The bound itself and beyond: the normal declaration and abort apply.
        assert!(!uninterruptible_hold('D', UNINTERRUPTIBLE_MAX_MS));
        assert!(!uninterruptible_hold('D', UNINTERRUPTIBLE_MAX_MS + 1));
        assert!(uninterruptible_hold('D', UNINTERRUPTIBLE_MAX_MS - 1));
    }

    #[test]
    fn other_states_are_never_held() {
        for state in ['R', 'S', 'T', 'Z', '?'] {
            assert!(!uninterruptible_hold(state, 1), "state {state}");
        }
    }

    #[test]
    fn status_threads_count_is_parsed() {
        let status = "Name:\tflamewm\nThreads:\t17\nVmRSS:\t100 kB\n";
        assert_eq!(parse_status_threads(status), Some(17));
        assert_eq!(parse_status_threads("Name:\tx\n"), None);
    }

    #[test]
    fn syscall_file_variants_are_parsed() {
        assert_eq!(parse_syscall("running\n"), SyscallState::Running);
        assert_eq!(parse_syscall("-1 0x7ffd 0x4010\n"), SyscallState::Idle);
        assert_eq!(parse_syscall(""), SyscallState::Unreadable);
        assert_eq!(
            parse_syscall("202 0x7f00dead0 0x80 0x2 0x0 0x0 0x0 0x7ffd 0x4010"),
            SyscallState::Blocked {
                nr: 202,
                args: [0x0007_f00d_ead0, 0x80, 0x2],
            }
        );
    }

    #[test]
    fn futex_waiters_on_one_word_are_grouped() {
        let blocked = |tid, uaddr| ThreadSnapshot {
            tid,
            comm: "t".to_owned(),
            state: 'S',
            wchan: "futex_do_wait".to_owned(),
            syscall: SyscallState::Blocked {
                nr: futex_nr(),
                args: [uaddr, 0x80, 0],
            },
        };
        let threads = vec![blocked(30, 0x20), blocked(10, 0x10), blocked(20, 0x10)];
        let groups = futex_groups(&threads);
        assert_eq!(groups, vec![(0x10, vec![10, 20]), (0x20, vec![30])]);
        assert_eq!(
            format_futex_group(0x10, &[10, 20]),
            "FLAMEWM-WATCHDOG futex uaddr=0x10 waiters=10,20"
        );
    }

    #[cfg(target_arch = "x86_64")]
    fn futex_nr() -> i64 {
        202
    }

    #[cfg(target_arch = "aarch64")]
    fn futex_nr() -> i64 {
        98
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    fn futex_nr() -> i64 {
        -1
    }

    #[test]
    fn thread_line_names_role_and_blocker() {
        let snapshot = ThreadSnapshot {
            tid: 2682,
            comm: "flamewm-wayland".to_owned(),
            state: 'S',
            wchan: "futex_do_wait".to_owned(),
            syscall: SyscallState::Blocked {
                nr: futex_nr(),
                args: [0xabc, 0x80, 1],
            },
        };
        let line = format_thread_line(&snapshot, 2682);
        assert!(line.contains("tid=2682 role=main"), "{line}");
        assert!(line.contains("state=S wchan=futex_do_wait"), "{line}");
        if futex_nr() == 202 || futex_nr() == 98 {
            assert!(
                line.contains("futex(uaddr=0xabc,op=0x80,val=0x1)"),
                "{line}"
            );
        }
        let worker = format_thread_line(&snapshot, 1);
        assert!(worker.contains("role=worker"), "{worker}");
        assert_eq!(format_syscall(&SyscallState::Unreadable), "unreadable");
    }

    #[test]
    fn restart_waits_the_full_window_after_a_declaration() {
        assert!(!restart_due(0));
        assert!(!restart_due(RESTART_WAIT_MS - 1));
        assert!(restart_due(RESTART_WAIT_MS));
    }

    #[test]
    fn health_line_carries_the_absolute_deadline_and_the_wait() {
        assert_eq!(
            health_line(123_456, 15_000),
            "not_responding deadline_uptime_ms=123456 wait_ms=30000 limit_ms=15000\n"
        );
    }

    #[test]
    fn beat_moves_the_heartbeat_forward() {
        beat();
        let stored = HEARTBEAT.load(Ordering::Relaxed);
        assert!(stored >= 1, "beat must store a non-zero value");
        assert_eq!(
            evaluate(
                elapsed_ms(),
                stored,
                DEFAULT_LIMIT_MS,
                false,
                false,
                running
            ),
            Verdict::Fresh
        );
    }
}
