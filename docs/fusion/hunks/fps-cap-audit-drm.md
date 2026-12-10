# Game hitch audit: DRM present path and compositor main loop

Scope: `crates/flamewm-wm-wayland/src` (drm/*, state/frame_pacing.rs, control/*, xwayland.rs, cursor.rs,
chrome_buttons.rs, main.rs). Read-only; nothing built or run. Reference: `.vendor/gamescope`, `.vendor/jay`, `.vendor/labwc`.

The user's symptom is intermittent stalls, not a steady cap. The ranking below is by how many ms
the main loop can block, then by how often it happens during a game.

## Ranked hitch sources

1. **Per-frame CPU wait on the GPU fence (every composited frame, up to 2 vblanks).**
   - `drm/mod.rs:1905` calls `frame_sync_wait`, which calls `fence.client_wait(Some(budget), false)` at `drm/sync.rs:171`.
     Budget comes from `render_budget` (`drm/sync.rs:121-132`), which is capped by `state/frame_pacing.rs:256-261`
     at `2 * vblank` (33 ms at 60 Hz, 14 ms at 144 Hz). A GPU frame over that is `Defer`red (`drm/mod.rs:1941-1947`).
   - Because the wait is only skipped when `sync.is_reached()` (`drm/sync.rs:157`), a frame usually blocks CPU-side
     until the GPU finishes the composite it just submitted. CPU and GPU are serialized, and a heavy game frame blocks the loop for the whole budget.
   - The only `in_fence`/sync_file reference in `drm/`, `render/`, `state/` is a comment in `state/frame_pacing.rs`. The DRM commit never takes a fence fd.
   - Fix: export the render fence as a sync_file and pass it as `in_fence_fd` on the atomic commit, as
     `.vendor/gamescope/src/Timeline.cpp:81-89` (`DMA_BUF_IOCTL_EXPORT_SYNC_FILE`) and `.vendor/jay/src/backends/metal/video.rs:1094` do.
     Short-term: drop the `2 * vblank` cap at `state/frame_pacing.rs:256-261` and keep `SYNC_WAIT_BUDGET` (250 ms). This trades a shorter stall for a longer one, so the proper fix is the fence fd.

2. **Missed flip deadline costs a full extra vblank (quantized 16.7 to 33 ms).**
   - Paints are triggered by vblank (`drm/mod.rs:2312` `on_vblank` -> `paint`) or by a retry timer. The live path only uses the
     proposed target for retry timers (`drm/mod.rs:1786-1795`, `1643`). It does not start rendering a frame early from the measured render time.
     `drm/pacing.rs` (the KWin `scheduleRepaint` port with `render_start_ns`) is `#![allow(dead_code)]` and not called from the live path.
   - Any frame whose CPU work plus fence wait exceeds the remaining time to the next vblank misses that flip and waits one more vblank.
     Mixed-load frames then alternate 60/30 fps, which is the intermittent pattern the user describes.
   - Fix: wire `drm/pacing.rs::plan_frame` into the live `paint` (`drm/mod.rs:1786`) and start the render at
     `present_at - expected_render_ns` using the existing `render_times` journal (`state/frame_pacing.rs:211-270`).

3. **Deferred frames retry on a fixed 16 ms timer, not on the output's vblank.**
   - `drm/mod.rs:715` `FRAME_RETRY = 16 ms`, used at `drm/mod.rs:1643` and `1671`. On 144 Hz a 16 ms retry lands two vblanks late; on 60 Hz it may land just before the vblank and miss it.
   - Fix: align the retry to the output's next vblank (`refresh_interval` at `drm/mod.rs:583-591`) instead of `FRAME_RETRY`.

4. **Any render error resets every output (device-wide hitch).**
   - `drm/mod.rs:1580` `device.reset_state()` runs for every output, then `out.compositor.reset_state()` (`drm/mod.rs:1595`),
     and clears VRR (`drm/mod.rs:1600-1602`). One transient error on one monitor produces a multi-monitor blank and a modeset-style commit.
   - Fix: reset only the output that failed, and keep its VRR state if the atomic test passes.

5. **Direct-scanout transitions cost extra atomic commits on the loop.**
   - Each fullscreen enter/exit re-runs the scanout precheck (`drm/mod.rs:1786-1830`) and toggles `use_vrr` (`drm/mod.rs:1833-1840`).
     `frame_flags` (`drm/mod.rs:662-675`) also removes `ALLOW_PRIMARY_PLANE_SCANOUT` on every non-scanout frame.
     A notification, tray popup or overlay arriving over a game makes that frame fall back to a full composite, then the next frame goes back to scanout.
   - Fix: add hysteresis (about 30 frames) before leaving direct scanout, and stop toggling VRR on each fullscreen transition.

6. **Software cursor forces a composite on every pointer move.**
   - `drm/mod.rs:671-672` drops `ALLOW_CURSOR_PLANE_SCANOUT` for `CursorPath::Software`. The path is chosen at `drm/mod.rs:1773`.
     In a fullscreen game with a visible cursor, every motion composes the primary plane.
   - Fix: keep the hardware cursor plane when the cursor is the only changed element; use the software path only when the plane is unavailable.

7. **Synchronous X11 round trips on the compositor thread.**
   - `xwayland.rs:557-650` (`read32`, `read32_many`, `map_properties`) calls `cookie.reply()` on the main thread. Callers: `xwayland.rs:1459, 1462, 1477, 1546, 1919`, and `property_notify` (`xwayland.rs:2010`).
     If Xwayland is busy (a game under XWayland), each property read blocks the loop.
   - Fix: send the cookies, keep them pending, and apply the answer on a later loop turn. Skip the re-read for properties the event did not name.

8. **Control mirror rebuilt on every mirror-dirty dispatch.**
   - `control/service.rs:352` calls `sync`, which builds a full mirror (`control/mirror.rs:111-130`, allocations, then a struct compare).
     `request_full_redraw` sets `mirror_dirty` (`state/redraw.rs:230-232`), and 11 call sites use it.
   - Fix: rebuild only on shell-relevant changes (workspace, window list, focus) and skip it for pointer-only redraws.

9. **First-use rasterization on the main thread.**
   - `cursor.rs:282-286` reads and decodes the xcursor file on first use of each shape. `chrome_buttons.rs:225-232` reads and SVG-renders on each cache miss. The cache clears at `CACHE_LIMIT` (`chrome_buttons.rs:222-224`), so it re-renders later.
   - Fix: preload these at startup, or do the decode on a worker and paint the fallback until it returns.

10. **Low or already handled.**
   - Clipboard writes run on a worker (`protocols/clipboard.rs:537-545`). Power actions are spawned, not awaited (`control/ports.rs:320-330`). Signal spawns run on a worker (`state/process.rs:44-52`).
   - `logind/system.rs:87, 94, 151, 238` are blocking D-Bus calls on the main thread (`TakeDevice` only on session changes).
   - `debug_outputs.rs:138-148` does a `stat` per dispatch, only when the debug flag is configured.
   - Weather, catalog and notification timers: not found as periodic work in the live path of this crate. The commit history says weather is gated on tray visibility and the catalog stat is throttled.

## Measure next (scoped, one component)

- Count `frame_sync_wait` outcomes (`Wait`/`Defer`/`Fail`) and the `waited` ms during one minute of a game. Frequent non-zero waits confirm finding 1.
- Record the paint start to `queue_frame` duration against the vblank timestamp. A paint that crosses the vblank confirms finding 2.
- Count `device-reset` and `scanout_rejected` stats during a notification over a game (findings 4 and 5).
