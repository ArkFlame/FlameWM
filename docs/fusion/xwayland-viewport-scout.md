# XWayland low-res fullscreen: what the compositor receives (scout, read-only)

Scope: 800x600 fullscreen X client on a 1920x1080 output, flamewm (Xwayland spawned by smithay with
`-rootless -wm`, see `third_party/smithay/src/xwayland/xserver.rs:144`), compositor exposes `wp_viewporter`
(`state/mod.rs`, `handlers.rs`).

## Sources
- Installed: `Xwayland` 24.1.14-1 (dpkg `xwayland 2:24.1.14-1`). Source read: xserver `xwayland-24.1`,
  `hw/xwayland/xwayland-window.c`, `xwayland-screen.c`, `xwayland-output.c` (downloaded to scratchpad, not vendored).
- `.vendor/xwayland-satellite` (different server, not Xwayland): `src/server/event.rs:473` `update_surface_viewport`
  sets `wp_viewport` dst to the X window size / scale factor, never the output size. No RandR emulation.

## Gates (xwayland-screen.c, xwayland-window.c)
- `xwl_screen_has_viewport_support`: wl_compositor >= 4 and viewporter bound.
- `xwl_screen_has_resolution_change_emulation`: rootless AND viewport support. Fake modes exposed only then
  (`xwayland-output.c:369`); `-force-xrandr-emulation` only adds fake modes when viewporter is absent.
- `xwl_window_should_enable_viewport` (rootless): the window's drawable must sit at the output origin
  (`drawable->x == xwl_output->x`, `y` likewise) with exactly the emulated mode size set for its client (RandR
  SetCrtcConfig). Override-redirect + vidmode full-screen is a second path (`from_vidmode`).
- Called from `xwl_window_check_resolution_change_emulation`, invoked by `xwl_window_set_fullscreen` (on
  `xdg_toplevel_set_fullscreen`) and by the resize/mode paths. Non-matching windows get no viewport.
- `xwl_window_enable_viewport_for_output` (`xwayland-window.c:444`):
  `wp_viewport_set_source(0,0,W/gs,H/gs)` with W,H = emulated mode, gs = `global_surface_scale`;
  `wp_viewport_set_destination(xwl_output->width, xwl_output->height)`. Output size is the xdg_output
  logical size (`xwayland-output.c:796`), or the wl_output mode when no xdg-output.
- Rootful fullscreen (`-fullscreen`) is rejected under `-rootless` (`xwayland-screen.c:1087`): not our path.

## What the compositor receives, emulated case (game sets RandR 800x600, window at output origin)
- wl_surface buffer: 800x600 px (scale 1, no transform). Unchanged by Xwayland.
- wp_viewport source: (0,0,800,600). wp_viewport destination: 1920x1080 (logical output size).
- Surface logical size seen by smithay (`view.dst`): 1920x1080. Viewport is the ONLY scale stage.
- X geometry: drawable 800x600 at the output origin; X never resizes it. Xwayland does not expose the
  emulated size to the compositor as a window size.
- Consequence for flamewm: `drawn_surface_size` = 1920x1080 vs rect 1920x1080, so `window_stretch` = None
  or (1,1). `Presentation` forward is viewport-only: one stretch total. Do NOT add a placement stretch.

## Case without emulation (no RandR mode change; fullscreen request only)
- Buffer 800x600, no viewport, surface logical 800x600, X geometry 800x600 until Xwayland applies the
  configure. Placement stretch = (1920/800, 1080/600) = (2.4, 1.8) against the drawn size: exactly one
  compositor-side stretch, per axis (aspect policy Stretch). Presentation viewport is absent (dst unset).

## Invariant to enforce in presentation math
Exactly one of {viewport dst, placement stretch} may scale a given client: viewport dst when Xwayland
enabled it (check `view.dst` vs X geometry), else placement stretch. Our code satisfies this because the
stretch is measured from `view.dst` (`render::drawn_surface_size`). Any future use of X geometry as the
stretch source double-scales the emulated case.

## Unverified
- Not run (no live Xwayland session here). Call sites that call `xwl_window_check_resolution_change_emulation`
  besides set_fullscreen were not all traced. Confirm with a live capture of `wp_viewport` requests
  (WAYLAND_DEBUG=1 on flamewm) before relying on the exact dst value.
