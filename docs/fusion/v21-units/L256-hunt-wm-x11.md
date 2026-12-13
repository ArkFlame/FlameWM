V21-OPEN
# L256-hunt-wm-x11

## Ownership
May edit crates/flamewm-wm-x11/src/ files not named resource_*. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in X11 WM focus/stacking/hover paths. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
