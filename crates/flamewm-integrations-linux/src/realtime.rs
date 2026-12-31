//! Scheduling priority of the `FlameWM` shell, modelled on `KWin`.
//!
//! The shell's main thread (compositor and libinput) asks for, in order: real-time scheduling
//! through `RealtimeKit` (`MakeThreadRealtime`), a high-priority nice value through `RealtimeKit`
//! (`MakeThreadHighPriority`), then a direct `setpriority` when `RLIMIT_NICE` allows it. Each rung
//! degrades to the next and the last one is `Denied`: startup never fails for a refused rung, and
//! the outcome is reported in one line by [`Boost::line`].
//!
//! Real-time is granted to the shell's main thread only. `RealtimeKit` applies `SCHED_RESET_ON_FORK`
//! and its own `RLIMIT_RTTIME` watchdog, and the priority is low, so a runaway thread cannot starve
//! the machine. Children are not boosted: [`reset_child_priority`] puts every launched program back
//! at nice 0 and `oom_score_adj` 0 before `exec`. Only the shell keeps the boost and the OOM shield.
//! The shell and desktop components and `XWayland` are the exception: the compositor starts them
//! without a reset, so they inherit its boost, and [`boost_process_threads`] raises `XWayland`'s threads.

use std::io;
use std::time::Duration;

use flamewm_api::child_wait;
use flamewm_dbus_reactor::{BusKind, BusPump, Message};
use rustix::fs::{Mode, OFlags};
use rustix::process::{Resource, Rlimit, getrlimit, setpriority_process, setrlimit};
use rustix::thread::gettid;

const RTKIT_DEST: &str = "org.freedesktop.RealtimeKit1";
const RTKIT_PATH: &str = "/org/freedesktop/RealtimeKit1";
const RTKIT_IFACE: &str = "org.freedesktop.RealtimeKit1";
const RTKIT_TIMEOUT: Duration = Duration::from_millis(500);

/// `SCHED_RR` priority asked of `RealtimeKit`. Deliberately low: it only has to beat ordinary work.
pub const REALTIME_PRIORITY: u32 = 5;
/// Nice value asked for when real-time is refused. A boost, not a real-time class.
pub const SHELL_NICE: i32 = -15;
/// `oom_score_adj` of the shell: the OOM killer picks launched programs before the desktop.
pub const SHELL_OOM_SCORE_ADJ: i32 = -900;
/// `RLIMIT_RTTIME` ceiling, in microseconds, for a real-time shell. The kernel counts real-time CPU
/// time since the last blocking call. The limit is soft and hard at once, so reaching it delivers
/// `SIGKILL` (not a stop): a real-time main thread that runs this long without sleeping, for example
/// a slow startup burst, takes the whole compositor down. The watchdog is therefore opt-in.
pub const RTTIME_LIMIT_US: u64 = 200_000;

/// Pure form of the `FLAMEWM_RTTIME_WATCHDOG` switch: only `1` installs the watchdog.
#[must_use]
pub fn rttime_watchdog_from_env(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Whether `FLAMEWM_RTTIME_WATCHDOG=1` asked for the `RLIMIT_RTTIME` watchdog. Off by default.
fn rttime_watchdog_enabled() -> bool {
    rttime_watchdog_from_env(std::env::var("FLAMEWM_RTTIME_WATCHDOG").ok().as_deref())
}

/// The rung that was granted. Ordered from strongest to none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rung {
    Realtime,
    HighNice,
    DirectNice,
    Denied,
}

/// Pure ladder: which rung the shell gets from what each attempt reported.
///
/// `realtime_ok` is `RealtimeKit`'s `MakeThreadRealtime` answer, `high_ok` its
/// `MakeThreadHighPriority` answer (asked only when real-time was refused), `direct_nice_ok` whether
/// `RLIMIT_NICE` lets this process set [`SHELL_NICE`] itself.
#[must_use]
pub const fn choose_rung(realtime_ok: bool, high_ok: bool, direct_nice_ok: bool) -> Rung {
    if realtime_ok {
        Rung::Realtime
    } else if high_ok {
        Rung::HighNice
    } else if direct_nice_ok {
        Rung::DirectNice
    } else {
        Rung::Denied
    }
}

