V21-OPEN
# L59-x11-hover-region-path

## Ownership
crates/flamewm-render-x11/src/app/{damage_plan.rs,render.rs,images.rs,events/window.rs,paint_region.rs (find it)} and the shell-side surface paint submit that feeds it (rg for the function that turns a hover state change into a surface repaint request in flamewm-shell and flamewm-render-x11 app/mod.rs). You are the SOLE writer of flamewm-render-x11 app/**. L50 proved the shell input route is clean (route.rs returns early on ordinary hover); the remaining P0 is HERE.

## Mission
P0 taskbar bottom-right hover costs ~1s lag and CPU on XWayland + Wayland. Trace in CURRENT source: shell hover change -> what repaint request is emitted (region or full?) -> render-x11 handling in damage_plan.rs/paint_region.rs -> which XPutImage/SHM/CopyArea/damage is sent. Determine EXACTLY why a hover change causes full-panel/full-surface work (is the region path opt-in/gated off? invalidated by backdrop/blur? any per-event full rebuild?). Fix: exact old+new padded hover rects restored from the retained base, no full upload, no backdrop recapture for self-damage, trailing latest state always painted. Keep risky region paths gated unless source proves alpha/text/backdrop/cursor correctness; if you enable a path, prove each of those four from the code. Write the causal chain with file:line into the Evidence section, then land the fix.

## Handoff sections
8 (H01, H04, H05, H07)

## Evidence
