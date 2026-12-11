# V19 cursor hub handoff

Source-only scan; runtime behavior and upload frequency are not verified.

## Required hub changes

- `crates/flamewm-wm-wayland/src/drm/mod.rs:945-979`: the cursor snapshot
  identifies a client cursor by surface protocol ID, not by its committed content.
  Include render-element identity and commit state, including subsurfaces, in the
  image identity. Otherwise a same-size cursor surface update can be classified
  as `Idle` or `PlaneMove`, leaving the old image on the plane. The same issue
  affects XWayland cursor surfaces.
- `crates/flamewm-wm-wayland/src/drm/mod.rs:2794-2830`: do not advance the
  displayed snapshot before the plan has actually been applied. A failed or
  refused plane move falls back to rendering, but the snapshot is already
  replaced; a subsequent idle comparison can suppress an outstanding update.
  Track completion of the render/flip and retain the prior snapshot on failure.
- `crates/flamewm-wm-wayland/src/drm/mod.rs:2798-2815`: plane-only movement is
  opt-in and guarded; the normal path still constructs cursor elements and enters
  the render path. Make the fast path available by default only after proving
  its guards and fallback, and avoid constructing the cursor element vector on
  a position-only move. Convert the global physical origin to the output-local
  destination expected by the plane, accounting for output scale and transforms.
- `crates/flamewm-wm-wayland/src/drm/mod.rs:2767-2797`: track the previously
  applied path as well as the new one. Switching between hardware and software
  must remove the old representation and damage the old and new software
  rectangles as appropriate; planning solely from the new path cannot express
  that transition. Keep normal composition when a plane assignment is refused.

## Scan notes

- `cursor_plane.rs` plans inline software damage and separates hardware moves
  from reloads, but this is a plan, not evidence that the plane is assigned.
  `cursor.rs:284-327` constructs a vector of elements on every call, including
  client surface trees. Named cursor buffers are cached; that alone does not
  prove that uploads occur only on image changes.
- `third_party/smithay/src/backend/drm/compositor/mod.rs:2529-2547` describes
  the plane move as preserving the framebuffer and sending no cursor damage;
  it may refuse the move, requiring the normal render path.
- XWayland client buffer copies outside the cursor surface path were not traced
  end to end. Verify imports, copies, damage and image commits with the render
  owner; do not assume the cursor scan proves zero-copy operation.
- Builds, tests, runtime measurements, and Git inspection were prohibited by
  this worker brief. Validate multi-output crossings, same-size client commits,
  oversized images, plane refusal, in-flight flips, transforms and software
  fallback before claiming the acceptance criteria.
