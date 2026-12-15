V21-DONE
# L332 task manager stable pid selection

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages, never change renderer damage semantics (no full-dirty on scroll), never rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager/src/**: selection must be keyed by (pid,start-time) so it survives resort and refresh, and Kill/End must act on the keyed process verified against the current snapshot immediately before the signal. Audit the selection and action path and fix any index-based use with caller wiring. Do NOT add early returns that skip rebuilding hit indices.

## Evidence

- `crates/flamewm-task-manager/src/app.rs`: `Application::accept` preserved a removed process's old hit-list position and silently selected the replacement row. Selection and confirmation are now cleared when the selected `(pid, start)` disappears. `Application::dispatch` now also checks that the confirmed identity remains in the current snapshot immediately before enqueueing.
- `crates/flamewm-task-manager/src/model.rs`: `signal_with` already verifies live PID/start identity, opens a pidfd, verifies identity again, and signals the pinned process (with a guarded fallback). No change needed to this race protection.
- Reference-first check: searched `.vendor/cosmic-epoch` for `ProcessKey` definition; no matching definition was present, so no upstream precedent was used. No revision/license claim applies.

## Status

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-task-manager/src/app.rs` — prevent stale selection retargeting and cancel stale confirmed actions against the current snapshot.
  - `docs/fusion/v21-units/L332-taskmanager-stable-pid-actions.md` — record source evidence and completion.
- Blockers: compilation/runtime behavior is unverified because the brief forbids builds, tests, and runs.
- Next worst source-confirmed problem: none identified in this bounded selection/action trace; sorting, scrolling, keyboard movement, context menu, and confirmation were identity-based.
- Future acceptance observations: after resort and refresh, the same `(pid, start)` remains selected; when it exits or PID is reused, selection and its confirmation disappear rather than move to another row; an action for an identity absent from the current snapshot is cancelled, and a live identity is rechecked by the worker immediately before its signal.
