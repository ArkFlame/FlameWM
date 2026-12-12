V21-OPEN
# L149-taskbar-clock-damage

## Ownership
May edit crates/flamewm-shell/src/taskbar/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Taskbar clock/tray: minute rollover repaints only the clock rect; no repaint when text unchanged.

## Evidence
