V21-OPEN
# L05-renderer-damage

## Ownership
Renderer + X11/XWayland/Wayland composition (crates/flamewm-render-*, flamewm-wm-x11 render/upload paths, flamewm-wm-wayland scene/damage/cache). Do not edit shell taskbar files (L04).

## Mission
P0 downstream: why the retained-region/damage path is not active or invalidated on hover; exact old/new damage strips through the real transport (verify XPutImage/SHM/Present/XDamage), no full-surface upload when retained base valid, per-output Wayland damage without scene rebuild, backdrop invalidation only for lower-scene damage overlapping sampled region. Keep risky region paths gated unless source proves alpha/text/backdrop/cursor/terminal correctness. Never lose XDND wake or releases.

## Handoff sections
8, 9, 11 (H04-H07, G03)

## Evidence
