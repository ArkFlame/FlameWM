V21-OPEN
# L193-terminal-pty-dirty

## Ownership
May edit crates/flamewm-terminal/src/** (not tabs.rs/pointer.rs hover code). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Terminal PTY read path: coalesce reads per frame, mark only changed rows dirty, skip repaint when output is identical; cite file:line.

## Evidence
