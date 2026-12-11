# V19 hub: per-frame cost while a fullscreen game covers the primary output

Scope: source-only read of `crates/flamewm-wm-wayland/src`. No build, test, git or runtime capture.
Costs are relative estimates from code reading, not measurements. Confirm with `cadence_diag` counters
and a frame capture before any PASS claim.

## Ownership note

`state/game_mode.rs` does not exist. `rg -n 'game_mode|fullscreen_game'` finds no module. Game and
fullscreen detection lives in `xwayland_fullscreen.rs` (intent classifier, `transition`/`edge`),
`fullscreen_or_child.rs` (test-only, not on the frame path), `scanout_overlay_veto.rs` (read-only here),
`drm/scanout_hidden_layer.rs` and `scene.rs` (`covering_fullscreen`). No file was edited, so every fix
below is a brief for its owner.

## Ranked per-frame costs (game covers the primary output, nothing else visible)

Frame path as read: commit -> `handlers.rs` `commit` -> `invalidate_commit` -> `state/redraw.rs`
`request_paint_scoped` / `request_cursor_paint` -> DRM loop `drm/mod.rs` `paint()` -> scene walk ->
`send_frame_callbacks` (`drm/events.rs`).

1. **Hidden shell layer and dock commits force a full scene paint (highest, closed loop).**
   - `handlers.rs:467-469`: `is_hidden = !is_cursor && self.surface_is_hidden(surface)`.
   - `handlers.rs:524-529`: `surface_is_hidden` only checks managed windows via `window_for_surface_cached`
     and `model.is_hidden`. Layer-shell surfaces and unmanaged X11 docks/menus are never hidden here.
   - `handlers.rs:801-852` `classify_commit`: a content commit from a covered layer is
     `SurfaceLocalPixels / BufferOrDamage`, and a frame-only commit is `CursorOnly / FrameCallback`.
     Both reach `invalidate_commit` (`handlers.rs:472-506`), which sets `scene_dirty` and requests a paint.
   - Loop: item 2 answers the callback every vblank, so the client commits again, which repaints again.
   - Estimated cost: high. Each repaint on the game output runs the scene walk, the desktop/dock
     backdrop checks, and composition when scanout is vetoed.
   - Fix (owner: `handlers.rs`, not in this scope): extend `surface_is_hidden` to layer surfaces
     that are not in the scene walk (`scene.rs:340-460` skips them under the cover) and to unmanaged
     entries outside `walk_scene_on`. Use the same hidden test as the walk, not a second rule.
     Acceptance: a covered layer commit returns `NoDamage / Hidden`.

2. **Frame callbacks to hidden layers and docks run at full refresh (high, feeds item 1).**
   - `drm/events.rs:1100-1117`: every layer on every powered output gets `Some(layer_output.clone())`, so
     it is never throttled. `layer_gets_callback` (`events.rs:602-604`) tests only power and `answer`.
     Under a game the output is answered every pass, so every layer, including a covered one, is answered
     at 60 Hz.
   - `drm/events.rs:1081-1094`: `unmanaged_x11` passes `is_covered = false` for every unmanaged entry,
     including docks and menus under the cover, so they are answered at the refresh rate.
   - Estimated cost: high, because it drives item 1 and the client's own render cost.
   - Fix (owner: `drm/` which is parked): compute a covered flag for layers and unmanaged entries
     (the same test as `scene.rs` `walk_scene_on`, using `hides_everything_below`/`fullscreen_top`) and
     apply `toplevel_throttle`. Do not throttle the game itself. Keep `Desktop` entries as they are, since
     `xwayland_occlusion` suspends them. Acceptance: covered layers and docks get 1 callback per
     `OCCLUDED_FRAME_INTERVAL`, and the game's callback count is unchanged.

3. **Scanout veto from a covered Top layer or a non-exact cover (high when triggered, binary).**
   - `drm/mod.rs:1041-1081`: a Top layer that intersects the output vetoes scanout
     (`top_layer_overlay`, `scanout_overlay_veto.rs:197-199`). The exemption is
     `drm/scanout_hidden_layer.rs:13-19`, which requires `Mode::Fullscreen`,
     `FullscreenIntent::Requested` and `rect == output` exactly.
   - The scene hides Top layers under any containing cover (`scene.rs:251-283` `rect_covers_output`
     containment, and `scene.rs:345-349`). So a game one pixel short of the output, or a borderless
     cover (`Mode::Normal`, `FullscreenIntent::Borderless`, off by default), still lets the hidden Top
     panel veto scanout. Every frame then goes to composition (the ~20% CPU) and the game is not on
     a direct plane.
   - Overlay-tier layers always veto (`scene.rs:343-349`, `scanout_overlay_veto.rs:194`). That is correct
     when they are visible, so it only matters if a covered Overlay is still mapped.
   - Estimated cost: high when triggered, because it is composition every frame.
   - Fix (owner: `drm/scanout_hidden_layer.rs`, parked): use the scene's containment rule
     (`rect_covers_output`) instead of `rect == output`, so a hidden Top layer does not veto. Keep the
     Overlay rule. Confirm with a counter of `veto_reason` values per second in a CS session.

