# V19 pointer motion audit (input/**, source only)

Scope: `crates/flamewm-wm-wayland/src/input/**`. Source-only audit, no build or test run.
Question: what work does one pointer motion cost on the tty (drm) backend beyond the scene render?

## Tty flow, as it is at HEAD

1. `drm/input.rs:136-180` `handle_input`: each libinput `PointerMotion` report calls
   `on_device_report` (`input/pointer.rs:960`), joins the relative batch, and requests one cursor
   paint per batch (`idle || !redraw_pending()`), not per report.
2. `drm/input.rs:76-122` `flush_pending_motion` / `apply_motion`: the absolute motion is summed in
   `MotionBatch` and applied once per flush (once per drawn frame via `Drm::paint`, or before any
   non-motion input). So the absolute hit test and focus delivery already run per frame, not per
   report. Event batching for the absolute path is therefore already in place.
3. `input/pointer.rs:446` `on_motion_resolved` runs once per flushed batch. The paint choice is
   `motion_paint` (`pointer.rs:1806`): `Scene` when hover or a grab changed pixels, `Pointer` when
   only the cursor moved.
4. `Pointer` calls `request_pointer_motion_paint` (`state/redraw.rs:703`). On tty `host_draws` is
   false, so `pointer_motion_needs_frame` (`redraw.rs:757`) is true and `request_cursor_paint` runs.

## Findings (file:line)

- **F1, the render cost (not in input/**, not fixed here).** `state/redraw.rs:428-455`
  `request_cursor_paint`: cursor-only motion with a clean scene and no visible ring is explicitly
  "unpaced" (`cursor_paint_paced`, `redraw.rs:764`). Every batch therefore produces a real paint
  on tty. This is the per-motion render the task describes; it is confirmed by reading the code.
  The fix belongs to the redraw/drm owner: route cursor-only motion to the hardware cursor plane
  (`FLAMEWM_CURSOR_PLANE_MOVE=1`, `drm/cursor_plane.rs:297`) or to a cursor-only composite, and
  pace it to the vblank.
- **F2, duplicate constraint read per frame (drm/** not owned, not edited).** `drm/input.rs:103`
  calls `state.pointer_locked()`, which reads `motion_constraint()`, and `drm/input.rs:107` reads
  `motion_constraint()` again. Nothing that mutates the constraint runs between them (only
  `settle_lock_hint` at 111 comes later), so one read serving both is output-identical. Recommended
  for the drm owner: `let constrained = state.motion_constraint(); if matches!(constrained,
  Some((_, MotionConstraint::Locked))) { return; }`.
- **F3, per-report relative target (pointer.rs:982, 1027-1037).** Each report computes
  `relative_target_for`. This is needed for `must_send_before` and for the batch target, so it is
  not removable. Its inner lookup was done twice (see trim T1).
- **F4, batch age timer churn (pointer.rs:1000-1022, state/mod.rs:334).** A batch that starts arms
  a calloop timer. With `RELATIVE_MAX_AGE_MS = 4` and a 1000 Hz mouse, a continuous motion starts
  roughly 250 batches per second, each inserting and removing one timer source. Raising the age bound
  would cut that, but it changes how often `zwp_relative_pointer` deltas reach clients. Not applied.
- **F5, `wl_pointer.frame` for relative-only sends (pointer.rs:1151-1152).** `send_relative_motion`
  always calls `pointer.frame`, even when no client bound `zwp_relative_pointer_v1`. That `frame`
  is a client-visible `wl_pointer.frame`, so skipping it is not provably output-identical. Not
  applied.
- **F6, hit test per frame (pointer.rs:1406-1574, hit_cache.rs:251).** `pointer_target` walks the
  scene front to back on each non-grab frame where the point moved. Managed-window classification
  is cached per model revision (`cached_managed_hit`), and the grab path skips the walk
  (`dragged_target`, pointer.rs:1185). Layer, popup and unmanaged items are still tested per call.
  Nothing removable without changing the walk order.
- **F7, redundant focus delivery (pointer.rs:845-851).** `redundant_motion` already skips a
  duplicate `wl_pointer.motion` at the same surface, client point and origin. `refocus_under_cursor`
  (pointer.rs:779-817) is gated by the revision pair, so an idle frame costs one compare.
- **F8, allocation per event.** None found on the tty motion path. Surface handles are `Arc` clones
  (`current_focus`, the relative target), not heap allocations. The debug formatter
  (pointer.rs:1443) is behind a cached `OnceLock` bool.
- **F9, winit (nested) path (keyboard.rs:446-450).** `process_input` calls `on_motion` per event on
  the nested backend, so it is not batched. It is not the tty path. Coalescing it would change
  per-event delivery, so it is not applied.

## Trims applied (output-identical by inspection)

- **T1, one window lookup per relative report.** `input/pointer.rs` `relative_deliverable` used to
  call `window_for_surface_cached` and then `constraint_focus_allowed`, which looked the same surface
  up again. It now passes the first result into the new `constraint_focus_allowed_for(surface,
  window)` in `input/capture.rs`. `constraint_focus_allowed` keeps its signature and calls the new
  helper with its own lookup. The switcher and clamp gates run in the same order and return the same
  values. Saves one cache lookup per managed surface per 1000 Hz report.

Not compiled or tested (no cargo or tests by this unit). Gate evidence is pending the owner's
`test --offline` run through the scheduler.

## Risks

- T1 is a refactor of a pure predicate. Any caller that relied on the lookup being skipped under the
  switcher gate still gets the same answer, because the cache read has no observable effect.
- F1 is the change that actually removes the per-motion render on tty. It is outside this unit and
  changes the frame path, so it needs its own owner and a frame-time measurement.
