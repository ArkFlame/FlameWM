V21-OPEN
# L258-hunt-control-dbus

## Ownership
May edit crates/flamewm-control-dbus/src/lib.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in control D-Bus snapshot/ack paths. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
