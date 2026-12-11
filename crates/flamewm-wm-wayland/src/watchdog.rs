//! Main-loop heartbeat watchdog.
//!
//! The event loop stores a monotonic millisecond heartbeat once per dispatch iteration (a single
//! relaxed atomic store). A dedicated thread checks it every quarter of the limit (1..=10 s).
//! When the heartbeat is older than the limit while the session is not intentionally suspended,
//! the thread writes the frozen main thread's state to stderr and aborts the process: that
//! releases DRM master and the logind session, so the session supervisor or display manager can
//! take the seat back.
//!
//! `FLAMEWM_WATCHDOG_MS` overrides the limit in milliseconds; `0` disables the watchdog.

use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Stale heartbeat limit used when `FLAMEWM_WATCHDOG_MS` is unset or unparsable.
pub const DEFAULT_LIMIT_MS: u64 = 8_000;
/// Main-loop beat cadence: the event loop timer that refreshes the heartbeat while idle. It is
/// not the watchdog thread's period; see [`check_period_for`].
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
    /// The last beat is older than the limit.
    Stale { stale_ms: u64 },
}

/// Pure staleness decision.
///
/// `last_beat` is the raw stored heartbeat (`elapsed_ms + 1`, `0` for none), `now_ms` is the
/// current elapsed milliseconds on the same clock.
pub fn evaluate(now_ms: u64, last_beat: u64, limit_ms: u64, suspended: bool) -> Verdict {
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
    if stale_ms > limit_ms {
        Verdict::Stale { stale_ms }
    } else {
        Verdict::Fresh
    }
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
    loop {
        std::thread::sleep(period);
        let verdict = evaluate(
            elapsed_ms(),
            HEARTBEAT.load(Ordering::Relaxed),
            limit,
            SUSPENDED.load(Ordering::Relaxed),
        );
        match verdict {
            Verdict::Fresh => {}
            Verdict::Stale { stale_ms } => abort_frozen(stale_ms, limit),
            Verdict::Disabled
            | Verdict::NoBeatYet
            | Verdict::Suspended
            | Verdict::ClockRegressed => {}
        }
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
    const TABLE: &[(i64, &'static str)] = &[
        (0, "read"),
        (1, "write"),
        (7, "poll"),
        (202, "futex"),
        (232, "epoll_wait"),
        (271, "ppoll"),
    ];
    #[cfg(target_arch = "aarch64")]
    const TABLE: &[(i64, &'static str)] = &[
        (63, "read"),
        (64, "write"),
        (73, "ppoll"),
        (22, "epoll_pwait"),
        (98, "futex"),
    ];
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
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
    let waiters: Vec<String> = tids.iter().map(u64::to_string).collect();
    format!(
        "FLAMEWM-WATCHDOG futex uaddr=0x{uaddr:x} waiters={}",
        waiters.join(",")
    )
}

fn read_trimmed(path: &str) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

fn snapshot_thread(tid: u64) -> ThreadSnapshot {
    let base = format!("/proc/self/task/{tid}");
    ThreadSnapshot {
        tid,
        comm: read_trimmed(&format!("{base}/comm")).unwrap_or_else(|| "unreadable".to_owned()),
        state: std::fs::read_to_string(format!("{base}/stat"))
            .map(|stat| parse_stat_state(&stat))
            .unwrap_or('?'),
        wchan: read_trimmed(&format!("{base}/wchan")).unwrap_or_else(|| "unreadable".to_owned()),
        syscall: std::fs::read_to_string(format!("{base}/syscall"))
            .map(|text| parse_syscall(&text))
            .unwrap_or(SyscallState::Unreadable),
    }
}

/// Lists thread ids of this process, main thread first, capped at [`MAX_DUMPED_THREADS`].
/// Returns the total thread count alongside the listed ids.
fn list_tids(main_tid: u64) -> (usize, Vec<u64>) {
    let mut tids: Vec<u64> = std::fs::read_dir("/proc/self/task")
        .map(|dir| {
            dir.filter_map(|entry| entry.ok())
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
/// released by the kernel and the supervisor takes over. The abort keeps a core dump.
fn abort_frozen(stale_ms: u64, limit_ms: u64) -> ! {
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
fn current_tid() -> u64 {
    std::fs::read_link("/proc/thread-self")
        .ok()
        .and_then(|link| {
            link.file_name()
                .and_then(|name| name.to_str().map(str::to_owned))
        })
        .and_then(|name| name.parse::<u64>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_beat_within_limit() {
        // Beat 2 s ago, limit 8 s.
        assert_eq!(evaluate(10_000, 8_001, 8_000, false), Verdict::Fresh);
    }

    #[test]
    fn stale_beat_past_limit_reports_age() {
        // Beat at 1 ms (stored 2), now 9_002 ms: stale 9_001 ms > 8_000.
        assert_eq!(
            evaluate(9_002, 2, 8_000, false),
            Verdict::Stale { stale_ms: 9_001 }
        );
    }

    #[test]
    fn exactly_at_limit_is_fresh() {
        assert_eq!(evaluate(8_000, 1, 8_000, false), Verdict::Fresh);
        assert_eq!(
            evaluate(8_001, 1, 8_000, false),
            Verdict::Stale { stale_ms: 8_001 }
        );
    }

    #[test]
    fn suspended_session_never_trips() {
        assert_eq!(evaluate(60_000, 2, 8_000, true), Verdict::Suspended);
    }

    #[test]
    fn zero_limit_disables() {
        assert_eq!(evaluate(60_000, 2, 0, false), Verdict::Disabled);
        assert_eq!(evaluate(60_000, 2, 0, true), Verdict::Disabled);
    }

    #[test]
    fn no_beat_yet_during_startup() {
        assert_eq!(evaluate(60_000, 0, 8_000, false), Verdict::NoBeatYet);
    }

    #[test]
    fn clock_regression_is_not_a_freeze() {
        // Beat stored as 5_001 (beat at 5_000 ms) but the clock reads 4_000 ms.
        assert_eq!(
            evaluate(4_000, 5_001, 8_000, false),
            Verdict::ClockRegressed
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
        assert_eq!(parse_stat_state("garbage"), '?');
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
                args: [0x7f00dead0, 0x80, 0x2],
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
    fn beat_moves_the_heartbeat_forward() {
        beat();
        let stored = HEARTBEAT.load(Ordering::Relaxed);
        assert!(stored >= 1, "beat must store a non-zero value");
        assert_eq!(
            evaluate(elapsed_ms(), stored, DEFAULT_LIMIT_MS, false),
            Verdict::Fresh
        );
    }
}
