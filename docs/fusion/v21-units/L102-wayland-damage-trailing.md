V21-OPEN
# L102-wayland-damage-trailing

## Ownership
Sole writer: crates/flamewm-wm-wayland/src/render/damage*.rs (create if absent) and render/mod.rs only for wiring. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Wayland trailing hover state: after a hover damage frame is skipped or coalesced, ensure one trailing repaint of the final state is scheduled (no dropped last hover state); find where frame damage is dropped when the output is busy (rg 'pending_damage|coalesce' in crates/flamewm-wm-wayland/src/render) and add the trailing flag cleared on the next presented frame.

## Evidence