/// Lowest nice value the process may set, from the `RLIMIT_NICE` soft limit (`20 - limit`, the
/// kernel's encoding). `None` is unlimited.
#[must_use]
pub fn nice_floor(soft_limit: Option<u64>) -> i32 {
    match soft_limit {
        None => -20,
        Some(limit) => {
            let floor = 20 - i64::try_from(limit).unwrap_or(i64::MAX);
            floor.clamp(-20, 19) as i32
        }
    }
}

/// Whether a soft `RLIMIT_NICE` lets the process reach `target`.
#[must_use]
pub fn can_reach_nice(target: i32, soft_limit: Option<u64>) -> bool {
    target >= nice_floor(soft_limit)
}

/// What the shell's main thread ended up with, for the one-line startup report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Boost {
    pub rung: Rung,
    /// Whether the OOM shield was written (lowering `oom_score_adj` needs a capability).
    pub oom_shield: bool,
    /// Whether the `RLIMIT_RTTIME` watchdog was installed (only ever with real-time).
    pub rttime_guard: bool,
}

impl Boost {
    /// The single startup line: what was granted, so a sluggish session can be diagnosed from the log.
    #[must_use]
    pub fn line(self) -> String {
        let grant = match self.rung {
            Rung::Realtime => format!("realtime SCHED_RR prio={REALTIME_PRIORITY}"),
            Rung::HighNice => format!("nice={SHELL_NICE} via rtkit"),
            Rung::DirectNice => format!("nice={SHELL_NICE} direct"),
            Rung::Denied => "default priority (denied)".to_owned(),
        };
        let watchdog = if self.rttime_guard {
            format!("; rttime={}ms", RTTIME_LIMIT_US / 1000)
        } else {
            String::new()
        };
        let oom = if self.oom_shield {
            format!("oom_score_adj={SHELL_OOM_SCORE_ADJ}")
        } else {
            "oom_score_adj unchanged (denied)".to_owned()
        };
        format!("flamewm: shell scheduling {grant}{watchdog}; {oom}")
    }
}

/// The `RLIMIT_RTTIME` value to install given the process's current hard limit (`None` is
/// unlimited). An unprivileged process may lower its hard limit but never raise it, so the result is
/// the smaller of the two; a lower limit already in place (from `RealtimeKit`) is kept.
#[must_use]
pub fn rttime_guard_limit(current_hard: Option<u64>) -> u64 {
    current_hard.map_or(RTTIME_LIMIT_US, |hard| hard.min(RTTIME_LIMIT_US))
}

/// Installs the real-time watchdog on this process. Real-time is per thread, but `RLIMIT_RTTIME`
/// is per process, so it covers every real-time thread the shell owns. Returns `false` on refusal.
fn install_rttime_guard() -> bool {
    let limit = rttime_guard_limit(getrlimit(Resource::Rttime).maximum);
    setrlimit(
        Resource::Rttime,
        Rlimit {
            current: Some(limit),
            maximum: Some(limit),
        },
    )
    .is_ok()
}

/// Asks `RealtimeKit` for one thread priority over the system bus. `false` on any refusal or error.
fn rtkit_grant(pump: &BusPump, method: &str, tid: u64, arg: RtkitArg) -> bool {
    let Ok(message) = Message::new_method_call(RTKIT_DEST, RTKIT_PATH, RTKIT_IFACE, method) else {
        return false;
    };
    let message = match arg {
        RtkitArg::Realtime(priority) => message.append2(tid, priority),
        RtkitArg::Nice(nice) => message.append2(tid, nice),
    };
    pump.call(message, RTKIT_TIMEOUT).is_ok()
}

