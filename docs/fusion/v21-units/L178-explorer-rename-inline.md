V21-OPEN
# L178-explorer-rename-inline

## Ownership
May edit crates/flamewm-explorer/src/app/** rename code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new ProcessRequest/enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer inline rename: F2/slow-click enters edit, Enter commits, Esc cancels, conflict shows message; no full refresh, update only the renamed row.

## Evidence

- Current inline edit/projection: `crates/flamewm-explorer/src/app/editing.rs:35-61`,
  `menus.rs:270-277`, `projection.rs:876-883`.
- Current keyboard path: `crates/flamewm-explorer/src/app/input.rs:403-410,445-449`
  already provides Escape cancellation, Enter commit, and F2.
- Current local rename completion is generic and triggers full `scan()`:
  `workers.rs:365-368`, `app/input.rs:734-748`. The generic result discards
  `from`/`to`, preventing safe single-row reconciliation. Shared hub request is
  in `L178-explorer-rename-inline.hub.md`.
- Row click timing currently distinguishes only double-click open at
  `app/input.rs:266-272`; no slow-click rename timer/state is present.
- `.vendor/**` search found no vendor source in this checkout, so no reference
  implementation was available. No code was copied.

## Completion

- Status: partial; no production code was landed in this pass.
- Files changed:
  - `docs/fusion/v21-units/L178-explorer-rename-inline.md` — corrected the
    source findings and recorded the ownership blocker and future observations.
- Blockers:
  - The existing `WorkerResult::Completed(Result<String, String>)` in
    `crates/flamewm-explorer/src/main.rs` loses rename identity. The requested
    identity-carrying completion must be added by the parent because
    `main.rs`, `workers.rs`, and the remote dispatch are outside this unit's
    owned `app/**` paths.
  - Without that shared contract, owned app code cannot safely reconcile the
    renamed entry or selection in place for either local or remote rename.
- Next worst problems found:
  - Other successful generic file operations also call `scan()`; investigate
    only under an explicitly assigned scope.
- Future acceptance observations (not tests): F2 and a second click 500–1500 ms
  after the first click on the selected row enter inline rename; Enter commits
  and Escape cancels. A destination conflict preserves the old entry/selection
  and displays the failure. Success updates only the matching row path/name and
  selected path/anchor, preserves remaining entry metadata, clears progress,
  reports success, and performs no full scan. Confirm both local and remote
  rename flows after the parent integrates the shared identity-bearing result.

## Source review and route evidence

- Workspace version evidence: `Cargo.toml:6` says `0.2.48`; `scripts/version`
  invokes Python and was not run under the explicit Python prohibition.
- Loaded routes: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, `flamewm-reference-mining`, `lean-code`,
  and `no-adhoc-scripts`.
- Source reviewed: `app/input.rs` (click timing, keyboard keys, generic
  completion), `app/editing.rs` (rename commit), `app/menus.rs` (inline edit),
  `main.rs` (shared result enum and remote rename dispatch), and `workers.rs`
  (local rename worker).
- Existing app source already implements F2 and slow-click rename; the earlier
  statement that no slow-click path exists is stale. Both rename backends
  currently return the generic completion and trigger a full scan on success.
- Reference search found no applicable rename implementation to adapt; no
  reference code was copied.
- Constraints observed: source-only; no git, cargo, Python, builds, or tests.
