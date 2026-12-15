V21-DONE
# L353 task manager sort stability

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager/src/app.rs: when the user sorts by a column and values tie or change between snapshots, rows must not jitter. Add a deterministic tiebreak on (pid,start) in the existing comparator(s) only. Do not touch selection logic or hit rebuilding.

## Status
- Source change landed; unbuilt and untested as required.
- Changed paths: `crates/flamewm-task-manager/src/app.rs` adds start-time after PID to the existing stable sort comparator.
- Evidence: sort is centralized in `rebuild_hits`; `Process` carries `pid` and `start` (`crates/flamewm-task-manager/src/model.rs`). No `.vendor` precedent used; the local comparator already used PID as tie-break.
- Next worst: task manager bounded-row behavior and identity-safe sort/selection under large snapshots.
- Future acceptance: run the explicitly deferred Task Manager acceptance for ties across successive snapshots and PID reuse; no test was written or run in this source-only phase.
- Blockers: no source-only blocker; compilation and behavioral verification remain prohibited.
