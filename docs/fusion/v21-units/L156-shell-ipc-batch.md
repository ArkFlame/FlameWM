V21-DONE
# L156-shell-ipc-batch

## Ownership
May edit crates/flamewm-control-core/src/**, flamewm-shell control client. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Shell control IPC: coalesce repeated identical requests inside one tick; drop superseded slider-drag requests, keep the final.

## Evidence

- Current queue owner: `crates/flamewm-control-core/src/mutations.rs`; `submit`
  appended every request to its bounded FIFO, so adjacent drag updates could
  consume capacity and execute obsolete values.
- Current shell client: `crates/flamewm-shell/src/control_actions.rs:234-263`;
  routes requests to the core queue, while `app/ipc.rs:167-171` submits
  asynchronously. No separate shell slider IPC batching layer exists.
- Implemented queue-level coalescing only for adjacent pending
  `SystemAction::SetVolume` requests with the same target and audio/server
  generations. It replaces the pending mutation with the newest request and
  ID; all other operations preserve FIFO/action ordering. Volume updates can
  replace a pending tail even at capacity.
- `.vendor/**` contained no available reference corpus, so no upstream precedent
  was consulted. No source copied.

## Completion

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-control-core/src/mutations.rs` — coalesce superseded adjacent
    volume slider mutations for the same still-current audio target.
  - `docs/fusion/v21-units/L156-shell-ipc-batch.md` — record evidence, result,
    constraints, and deferred acceptance.
- Blockers: exact-tick boundary is not represented by this queue; coalescing is
  bounded to adjacent pending updates before worker dequeue. Superseded queue
  IDs intentionally receive no result; current shell result handling has no
  per-volume pending-ID correlation.
- Next worst source-confirmed problems found: none investigated beyond this
  queue/client path.
- Future acceptance observations (not tests): rapid same-target drag should
  deliver its final queued percentage; different targets, generation changes,
  and intervening actions must retain FIFO ordering; capacity should remain
  bounded; final response should correspond to the surviving request ID.
