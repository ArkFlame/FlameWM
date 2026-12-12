V21-DONE
# L195-ipc-snapshot-diff

## Ownership
May edit crates/flamewm-control-core/src/** and crates/flamewm-control-dbus/src/lib.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
IPC: skip publishing a snapshot identical to the last one sent per client; cheap equality via revision counter; cite file:line.

## Evidence

- Status: useful implementation landed; source-only self-review completed; compile/test/runtime checks intentionally not run per task restrictions.
- Changed files:
  - `crates/flamewm-control-dbus/src/lib.rs`: `PublishedState` now stores the windows snapshot revision and suppresses repeats by revision in `is_repeat` (lines 566-568, 591-594); updated duplicate-suppression regression coverage and rationale (lines 1276-1330, 546-554).
- Blockers: no source blocker; verification was prohibited by the handoff.
- Next worst problems: workspace and display snapshot comparisons remain structural because derived occupancy and pending topology can change without the revision/generation values tracked here.
- Future acceptance observations: run the D-Bus crate's scoped tests and compile checks when permitted; confirm repeated window snapshots at one revision are dropped, changed revisions publish, and send failures leave cache state unchanged.
