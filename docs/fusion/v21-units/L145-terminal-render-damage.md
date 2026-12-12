V21-OPEN
# L145-terminal-render-damage

## Ownership
May edit crates/flamewm-terminal/src/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Terminal: cursor blink and output bursts repaint only dirty rows; blink timer stops when unfocused or hidden.

## Evidence