/// The argument type each `RealtimeKit` method takes: `t`+`u` for real-time, `t`+`i` for nice.
enum RtkitArg {
    Realtime(u32),
    Nice(i32),
}

/// Asks `RealtimeKit` for real-time priority for the calling thread only. Unlike
/// [`boost_shell_thread`] it sets no OOM shield, no nice fallback and no rttime guard, because those
/// are process-wide. `false` on any refusal, so the caller keeps its current priority.
#[must_use]
pub fn boost_calling_thread_realtime() -> bool {
    let tid = u64::try_from(gettid().as_raw_nonzero().get()).unwrap_or(0);
    let Ok(pump) = BusPump::connect(BusKind::System) else {
        return false;
    };
    rtkit_grant(
        &pump,
        "MakeThreadRealtime",
        tid,
        RtkitArg::Realtime(REALTIME_PRIORITY),
    )
}

/// Boosts the calling thread along the ladder and sets the OOM shield. Never fails: every refusal
/// is a rung, not an error. Call once, from the shell's main thread, before the event loop runs.
#[must_use]
pub fn boost_shell_thread() -> Boost {
    let tid = u64::try_from(gettid().as_raw_nonzero().get()).unwrap_or(0);
    // `RealtimeKit` refuses real-time to a process with no `RLIMIT_RTTIME`, so the opt-in
    // watchdog must be installed before asking.
    let guarded = rttime_watchdog_enabled() && install_rttime_guard();
    let pump = BusPump::connect(BusKind::System).ok();
    let (realtime_ok, high_ok) = match pump.as_ref() {
        Some(pump) => {
            let realtime_ok = rtkit_grant(
                pump,
                "MakeThreadRealtime",
                tid,
                RtkitArg::Realtime(REALTIME_PRIORITY),
            );
            let high_ok = !realtime_ok
                && rtkit_grant(
                    pump,
                    "MakeThreadHighPriority",
                    tid,
                    RtkitArg::Nice(SHELL_NICE),
                );
            (realtime_ok, high_ok)
        }
        None => (false, false),
    };
    let soft = soft_nice_limit();
    let direct_ok = !realtime_ok && !high_ok && can_reach_nice(SHELL_NICE, soft);
    let rung = choose_rung(realtime_ok, high_ok, direct_ok);
    if rung == Rung::DirectNice {
        // A refused direct call is the `Denied` rung, reported by the line; nothing else to do.
        let _ = setpriority_process(Some(gettid()), SHELL_NICE);
    }
    let rttime_guard = rung == Rung::Realtime && guarded;
    let oom_shield = write_oom_score_adj(SHELL_OOM_SCORE_ADJ).is_ok();
    Boost {
        rung,
        oom_shield,
        rttime_guard,
    }
}

/// Soft `RLIMIT_NICE`, or `None` when the limit is unlimited or unreadable (then the direct rung
/// is tried and the kernel answers).
fn soft_nice_limit() -> Option<u64> {
    getrlimit(Resource::Nice).current
}

