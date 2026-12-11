# V19 P0: fullscreen XWayland game reports 60 fps but looks like 30

Scope: source-only read of `crates/flamewm-wm-wayland/src`. No build, no test, no git, no runtime capture.
Nothing in the tree was edited. Every "minimal change" below is a proposal, not applied. Confidence is
marked per hypothesis: code-proven means the path is read end to end; trace-needed means the mechanism is
plausible from code but the 30 fps number has to be confirmed with counters on a running session.

## How a fullscreen X11 commit becomes a frame (as read)

1. Commit. `handlers.rs:339` `commit`. `classify_commit` (`handlers.rs:801-852`) maps the commit:
   - pixel content / buffer -> `SurfaceLocalPixels` (`handlers.rs:848-851`);
   - frame-only (no content) -> `CursorOnly` / `FrameCallback` (`handlers.rs:827-835`).
2. Invalidation. `state/redraw.rs:303-330` `invalidate` maps the scope to `request_paint_in(rect)` or
   `request_paint()`. Both set `scene_dirty = true` (`state/redraw.rs:408-417`), then call
   `request_cursor_paint` (`state/redraw.rs:428-460`).
3. Pacing gate. `request_cursor_paint` runs `cursor_paint_paced(resizing, scene_dirty, ring_visible)`
   (`state/redraw.rs:439-443`), which is `resizing || scene_dirty || ring_visible`
   (`state/redraw.rs:759-765`). Every pixel commit is therefore paced by `ResizePaintGate` at
   `paint_interval()` = `frame_period(60 Hz)` = 16.667 ms on a 60 Hz panel (`state/redraw.rs:466-475`,
   `state/resize_pacing.rs:37-55`). If the gate says `Wait`, the commit does not set `redraw_dirty`; a timer
   sets it later (`state/redraw.rs:448-453`, `520-535`).
4. Loop. `redraw_dirty` pings the DRM loop (`state/redraw.rs:457-459`). `drm/mod.rs:2495-2499` reads
   `has_callback` then `take_redraw`, so every request since the last paint is one frame.
5. Plan. `drm/mod.rs:2670-2673` `plan(wanted = has_callback && callback)`; `frame_pacing.rs:29-41`
   `plan_frame`: `queued && dirty -> Deferred`, `!queued && dirty -> Draw`, callback-only -> `CallbackOnly`.
6. Draw loop. `drm/mod.rs:3276` `wanted = dirty && queue_open`; `drm/mod.rs:3305-3313` plans against
   `frame_target` and `next_refresh_deadline`, but a `Draw` decision paints immediately unless
   `pacing_hold_enabled()` (`drm/mod.rs:3277-3301`) is on.
7. Callbacks. `paint()` answers owed callbacks before `draw_pass` (`drm/mod.rs:3190-3194`), and every
   vblank handler calls `paint()` (`drm/mod.rs:4066`). `send_frame_callbacks_with` is
   `drm/events.rs:1029-1121`.
8. Flip. `drm/mod.rs:3976-3996` on `Presented`: `frame_target = None`, `last_present = now`. The FIFO
   pop and `queued` clear are in `frame_pacing.rs:413-418`.

The fullscreen classifier (`xwayland_fullscreen.rs:69-111`, `transition`/`edge`) only decides intent. It
does not touch frame pacing. `fullscreen_or_child.rs` is test-only (`#![cfg_attr(not(test), allow(dead_code))]`,
line 7) and is not on the frame path. Neither is a 30 fps cause.

---

## Ranked hypotheses

### H1 (rank 1, trace-needed): the 60 Hz pixel-commit gate merges and drops client commits

Evidence:
- Every pixel commit sets `scene_dirty` (`state/redraw.rs:412`) and is then paced (`state/redraw.rs:439-443`,
  `759-765`). Frame-only commits are not paced (`ring_visible` false, `scene_dirty` false).
- `ResizePaintGate::note` (`state/resize_pacing.rs:124-137`):
  - inside `interval` of `last_paint` it returns `Wait(last + interval)` and overwrites `trailing`
    ("newest motion wins");
  - outside it returns `Now` and sets `trailing = None` (`resize_pacing.rs:131-134`). A deferred commit that
    a later `Now` overtakes is dropped without a paint of its own.
