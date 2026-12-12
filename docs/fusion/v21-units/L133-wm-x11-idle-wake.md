V21-OPEN
# L133-wm-x11-idle-wake

## Ownership
May edit crates/flamewm-wm-x11/src/runtime/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Idle: list every periodic timer in the X11 WM runtime loop; gate each so a quiet desktop with no animation blocks in poll with no timeout.

## Evidence
