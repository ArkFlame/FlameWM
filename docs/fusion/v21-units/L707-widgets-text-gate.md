V21-DONE
# L707 widgets clock/weather text gate

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields or existing key semantics; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation/focus keys; no bare printable-key bindings; no whitespace-only edits; no rewording existing text; do not touch flamewm-render-x11 damage logic. Double-check every pattern compiles (Option vs tuple returns). Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-widgets: widgets text projection per tick: gate unchanged strings (compare before text set); one fix.

Evidence before edit:
- `crates/flamewm-desktop/src/widgets/render.rs:168-190` routes each wall-clock-only change through `sync_wall_time_slots`; seconds ticks call that for clock widgets.
- `crates/flamewm-desktop/src/widgets/render.rs:533-543` skips a clock only when its clock content is unchanged, then invokes `sync_clock`.
- `crates/flamewm-desktop/src/widgets/sync.rs:163-166,187-192` formats and writes the date labels whenever a clock sync runs, including unchanged dates on seconds ticks.
- `crates/flamewm-desktop/src/widgets/sync.rs:145-211` defines `sync_clock`; `crates/flamewm-desktop/src/widgets/render.rs:440` and `:542` are its two production call sites.
- No `.vendor` tree is present, so no local reference precedent was available.

Status: landed (source-only; uncompiled and untested).

Files changed:
- `crates/flamewm-desktop/src/widgets/sync.rs` — format and write clock date text only when the calendar date changed.
- `crates/flamewm-desktop/src/widgets/render.rs` — pass the previous wall time to clock projection on the incremental path; full syncs conservatively write the date.
- `docs/fusion/v21-units/L707-widgets-text-gate.md` — record source evidence, outcome, and future acceptance observations.

Blockers: none for source implementation; compilation and tests are prohibited by this task.

Next worst source-confirmed problem: weather projection has multiple text writes per update, but weather updates are snapshot-gated rather than per-tick; no further edit was justified in this one-fix unit.

Future acceptance observations (not tests): with seconds visible and date enabled, time continues updating every second while the date text setter is reached only on a local date transition; date-only and full-sync behavior remain unchanged.
