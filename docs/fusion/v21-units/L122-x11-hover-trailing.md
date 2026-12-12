V21-OPEN
# L122-x11-hover-trailing

## Ownership
May edit crates/flamewm-render-x11/src/app/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Ensure a hover frame dropped or coalesced while a present is in flight schedules one trailing repaint of the final hover state.

## Evidence
