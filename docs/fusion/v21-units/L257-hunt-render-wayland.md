V21-OPEN
# L257-hunt-render-wayland

## Ownership
May edit crates/flamewm-wm-wayland/src/ files not named resource_*. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in Wayland WM input/focus paths. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
