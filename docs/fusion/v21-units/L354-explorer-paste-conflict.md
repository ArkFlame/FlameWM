V21-DONE
# L354 explorer paste conflict

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/**: pasting into a folder with a same-named entry must generate a non-overwriting name (name (copy), name (copy 2)) in the worker, never overwrite silently. Find the paste/copy worker and fix with bounded loop, wired to existing callers.

## Evidence

- `crates/flamewm-explorer/src/app/transfers.rs`: `start_transfer_to` checks collisions and `send_transfer` queues `WorkerJob::Transfer`; same-folder clipboard paste routes through `start_duplicate`.
- `crates/flamewm-explorer/src/jobs.rs`: `transfer_one` calls `destination_for` for `Conflict::KeepBoth`; `copy_publish`/`publish` ultimately uses `rename_into(..., false)` with `RenameFlags::NOREPLACE`, protecting against a destination created after name selection.
- No `.vendor` precedent was used; the existing local duplicate-name policy in `duplicate_destination` was reused.

## Status

- Status: landed (source-only; unverified)
- Files changed:
  - `crates/flamewm-explorer/src/lib.rs` — route an occupied keep-both destination through the existing bounded copy-name generator.
  - `docs/fusion/v21-units/L354-explorer-paste-conflict.md` — record implementation evidence and deferred acceptance observations.
- Blockers: none for the source change. Static inspection only; compile/runtime behavior remains unverified.
- Next worst problems found: `duplicate_destination` and `destination_for` use lossy filename conversion; their fixed 10,000-candidate bound ends at a fallback path that may itself be occupied. `NOREPLACE` prevents overwrite, but an exhausted namespace or concurrent creation fails the transfer instead of trying another candidate.
- Future acceptance observations (not tests): paste over an occupied same-named file and directory yields `name (copy)` then `name (copy 2)`; concurrent destination creation never overwrites; exhausted candidate range reports a visible failure and preserves all existing entries.
