V21-OPEN
# L24-renderer-hover-damage-r2

## Ownership
flamewm-render-*, flamewm-wm-x11 upload/damage paths, flamewm-wm-wayland scene/damage/cache, shell hover consumers if the trace needs them (re-read; L11 edits hover grammar). Read L05 and L04 unit files.

## Mission
P0 trace of bottom-right taskbar hover through input -> semantic state -> layout/paint/damage -> X11 upload/commit -> XWayland -> compositor from CURRENT source, find the exact cause of the full-panel/full-surface work, and fix it: exact old/new damage, retained base reuse, no scene rebuild or backdrop recapture on hover, trailing re-arm without dropping XDND/release wakes. Keep risky region paths gated unless source proves alpha/text/backdrop/cursor correctness.

## Handoff sections
8, 9, 11 (H01-H08)

## Evidence