/// Writes `oom_score_adj` for the calling process. Lowering it needs `CAP_SYS_RESOURCE`; a refusal
/// is returned, never panicked on.
fn write_oom_score_adj(value: i32) -> io::Result<()> {
    use rustix::io::write;
    let fd = rustix::fs::open(
        "/proc/self/oom_score_adj",
        OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    let text = format!("{value}\n");
    write(&fd, text.as_bytes())
        .map(|_| ())
        .map_err(io::Error::from)
}

/// Resets a freshly spawned child to nice 0 and `oom_score_adj` 0. Called by the parent right after
/// `spawn`, with the child's pid.
///
/// Both values are inherited across `fork`, so without this every launched program would run at the
/// shell's boost and be shielded from the OOM killer. Lowering the priority of a child is always
/// allowed, and so is raising its OOM score, so no capability is needed. The child may run for a
/// few microseconds at the boost before `exec`; that is the only window, and real-time children are
/// already reset by the kernel (`SCHED_RESET_ON_FORK`). Safe code only: the workspace forbids
/// `unsafe`, which rules out a `pre_exec` hook.
///
/// The reset is a transaction: [`Ok`] means both fields are at their default, and an [`Err`] means
/// the child is left exactly as it was. `nice` is applied first; if the later, capability-gated
/// `oom_score_adj` write is refused, the previous `nice` is restored (increasing `nice` is always
/// allowed), so a caller never sees a half-reset child. A caller that only logs the error can
/// therefore treat it as "nothing changed".
pub fn reset_child_priority(pid: u32) -> io::Result<()> {
    let raw = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| io::Error::other("child pid is not valid"))?;
    // Read both fields before touching anything: they are the values a refused reset restores.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let nice =
        nice_from_stat(&stat).ok_or_else(|| io::Error::other("child stat has no nice field"))?;
    let oom_path = format!("/proc/{pid}/oom_score_adj");
    let oom = std::fs::read_to_string(&oom_path)?;
    // Change only what differs from the default. An unprivileged parent cannot raise a value it
    // lowered for the child only when the kernel refuses, so a refusal is reported as the error
    // (`PermissionDenied`) and never panics.
    if nice != 0
        && let Err(error) = setpriority_process(Some(raw), 0)
    {
        return Err(io::Error::from(error));
    }
    if oom.trim() != "0"
        && let Err(error) = std::fs::write(&oom_path, "0\n")
    {
        // Roll the `nice` change back so the documented "refused means unchanged" contract holds.
        if nice != 0 {
            let _ = setpriority_process(Some(raw), nice);
        }
        return Err(error);
    }
    Ok(())
}

/// The `nice` value (field 19) of a `/proc/<pid>/stat` line. The command name may contain spaces
/// and parentheses, so parsing starts after the last `)`.
#[must_use]
pub fn nice_from_stat(stat: &str) -> Option<i32> {
    let after_comm = &stat[stat.rfind(')')? + 1..];
    // Token 0 after `)` is the state (field 3), so `nice` (field 19) is token 16.
    after_comm.split_whitespace().nth(16)?.parse().ok()
}

/// The scheduling policy (field 41) of a `/proc/<pid>/stat` line. `0` is `SCHED_OTHER`.
#[must_use]
pub fn policy_from_stat(stat: &str) -> Option<u32> {
    let after_comm = &stat[stat.rfind(')')? + 1..];
    // Token 0 after `)` is field 3, so the policy (field 41) is token 38.
    after_comm.split_whitespace().nth(38)?.parse().ok()
}

/// Raises every `SCHED_OTHER` thread of `pid` running at a higher nice value than [`SHELL_NICE`].
/// Real-time and idle threads are left alone. Returns how many threads were raised. Lowering nice
/// needs only the soft `RLIMIT_NICE`, which the user already holds, so a refusal is skipped.
pub fn boost_process_threads(pid: u32) -> usize {
    if !can_reach_nice(SHELL_NICE, soft_nice_limit()) {
        return 0;
    }
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return 0;
    };
    let mut raised = 0;
    for task in tasks.flatten() {
        let Some(tid) = task
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
            .and_then(rustix::process::Pid::from_raw)
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(task.path().join("stat")) else {
            continue;
        };
        let ordinary = policy_from_stat(&stat) == Some(0);
        let above_boost = nice_from_stat(&stat).is_some_and(|nice| nice > SHELL_NICE);
        if ordinary && above_boost && setpriority_process(Some(tid), SHELL_NICE).is_ok() {
            raised += 1;
        }
    }
    raised
}

/// Pids of this process's direct children whose command name is `comm`, found through `/proc`.
#[must_use]
pub fn child_pids_named(comm: &str) -> Vec<u32> {
    let me = std::process::id();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let open = stat.find('(')?;
            let close = stat.rfind(')')?;
            // Token 1 after `)` is the parent pid (field 4).
            let parent: u32 = stat[close + 1..].split_whitespace().nth(1)?.parse().ok()?;
            (parent == me && &stat[open + 1..close] == comm).then_some(pid)
        })
        .collect()
}

