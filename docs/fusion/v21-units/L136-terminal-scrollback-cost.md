V21-OPEN
# L136-terminal-scrollback-cost

## Ownership
May edit crates/flamewm-terminal/src/grid*.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Scrollback: ring buffer of rows with O(1) push and no per-line shift; cap memory by line count.

## Evidence
