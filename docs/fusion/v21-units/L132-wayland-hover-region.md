V21-OPEN
# L132-wayland-hover-region

## Ownership
May edit crates/flamewm-wm-wayland/src/render/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wayland shell-surface hover commits damage only for old/new rects (buffer damage not whole surface).

## Evidence
