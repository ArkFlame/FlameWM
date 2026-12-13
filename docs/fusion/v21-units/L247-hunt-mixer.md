V21-OPEN
# L247-hunt-mixer

## Ownership
May edit the Mixer/audio popup source under crates/flamewm-shell/src/taskbar/status/. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in mixer popup row/slider/tab handling. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
