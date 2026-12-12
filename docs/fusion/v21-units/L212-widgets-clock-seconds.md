V21-OPEN
# L212-widgets-clock-seconds

## Ownership
May edit crates/flamewm-shell/src/app/timers.rs clock scheduling (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Clock: only tick every second when seconds are displayed; otherwise align wakeups to the minute boundary; cite file:line.

## Evidence

## Status: partial

- Source already satisfies the cadence objective; no production change was needed.
- `crates/flamewm-shell/src/app/timers.rs:384-408` chooses cadence from cached `ClockDisplay.show_seconds`, arms only when the taskbar clock is visible and game mode is inactive, and aligns its deadline to a wall-clock boundary.
- `crates/flamewm-shell/src/app/timers.rs:17-64, 304-309` arms a one-shot minute-boundary reactor chain only while the clock is shown and disarms it when hidden.
- `crates/flamewm-shell/src/app/timers.rs:576-584` delegates boundary alignment to `flamewm_shell_core::clock::wall_clock_delay_ms`; the existing source fixture at `:613-637` covers minute and second cadence, but was not run.
- `crates/flamewm-shell/src/app/timers.rs:213-309` consumes the minute chain flag and avoids redundant projection when the boundary was already handled.
- Blocker: none for the source-level objective; no missing production behavior was identified.
- Next worst source-confirmed problem: none investigated beyond the assigned cadence path.
- Future acceptance observations (not tests): verify in an explicitly authorized runtime phase that seconds mode updates on each wall-clock second, minute mode wakes only at minute boundaries, and hidden/game-mode clocks do not cause cadence wakeups.
- Route evidence: `flamewm-source-first` and `flamewm-rust-systems` loaded; repository route is All FlameWM work plus Rust ownership/events. No vendor precedent was needed because no implementation was invented.
- Verification: source inspection only. No build, test, runtime, formatter, or git command was run.
