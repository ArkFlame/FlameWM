V21-OPEN
# L195-ipc-snapshot-diff

## Ownership
May edit crates/flamewm-control-core/src/** and crates/flamewm-control-dbus/src/lib.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
IPC: skip publishing a snapshot identical to the last one sent per client; cheap equality via revision counter; cite file:line.

## Evidence
