V21-OPEN
# L242-hunt-terminal-pty

## Ownership
May edit crates/flamewm-terminal/src/app/pty.rs or the PTY reader file there. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in terminal PTY read/dirty-row path. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
