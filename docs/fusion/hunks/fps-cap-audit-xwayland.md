# Hitch audit: XWayland and fullscreen path (read-only, no build, no capture)

Scope: `crates/flamewm-wm-wayland/src`. Smithay read from `.vendor/smithay-master`. Evidence is code reading only. User correction: games are not capped; they drop to very low fps intermittently. Hitch causes below are ranked by expected stall size.

## Ranked hitches

1. **Blocking X11 round trips on the compositor thread, per override-redirect map and configure.**
   - `xwayland.rs:557-589` `read32` is a synchronous `.reply()` per property. Smithay's `X11Surface` getters (`is_fullscreen`, `is_decorated`, `is_transient_for`) are cached, so only our `Props` reads block.
   - `xwayland.rs:1287-1290` `kind_of` calls `props.kind` (`:680-681`, blocking `read32`) on every map (`:1981`, `:1999`).
   - `xwayland.rs:1393-1409` `or_fullscreen_placement` calls `fullscreen_evidence` (`:666-678`, blocking `read32_many`) and runs on every OR map (`:2003`) and on every ConfigureNotify of an OR window whose size equals an output (`:2097` to `:1438`, gated at `:1431-1437`).
   - `xwayland.rs:1546` `map_unmanaged` calls `corner_radius` (blocking) on every non-dock map.
   - Menus, tooltips and notifications map constantly, so each one can cost two or three round trips while XWayland is busy with a game loading shaders.
   - Fix: fold `kind`, `corner_radius` and `fullscreen_evidence` into the existing pipelined `map_properties` batch (`:630-662`), so one map is one round trip. Better: cache type and state per XID from the PropertyNotify mask the Props connection already selects (`watch_window`, `:378-390`), and read only when the cache is cold.

2. **Restack on every focus change rebuilds collections and raises the whole stack.**
   - `xwayland.rs:1683-1760` `sync_xwayland_stacking` builds a `HashSet`, a `HashMap`, two `Vec`s and a `HashMap<X11Window, &X11Surface>` (`:1697-1740`) before its early return at `:1721-1725`. It runs on each focus change (`:1527` `set_focus` in `manage_x11`, and the focus path).
   - When the order changes it calls `xwm.raise_window` for every X window (`:1742-1756`). Each raise can send a `ConfigureWindow` to the game, and a configure on a fullscreen game is a resize-class event that can stall its swapchain.
   - Fix: compare the new order with `last_stack` before allocating (compute into a reusable scratch). When only the top changed, raise only the changed window.

3. **VRR is coupled to per-frame scanout eligibility, with no hysteresis.**
   - `drm/mod.rs:1805-1831`: `scanout_eligible` is recomputed each frame. Any item above the fullscreen window (`scene.rs:448-456`, `occluded`) fails `unoccluded` (`drm/mod.rs:372-374`), so a menu, notification or OSD drops scanout. That flips `want_vrr` (`:1825`) and calls `out.compositor.use_vrr(want_vrr)` (`:1832`), an atomic commit that can blank a FreeSync monitor.
   - Each menu or notification over a game therefore costs a VRR toggle in both directions.
   - Fix: debounce the VRR change (only after N consecutive frames of the new state, the same idea as `dmabuf.rs` `DMABUF_FEEDBACK_DEBOUNCE_FRAMES`). Keep VRR on across transient vetoes shorter than the debounce.

4. **DMA-BUF feedback flips when scanout toggles, which makes games rebuild swapchains.**
   - `dmabuf.rs:559-570` `note_composited` decrements the debounce per composited frame and clears the hint at zero. `:572-581` `install` needs 30 scanout frames (`DMABUF_FEEDBACK_DEBOUNCE_FRAMES`, `:384`) to reinstall.
   - A notification or menu that holds composition for about 30 frames (roughly 0.5 s at 60 Hz) clears the hint, sends new feedback to the fullscreen client, and forces 30 scanout frames before it is restored. Proton and vkd3d-proton style WSI can recreate swapchains on feedback change, which is a visible hitch.
   - Fix: clear the fullscreen hint only after a time bound (for example 2 s) of composition, not 30 frames. Hold it across overlays that `scanout_overlay_veto.rs` classifies as transient. That module is currently `allow(dead_code)` (`:6`), so wire it in.

5. **Per-paint work that grows with window count.**
   - `presentation_scale.rs:223-254` `collect_feedback` walks every toplevel, popup and layer on every paint (called from `render/mod.rs:1803` and `drm/mod.rs:1908`).
   - `drm/events.rs:676-709` `pending_callback_frames` allocates a `Vec` each call.
   - `drm/events.rs:571-578` `occluded_windows` allocates on every scene rebuild.
   - Fix: keep the feedback target list in a scratch built on layout change, and only recompute the owed list when the scene is dirty.

6. **Scene repaint ceiling of 60/s for non-pixel commits, and no slack in the gate.**
   - `state/redraw.rs:305-319` caps non-pixel scene paints at 60/s (`:308-312`). Pixel-only paints get 360/s, but only when `pixel_scene_window()` (`:972`) is set.
   - `state/resize_pacing.rs:60` admits only when `elapsed >= interval` with the full vblank period. A commit a fraction of a millisecond early waits a whole vblank, which is an intermittent stall.
   - Fix: `redraw.rs:318` use `period * 9 / 10`; allow the pixel fast path for a fullscreen top window (`scene.rs:441`).

7. **Logind D-Bus is blocking but only on session transitions.**
   - `logind/system.rs:58-140` (`session_property`, `session_call`) are blocking `dbus::blocking` calls. Callers are device take/release and resume (`logind.rs:975`, `drm/resume.rs:9`), not the per-frame path. Low priority; noted so nobody moves it into paint.

## Checked and clean

- **Frame callbacks withheld for focus or overlays:** none found. `seen_frame` (`drm/events.rs:596-614`) withholds only minimized and other-workspace windows. `occlusion` (`model/occlusion.rs:31`) only looks at model windows, so layers, menus and notifications never withhold a game's callback.
- **The 1 s occlusion throttle and the 16 ms throttle never fire.** smithay sends when `on_primary || overdue` (`.vendor/smithay-master/src/desktop/wayland/utils.rs:264`), and every caller returns the output being painted (`drm/events.rs:731-752`, `render/mod.rs:2281-2283`). This is a wasted cost, not a stall.
- **Tearing:** `protocols/tearing.rs:135` `flip_mode` has no caller outside tests, so async flips never happen and no toggling occurs. Tearing-hinted games stay on FIFO vsync. That is a fps cap, not a hitch, and is a separate item.
- **XWayland startup:** `claim_compositor` and `publish_backdrop` (`xwayland.rs:542-555`, `:1297-1305`) round-trip only at `xwayland_ready`.
- **XWayland docks:** `dock_properties` is pipelined (`xwayland.rs:1624-1644`).

## Minimal fix order

1. Item 1 (remove blocking reads from map and configure).
2. Item 4 (keep DMA-BUF feedback stable across transient overlays), then item 3 (VRR debounce).
3. Item 2 (restack cost).
4. Items 5 to 7.

Each fix needs a measured result before it counts as done: record frame intervals (`profile.rs`) for a game while a menu or notification opens and closes, before and after.

Unverified: nothing was run. Ranking is from code reading and has not been measured on a capture.
