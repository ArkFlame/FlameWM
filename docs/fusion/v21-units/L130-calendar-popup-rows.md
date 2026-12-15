V21-OPEN
# L130-calendar-popup-rows

## Ownership
May edit crates/flamewm-shell/src/taskbar/status/calendar*.rs, ui/shell/calendar.html. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Calendar popup: month navigation rewrites only changed day cells; today marker moves at midnight only.

## Evidence
- Workspace version: `Cargo.toml:5-8` reports 0.2.48, Rust 2024 / MSRV 1.89. `scripts/version` itself invokes Python, so it was not run under the source-only restriction.
- Current implementation is not at the unit's listed Rust path: `crates/flamewm-shell/src/calendar.rs` owns `CalendarState`; `crates/flamewm-shell/src/projection/calendar.rs` owns `project_calendar`; `crates/flamewm-shell/src/quick_controls/host/projection.rs:107-111` wires it to the quick-control document. The unit permits only `crates/flamewm-shell/src/taskbar/status/calendar*.rs` and `ui/shell/calendar.html`, so the required state/projection changes are outside assigned ownership.
- Source-confirmed issue: `projection/calendar.rs:63-64` writes month/year every projection; lines 72-87 writes all 42 day labels and marker styles; month/year views similarly write every tile (89-105). The test at lines 410-435 confirms repeat projection currently clears and redraws the old and new today markers. Midnight wake logic exists in `quick_controls/host/run.rs:28-87`; host projection supplies local date at `host/projection.rs:107-111`.
- Reference scan: `.vendor/plasma-desktop` contains no calendar applet source matching the search; only an unrelated emojier README matched. No upstream behavior was used.

## Status
partial — no production source changed because all live Rust owners needed to implement the mission are outside this unit's allowed paths. Added the exact ownership/API request in `L130-calendar-popup-rows.hub.md`. Leave `V21-OPEN` unchanged.

### Files changed
- `docs/fusion/v21-units/L130-calendar-popup-rows.md` — records source evidence, ownership blocker, and deferred acceptance observations.
- `docs/fusion/v21-units/L130-calendar-popup-rows.hub.md` — exact request to extend ownership to the live state/projection and, if required, host caller paths.

### Blockers
- Parent must reassign ownership to include `crates/flamewm-shell/src/calendar.rs` and `crates/flamewm-shell/src/projection/calendar.rs` (and `quick_controls/host/projection.rs` plus `host/snapshot.rs` if needed for lifecycle-owned cache wiring) before a cached/differential projection can be implemented without violating scope.

### Next worst source-confirmed problems
- `projection/calendar.rs:46-115` unconditionally writes visibility/tab state, headings, all 42 day labels/styles and all 12 month/year labels/styles on each projection. A per-surface prior-projection cache or equivalent owned mutable projection state is needed to skip unchanged day cells and update the today marker only when the local date changes.
- Existing month/year tile projection also allocates formatted IDs/text for every tile; consider stable reusable IDs/buffers alongside the differential update when ownership is reassigned.
- `quick_controls/host/projection.rs:125-129` calls the projection with snapshot calendar state and a fresh local date; `quick_controls/host/run.rs:28-87` already schedules the date rollover while the calendar is open. The differential owner must preserve this wake path and discard cached state on popup lifecycle changes.

### Future acceptance observations (not tests)
- Repeated projection for an unchanged month and date produces no document mutations.
- Month navigation changes only cells whose displayed day, month-kind style, or date identity differs, while preserving the selected date behavior.
- A date rollover moves exactly the old/new today marker in the visible day grid; month/year views update only their relevant today tile.
- Switching views and reopening the popup cannot reuse stale projection state or leave stale markers.
- A failed partial document update is not recorded as a completed cache state; a subsequent projection repairs all differences.
