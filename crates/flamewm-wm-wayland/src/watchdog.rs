//! Main-loop heartbeat watchdog.
//!
//! The event loop stores a monotonic millisecond heartbeat once per dispatch iteration (a single
//! relaxed atomic store). A dedicated thread checks it every second. When the heartbeat is older
//! than the limit while the session is not intentionally suspended, the thread writes the frozen
//! main thread's state to stderr and aborts the process: that releases DRM master and the logind
//! session, so the session supervisor or display manager can take the seat back.
//!
//! `FLAMEWM_WATCHDOG_MS` overrides the limit in milliseconds; `0` disables the watchdog.
//! When `NOTIFY_SOCKET` is set, `READY=1` is sent on the first healthy check and `WATCHDOG=1` on
//! every healthy check after that. Nothing is sent while the heartbeat is stale or suspended.

use std::io::Write;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Stale heartbeat limit used when `FLAMEWM_WATCHDOG_MS` is unset or unparsable.
pub const DEFAULT_LIMIT_MS: u64 = 8_000;
/// How often the watchdog thread checks the heartbeat.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(1);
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
    let mut ready_sent = false;
    loop {
        std::thread::sleep(CHECK_INTERVAL);
        let verdict = evaluate(
            elapsed_ms(),
            HEARTBEAT.load(Ordering::Relaxed),
            limit,
            SUSPENDED.load(Ordering::Relaxed),
        );
        match verdict {
            Verdict::Fresh => {
                if !ready_sent {
                    notify(b"READY=1");
                    ready_sent = true;
                }
                notify(b"WATCHDOG=1");
            }
            Verdict::Stale { stale_ms } => abort_frozen(stale_ms, limit),
            Verdict::Disabled
            | Verdict::NoBeatYet
            | Verdict::Suspended
            | Verdict::ClockRegressed => {}
        }
    }
}

/// Writes the frozen main thread's state, then aborts so DRM master and the logind session are
/// released by the kernel and the supervisor takes over.
fn abort_frozen(stale_ms: u64, limit_ms: u64) -> ! {
    let tid = MAIN_TID.load(Ordering::Relaxed);
    let mut err = std::io::stderr();
    let _ = writeln!(
        err,
        "FLAMEWM-WATCHDOG frozen thread=main tid={tid} stale_ms={stale_ms} limit_ms={limit_ms} action=abort"
    );
    let base = format!("/proc/self/task/{tid}");
    let wchan = std::fs::read_to_string(format!("{base}/wchan"))
        .map(|text| text.trim().to_owned())
        .unwrap_or_else(|error| format!("unreadable ({error})"));
    let _ = writeln!(err, "FLAMEWM-WATCHDOG wchan={wchan}");
    match std::fs::read_to_string(format!("{base}/stack")) {
        Ok(stack) => {
            for line in stack.lines() {
                let _ = writeln!(err, "FLAMEWM-WATCHDOG stack {line}");
            }
        }
        Err(error) => {
            let _ = writeln!(err, "FLAMEWM-WATCHDOG stack unreadable ({error})");
        }
    }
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

/// Sends one sd_notify datagram when `NOTIFY_SOCKET` is set. Failures are ignored.
fn notify(message: &[u8]) {
    let Some(target) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let Ok(socket) = std::os::unix::net::UnixDatagram::unbound() else {
        return;
    };
    let bytes = target.as_encoded_bytes();
    let _ = match bytes.strip_prefix(b"@") {
        Some(name) => {
            use std::os::linux::net::SocketAddrExt;
            match std::os::unix::net::SocketAddr::from_abstract_name(name) {
                Ok(addr) => socket.send_to_addr(message, &addr),
                Err(_) => return,
            }
        }
        None => socket.send_to(message, Path::new(&target)),
    };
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
