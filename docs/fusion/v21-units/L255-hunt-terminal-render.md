V21-OPEN
# L255-hunt-terminal-render

## Ownership
May edit the terminal paint/render source under crates/flamewm-terminal/src/. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in terminal dirty-row paint. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
