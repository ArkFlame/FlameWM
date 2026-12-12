V21-DONE
# L81-clock-minute-boundary

## Ownership
Sole writer: crates/flamewm-shell-core/src/clock.rs and crates/flamewm-shell/src/taskbar/status/clock*.rs (if present, else the taskbar clock projection file). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Taskbar clock: arm one one-shot timer at the next minute (or second only when the format shows seconds), no periodic poll, DST/suspend-safe (use wall clock re-read on fire); project text only when the formatted string changed; none while the taskbar is hidden/covered.

## Handoff sections
9 (G01)

## Evidence
Existing implementation verified by source trace; no production edits needed:
- `crates/flamewm-shell/src/app/timers.rs::rearm_clock` sets one `clock_next_at` deadline to the next wall-clock minute, or second only when seconds are displayed (and not in game mode). `publish_wake` publishes it through the shared deadline; `minute_chain_arm` is armed only when that deadline exists and is otherwise disarmed.
- Timer fire path re-reads `Local::now()`, updates `ClockDateTracker`, rearms from a fresh `SystemWallClock.now_epoch_ms()`, and projects only if forced or the epoch-second differs. `clock_text_cache` suppresses unchanged text writes; redraw happens only on changed output.
- Hidden clock path: `taskbarShowClock` via `settings_projection::taskbar_items` gates `shown`; `taskbar.enabled` also gates it. No deadline means no clock projection/heap trim; hidden-clock minute chain is disarmed. `project_clock*` are projection helpers, not independent periodic callers.
- `crates/flamewm-shell-core/src/clock.rs` provides `clock_shows_seconds` and boundary delay with full-interval behavior exactly on a boundary. It is already covered by the shell timer mechanism.
- Reference precedent: not consulted; active source path fully resolves this unit. Runtime/build/test validation not performed per assigned restrictions.

## Files
- None; the scoped production behavior was already implemented and wired.

## Blockers
- None for the source-level mission. Runtime evidence and checks intentionally omitted by the assigned restrictions.

## Next worst
- None.

## Acceptance observations
- One-shot deadline, wall-clock realignment, text cache, and hidden-clock suppression are present in the traced active callers. Source-only verification; uncompiled and untested.
