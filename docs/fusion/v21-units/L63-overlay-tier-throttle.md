V21-OPEN
# L63-overlay-tier-throttle

## Ownership
crates/flamewm-wm-wayland frame callback/throttle for layers covered by a fullscreen window (L34 reported: covered Overlay-tier layers stay unthrottled).

## Mission
Throttle/skip frame callbacks and damage for layer surfaces fully hidden by an opaque fullscreen cover, resume with a fresh frame on uncover; no change to pacing flags or visible cadence.

## Handoff sections
9 (G02)

## Evidence
