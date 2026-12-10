# Judder audit: frame delivery under FlameWM (Wayland DRM path)

Scope: `crates/flamewm-wm-wayland/src` (drm/mod.rs, drm/events.rs, drm/sync.rs, drm/pacing.rs,
state/frame_pacing.rs, state/redraw.rs, state/resize_pacing.rs, presentation.rs). Read-only pass; no
build or capture was run, so every claim below is from reading code. The X11 path
(`crates/flamewm-wm-x11`) was not audited in this pass.

Reported symptom: game counter ~90 fps, displayed motion ~30 fps (every third frame shown).

## Ranked findings

### 1. Fence wait budget is too small, so frames defer one vblank at a time (most probable cause of 90 -> 30)

- `drm/mod.rs:2009-2015`: `render_budget(..., render_started.elapsed(), refresh_interval(..))` feeds
  the CPU time of `render_frame` into the journal. That call returns before the GPU finishes, so the
  sample is CPU-only (typically 1-3 ms).
- `drm/sync.rs:121-133`: budget = journal average + vblank/4, clamped to `[2 ms, 2 * vblank]`. With a
  CPU-only sample that is about 6-8 ms at 60 Hz.
- `drm/sync.rs:136-179`: when `result.needs_sync()`, the code runs one `client_wait(Some(budget))`.
  `needs_sync()` is true when `!supports_fencing || !element.sync.is_exportable()`
  (`.vendor/smithay-master/src/backend/drm/compositor/frame_result.rs:60-65`), which is the case on
  drivers without exportable native fences.
- `state/frame_pacing.rs:197-200` (`sync_wait_decision_with_budget`): a fence still unsignalled at the
  budget returns `Defer`. `drm/mod.rs:2051-2058` then leaves the output unqueued.
- `drm/mod.rs:820,722-728`: the retry fires at most 16 ms later, which is about one vblank. The frame
  misses the vblank it was for and flips one period late. If the GPU needs more than budget every
  frame (a 15 ms postfx.render is enough at 60 Hz with a ~7 ms budget), the output presents every
  second vblank, which is 30 Hz. Frames rendered in between are dropped, not shown.

Fix (one line, then measure): at `drm/mod.rs:2015` do not pass the CPU-based budget. Pass the time
left to the flip deadline, or at least one full vblank:

    let (decision, waited) = frame_sync_wait(&result, already_waited, refresh_interval(&out.output));

Also feed the measured fence wait (not `render_started.elapsed()`) into `render_times`. Defer should
mean "GPU missed a whole vblank", not "GPU was slower than the CPU sample plus 4 ms".

Check before/after: the `deferred` and `wedged` counters already printed at `drm/mod.rs:2051-2058`
(`defer_sync`) should drop to about 0 under the game. Confirm `needs_sync` on the target GPU with a
one-line log in `drm/sync.rs:145` if the counters show no defers.

### 2. Every scene repaint is paced by a trailing timer that is not vblank-aligned (beat and judder)

- `state/redraw.rs:237-263`: `request_paint_scoped` sets `scene_dirty` and calls
  `request_cursor_paint`, so every game commit that reaches a scene request goes through the gate.
- `state/redraw.rs:565-571`: `cursor_paint_paced` is `resizing || scene_dirty || ring_visible`. A
  scene-dirty request is always paced.
- `state/redraw.rs:271-300` and `state/resize_pacing.rs`: `Wait(due)` arms a timer
  (`arm_resize_paint_timer`, `redraw.rs:331`) at `last_paint + paint_interval`. The timer is not on
  the vblank grid.
- `state/redraw.rs:305-319`: `paint_interval` is `1/refresh`, capped at 60 Hz (360 Hz only for the
  pixel fast path). A 90 fps game is therefore clamped to 60 with an uneven 3:2 pattern. A 144 or 75 Hz
  panel beats against the 60 Hz timer (`ceiling_mhz`), producing periodic skipped frames.

Fix: stop timer-driven paints for the vblank-owned output. Keep the newest state marked
(`redraw_dirty`) and let the next vblank in `drm/mod.rs` `paint()` (2422) pick it up. Keep the
resize/motion gate only for the cursor-only path. Route the fullscreen game commit through the pixel
fast path (`pixel_scene_window`, `redraw.rs:972`) so it bypasses the 60 Hz ceiling.

### 3. Vblank scheduling target is not on the vblank grid and the KWin pacing port is not wired

- `drm/mod.rs:1892-1896`: `proposed = next_refresh_deadline(last_present, now, interval)`, which is
  `last + interval` or `now` (`drm/mod.rs:702-705`). It is not a multiple of the vblank period from
  the last flip, so the target drifts with render jitter.
- `drm/pacing.rs:13-15`: the file says "Until the hunk ... lands, nothing calls into this module
  outside tests" and has `#![allow(dead_code)]`. `plan_frame` (`pacing.rs:106`) with triple-buffer
  hysteresis and grid snapping is not used.

Fix: snap the proposed deadline to the grid, `last + ceil((now - last) / interval) * interval`, with
`interval` from `refresh_interval`. Then wire `pacing::plan_frame` as the KWin port intends.

### 4. Frame callbacks and presentation timestamps (correct, with one caveat)

- `drm/events.rs:711-715`: `callback_time()` is read when `send_frame_callbacks` runs (at paint, not at
  the vblank). Callbacks are therefore one paint early, which is harmless for pacing.
- `drm/mod.rs:2386-2397`: `wp_presentation` feedback uses the real kernel vblank timestamp and
  sequence. This part is correct and matches the kernel event.
- `drm/events.rs:465,483-495`: covered-window throttle is 1 s for occluded windows, and 0.9 vblank for
  the rest. `covered_throttle_step` (`events.rs:630`) exempts fullscreen and focused windows, so a
  fullscreen game is not throttled.

Caveat: frame callbacks are only sent inside `paint`. If paint is delayed by finding 2, the client
cannot start its next frame early. This adds latency, but it does not by itself cause 30 Hz.

### 5. Direct scanout of fullscreen games

- `drm/mod.rs:353-378` (`scanout_eligible`) requires: topmost buffer, opaque, fullscreen, covers
  output, same transform, no scaling, unoccluded, not locked, no screencopy. A fullscreen game with a
  popup, an overlay layer or any blur is composited each frame. Each composited frame adds one vblank
  of latency (the render must finish before the flip).
- `drm/mod.rs:1925`: `scanout_hold.update` keeps composition for a short time after an overlay. This
  is intended, but it means brief overlays (tray, notification, cursor-ring) turn off direct scanout.
- Not verified on device: check the scanout counters in `note_rejection` for `occluded` or
  `plane_not_assigned` while the game runs.

### 6. Cursor and fractional scale

Not audited in depth in this pass. `drm/mod.rs:2421` (`arm_cursor_refresh`) schedules one extra wake
per cursor change. It can add a vblank wake but should not skip one.

## Next units

1. Apply finding 1 (the one-line budget change) and measure `deferred` and `wedged` counters under
   the game. Capture a frame-counter comparison: game counter vs presented frames.
2. Finding 2: remove the timer for vblank-owned outputs; check 144 Hz and 75 Hz beat.
3. Finding 3: grid-snap `next_refresh_deadline` and wire `pacing::plan_frame`.
4. Audit the X11/XWayland path (`crates/flamewm-wm-x11`) for per-damage vs throttled frame updates.
