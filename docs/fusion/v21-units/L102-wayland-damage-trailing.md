V21-DONE
# L102-wayland-damage-trailing

## Ownership
Sole writer: crates/flamewm-wm-wayland/src/render/damage*.rs (create if absent) and render/mod.rs only for wiring. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Wayland trailing hover state: after a hover damage frame is skipped or coalesced, ensure one trailing repaint of the final state is scheduled (no dropped last hover state); find where frame damage is dropped when the output is busy (rg 'pending_damage|coalesce' in crates/flamewm-wm-wayland/src/render) and add the trailing flag cleared on the next presented frame.

## Evidence

- Read current `render_frame` in `crates/flamewm-wm-wayland/src/render/mod.rs`: it consumed
  `scene_dirty` before taking the backend and returned immediately if `state.backend` was absent,
  losing that repaint request. It now restores a full repaint request for the next available
  opportunity. No `.vendor` precedent was available/consulted; this is a FlameWM lifecycle fix.

## Delivery

- Status: landed
- Files changed:
  - `crates/flamewm-wm-wayland/src/render/mod.rs` — retain scene repaint obligation if no backend can be taken.
  - `docs/fusion/v21-units/L102-wayland-damage-trailing.md` — record evidence, scope and deferred acceptance.
- Blockers: no direct busy-output/queued-frame skip handling was located in the owned render module; DRM queue/presentation implementation is outside this unit's owned paths.
- Next worst problems found: investigate whether DRM's pending-frame/presentation gate drops the final scene repaint while a frame is queued; that code is owned outside this unit.
- Future acceptance observations (not tests): during a backend-unavailable frame opportunity, confirm the final changed scene is presented after backend recovery; during rapid hover with queued output frames, confirm the latest hover state is eventually presented without losing ordered events.
