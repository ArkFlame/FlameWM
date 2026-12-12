V21-OPEN
# L107-task-manager-stable-pid

## Ownership
Sole writer: crates/flamewm-task-manager/src (not app.rs accept() selection logic). Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, say exactly why with file:line and pick the next worst item in scope.

## Mission
Rows keyed by PID plus start time so a reused PID never inherits selection or scroll; sort ties break on PID; sampling updates mutate rows in place without reordering when the sort key is unchanged within hysteresis.

## Evidence
