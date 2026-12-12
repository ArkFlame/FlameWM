V21-OPEN
# L153-wm-x11-damage-merge

## Ownership
May edit crates/flamewm-wm-x11/src/**damage*.rs and compositor paint code. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
WM X11 damage: merge overlapping rects per frame, skip frame when merged damage empty; cite file:line.

## Evidence
