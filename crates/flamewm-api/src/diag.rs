//! Diagnostic output that cannot panic, and a rate limit for repeated diagnostics.
//!
//! `print!`, `println!`, `eprint!` and `eprintln!` panic when the write fails with
//! "failed printing to stderr: No space left on device". The release profile is `panic = "abort"`,
//! and the panic hook's own stderr write fails the same way, so the process dies with SIGABRT and no
//! message. The compositor and the shell write stderr into the session log, so a full disk turned
//! the next diagnostic line into an abort (the 2026-12-25 session crash, exit 134).
//!
//! The `diag_*` macros format exactly like their std counterparts and drop a failed write instead.
//! Use them on every runtime path (compositor, shell, anything a long-lived session runs). Tests and
//! one-shot CLI tools may keep the std macros.

use std::fmt;
use std::io::{self, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Writes one formatted fragment to `out` and drops the error. The macros below are the only callers.
#[doc(hidden)]
pub fn write_fragment(out: &mut impl Write, args: fmt::Arguments<'_>) {
    // A failed diagnostic write (full disk, closed pipe) must never take the process down.
    let _ = out.write_fmt(args);
}

#[doc(hidden)]
pub fn stderr_fragment(args: fmt::Arguments<'_>) {
    write_fragment(&mut io::stderr().lock(), args);
}

#[doc(hidden)]
pub fn stdout_fragment(args: fmt::Arguments<'_>) {
    write_fragment(&mut io::stdout().lock(), args);
}

/// `eprintln!` that drops a failed write instead of panicking.
#[macro_export]
macro_rules! diag_eprintln {
    () => {
        $crate::diag::stderr_fragment(format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::diag::stderr_fragment(format_args!("{}\n", format_args!($($arg)*)))
    };
}

/// `eprint!` that drops a failed write instead of panicking.
#[macro_export]
macro_rules! diag_eprint {
    ($($arg:tt)*) => {
        $crate::diag::stderr_fragment(format_args!($($arg)*))
    };
}

/// `println!` that drops a failed write instead of panicking.
#[macro_export]
macro_rules! diag_println {
    () => {
        $crate::diag::stdout_fragment(format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::diag::stdout_fragment(format_args!("{}\n", format_args!($($arg)*)))
    };
}

/// `print!` that drops a failed write instead of panicking.
#[macro_export]
macro_rules! diag_print {
    ($($arg:tt)*) => {
        $crate::diag::stdout_fragment(format_args!($($arg)*))
    };
}

/// Admits at most one diagnostic per `interval` and counts the ones it dropped, so a per-frame
/// failure cannot grow the session log without bound. The counter is reported by the next admitted
/// line, so the log still shows how often the condition happened.
#[derive(Debug)]
pub struct Throttle {
    interval: Duration,
    state: Mutex<ThrottleState>,
}

#[derive(Debug, Default)]
struct ThrottleState {
    last: Option<Instant>,
    suppressed: u64,
}

impl Throttle {
    /// A throttle that admits one line per `interval`. `const` so it can live in a `static`.
    #[must_use]
    pub const fn new(interval: Duration) -> Self {
        Self {
            interval,
            state: Mutex::new(ThrottleState {
                last: None,
                suppressed: 0,
            }),
        }
    }

    /// `Some(dropped)` when this line should be written, where `dropped` is the number of lines
    /// skipped since the last written one; `None` when it is skipped. A poisoned lock admits the line.
    pub fn admit(&self, now: Instant) -> Option<u64> {
        let Ok(mut state) = self.state.lock() else {
            return Some(0);
        };
        match state.last {
            Some(last) if now.saturating_duration_since(last) < self.interval => {
                state.suppressed = state.suppressed.saturating_add(1);
                None
            }
            _ => {
                state.last = Some(now);
                Some(std::mem::take(&mut state.suppressed))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_to_a_full_disk_are_dropped_not_panics() {
        // `/dev/full` fails every write with ENOSPC, the same error the session log hit.
        let Ok(mut full) = std::fs::OpenOptions::new().write(true).open("/dev/full") else {
            return; // not Linux: nothing to prove here
        };
        assert!(full.write(b"x").is_err(), "the sink must refuse writes");
        // The macro path (format + write + dropped error) must return normally.
        write_fragment(
            &mut full,
            format_args!("{}\n", format_args!("commit errno={}", 16)),
        );
        write_fragment(&mut full, format_args!("{:?}", Some(1)));
    }

    #[test]
    fn throttle_admits_once_per_interval_and_counts_the_rest() {
        let throttle = Throttle::new(Duration::from_secs(1));
        let t0 = Instant::now();
        assert_eq!(throttle.admit(t0), Some(0));
        assert_eq!(throttle.admit(t0 + Duration::from_millis(100)), None);
        assert_eq!(throttle.admit(t0 + Duration::from_millis(900)), None);
        // The next admitted line reports the two dropped ones, then the count starts again.
        assert_eq!(throttle.admit(t0 + Duration::from_millis(1100)), Some(2));
        assert_eq!(throttle.admit(t0 + Duration::from_millis(1200)), None);
    }

    #[test]
    fn macros_format_like_std() {
        // Compiles and runs with the same argument forms the std macros accept.
        crate::diag_eprintln!();
        crate::diag_eprintln!("a {} {x:?}", 1, x = 2);
        crate::diag_eprint!("b\n");
        crate::diag_println!();
        crate::diag_print!("c {}\n", 3);
    }
}
