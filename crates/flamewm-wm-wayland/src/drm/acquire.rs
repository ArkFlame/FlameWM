//! Bounded retry for restricted DRM device acquisition.
//!
//! During a VT switch or a display-manager hand-over the previous owner (greeter, an old compositor)
//! may still hold the card for a moment, so logind `TakeDevice` or the DRM open answers `EBUSY` or
//! `EACCES` for a short while and then succeeds. `KWin` works around the same race by retrying
//! restricted-device acquisition every 100 ms for a few seconds (behavioural reference only, no code
//! shared). Permanent errors are never retried, and the retry never forces a foreign device.
//!
//! The policy is plain data and the loop takes its sleeper as a closure, so the tests inject errors
//! without any GPU and without sleeping.

use std::error::Error;
use std::time::Duration;

const EACCES: i32 = 13;
const EBUSY: i32 = 16;

/// How long and how often to retry a transient acquisition failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RetryPolicy {
    /// The first wait between attempts. Each later wait doubles the one before it.
    pub(super) first_interval: Duration,
    /// Total time spent waiting. The last wait is trimmed so the sum never exceeds this.
    pub(super) budget: Duration,
}

impl RetryPolicy {
    /// 20 ms first, then doubling, up to 5 s of waiting. Most handovers clear within a few tens of
    /// milliseconds, so the first retry comes early; the doubling tail still covers a slow release.
    pub(super) const KWIN_LIKE: Self = Self {
        first_interval: Duration::from_millis(20),
        budget: Duration::from_secs(5),
    };

    /// The waits between attempts, in order. Empty when the first interval is zero, so the loop
    /// never spins without sleeping.
    pub(super) fn schedule(self) -> Vec<Duration> {
        let mut waits = Vec::new();
        let mut slept = Duration::ZERO;
        let mut next = self.first_interval;
        while slept < self.budget && !next.is_zero() {
            // `slept < budget` is the loop guard, so the saturating form is exact and cannot panic.
            let wait = next.min(self.budget.saturating_sub(slept));
            waits.push(wait);
            slept += wait;
            next = next.saturating_mul(2);
        }
        waits
    }
}

/// What a failed acquisition means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// Another owner may release the device shortly (`EBUSY`, `EACCES`): retry.
    Transient,
    /// Missing device, bad arguments, no support, anything else: report at once.
    Permanent,
}

/// Classifies an errno. Only `EBUSY` and `EACCES` are transient.
pub(super) fn classify_errno(errno: i32) -> Failure {
    match errno {
        EBUSY | EACCES => Failure::Transient,
        _ => Failure::Permanent,
    }
}

