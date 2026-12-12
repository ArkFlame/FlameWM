V21-OPEN
# L142-wayland-idle-wake

## Ownership
May edit crates/flamewm-wm-wayland/src/state/**, render/mod.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wayland idle: list every repeating timer source; gate on animation/dirty state so a quiet session has no wake.

## Evidence
