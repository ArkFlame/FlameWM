V21-OPEN
# L126-gpu-idle-gate

## Ownership
May edit crates/flamewm-render-x11/src/app/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code already committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
When no surface is dirty and no animation active, ensure the render loop blocks with no timer wake; list each remaining periodic wake.

## Evidence
