V21-OPEN
# L781 task-manager sampling interval when hidden

## Evidence
- `crates/flamewm-task-manager/src/lib.rs:67-84`: worker messages and sampling intervals distinguish visibility from focus; unfocused cadence is three seconds.
- `crates/flamewm-task-manager/src/lib.rs:165-175`: worker waits on `SampleGate` while obscured and checks the mirrored hidden flag before `/proc` collection.
- `crates/flamewm-task-manager/src/lib.rs:191-215`: hidden worker parks without an interval timer; visible worker chooses focused/unfocused cadence.
- `crates/flamewm-task-manager/src/sample_gate.rs:1-3`: gate explicitly sleeps without a timer while obscured.

## Status
No production change: the requested behavior is already implemented (no sampling while hidden; slower sampling while visible but unfocused). Preserve the existing path; no safe gap found.

Changed paths: none.
Blockers: none.
Next: pursue another task-manager inefficiency only with a distinct evidenced root cause.
Future acceptance observations: hidden state parks without timed wakeups; visible unfocused state uses the existing slower cadence; focus recovery samples immediately.

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, caches, constants, existing key semantics; no per-item scans in hot paths; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: find the process sampling timer; if sampling continues while the window is minimized/unfocused/hidden and a visibility or focus flag already exists in the app, skip or lengthen sampling then; one change.