/// The errno behind an error, looked up through the `source()` chain and, failing that, in the
/// rendered text (`os error 16`, as smithay and the D-Bus layer wrap io errors into strings).
pub(super) fn errno_of(error: &(dyn Error + 'static)) -> Option<i32> {
    let mut current: Option<&(dyn Error + 'static)> = Some(error);
    while let Some(err) = current {
        if let Some(io) = err.downcast_ref::<std::io::Error>()
            && let Some(code) = io.raw_os_error()
        {
            return Some(code);
        }
        current = err.source();
    }
    let text = error.to_string().to_ascii_lowercase();
    if let Some(at) = text.find("os error ") {
        let digits: String = text[at + 9..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(code) = digits.parse() {
            return Some(code);
        }
    }
    if text.contains("device or resource busy") {
        return Some(EBUSY);
    }
    if text.contains("permission denied") {
        return Some(EACCES);
    }
    None
}

/// Classification of a boxed error.
pub(crate) fn classify(error: &(dyn Error + 'static)) -> Failure {
    errno_of(error).map_or(Failure::Permanent, classify_errno)
}

/// The errno a D-Bus error name stands for, matched by exact name (never by substring).
///
/// logind reports a refused `TakeDevice` or `Session.Activate` with either a D-Bus error name or a
/// `System.Error.<ERRNO>` name. Only the names `KWin` also maps are translated: `AccessDenied` is
/// `EACCES`, `System.Error.EBUSY` and `System.Error.EACCES` are their errno. Every other name,
/// `System.Error.EPERM` included, has no errno and stays permanent.
pub(crate) fn dbus_error_errno(name: &str) -> Option<i32> {
    match name {
        "org.freedesktop.DBus.Error.AccessDenied" | "System.Error.EACCES" => Some(EACCES),
        "System.Error.EBUSY" => Some(EBUSY),
        _ => None,
    }
}

/// The result of [`retry`]: the final outcome plus how it got there, for the stage line.
#[derive(Debug)]
pub(super) struct Attempts<T, E> {
    pub(super) result: Result<T, E>,
    /// Total calls of the operation, first attempt included.
    pub(super) tries: u32,
}

/// Runs `operation` until it succeeds, fails permanently, or the budget of `policy` is used up.
/// `sleep` is called between attempts, never after the last one. The last error is returned as is,
/// so the caller reports the precise reason. Each failed attempt drops what it acquired before the
/// next one starts (the operation owns its descriptors).
pub(super) fn retry<T, E: AsRef<dyn Error + 'static>>(
    policy: RetryPolicy,
    mut sleep: impl FnMut(Duration),
    is_transient: impl Fn(&(dyn Error + 'static)) -> bool,
    mut operation: impl FnMut() -> Result<T, E>,
) -> Attempts<T, E> {
    let waits = policy.schedule();
    let mut tries = 0;
    loop {
        tries += 1;
        match operation() {
            Ok(value) => {
                return Attempts {
                    result: Ok(value),
                    tries,
                };
            }
            Err(error) if is_transient(error.as_ref()) && (tries as usize) <= waits.len() => {
                sleep(waits[tries as usize - 1]);
            }
            Err(error) => {
                return Attempts {
                    result: Err(error),
                    tries,
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io;

    fn os(code: i32) -> Box<dyn Error> {
        Box::new(io::Error::from_raw_os_error(code))
    }

    fn run(errors: &[i32], policy: RetryPolicy) -> (Attempts<u32, Box<dyn Error>>, Duration) {
        let slept = Cell::new(Duration::ZERO);
        let index = Cell::new(0);
        let attempts = retry(
            policy,
            |d| slept.set(slept.get() + d),
            |e| classify(e) == Failure::Transient,
            || {
                let i = index.get();
                index.set(i + 1);
                match errors.get(i) {
                    Some(code) => Err(os(*code)),
                    None => Ok(42),
                }
            },
        );
        (attempts, slept.get())
    }

    /// G03: a transient EBUSY that clears is retried on the schedule (20, 40, 80 ms), then succeeds.
    #[test]
    fn transient_busy_is_retried_until_it_clears() {
        let (attempts, slept) = run(&[EBUSY, EBUSY, EACCES], RetryPolicy::KWIN_LIKE);
        assert_eq!(attempts.result.expect("opens"), 42);
        assert_eq!(attempts.tries, 4);
        assert_eq!(slept, Duration::from_millis(140));
    }

    /// The `KWIN_LIKE` schedule doubles from 20 ms, is non-decreasing, and sums to exactly the 5 s budget.
    #[test]
    fn schedule_doubles_from_twenty_ms_within_the_budget() {
        let waits = RetryPolicy::KWIN_LIKE.schedule();
        assert_eq!(waits.len(), 8);
        assert_eq!(waits[0], Duration::from_millis(20));
        assert_eq!(waits[6], Duration::from_millis(1280));
        assert_eq!(waits[7], Duration::from_millis(2460));
        assert!(waits.windows(2).all(|pair| pair[0] <= pair[1]));
        let total: Duration = waits.iter().sum();
        assert!(total <= RetryPolicy::KWIN_LIKE.budget);
        assert_eq!(total, Duration::from_secs(5));
    }

    /// G03: a permanent error (ENODEV, ENOENT, EINVAL) is reported at once, with no sleep.
    #[test]
    fn permanent_errors_are_never_retried() {
        for code in [19, 2, 22, 1] {
            let (attempts, slept) = run(&[code, code], RetryPolicy::KWIN_LIKE);
            assert!(attempts.result.is_err(), "errno {code}");
            assert_eq!(attempts.tries, 1, "errno {code}");
            assert_eq!(slept, Duration::ZERO);
        }
    }

    /// G03: a persistent EBUSY gives up after the 5 s budget, with the original error kept.
    #[test]
    fn persistent_busy_stops_at_the_budget() {
        let (attempts, slept) = run(&[EBUSY; 1000], RetryPolicy::KWIN_LIKE);
        let error = attempts.result.expect_err("still busy");
        assert_eq!(errno_of(error.as_ref()), Some(EBUSY));
        assert_eq!(attempts.tries, 9);
        assert_eq!(slept, Duration::from_secs(5));
    }

    #[test]
    fn errno_is_found_in_rendered_text_too() {
        let wrapped: Box<dyn Error> = "open failed: Device or resource busy (os error 16)".into();
        assert_eq!(errno_of(wrapped.as_ref()), Some(16));
        let denied: Box<dyn Error> = "Permission denied".into();
        assert_eq!(classify(denied.as_ref()), Failure::Transient);
        let other: Box<dyn Error> = "no such device (os error 19)".into();
        assert_eq!(classify(other.as_ref()), Failure::Permanent);
    }

    #[test]
    fn zero_interval_never_loops() {
        let policy = RetryPolicy {
            first_interval: Duration::ZERO,
            budget: Duration::from_secs(5),
        };
        let (attempts, _) = run(&[EBUSY; 10], policy);
        assert_eq!(attempts.tries, 1);
    }

    /// P3: each D-Bus name that `KWin` maps to an errno is matched structurally, by exact name.
    #[test]
    fn dbus_names_map_to_their_errno() {
        assert_eq!(
            dbus_error_errno("org.freedesktop.DBus.Error.AccessDenied"),
            Some(EACCES)
        );
        assert_eq!(dbus_error_errno("System.Error.EACCES"), Some(EACCES));
        assert_eq!(dbus_error_errno("System.Error.EBUSY"), Some(EBUSY));
    }

    /// P3: permanent permission errors and look-alike names are never transient.
    #[test]
    fn permanent_dbus_errors_are_not_transient() {
        for name in [
            "System.Error.EPERM",
            "System.Error.ENODEV",
            "org.freedesktop.DBus.Error.AccessDeniedPermanently",
            "org.freedesktop.DBus.Error.UnknownMethod",
            "org.freedesktop.login1.NoSuchSession",
            "",
        ] {
            assert_eq!(dbus_error_errno(name), None, "{name}");
        }
    }
}
