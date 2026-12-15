V21-OPEN
# L711 shell panel tray text gate audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (return-type changes break callers: avoid them). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators or ordering, delete or reorder routing/caches, or change tested constants/counts/fields/existing key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; do not touch flamewm-render-x11 damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/startup.rs tick path: find per-tick text/attribute projections (battery %, clock, tooltips) that run every tick without comparing to the last projected value; gate one with a tracked last value (pattern used by volume tooltip e9b655527).

## Source evidence
- `crates/flamewm-shell/src/startup.rs:735-739`: projection caches are initialized for notification, volume, battery, Bluetooth, and network tooltip state.
- `crates/flamewm-shell/src/startup.rs:798-849`: volume and battery tooltip text/attributes are projected only when their projected state changes; cached state updates only after all panel writes succeed.
- `crates/flamewm-shell/src/startup.rs:851-924`: Bluetooth and network tooltip projections are likewise gated on state changes and retain retry behavior after failed writes.
- `crates/flamewm-shell/src/startup.rs:938-959`: notification DND tooltip is gated by its projected boolean and updates its cache only after all writes succeed.
- `crates/flamewm-shell/src/app/timers.rs:240-325`: clock projection is deadline/force gated; seconds mode only writes changed time, date updates only on date/forced changes, and heap trimming has a separate interval gate.
- `crates/flamewm-shell/src/projection/panel.rs:1440-1461`: battery menu formats/project text when its popup projection is invoked; caller is the popup path, not the startup tick.
- The requested tick hot path has no source-confirmed ungated tooltip/text projection to fix. No production change made.

Status: partial (audit complete; no defect found to land).
Files changed:
- `docs/fusion/v21-units/L711-shell-tick-gates.md`: records source review and why no production fix was justified.
Blockers: none; no ungated per-tick text/attribute projection found in the inspected path.
Next worst source-confirmed problem: none established within this narrow tick-text gate mission.
Future acceptance observations (not tests): verify unchanged tooltip states produce no document attribute writes; verify changed state is projected to every panel and a failed panel write is retried; verify visible clock advances at configured cadence and hidden clock does not project.
