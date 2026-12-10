# Cursor plane hooks (for the drm/mod.rs and outputs.rs integrator)

New module: `crates/flamewm-wm-wayland/src/drm/cursor_plane.rs` (pure, no smithay or DRM types;
tests included). It has `#![allow(dead_code)]` so it compiles before the hooks land.

## 1. Module declaration (drm/mod.rs)

Add next to the other `mod` lines in `crates/flamewm-wm-wayland/src/drm/mod.rs`:

```rust
pub(crate) mod cursor_plane;
```

## 2. Probe per output (outputs.rs, where `compositor.surface().planes().cursor` is read, around the `cursor_planes` log at line ~784)

```rust
use crate::drm::cursor_plane::{CursorPlaneProbe, probe_verdict, path_for};

let cursor_info = compositor.surface().planes().cursor.first();
let probe = CursorPlaneProbe {
    plane_present: cursor_info.is_some(),
    formats: cursor_info
        .map(|p| p.formats.iter().map(|f| f.code as u32).collect())
        .unwrap_or_default(),
    device_cursor_size: {
        let s = d.device.cursor_size();
        (s.w, s.h)
    },
};
let verdict = probe_verdict(&probe);
let (cursor_path, reason) = path_for(
    std::env::var(crate::cursor::CURSOR_ENV).ok().as_deref(),
    verdict,
);
```

Use `cursor_path` and `reason` in place of the existing `choose_cursor_path` call (line ~255 of
`cursor.rs`, which stays as is). Log `cursor_path.label()` and `reason` at the startup log line.
Note: `FormatSet` iteration yields `DrmFormat` with a `code: Fourcc` field; if the field name differs
in the pinned smithay, read `third_party/smithay/src/backend/allocator/mod.rs` before compiling.

## 3. Per-output pointer state (drm/mod.rs, cursor-only paint path)

Keep one `CursorSnapshot` per output (`prev`). On each cursor-only paint (`DirtyScope::Cursor`):

```rust
use crate::drm::cursor_plane::{CursorImage, CursorSnapshot, CursorPlan, plan_update, image_fits};

let image = current_pointer_image.map(|(id, w, h)| CursorImage {
    id, width: w, height: h, scale_milli: (output_scale * 1000.0).round() as u32,
});
let fits = image.map_or(true, |i| image_fits(i, max_size));
let frame_path = if fits { cursor_path } else { CursorPath::Software };
let next = CursorSnapshot::new(image, cursor_origin(pointer, hotspot, scale), pointer_visible, pointer_locked);
match plan_update(frame_path, &prev_snapshot, &next) {
    CursorPlan::Idle => {}
    CursorPlan::PlaneMove { origin } => { /* set plane position only; no composition */ }
    CursorPlan::PlaneReload { image, origin } => { /* upload image, then set position */ }
    CursorPlan::PlaneHide => { /* disable cursor plane */ }
    CursorPlan::SoftwareDamage { rects } => { /* damage exactly these rects; cursor-only paint */ }
}
prev_snapshot = next;
```

`max_size` is the `max_size` of `CursorPlaneVerdict::Hardware`. An image that does not fit the plane is planned on the software path for that frame (`frame_path`), so it is drawn in the scene instead of being dropped.

`CursorSnapshot::new` hides the system cursor under pointer lock, so locked motion yields
`CursorPlan::Idle` and no scene rebuild. The `DirtyScope::Cursor` routing in drm/mod.rs must not
turn any of these plans into a scene rebuild.

## 4. Verification to run once the hooks are in (not run by this unit)

- `cargo test -p flamewm-wm-wayland cursor_plane` (gate run through the usual wrapper, not by this unit)
- Visual check: capture a frame with the pointer moved over a game and confirm the scene did not repaint
  (perf counters `cursor_plane_moves_s` in `pointer_stats.rs` should rise, `ring_full_scene_s` should not).
