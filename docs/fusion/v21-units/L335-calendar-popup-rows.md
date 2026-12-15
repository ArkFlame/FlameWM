V21-DONE
# L335 calendar popup rows

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages, never change renderer damage semantics (no full-dirty on scroll), never rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/** calendar popup: month navigation and day hover update only changed cells; no full document rebuild on hover; clock tick updates only the time text. Find the first full rebuild and narrow it with caller wiring.

## Status

- Implemented: calendar actions now schedule projection only when `CalendarState` actually changes, avoiding redundant document updates for malformed/unknown/no-op actions.
- Changed path: `crates/flamewm-shell/src/quick_controls/host/helper_events.rs` — compare state before/after action and request reprojection on a real change.
- Source evidence: action routing in `host/helper_events.rs::route_helper_event`; caller in `host/run.rs` sets reprojection when calendar state changes; `host/tick.rs::tick_host` runs `project_snapshot` and redraws; calendar projection currently walks all 42 cells in `projection/calendar.rs::project_calendar`.
- Reference-first check: no calendar-related reference files were present under `.vendor/**`; no external precedent was used.
- Not implemented: changed-cell-only calendar projection, hover behavior (calendar has no hover-specific action in the inspected route), and clock text tick. No clock text target or clock timer was found in the calendar document/host path examined.
- Checks: none; source-only restriction prohibits builds/tests and this change was not compiled or tested.
- Next source-confirmed work: `project_calendar` always writes all day labels/styles; add retained prior calendar projection state and diff fields before deciding which document properties to update. Investigate clock-time rendering in its actual owner before adding a timer.
- Future acceptance observations: month navigation should only mutate changed display cells; repeated same-target hover should not rebuild the document; clock tick should alter only the time text. These observations are deferred, not tests.
