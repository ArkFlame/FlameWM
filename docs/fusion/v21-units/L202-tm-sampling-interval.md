V21-OPEN
# L202-tm-sampling-interval

## Ownership
May edit crates/flamewm-task-manager/src/lib.rs and model.rs (Edit only). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken existing comparisons documented as structural.

## Mission
Task Manager sampling: slow the sample interval when the window is unfocused/minimized, resume on focus; skip /proc reads for off-screen rows beyond the virtual window where the model allows; cite file:line.

## Evidence
