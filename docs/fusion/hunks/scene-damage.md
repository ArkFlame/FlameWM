# Hunk: scoped scene damage for the tty paint (owner: drm/mod.rs, handlers.rs, input/*.rs, render/mod.rs)

Status: owned side implemented and unit-tested, NOT yet wired. No cargo was run (task rule).

## Already in owned files (state/redraw.rs, state/frame_pacing.rs)

- `SceneRect`, `SceneDamage { Full, Rect }`, `rect_damage`, `merge_scene_damage` (bounding union),
  `output_reached_by`, `scene_damage_skips`.
- `State::request_paint()` now records `Full` (unscoped callers stay conservative).
- `State::request_paint_in(rect)` records `Rect` (global physical px, pre-grown by
  `overflow_wake_bounds`/`CLIENT_OVERFLOW_MARGIN`).
- `take_scene_dirty()` moves accumulated damage into PAINT_DAMAGE: `None` if the flag was clear,
  `Full` if nothing scoped it. Fail-safe: an unrecorded scene change can never be skipped.
- `State::paint_scene_damage()` reads it for the paint that took the flag.
- `frame_pacing::scene_owed_to_output(scene_dirty, damage, output_rect)`.

Verified facts that shaped the design:
- `Invalidation.old_bounds/new_bounds` from `handlers.rs:452` are SURFACE-LOCAL `(0,0,w,h)`. They
  cannot be used as global damage. Do not map `invalidate()` bounds to `Rect`; `invalidate()` keeps
  recording `Full` through `request_paint`.
- `scene_dirty` is only set in `state/redraw.rs` (request_paint_scoped, defer_scene_build).

## Hunk A: drm/mod.rs main pass (owner: drm lane)

1. After `let mut scene_dirty = state.take_scene_dirty() || state.snap_preview.scrub_owed();`
   add `let mut scene_damage = if state.snap_preview.scrub_owed() { None } else { state.paint_scene_damage() };`
   (a scrub is a whole-scene refresh, so it keeps `None`, which means every output).
2. In the pointer-motion branch (`if state.take_scene_dirty() { ... }`, around line 1272) and the
   refocus branch (around line 1283) the scene change came from an unscoped request: set
   `scene_damage = None` there. Keep their blanket all-output dirty loops unchanged.
3. In the per-output loop (around line 1237), replace
   `if dirty && (!wake_scoped || affected) { out.frames.dirty = true; ... }` with:
   ```rust
   let rect = state.output_rect_on(name);
   let out_rect = (rect.x, rect.y, rect.w, rect.h);
   // Only a scene paint with a bounded rect can skip; a clean scene keeps today's behaviour.
   let scene_skip = scene_dirty && !scene_owed_to_output(true, scene_damage, out_rect);
   // Skip only when nothing else owes this output: no cursor/overlay change and no frame callback.
   if scene_skip && !affected && !owed {
       out.frames.dirty = false;
       callbacks.push(false);
       continue;
   }
   if dirty && (!wake_scoped || affected) { out.frames.dirty = true; ... }
   ```
   `owed` is already computed above in that loop. Import `scene_owed_to_output` from `state::frame_pacing`
   (it is `pub(crate)` there; `state/mod.rs` must re-export it next to the existing `frame_pacing` list).
4. Before `if !wanted { return; }` (around line 1256): if `wanted` is false and `scene_dirty` was taken,
   drop the cached scene with `self.scene.take();` so the next paint rebuilds it. Otherwise a skipped
   scene rebuild could leave stale elements behind a cursor-only paint.

Why skipping is safe: the scene is still rebuilt once for all outputs. An output the damage rect does
not reach shows pixels that did not change, and DrmCompositor age tracking covers its next draw.

Risk to verify with a real capture: any effect that paints outside the rect (blur halo, shadow,
backdrop of a translucent window on the neighbouring output). The rect must include that margin.

## Hunk B: callers that know global rects (owners: handlers.rs, input/pointer.rs, input/buttons.rs)

- Window pixel commit that is not on the game fast path: `request_paint_in(overflow_wake_bounds(model_rect))`
  instead of `Full` (handlers.rs ~469 through `invalidate_commit`). Needs the global rect at that call.
- Hover enter/leave on a decoration control (pointer.rs ~327-441): `request_paint_in(control_rect)`.
- Pointer motion that only moves the cursor stays on `request_cursor_paint` (already scoped).

## Other amplification found (not owned, not changed here)

- render/mod.rs ~1697-1706: a cursor-only paint with no element damage repeats the draw with
  `age = 0`, which is a full-screen redraw of an unchanged frame on the nested path. Replace with a
  submit of empty damage (`Some(&[])`) once the buffer is known current, and measure with `scripts/perf`.
- drm/mod.rs ~1274-1276, 1285-1287, 1319-1321: scene-wide `dirty = true` on every output. Covered by
  Hunk A step 3 once the callers pass rects.
- state/redraw.rs `paint_interval` reads `self.output.current_mode()` only (one output), so the 60/s
  ceiling and the refresh pacing follow the first output, not each output. Per-output pacing needs the
  tty `OutputFrames` to carry its own refresh. Owner: drm lane.

## Tests added (not run)

- state/redraw.rs `scene_damage_tests` (6 tests): merge, bounding union, zero-area degrade, overlap,
  Full never skips, seam straddle.
- state/frame_pacing.rs `scene_owed_tests` (3 tests): local change owes one output, Full or unknown
  owes all, clean scene owes none.
