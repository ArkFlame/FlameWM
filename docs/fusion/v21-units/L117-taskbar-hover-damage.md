V21-OPEN
# L117-taskbar-hover-damage

## Ownership
May edit crates/flamewm-render-x11/src/app/**, crates/flamewm-shell/src/taskbar/**. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Taskbar hover P0: verify hover emits exactly old+new button rects as damage with no whole-bar repaint and no dwell timer; fix any path that damages the whole panel on pointer move.

## Evidence
