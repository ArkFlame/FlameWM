V21-DONE
# L140-explorer-thumbnail-cache

## Ownership
May edit crates/flamewm-explorer/src/**thumb*.rs and icon code. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer icons/thumbnails: LRU cache keyed by (path, mtime, size); decode off the UI thread; no re-decode on scroll back.

## Evidence

- Route loaded: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`. Read
  `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, workspace
  `AGENTS.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`,
  `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and this unit. `scripts/version` was
  inspected but not run because it invokes Python, which this brief forbids.
- Active-source trace: `crates/flamewm-explorer/src/thumbs.rs` owns the queue and
  cancellation check (`ThumbQueue::{retain,wants,release,clear}`); the worker calls
  `render_thumbnail_while` with `queue.wants` in
  `crates/flamewm-explorer/src/workers.rs:70-96`; visible-row retention is wired in
  `crates/flamewm-explorer/src/app/projection.rs:810-829`.
- Root cause: cancelling an in-flight key removed its identity immediately. If the same
  key was queued again before the worker's next stage check, `wants` found the replacement
  in the queue and incorrectly let the old decode continue. That could duplicate a decode.
- Reference: `.vendor/cosmic-epoch/cosmic-viewer/viewer-core/src/cache.rs`,
  local revision unknown, SPDX `GPL-3.0-only` (corroborated by
  `viewer-core/tests/cache_integration.rs`). Its bounded cache and separate pending-key
  sets informed the distinction between cached and pending state; it has no matching
  in-flight cancellation behavior, so no code was copied.
- Implementation preserves the cancelled in-flight key/state until `release`. A
  replacement request with the same key no longer makes the old worker's `wants` check
  succeed; its queued replacement remains available to the next worker iteration. A final
  `wanted` check after each decode also rejects results cancelled during non-interruptible
  vector/icon decoding.

## Delivery

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-explorer/src/thumbs.rs` — preserve in-flight cancellation identity
    through worker release, preventing same-key requeue from reviving stale work.
  - `docs/fusion/v21-units/L140-explorer-thumbnail-cache.md` — record route, source
    trace, reference provenance, delivery status and future acceptance observations.
- Blockers: upstream/reference revision is not recoverable without the prohibited Git
  command; the local checkout contents and SPDX license marker are recorded instead.
- Next worst problems found: none confirmed in the inspected thumbnail queue path; the
  remaining decoder/cache pipeline needs independent source review before assigning a
  further issue.
- Future acceptance observations: rapid scroll-away and return for the identical
  path/mtime/size should abandon the old decode at its next stage and complete only the
  replacement request; scrolling across many image rows should retain existing LRU,
  queue-bound and row-icon behavior.
