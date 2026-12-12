V21-OPEN
# L197-taskbar-hover-r2

## Ownership
EXTENDED: may edit any file under crates/flamewm-shell/src/taskbar/** and crates/flamewm-shell/src/app/*.rs for hover. Prior L188 returned no code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Trace taskbar pointer-motion to repaint: find where hover target is stored; add early return when target unchanged; on change record damage = union(old,new) rects padded; do not rebuild text/icons. Write real Edit changes with file:line.

## Evidence
