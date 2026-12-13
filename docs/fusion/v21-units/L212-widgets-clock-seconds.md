V21-DONE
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

## Status: landed (run 2, suspend/wall-jump realignment)

- `crates/flamewm-shell/src/app/timers.rs:20-39` adds `wall_clock_jumped`: one
  `(Instant, epoch ms)` sample per tick, reporting a wall/monotonic divergence above
  `CLOCK_JUMP_THRESHOLD_MS` (2 s) - a suspend/resume or a wall-clock step, not drift.
- `crates/flamewm-shell/src/app/timers.rs:232-254` folds that flag into `clock_forced`, so the
  first tick after a jump re-arms from the fresh wall clock and reprojects instead of keeping
  the pre-jump minute until the stale monotonic deadline fires.
- Why this was needed despite the minute chain: reactor timers
  (`flamewm_reactor::ReactorHandle::register_timer` and `register_wall_clock`) are calloop
  `Timer`s over `std::time::Instant`, which is CLOCK_MONOTONIC on Linux and does not count
  suspend time. After a resume the pending minute/second deadline still has its pre-suspend
  remaining duration, so the panel clock could show the pre-suspend time for up to one cadence
  (60 s with seconds hidden). The minute chain also fires late by the suspend duration; it
  realigns only when it finally fires.
- Reference: `.vendor/calloop/src/sources/timer.rs` (calloop 0.14.4, MIT; vendored pinned copy,
  revision not inspected because git is prohibited in this phase) confirms timer deadlines are
  `Instant`-based. No vendor clock-suspend precedent was applied.

Files changed:
- `crates/flamewm-shell/src/app/timers.rs` - wall/monotonic jump detection wired into the
  clock force path.

Blockers: none for source. Nothing was compiled or tested (source-only phase).

Next worst problems found (not landed; outside this unit's ownership):
- `ShellLoop::local_date` (`crates/flamewm-shell/src/app.rs:152,345`) is written at
  `timers.rs:277` but never read: dead state. Removing it needs the shared `app.rs` hub.
- `projection::project_clock_time_at` (`crates/flamewm-shell/src/projection/clock.rs:59`) has
  no caller; the tick uses `clock_text_cache` plus `text_ref` instead.

Future acceptance observations (not tests): after an authorized suspend/resume the panel clock
shows the correct minute on the first tick after resume even when the pre-suspend deadline had
most of a minute left; ordinary second/minute rollover is unchanged; an NTP step realigns once;
hidden clocks still arm no clock wake.
