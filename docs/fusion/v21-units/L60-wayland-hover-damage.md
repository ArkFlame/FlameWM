V21-OPEN
# L60-wayland-hover-damage

## Ownership
crates/flamewm-wm-wayland scene/damage/cache/XWayland-element paths (find them: rg 'damage' crates/flamewm-wm-wayland/src -l) and blur/backdrop invalidation. You are the SOLE writer of flamewm-wm-wayland scene/damage files; L34/L43 own pacing/scanout (do not touch those).

## Mission
P0 hover on XWayland taskbar surface raises Wayland compositor CPU. Trace in CURRENT source: XWayland surface commit with a small damage rect -> compositor element damage -> scene cache invalidation -> output damage tracker -> blur/backdrop recapture. Find where a small damage still produces a full element/scene rebuild, a full-output repaint, or blur recapture (self/hover/cursor damage must NOT invalidate the sampled backdrop; only lower-scene damage overlapping the sampled region plus kernel margin should). Fix the exact cause; preserve occlusion and final frame; do not change pacing flags. Record the causal chain with file:line in Evidence.

## Handoff sections
8, 9 (H06, H07)

## Evidence
