V21-DONE
# L313 task manager cpu sort

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Do not move or reorder existing routing stages; make additive, locally verifiable changes.

## Mission
crates/flamewm-task-manager/src/app.rs ensure_hits sorts the full matching list on every CPU-order change. Add a cheap guard: skip re-sort when the ordered key vector (pid,cpu bucket) is unchanged and when only values within the hysteresis band moved; keep PID+start-time selection stable. Fix with caller wiring.

## Status

Landed (source-only; uncompiled and untested).

## Files changed

- `crates/flamewm-task-manager/src/app.rs` — retain a reusable filtered CPU sort-key signature and preserve the already sorted hit indices when stable keys and direction are unchanged; existing PID/start-time hysteresis remains in force.
- `docs/fusion/v21-units/L313-taskmanager-sort-guard.md` — record completion and deferred acceptance.

## Blockers

- None for source change. Static compilation and runtime behavior remain unverified by the source-only contract.

## Next worst problems found

- None assessed beyond this focused sort path.

## Future acceptance observations (not tests)

- Repeated snapshots with identical filtered `(pid, start-time, CPU-key)` inputs, including CPU changes inside the existing hysteresis band, retain row order without invoking the comparator/sort path.
- CPU changes that alter the key vector, sort direction changes, process exit/PID reuse, or switching to another sort must rebuild correct order while selection remains bound to PID plus start time.
- Confirm snapshots are always ascending PID order at the producer boundary, since the cache intentionally keeps hit indices when that identity sequence is unchanged.
