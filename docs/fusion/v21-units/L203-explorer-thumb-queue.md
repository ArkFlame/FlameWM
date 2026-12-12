V21-OPEN
# L203-explorer-thumb-queue

## Ownership
May edit crates/flamewm-explorer/src/thumbs.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken existing comparisons documented as structural.

## Mission
Thumbnails: prioritize visible rows, cap concurrent decodes to 2, drop queue entries for rows scrolled away; cite file:line.

## Evidence
