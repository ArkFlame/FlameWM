V21-DONE
# L365 task manager end-task confirm text

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager/src: the End process confirmation should name the process (name and pid) and distinguish Terminate from Kill in its message; use existing Confirm struct and message fields only. Do not touch selection or hit logic.

## Status
- Status: landed.
- `crates/flamewm-task-manager/src/app.rs`: Terminate confirmation now explicitly says “Terminate”; it already includes the process name and PID. Kill remains distinct as “Force kill” and includes the same identity.
- Blockers: none.
- Reference evidence: `.vendor` phrase search timed out; no vendor implementation informed this wording change.
- Next worst problems found: none investigated beyond the assigned confirmation-message path.
- Future acceptance observations: both confirmation dialogs visibly identify the same selected process by name and PID while making the requested action unmistakable; confirm dialogs close or remain bound to their existing PID/start identity on selection changes.
- Verification: source inspection only. No build, tests, runtime, or git commands were run, as required.
