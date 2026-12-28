//! `idleDisplayOffMinutes` on X11: the X server turns the outputs off after that much idle time.
//!
//! Only the server's DPMS timeouts are written. The server runs the idle clock
//! (`os/WaitFor.c`, `ScreenSaverTimeoutExpire`) and wakes on any input
//! (`hw/xfree86/common/xf86Events.c`), so the WM keeps no timer and no poll. Standby and suspend
//! stay at 0, which the server skips, so the outputs go straight to off after `minutes * 60`.
//!
//! The server's DPMS state is saved before the first write and put back when the feature turns
//! off, and when the WM exits (see [`restore_on_exit`]).

use std::error::Error;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use x11rb::connection::RequestConnection;
use x11rb::protocol::dpms::ConnectionExt as _;

use crate::inhibit;

/// Live `idleDisplayOffMinutes` (0 = off), published from the settings sync point.
static DESIRED_MINUTES: AtomicU16 = AtomicU16::new(0);
/// Minutes last applied. Equal to `DESIRED_MINUTES` when a turn has nothing to write.
static APPLIED_MINUTES: AtomicU16 = AtomicU16::new(0);
/// The server's DPMS state before this module first wrote to it; `None` while the feature is off.
static SAVED: Mutex<Option<Saved>> = Mutex::new(None);
/// The last failed apply: the minutes it tried and the earliest time it may be tried again.
static RETRY: Mutex<Option<(u16, Instant)>> = Mutex::new(None);

/// Wait before a failed write is tried again. A refusing server then costs one round of requests per
/// interval, not one per turn, and the failure is logged once per attempt rather than per turn.
const RETRY_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Saved {
    enabled: bool,
    standby: u16,
    suspend: u16,
    off: u16,
}

/// Publishes the live minutes. The next [`apply`] writes them to the server.
pub(crate) fn set_live(minutes: u16) {
    DESIRED_MINUTES.store(minutes, Ordering::Relaxed);
}

/// `(standby, suspend, off)` DPMS timeouts in seconds for `minutes`. Standby and suspend are
/// zero, so the server skips them and the outputs turn off at the single `off` deadline.
#[must_use]
pub(crate) fn timeouts_for(minutes: u16) -> (u16, u16, u16) {
    (0, 0, minutes.saturating_mul(60))
}

/// The minutes the server should be given this turn. A held inhibition (a fullscreen video, a call)
/// keeps the outputs on, so it reads as 0, which restores the server's own timeouts.
fn effective_minutes(desired: u16, inhibited: bool) -> u16 {
    if inhibited { 0 } else { desired }
}

/// Writes the live minutes when they changed; two atomic loads and no X round trip otherwise.
/// A failed write is recorded as applied only once it succeeds. It is retried after
/// [`RETRY_INTERVAL`], or at once when the setting changes, so a transient refusal does not
/// leave the server with the wrong timeouts until the next settings change. Taking or releasing an
/// inhibition changes the minutes the same way, so the write follows it on the next turn.
pub(crate) fn apply(conn: &impl RequestConnection) -> Result<(), Box<dyn Error>> {
    let desired = effective_minutes(
        DESIRED_MINUTES.load(Ordering::Relaxed),
        inhibit::is_inhibited(),
    );
    if desired == APPLIED_MINUTES.load(Ordering::Relaxed) {
        return Ok(());
    }
    let now = Instant::now();
    if retry_pending(*retry_slot(), desired, now) {
        return Ok(());
    }
    let result = if desired == 0 {
        restore(conn)
    } else {
        write(conn, desired)
    };
    match result {
        Ok(()) => {
            APPLIED_MINUTES.store(desired, Ordering::Relaxed);
            *retry_slot() = None;
            Ok(())
        }
        Err(error) => {
            *retry_slot() = Some((desired, now + RETRY_INTERVAL));
            Err(error)
        }
    }
}

