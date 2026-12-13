V21-OPEN
# L250-hunt-terminal-input

## Ownership
May edit crates/flamewm-terminal/src/app/input.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in terminal key encoding and selection. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
