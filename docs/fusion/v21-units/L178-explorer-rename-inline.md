V21-OPEN
# L178-explorer-rename-inline

## Ownership
May edit crates/flamewm-explorer/src/app/** rename code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new ProcessRequest/enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer inline rename: F2/slow-click enters edit, Enter commits, Esc cancels, conflict shows message; no full refresh, update only the renamed row.

## Evidence
