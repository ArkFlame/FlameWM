V21-OPEN
# L555 shell panel clock idle wake

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Never trade visible cadence for CPU. Every change must be provably behavior-preserving or a clear user-visible fix, with the exact file:line evidence of the defect written in the unit file BEFORE editing. If you cannot find a real defect after bounded reading (max 6 files), record exactly what you read and leave the unit V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell: find the panel clock tick; verify it wakes once per minute (or per second only if seconds are shown) and not more; if it rearms a timer faster than the displayed granularity, fix it with the exact granularity; record file:line.

## Evidence
- Route: FlameWM source-first and Rust systems loaded; source-only restrictions honored.
- Inspected `crates/flamewm-shell/src/app/timers.rs`: `minute_chain_arm`,
  `minute_chain_schedule`, `ShellLoop::tick`, `clock_display_cached`,
  `ShellLoop::rearm_clock`, `ShellLoop::publish_wake`, and `clock_boundary_delay`.
- No source-confirmed defect: `rearm_clock` selects `clock_boundary_delay(now_ms, with_seconds)`
  from configured `show_seconds`, and `publish_wake` includes the resulting one-shot deadline.
  `minute_chain_schedule` separately computes wall-clock minute boundaries with `false`, and
  `ShellLoop::tick` arms that chain only while the clock is visible. Seconds mode therefore uses
  a one-second boundary and also a coalesced minute wake; because the flag is ignored when the
  projected second already matches, this does not trigger an extra projection/repaint.
- `scripts/version` was read but not run because it invokes Python, forbidden by the task brief.

## Status
- Status: partial (no production defect found; unit remains open).
- Files changed: `docs/fusion/v21-units/L555-shell-clock-granularity.md` — records source evidence and bounded finding.
- Blockers: none.
- Next worst problems found: none within this clock-granularity scope.
- Future acceptance observations (not tests): observe visible clock wake intervals at minute and seconds settings, hidden-clock idle wake behavior, and timezone/wall-clock adjustment recovery on X11 and Wayland.