/// Spawns a user-facing program at default priority. Use for apps the user launched from a shell
/// surface; a shell helper keeps the boost and is spawned directly.
pub fn spawn_user_program(command: &mut std::process::Command) -> io::Result<std::process::Child> {
    let child = command.spawn()?;
    if let Err(error) = reset_child_priority(child.id()) {
        eprintln!("flamewm-integrations-linux: user program priority not reset: {error}");
    }
    Ok(child)
}

/// Upper bound on children parked for a later reaper to sweep.
const PENDING_REAP_LIMIT: usize = 64;
/// How long a child is sampled when no reaper thread could be started.
const REAP_FALLBACK_GRACE: Duration = Duration::from_millis(250);
/// Step between samples of a child that may have exited. Coarse on purpose: the grace bounds the
/// wait, and a thread that could not be spawned is a rare, one-shot fallback.
const REAP_FALLBACK_POLL: Duration = Duration::from_millis(25);

/// Children whose reaper thread could not be started, swept by the next successful launch.
static PENDING_REAP: std::sync::Mutex<Vec<std::process::Child>> = std::sync::Mutex::new(Vec::new());

/// Reaps parked children that have exited, keeping the ones still running.
fn sweep_pending_reaps() {
    let mut pending = PENDING_REAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    pending.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
}

/// Parks a still-running child for the next successful launch to sweep.
fn park_pending_reap(child: std::process::Child) {
    let mut pending = PENDING_REAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    park_into(&mut pending, child, |mut oldest| {
        // A waiter thread reaps the evicted child so it never lingers as a zombie. `Builder::spawn`
        // reports thread exhaustion as `Err`; `thread::spawn` would panic here, under the lock.
        let _ = std::thread::Builder::new()
            .name("flamewm-reap-overflow".into())
            .spawn(move || {
                let _ = oldest.wait();
            });
    });
}

/// Keeps `pending` within `PENDING_REAP_LIMIT`, handing each evicted item to `hand_off`. If
/// `hand_off` cannot start a waiter, it drops the item unreaped instead of panicking the caller.
fn park_into<T>(pending: &mut Vec<T>, item: T, mut hand_off: impl FnMut(T)) {
    while pending.len() >= PENDING_REAP_LIMIT {
        hand_off(pending.remove(0));
    }
    pending.push(item);
}

