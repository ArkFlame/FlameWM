V21-DONE
# L306 task manager bounded rows

You MAY and MUST edit the real production files in the named crate, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-taskmanager*/src/** (fd): process list uses virtualized rows with sticky header and stable PID selection across refresh; kill/end-task action confirms. Find the first unbounded/unstable piece and fix with caller wiring.

## Evidence

- Workspace version: `0.2.48` (`Cargo.toml`); Rust edition 2024, MSRV 1.89.
- Route: FlameWM source-first, Rust systems, semantic modularization; UI reference read before source review.
- Current source: `app.rs` `ensure_hits` rebuilds all CPU sort keys whenever a snapshot invalidates hits. It allocated a fresh `HashMap` each time and discarded the previous allocation.
- Reference scan: searched `.vendor` for task-manager mechanisms; no directly applicable process-table implementation was identified or relied upon.
- Change: ping-pong two CPU-sort-key maps, preserving prior hysteresis keys while clearing/reusing the alternate allocation; stale identities are excluded from active sort keys.

## Status

- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-task-manager/src/app.rs` — reuse CPU sort-key map allocations across snapshot refreshes.
  - `docs/fusion/v21-units/L306-taskmanager-virtual-rows.md` — record route, evidence, status and follow-up.
- Blockers: compilation and all runtime/test verification are prohibited by this assignment.
- Next worst source-confirmed problem: `ensure_hits` can still sort the full matching process list when CPU ordering changes; inspect whether incremental ordering is worthwhile without compromising stable order or visible cadence.
- Future acceptance observations (not tests): with process counts in the thousands, refreshes should retain CPU-sort map capacity; selection remains PID+start-time stable across reorder and PID reuse; process actions continue to require confirmation and identity revalidation.
- Commands/results: source inspection only (`rg --files`, `rg -n`); no build, test, run, or git command.
