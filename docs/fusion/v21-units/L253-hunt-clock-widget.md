V21-OPEN
# L253-hunt-clock-widget

## Ownership
May edit the clock/date widget source under crates/flamewm-shell/src/. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in clock widget tick and format. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
