V21-OPEN
# L138-panel-clock-tick

## Ownership
May edit crates/flamewm-shell/src/app/timers.rs, taskbar/status/clock*.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Taskbar clock: arm one timer at the next minute boundary (or second only when seconds are shown); no per-frame poll.

## Evidence

- `crates/flamewm-shell/src/app/timers.rs:206-302` consumes clock deadlines/flags, skips hidden
  clock projection, and arms/disarms the minute wall-clock timer chain only while visible.
- `crates/flamewm-shell/src/app/timers.rs:377-399` selects second cadence only when seconds are
  displayed (and game mode is inactive); hidden clocks have no deadline. `publish_wake` includes
  that deadline at lines 401-423.
- `crates/flamewm-shell/src/startup.rs:451-454` creates the shared due flag and documents timer
  ownership. `async_projection/panel.rs:65-73` keeps clock projection out of unrelated updates.
- `crates/flamewm-shell/src/app/timers.rs:563-625` contains existing boundary-alignment source
  cases; no tests were written or run.
- Reference search found `.vendor/cosmic-epoch/cosmic-settings-daemon/src/time.rs` and
  `.vendor/sddm-develop/data/themes/maya/components/SpClock.qml`; no clock scheduling precedent
  was applied. Exact revisions/licenses were not inspected because neither informed a change.
- Route: FlameWM source-first, Rust systems, reference mining, no-adhoc-scripts, lean-code.
  Workspace version command was not run because `scripts/version` invokes prohibited Python.

## Status

Partial: no source edit was warranted. The assigned behavior is already implemented in the live
timer path cited above. The next source-confirmed concern within the timer owner is duplicated
boundary wake ownership: `clock_next_at` is published through the shared wake slot while the
minute chain also registers a wall-clock reactor timer. The chain has explicit suspend-realignment
purpose, so removing either path without reactor lifecycle/runtime evidence risks stale clock
display; defer redesign.

Files changed:
- `docs/fusion/v21-units/L138-panel-clock-tick.md` — records source findings, route, and deferred
  timer ownership concern.

Blockers: source-only brief prohibits runtime/build verification; repository-wide restrictions
also prohibit running the version script.

Next worst problems found: determine whether the independent shared wake and minute-chain timers
can be unified without losing suspend/wall-clock-step realignment or seconds cadence.

Future acceptance observations (not tests): visible clock updates at exact minute boundaries with
seconds hidden and at exact second boundaries with seconds enabled; hidden taskbar clock has no
clock wake; suspend/resume and wall-clock steps realign promptly; no duplicate clock-owned wake
remains after any unification.
