V21-DONE
# L60-wayland-hover-damage

## Ownership
crates/flamewm-wm-wayland scene/damage/cache/XWayland-element paths (find them: rg 'damage' crates/flamewm-wm-wayland/src -l) and blur/backdrop invalidation. You are the SOLE writer of flamewm-wm-wayland scene/damage files; L34/L43 own pacing/scanout (do not touch those).

## Mission
P0 hover on XWayland taskbar surface raises Wayland compositor CPU. Trace in CURRENT source: XWayland surface commit with a small damage rect -> compositor element damage -> scene cache invalidation -> output damage tracker -> blur/backdrop recapture. Find where a small damage still produces a full element/scene rebuild, a full-output repaint, or blur recapture (self/hover/cursor damage must NOT invalidate the sampled backdrop; only lower-scene damage overlapping the sampled region plus kernel margin should). Fix the exact cause; preserve occlusion and final frame; do not change pacing flags. Record the causal chain with file:line in Evidence.

## Handoff sections
8, 9 (H06, H07)

## Evidence

Causal chain in current source:
- `crates/flamewm-wm-wayland/src/handlers.rs:469-508`: an XWayland content commit classifies as
  `SurfaceLocalPixels` and goes through `State::invalidate_commit`.
- `crates/flamewm-wm-wayland/src/state/redraw.rs:303-331`: the invalidation is recorded; with no
  scoped rect it calls `request_paint`, which marks the whole scene dirty.
- `crates/flamewm-wm-wayland/src/state/redraw.rs:336-360`: `scoped_scene_damage` only knows a
  `WindowId` context, so every unmanaged surface commit is `SceneDamage::Full`.
- The scene rebuild runs `refresh_desktop_backdrop` (`render/backdrop.rs`, now at 1391), which
  compares the desktop stamp and recaptures on `StampDamage::Unknown`.
- `render/backdrop.rs` `unmanaged_role` marks an above strut surface as `CaptureRole::Dock`: it is
  drawn into the desktop capture, while `render/mod.rs:1779-1787` draws its blend backdrop from the
  separate `dock_backdrop` capture.
- Before this change `desktop_consumer_regions` listed every unmanaged surface above the desktop
  (the Dock included) and every managed window's whole rect. The Dock's own hover damage therefore
  overlapped its own listed region in `desktop_damage`, returned `StampDamage::Unknown`, and forced
  a desktop recapture (full readback, blur, and titlebar/popup re-upload) on each throttled hover
  frame. A managed window's client damage did the same through its own whole-window region, though
  only its titlebar samples the capture (`render/titlebar.rs:676-697`).

Reference: none consulted; .vendor was not needed. The change follows the existing capture-role
and stamp contracts in-tree.

## Status
landed (source-only unit: nothing was compiled or tested)

## Files changed
- `crates/flamewm-wm-wayland/src/render/backdrop.rs`: desktop consumer regions are now the rects
  actually sampled (titlebar bands, menu/tooltip tiles) grown by the blur kernel reach; Docks no
  longer count as desktop-capture consumers; added `unmanaged_reads_desktop`, `sampled_region` and
  host-side unit tests.

## Blockers
None.

## Next worst problems found
- `refresh_dock_backdrops` materialises `scene::front_to_back` (cloning every scene owner) on
  every non-flat scene paint, hover-only paints included; a pooled buffer would remove that
  per-frame allocation.
- `scoped_scene_damage` still answers `Full` for every unmanaged surface commit
  (`state/redraw.rs:336-360`): even with `FLAMEWM_SCOPED_PIXEL_PAINT=1`, a Dock hover can only skip
  unreached outputs, never scope the element build, because unmanaged surfaces have no `WindowId`
  context.
- Titlebar consumer regions are added for every visible decorated window even when the bar lies
  outside the output; clipping regions to the output rect would avoid a few false recaptures.

## Future acceptance observations (not tests)
- Rapid hovering across taskbar icons should leave the desktop capture's stored commits unchanged
  (no recapture) unless a menu/tooltip tile or a titlebar overlaps the changed Dock pixels.
- Client content scrolling under its own titlebar should still refresh that titlebar backdrop, and
  a menu opened over changed desktop pixels should show fresh pixels.