/// Spawns a user-facing program whose `Child` the caller discards, reaping it when it exits.
/// Dropping a `Child` does not reap it, so a caller that keeps no handle must hand it to a waiter;
/// otherwise every launched program stays a zombie until the shell exits. Returns the child pid.
pub fn spawn_user_program_reaped(command: &mut std::process::Command) -> io::Result<u32> {
    let child = spawn_user_program(command)?;
    let pid = child.id();
    sweep_pending_reaps();
    // A failed thread start hands the child back instead of dropping it unreaped; the program
    // itself did launch either way.
    if let Err(mut child) = child_wait::reap_on_thread(child, format!("flamewm-reap-{pid}")) {
        // No thread could be started: sample briefly so a just-exited program is usually
        // reaped, then park the handle for the next successful launch to sweep.
        let deadline = std::time::Instant::now() + REAP_FALLBACK_GRACE;
        while std::time::Instant::now() < deadline {
            match child.try_wait() {
                Ok(None) => std::thread::sleep(REAP_FALLBACK_POLL),
                _ => return Ok(pid),
            }
        }
        park_pending_reap(child);
    }
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `RealtimeKit`'s real-time answer wins; the nice rung is asked for only when real-time is refused.
    #[test]
    fn ladder_prefers_realtime_then_high_nice_then_direct() {
        assert_eq!(choose_rung(true, false, false), Rung::Realtime);
        assert_eq!(choose_rung(true, true, true), Rung::Realtime);
        assert_eq!(choose_rung(false, true, false), Rung::HighNice);
        assert_eq!(choose_rung(false, false, true), Rung::DirectNice);
    }

    /// A shell with no bus, no capability and no rlimit runs at default priority and says so.
    #[test]
    fn denied_everywhere_degrades_to_default_priority() {
        assert_eq!(choose_rung(false, false, false), Rung::Denied);
        let line = Boost {
            rung: Rung::Denied,
            oom_shield: false,
            rttime_guard: false,
        }
        .line();
        assert!(line.contains("default priority (denied)"), "{line}");
        assert!(line.contains("oom_score_adj unchanged"), "{line}");
    }

    /// The startup line names the granted rung and the OOM outcome in one line.
    #[test]
    fn startup_line_names_the_grant() {
        let line = Boost {
            rung: Rung::Realtime,
            oom_shield: true,
            rttime_guard: false,
        }
        .line();
        assert_eq!(
            line,
            "flamewm: shell scheduling realtime SCHED_RR prio=5; oom_score_adj=-900"
        );
        assert!(!line.contains('\n'));
    }

    /// The watchdog is named in the line only when it was installed, so a log shows what is armed.
    #[test]
    fn startup_line_names_the_watchdog_when_armed() {
        let line = Boost {
            rung: Rung::Realtime,
            oom_shield: true,
            rttime_guard: true,
        }
        .line();
        assert_eq!(
            line,
            "flamewm: shell scheduling realtime SCHED_RR prio=5; rttime=200ms; oom_score_adj=-900"
        );
    }

    /// The watchdog never raises a hard limit (unprivileged processes cannot): unlimited and any
    /// higher limit become the ceiling, a lower limit already in place is kept.
    #[test]
    fn rttime_guard_only_ever_lowers() {
        assert_eq!(rttime_guard_limit(None), RTTIME_LIMIT_US);
        assert_eq!(rttime_guard_limit(Some(u64::MAX)), RTTIME_LIMIT_US);
        assert_eq!(rttime_guard_limit(Some(5_000_000)), RTTIME_LIMIT_US);
        assert_eq!(rttime_guard_limit(Some(50_000)), 50_000);
    }

    /// The watchdog is opt-in: unset, empty and any value but `1` leave the kernel limit alone.
    #[test]
    fn rttime_watchdog_is_opt_in() {
        assert!(!rttime_watchdog_from_env(None));
        assert!(!rttime_watchdog_from_env(Some("")));
        assert!(!rttime_watchdog_from_env(Some("0")));
        assert!(!rttime_watchdog_from_env(Some("true")));
        assert!(rttime_watchdog_from_env(Some("1")));
    }

    /// The kernel encodes `RLIMIT_NICE` as `20 - nice`: an unlimited or 40-soft limit reaches -20,
    /// a zero limit cannot go below 20, and a limit of 20 reaches nice 0 only.
    #[test]
    fn nice_floor_follows_rlimit_encoding() {
        assert_eq!(nice_floor(None), -20);
        assert_eq!(nice_floor(Some(40)), -20);
        assert_eq!(nice_floor(Some(20)), 0);
        assert_eq!(nice_floor(Some(0)), 19);
        assert!(can_reach_nice(SHELL_NICE, Some(40)));
        assert!(!can_reach_nice(SHELL_NICE, Some(20)));
        assert!(can_reach_nice(0, Some(20)));
    }

    /// Reads `(nice, oom_score_adj)` of a live child.
    fn child_values(pid: u32) -> (i32, i32) {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("child stat");
        let nice = nice_from_stat(&stat).expect("nice field");
        let oom = std::fs::read_to_string(format!("/proc/{pid}/oom_score_adj"))
            .expect("child oom")
            .trim()
            .parse()
            .expect("oom integer");
        (nice, oom)
    }

    /// Whatever the privilege, a reset ends in one of two states: fully reset to defaults (success),
    /// or unchanged (refused). It never leaves a child half-lowered, and a refusal is an error.
    #[test]
    fn children_get_reset_priority_not_the_shells() {
        use std::process::Command;
        // `nice` is per-thread and inherited across `fork`: pin this fresh thread to a boosted nice
        // so the spawned child's `before` does not depend on whatever priority the harness thread
        // happened to carry, and other tests' `nice` writes cannot leak into this one.
        let handle = std::thread::spawn(|| {
            setpriority_process(Some(gettid()), 5).expect("raising nice needs no capability");
            let mut child = Command::new("sleep").arg("5").spawn().expect("sleep runs");
            let before = child_values(child.id());
            let result = reset_child_priority(child.id());
            let after = child_values(child.id());
            child.kill().ok();
            child.wait().ok();
            (before, result, after)
        });
        let (before, result, after) = handle.join().expect("thread");
        match result {
            Ok(()) => assert_eq!(after, (0, 0), "success means fully reset"),
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
                assert_eq!(after, before, "a refused reset changes nothing");
            }
        }
    }

    /// A child at default values is already reset: the call succeeds without a privileged write.
    /// Runs in a fresh thread so the test thread's own nice is not inherited from another test.
    #[test]
    fn child_at_default_priority_resets_cleanly() {
        use std::process::Command;
        let handle = std::thread::spawn(|| {
            let _ = setpriority_process(Some(gettid()), 0);
            let mut child = Command::new("sleep").arg("5").spawn().expect("sleep runs");
            let before = child_values(child.id());
            let result = reset_child_priority(child.id());
            child.kill().ok();
            child.wait().ok();
            (before, result)
        });
        let (before, result) = handle.join().expect("thread");
        if before == (0, 0) {
            assert!(
                result.is_ok(),
                "nothing to lower, so the reset must succeed"
            );
        }
    }

    /// Refusing to lower a boost is an error, not a panic: the shell's launch path only logs it.
    #[test]
    fn refused_reset_is_an_error_not_a_panic() {
        use std::process::Command;
        let handle = std::thread::spawn(|| {
            setpriority_process(Some(gettid()), 5).expect("raising nice needs no capability");
            let mut child = Command::new("sleep").arg("5").spawn().expect("sleep runs");
            let result = reset_child_priority(child.id());
            child.kill().ok();
            child.wait().ok();
            result
        });
        if let Err(error) = handle.join().expect("thread") {
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        }
    }

    /// The stat parser takes field 19 even when the command name holds spaces and parentheses.
    #[test]
    fn nice_field_parses_past_a_tricky_command_name() {
        let stat = "123 (my (odd) name) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 7 -10 1 0 0";
        assert_eq!(nice_from_stat(stat), Some(-10));
    }

    /// Past the cap, the oldest parked child is handed off first and the queue stays bounded.
    #[test]
    fn park_into_hands_off_the_oldest_past_the_cap() {
        let mut pending = Vec::new();
        let mut handed = Vec::new();
        for item in 0..PENDING_REAP_LIMIT + 3 {
            park_into(&mut pending, item, |oldest| handed.push(oldest));
        }
        assert_eq!(pending.len(), PENDING_REAP_LIMIT);
        assert_eq!(pending.first(), Some(&3));
        assert_eq!(handed, [0, 1, 2]);
    }

    /// A hand-off that drops its item (no waiter could start) keeps the queue bounded, no panic.
    #[test]
    fn park_into_drops_items_when_no_waiter_can_start() {
        let mut pending = Vec::new();
        for item in 0..PENDING_REAP_LIMIT * 2 {
            park_into(&mut pending, item, drop);
        }
        assert_eq!(pending.len(), PENDING_REAP_LIMIT);
        assert_eq!(pending.last(), Some(&(PENDING_REAP_LIMIT * 2 - 1)));
    }
}