/// Puts back the server's DPMS state if this module changed it. Called when the WM exits.
pub(crate) fn restore_on_exit(conn: &impl RequestConnection) {
    APPLIED_MINUTES.store(0, Ordering::Relaxed);
    *retry_slot() = None;
    if let Err(error) = restore(conn) {
        eprintln!("flamewm: DPMS state not restored on exit: {error}");
    }
}

/// Whether the last failed apply was for `desired` and its retry interval has not yet passed.
fn retry_pending(failed: Option<(u16, Instant)>, desired: u16, now: Instant) -> bool {
    matches!(failed, Some((minutes, at)) if minutes == desired && now < at)
}

fn retry_slot() -> MutexGuard<'static, Option<(u16, Instant)>> {
    RETRY.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write(conn: &impl RequestConnection, minutes: u16) -> Result<(), Box<dyn Error>> {
    let mut saved = saved_state();
    if saved.is_none() {
        if !conn.dpms_capable()?.reply()?.capable {
            eprintln!("flamewm: X server has no DPMS; idleDisplayOffMinutes has no effect");
            return Ok(());
        }
        conn.dpms_get_version(1, 2)?.reply()?;
        let info = conn.dpms_info()?.reply()?;
        let times = conn.dpms_get_timeouts()?.reply()?;
        *saved = Some(Saved {
            enabled: info.state,
            standby: times.standby_timeout,
            suspend: times.suspend_timeout,
            off: times.off_timeout,
        });
    }
    // Timeouts only act while DPMS is enabled, and enabling an enabled server is a no-op.
    conn.dpms_enable()?.check()?;
    let (standby, suspend, off) = timeouts_for(minutes);
    conn.dpms_set_timeouts(standby, suspend, off)?.check()?;
    Ok(())
}

fn restore(conn: &impl RequestConnection) -> Result<(), Box<dyn Error>> {
    let mut saved = saved_state();
    // Read, not taken: the saved state is dropped only after the server accepted it. A refused
    // call leaves it in place, so the retry restores the user's timeouts.
    let Some(state) = *saved else {
        return Ok(());
    };
    conn.dpms_set_timeouts(state.standby, state.suspend, state.off)?
        .check()?;
    if !state.enabled {
        conn.dpms_disable()?.check()?;
    }
    *saved = None;
    Ok(())
}

fn saved_state() -> MutexGuard<'static, Option<Saved>> {
    SAVED.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{RETRY_INTERVAL, effective_minutes, retry_pending, timeouts_for};

    #[test]
    fn an_inhibition_holds_the_display_on() {
        assert_eq!(effective_minutes(15, true), 0);
        assert_eq!(effective_minutes(15, false), 15);
        assert_eq!(effective_minutes(0, false), 0);
        // Off while inhibited, so the write for the setting follows on release.
        assert_eq!(timeouts_for(effective_minutes(15, true)), (0, 0, 0));
        assert_eq!(timeouts_for(effective_minutes(15, false)), (0, 0, 900));
    }

    #[test]
    fn failed_write_waits_out_the_interval_for_the_same_setting() {
        let failed_at = Instant::now();
        let failed = Some((15, failed_at + RETRY_INTERVAL));
        assert!(retry_pending(failed, 15, failed_at));
        assert!(!retry_pending(failed, 15, failed_at + RETRY_INTERVAL));
    }

    #[test]
    fn a_changed_setting_is_written_without_waiting() {
        let now = Instant::now();
        let failed = Some((15, now + RETRY_INTERVAL));
        assert!(!retry_pending(failed, 20, now));
        assert!(!retry_pending(None, 15, now));
        assert!(!retry_pending(failed, 0, now + Duration::ZERO));
    }

    #[test]
    fn off_means_no_timeouts() {
        assert_eq!(timeouts_for(0), (0, 0, 0));
    }

    #[test]
    fn minutes_become_seconds_on_the_off_deadline_only() {
        assert_eq!(timeouts_for(15), (0, 0, 900));
        assert_eq!(timeouts_for(240), (0, 0, 14_400));
    }
}
