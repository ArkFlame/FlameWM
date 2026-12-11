# V19 scanout comparison

Source-only comparison; no runtime or hardware behavior has been verified. The
reference trees are historical snapshots, not runtime dependencies.

## Plane eligibility

- Smithay `src/backend/drm/compositor/mod.rs:1-44` walks the actual element
  stack, tests plane assignments atomically, and composites rejected elements.
  An opaque underlay must not overlap a lower assigned plane; primary scanout
  can coexist with other assigned planes. The cursor has its own plane path.
- COSMIC `cosmic-comp/src/backend/kms/surface/mod.rs:1053-1055` suppresses
  overlay assignment during active fullscreen or animations, not globally.
  Its feedback at `:1528-1583` advertises primary and overlay format/modifier
  sets intersected with render formats in tranches marked Scanout, preserving
  a rendering fallback. FlameWM also marks scanout tranches
  (`crates/flamewm-wm-wayland/src/dmabuf.rs:353-368`); the flag is a
  preference, not proof that an atomic plane assignment will succeed.
- KWin `src/backends/drm/drm_layer.cpp:175-213,263-275` checks modeset,
  shadow buffer, color pipeline, integer source coordinates and plane
  transform support, and obtains plane format/modifier capabilities. Hardware
  transform is allowed when supported; KWin has its own hardware restrictions.

FlameWM `drm/mod.rs:514-556,1017-1152,1390-1415` adds a fullscreen
candidate gate, default-off borderless cover, opaque-format-only gate,
normal-output-transform and unit-scale gates, and a blanket unoccluded
requirement. These preclude assignments Smithay's plane planner can consider;
they are not claims that every such assignment will work on hardware. Top
layers, switcher, lock, screencopy, filters and the blue-light veil also veto
the fast path. Those visual/security constraints must not simply be removed:
the reference plane stack and effects may handle them differently. FlameWM
disables overlay assignment by default and has no general underlay policy at
this gate. Its hardware cursor permission is independent of primary scanout;
a software cursor can still require composition.

## Refusal and retry

Smithay `src/backend/drm/compositor/mod.rs:3622-3677` reuses failed plane
tests only for matching element properties and unchanged active plane state;
cursor movement alone is ignored, but adding or removing a cursor changes the
active plane snapshot. FlameWM `drm/mod.rs:994-1014,3331-3351,3631-3639`
instead records a coarse surface/buffer/plane/geometry key after a render test
failure, and three distinct failures within two seconds back off the surface.
Previously both the exact refusal and surface backoff could persist until
clear or eviction, even after relevant plane state changed. The owned cache
now expires both after two seconds, with a fresh two-second cooldown after
the third refusal; retry still requires a subsequent paint. Modeset clearing
remains in the parent module. The cache remains coarser than Smithay: it does
not track plane configuration, modifiers, transforms, cursor or output state.
The key uses protocol object identifiers, which are client-local; the parent
should use client-qualified object identity and the actual attempted plane.
The render error does not identify which assignment caused the atomic failure.
KWin failure-cache invalidation and retry timing were not established from the
inspected source and must not be assumed equivalent.

## Owned changes and handoff

`drm/failed_scanout.rs` bounds refusal and backoff lifetimes and adds a
deterministic cooldown regression case. `scanout_overlay_veto.rs` widens
rectangle endpoint arithmetic so extreme coordinates cannot overflow and
misclassify an overlay. The parent owns `drm/mod.rs`; no parent changes were
made. Builds, tests, and live KMS verification are deferred to the
orchestrator under the source-only brief.