4. **Occlusion update runs several times per frame (medium-low, CPU only).**
   - `scene.rs:251-253` `covering_fullscreen` calls `xwayland_occlusion::update(state)`.
   - Callers per frame: `scene.rs:315` and `scene.rs:340` (inside `backdrop_hidden_by_cover` via
     `walk_scene_on`), `render/backdrop.rs:1266` (desktop backdrop gate, which calls
     `backdrop_hidden_by_cover` and then `walk_front_to_back_on`), `render/dock_backdrop.rs:918`
     (dock backdrop gate, same pattern), `render/mod.rs:1540` (paint walk), `render/multi_gpu.rs:629`.
     Count: about 5 to 7 `update` calls per painted frame, each with its own managed-stack scan and
     `DESKTOPS` retain.
   - `xwayland_occlusion.rs:67-154`: allocation-free in the covered case (`FULLSCREEN.take()`,
     `COVERED.take()`), so the cost is O(managed + unmanaged) per call, not an allocation.
   - Fix (owner: `scene.rs` and `xwayland_occlusion.rs`, not in scope): compute `covering` once per
     `(scene stamp, workspace, output layout)` and reuse it for the walk and both backdrop gates.
     Acceptance: one `update` per painted frame, and `desktop_suspend` transitions unchanged.

5. **Shell repaints from control turns (low-medium).**
   - `control/service.rs:349-355` runs `sync`, `publish_changes` and `publish_system` on every bus turn.
     `control/mirror.rs:263-270` does a `mirror_matches` scan each turn.
     `control/publish.rs:68-73` and `:108-115` are gated by revision and generation, so unchanged turns
     cost one compare, but the window scan still happens on a mirror change.
   - Hidden shell widgets that publish each tick (clock, tasks, audio) therefore add turns. Item 1
     multiplies this.
   - Fix (owner: `control/`): skip `sync` for a publish that does not touch a window. Only after item 1
     is measured.

6. **Cursor work per pointer motion (low).**
   - `state/redraw.rs:428-459` `request_cursor_paint`: `cursor_paint_paced` (`redraw.rs:758-764`) returns
     false when there is no scene dirt and no ring, so each motion sets `redraw_dirty` and pings DRM
     unpaced. The vblank queue coalesces the paints (`frame_pacing.rs`), so the cost is one DRM loop wake
     per motion, not one render.
   - `input/pointer.rs` has 4 call sites and `drm/input.rs:1` has 1. A 1000 Hz mouse therefore wakes the
     loop 1000 times a second while a game is open. Estimated cost: low, but it is a per-event cost.
   - Fix (owner: `state/redraw.rs`, outside scope): coalesce cursor-only paints to one per vblank (use
     the `ResizePaintGate` `trailing` slot with `paint_interval` for cursor-only). Check that the cursor
     plane is used, so a cursor move does not force a primary repaint.

7. **Backdrop capture and dock backdrop under a cover (already zero, keep it).**
   - `render/backdrop.rs:1265-1270` and `render/dock_backdrop.rs:918-921` return early under a cover
     and drop the capture (`drop_desktop`, `drop_docks`). Steady-state cost is one occlusion call.
   - No change needed. Item 4 reduces the calls.

8. **Scene walk and element build under a cover (already small).**
   - `scene.rs:400-403` returns after the covering window, so nothing below it is walked.
   - `render/mod.rs:1189` `decorations.retain` and `render/mod.rs:1191-1194` `snap_preview.elements` run
     each painted frame. Both are small.
   - No change needed.

9. **Profiler (negligible by default).**
   - `crates/flamewm-profiler/src/point.rs:116-120` returns when `enabled()` is false, so a span is one
     branch. The call sites in `profile.rs:19-69` take the span unconditionally, which is cheap.
   - No change needed.

10. **Resize pacing and trailing timers (only when scene dirty).**
    - `state/redraw.rs:439-453` and `:513-539` are paced at `paint_interval()` (`redraw.rs:465-474`).
      They cost nothing once item 1 stops the scene dirt.

## Corrections to docs/fusion/V19-30fps-analysis.md

- **H2 is wrong for covered toplevels.** `drm/events.rs:587-592` `callback_primary(limited, on)` returns
  `None` when `limited` is true, so smithay applies `frame_overdue` and the covered throttle does apply to
  covered toplevels (`events.rs:573-579`, `:737-743`, 30-frame grace). The throttle is missing only for
  layers (`events.rs:1113-1115`) and unmanaged entries (`events.rs:1084`, `is_covered` always false).
  Items 1 and 2 above replace H2.
- **H1 step 1 is already wired.** `drm/events.rs:256` calls `state.note_output_flip(Instant::now())`,
  and `state/redraw.rs:481` has the comment "Called from drm/events.rs on every VBlank event". The
  "no caller" claim is out of date. Re-check `events.rs:256` and whether it runs on the presented
  branch before changing anything.

## Briefs for the parked and unowned files

- `drm/events.rs` (items 2, H2): add a covered flag for layers and unmanaged entries, and pass
  `toplevel_throttle` for them. Owner: the drm owner.
- `drm/scanout_hidden_layer.rs` (item 3): replace `rect == output` with the scene containment rule.
  Owner: the drm owner.
- `handlers.rs` (item 1): extend `surface_is_hidden` to layers and unmanaged entries under the cover.
  Owner: the handlers owner.
- `scene.rs` and `xwayland_occlusion.rs` (item 4): one occlusion `update` per painted frame.
  Owner: the scene owner.
- `state/redraw.rs` (item 6): pace cursor-only paints to one per vblank.
  Owner: the redraw owner.
- `control/` (item 5): skip `sync` for window-free publishes after item 1 is measured.

## Measurement to run before any change

One CS session, fullscreen, nothing else visible, using the existing counters:
- `cadence_diag` callback sends per second per layer and per unmanaged entry (expect about 60 per
  covered layer before the fix);
- commits per second from covered layers (`classify_commit` reason `BufferOrDamage` or `FrameCallback`
  with `Hidden` absent);
- `scene_dirty` requests per second with no pointer motion;
- `veto_reason` values per second (expect `top_layer_overlay` while the game is covered);
- `xwayland_occlusion::update` calls per painted frame.

Status: DONE (trace complete; no owned file existed, so no source was changed; briefs above)
