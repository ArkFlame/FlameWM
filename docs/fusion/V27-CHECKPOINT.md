# FlameWM V0.0.27 checkpoint

## Identity
- Root `/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender`, branch `main`.
- Start: HEAD `294e454e1`, 1 commit ahead of origin (previous push through `8c94224`); release baseline `0.2.48` intact.
- Model policy: default configured subagent model; every call omits the model argument.

## Active workers (V27 launch cohort)
- P0 Open With chooser: Explorer mime/menus/projection + chooser templates.
- O02 MIME backend: settings-core xdg_applications + applications opener.
- U01 Start geometry authority: async_projection/start_view + shell-core popup.
- G01 Wayland frame ownership: drm/mod + render/mod + state/redraw.
- C01 X11 event lifecycle: wm/events + window_ops + runtime/mod.
- R01 raster residency: image-core decode_cache + imageviewer decode.
- G07 session ownership: session-core lib + lock run/tick.
- H07 control pending maps: control_actions + control-core mutations + control-dbus mutation_queue.
- U07 Start selection UX: app/start_view + projection/start.
- D01 Task Manager viewport/sampling: TM app.rs + model.rs.

## Landed this phase
- `ac25b45` perf(shell): task progress gate shares tick instant (V26-TIM3 tail).

## Open findings carried
- P0 chooser end-to-end is the primary feature; O02 backend must agree on request/result API.
- Q05 state: pending maps audited balanced in this session (V26-Q05 PASS, no edit); Q04 exactly-once fanout landed `1a11b983`.
- Deferred fixture debt: see V26-CHECKPOINT "Deferred fixture debt" (12 items / 30 sites, verified).
- Wallpaper first-materialization copy needs cross-crate Arc<RgbaImage> migration; blocked by test literals and consumer types.
- Tar single-read extraction contract-blocked (pre-write validation, progress totals, destination policy).

## Limits
- Source-only: no builds/tests/runs. No measured performance or readiness claims.