- `last_paint` is set on admission and on `take_due` (`resize_pacing.rs:132`, `143`), not on the real vblank.
- The vblank anchor the gate is designed around is never fed. `note_output_flip` exists
  (`state/redraw.rs:481-492`, `#[allow(dead_code)]` with the comment "Called by the drm flip hook once ...
  lands") but has no caller in `drm/` (rg over `drm/mod.rs`, `drm/pacing.rs`, `drm/frame_clock.rs` finds none).
  So `anchor()` falls back to `last_paint` (`resize_pacing.rs:181-183`), and `snap_to_vblank_grid` snaps to
  the admission grid, not the panel grid (`resize_pacing.rs:189-195`, `61-81`).

Mechanism: client commits arrive with jitter around 16.7 ms. A commit that lands 10-15 ms after the last
admitted one is deferred to `last + 16.67`, which is not aligned to the panel's flip. The next commit can
then arrive, be admitted `Now` and cancel the trailing slot. The display only ever shows the buffer present
at the next paint, so a client frame that the compositor never composes is invisible. In bad phase this
lines up with one displayed frame per two client frames, which matches "60 reported, 30 seen".
This is a hypothesis: the code proves the drop and the missing anchor, not the phase at which it happens.

Minimal change (proposal, not applied):
1. `drm/mod.rs` `presented` branch, after `drm/mod.rs:3985` (where `presented_ts` is known): call
   `state.note_output_flip(Instant::now())` (or the `presented_ts` instant) so the grid anchor is real.
2. `state/redraw.rs:439-443`: stop pacing pixel-only commits, which the vblank queue already bounds:
   `cursor_paint_paced(resizing, self.scene_dirty.get() && self.pixel_scene_window().is_none(), ring_visible)`.
   Keep the pacing for full scene rebuilds (hover, popups).
3. Measure first: `cadence_diag::record_request` already runs at `state/redraw.rs:415`. Add a counter for
   `Wait` and for `trailing` overwritten or dropped in `note()` and read it with one game session.

### H2 (rank 2, code-proven, causes CPU and phase noise): frame callbacks are throttled by nothing

Evidence:
- The throttle values are computed per toplevel (`drm/events.rs:1046`, `1076`; `toplevel_throttle` at
  `events.rs:573-579`; 0.9 vblank at `events.rs:582-585`; covered 1 s at `events.rs:555`).
- But smithay's send condition is `on_primary_scanout_output || frame_overdue`
  (`.vendor/smithay-master/src/desktop/wayland/utils.rs:262-266`). `on_primary_scanout_output` is
  `primary_scan_out_output(surface, states).map(|p| p == *output)` (`utils.rs:255-258`).
- The DRM call sites pass `|_, _| Some(on.clone())` (`drm/events.rs:1053`, `1057`, `1077`, `1097`, `1116`).
  Since `on` is the output being sent against, the closure makes `on_primary_scanout_output` always `true`,
  so `frame_overdue` is never consulted and the throttle never applies. The covered 1 s interval and the
  0.9 vblank throttle are both dead on this path.

Effect: a covered or hidden window still gets a callback on every paint, including the non-vblank commit
paints (`drm/mod.rs:2499-2517`, `state/redraw.rs:457-459`). Its client renders at full rate for nothing
(20% CPU share), and its callback clock is driven by off-phase paints. This does not cap a fullscreen game
at 30 fps by itself, but it feeds H1 and H3.

Minimal change (proposal): in `drm/events.rs:1053`, `1057`, `1077`, `1097`, `1116`, return the real recorded
primary scan-out output for the surface instead of `Some(on.clone())`, so `on_primary` is false for a
surface not on this output. Then `frame_overdue` (`utils.rs:518-524`) applies the throttle. The exact
accessor must be confirmed in the pinned smithay: `primary_scan_out_output` is private, and
`update_surface_primary_scanout_output` (`utils.rs:185`) is the writer.

### H3 (rank 3, code-proven, latency and phase): the Deferred/vblank pipeline and un-held Draw put frames off-phase

Evidence:
- Depth-1 queue: `queue_open = !queued` (`drm/mod.rs:3271-3275`). A commit during an in-flight flip is
  `Deferred` (`frame_pacing.rs:35`) and is drawn only by the vblank that clears `queued`
  (`frame_pacing.rs:413-418`, `drm/mod.rs:3976-3996`).
- A commit that arrives after that vblank's paint, with `queued == false`, is drawn immediately
  (`drm/mod.rs:3305-3316`, `Draw`) and the flip is queued for the vblank after. The draw is not held to the
  panel grid unless `pacing_hold_enabled()` is on (`drm/mod.rs:3277-3301`).
- So the display phase follows the client's commit phase, not the vblank. A client that sends its next
  frame after the callback answered at a non-vblank paint keeps a two-vblank latency, and at ~1.0-1.2 frame
  time it misses a paint and waits one more vblank.

Minimal change (proposal): check the default of `sync::pacing_hold_enabled()` (`drm/mod.rs:3278`). If it is
off, enable it for fullscreen single-output and measure with `cadence_diag` before changing defaults. The
change is one env default in `sync.rs`, not a logic rewrite.

## Other findings (not 30 fps causes, recorded for the queue)

- Tearing hints are inert. `protocols/tearing.rs:133-137` `flip_mode` returns `FlipMode::Async`, but no
  caller in `drm/` or `state/` passes `PageFlipFlags::ASYNC` (rg finds none). A client asking for async
  tearing still gets vsync. This does not explain 30 fps but is a real gap for TF2 if it uses the hint.
- Scanout veto flapping (`scanout_overlay_veto.rs:190-207`, `drm/mod.rs:3331-3356`): any visible Top/Overlay
  layer, popup, or notification drops the game to composition. Each flip between scanout and composition
  costs a re-plan and a `failed_scanout` cache check. The 20% CPU share probably includes composition cost.
  Measure how often `scanout_hold.update` changes value per second in a CS session.
- Frame-only commits force a full render (`handlers.rs:827-835` returns `CursorOnly`, which still sets
  `redraw_dirty`; `drm/mod.rs:2499` then draws). Fine for clients that send only callbacks, costly if a
  client sends many.
- `drm/events.rs:554-556`: the doc comment for `OCCLUDED_FRAME_INTERVAL` is attached to the wrong item
  (it reads as the resume doc). Cosmetic.

## Top 3 for the reply

1. H1: pixel commits are paced by a 16.67 ms gate with no real vblank anchor (`note_output_flip` is never
   called), and a `Now` admission drops a queued trailing commit (`state/redraw.rs:439-443`,
   `state/resize_pacing.rs:124-137`, `state/redraw.rs:482`).
2. H2: the frame-callback throttle is dead on the DRM path because the closure always returns the painted
   output (`drm/events.rs:1053`, `1077`; `utils.rs:262-266`).
3. H3: depth-1 Deferred plus an un-held Draw keep the display phase tied to the client's commit phase
   (`drm/mod.rs:3271-3316`, `3976-3996`).

Verification still required: a fullscreen CS session with the counters from H1 step 3, and a frame read with
a screenshot before any PASS claim. Nothing here was run.

Status: DONE
