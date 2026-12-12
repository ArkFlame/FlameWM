V21-DONE
# L63-overlay-tier-throttle

## Ownership
crates/flamewm-wm-wayland frame callback/throttle for layers covered by a fullscreen window (L34 reported: covered Overlay-tier layers stay unthrottled).

## Mission
Throttle/skip frame callbacks and damage for layer surfaces fully hidden by an opaque fullscreen cover, resume with a fresh frame on uncover; no change to pacing flags or visible cadence.

## Handoff sections
9 (G02)

## Evidence

- `crates/flamewm-wm-wayland/src/scene.rs:357-387` places Overlay layers ahead of fullscreen
  windows; they remain visible and must retain normal callbacks. The same traversal identifies
  hidden Top, Bottom, and Background layers.
- `crates/flamewm-wm-wayland/src/drm/mod.rs:608-634` has the compositor's conservative opacity
  predicate, including buffer format, opaque region, window opacity, and blur.
- `crates/flamewm-wm-wayland/src/drm/events.rs:1162-1192` owns per-output layer callback
  dispatch and the covered callback throttle.
- `.vendor` search found no matching local reference implementation; no vendor code or license
  material was used.
- Route: source-first, semantic-modularization, rust-systems, performance-proof. Loaded all four.

## Delivery

- Status: partial. Landed a safe callback-throttle correction; damage suppression is not addressed.
- Files changed:
  - `crates/flamewm-wm-wayland/src/drm/events.rs`: apply the occluded callback interval to lower
    layers only when the per-output fullscreen cover passes the existing opacity predicate.
  - `docs/fusion/v21-units/L63-overlay-tier-throttle.md`: record ownership evidence, route, result,
    and deferred acceptance.
- Blockers: the scene traversal keeps Overlay-tier surfaces above fullscreen covers, so they are
  visible and cannot be throttled without violating visible cadence. The current scene walk also
  excludes lower layers independently of opacity; repairing transparent-cover composition is
  outside this callback-only change. Damage-trigger suppression was not traced to a safe owning hook.
- Next worst source-confirmed problems: trace layer-surface commit damage scheduling for covered
  outputs; reconcile transparent fullscreen scene visibility with callback classification.
- Future acceptance observations (not tests): confirm covered lower layers receive no more than the
  occluded callback interval only under opaque covers; confirm transparent covers and all Overlay
  surfaces retain display cadence; confirm uncover promptly delivers the pending callback and
  fresh content; observe damage work separately before claiming it is suppressed.
- Verification: source inspection only. No build, test, runtime, or performance measurement was run.
