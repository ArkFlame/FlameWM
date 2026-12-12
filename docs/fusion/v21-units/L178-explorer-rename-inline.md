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

- Status: partial; existing F2/inline edit/Enter/Escape path was verified by
  source inspection, but the requested success reconciliation and slow-click
  rename were not landed.
- Files changed: `L178-explorer-rename-inline.hub.md` — requests the minimal
  shared worker-result API needed to update one renamed row safely.
- Blockers: implementing one-row success handling requires `from`/`to` to cross
  the shared worker-result enum, which is outside this unit's ownership.
  Slow-click rename requires a delayed action lifecycle; no such timer contract
  was found in the owned app source.
- Next worst problems found: generic successful file operations also trigger
  full directory scans; slow-click rename has no timer/state path.
- Future acceptance observations (not tests): F2 and delayed second click enter
  inline edit; Enter commits; Escape cancels; an existing destination leaves
  the old row intact and displays a conflict; success changes only the target
  row and selected identity, without a directory scan. Exercise both local and
  remote rename paths after the shared completion contract is integrated.
