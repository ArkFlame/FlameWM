# Fullscreen campaign registry

Task list: `docs/FULLSCREEN_GAMING_REMASTER.md` (G01-G40). Owner and file facts come from the hunk docs in `docs/fusion/hunks/` (g02, g05, g06, g08, g09, g11, g17, g19, g24, g26).

States: `DONE-UNVERIFIED` code landed in the tree, compile+unit only · `ACTIVE` partly landed, owner work open · `QUEUED` no landed code, or not started.

Validation: `CU` = compile+unit (1177 wm-wayland tests pass, workspace check rc=0, as reported). Runtime proof for every row is `NONE yet`. `NONE` = no run.

| Task | Agent | Files | State | Validation |
|---|---|---|---|---|
| G01 TF2 session evidence + protocol trace fixture | unassigned (no hunk doc) | — | QUEUED | NONE |
| G02 X11 initial EWMH fullscreen/map ordering | xwayland owner (g02) | `wm-wayland/src/xwayland.rs`, `xwayland_fullscreen.rs`, `state/mod.rs`, `render/mod.rs`, `input/pointer.rs`, `render/multi_gpu.rs` | DONE-UNVERIFIED | CU; runtime NONE yet |
| G03 OR classification, transient ownership | xwayland owner (g02) | `wm-wayland/src/xwayland_fullscreen.rs` (`CoversOutput`, menu veto) | DONE-UNVERIFIED | CU; runtime NONE yet |
| G04 XWayland RandR/VidMode emulation + viewport | xwayland owner (g02) | `wm-wayland/src/xwayland.rs` (`window_stretch`, `placed_stretch`) | DONE-UNVERIFIED | CU; live 800x600 OR check pending |
| G05 native Wayland requested output + configure/ack | model owner (g05) | `wm-wayland/src/model.rs`, `model/tests/fullscreen.rs`, `handlers.rs`, `state/mod.rs` | DONE-UNVERIFIED | CU; TF2 live run NONE yet; X11 hunk 2 per g05 not applied |
| G06 canonical typed presentation transform | presentation agent (g06) | `wm-wayland/src/presentation.rs`, `fullscreen_stretch.rs`, `main.rs` | ACTIVE | CU; caller migration hunks 1-6 open per g06 |
| G07 SurfaceView/buffer/viewport/subsurface | presentation agent (g06 hunk 4) | `third_party/smithay` `buffer_dimensions_px` accessor, `commit_from_renderer_state` | QUEUED | NONE |
| G08 managed render elements per-output | render owner (g08) | `wm-wayland/src/render/mod.rs` (`managed_client_elements`, `drawn_surface_size`), `xwayland.rs` `window_stretch` hunk | DONE-UNVERIFIED | CU; frame capture NONE yet |
| G09 picking inverse + popups | pointer owner (g09) | `wm-wayland/src/input/pointer.rs`, `buttons.rs`, `input/hit_cache.rs` (audited) | DONE-UNVERIFIED | CU; popup offset (scene.rs) open |
| G10 seat abs motion/button/axis + implicit grab | pointer owner (g09) | `wm-wayland/src/input/pointer.rs` (`held_target`), `buttons.rs` | DONE-UNVERIFIED | CU; subsurface/popup grab chain open |
| G11 relative pointer semantics | DRM input owner (g11) | `wm-wayland/src/input/pointer.rs` (`on_device_report`), `drm/input.rs`, `handlers.rs` | DONE-UNVERIFIED | CU; MotionBatch udx removal pending |
| G12 lock/confine/hints/warps | pointer owner (g11) | `input/pointer.rs` (`motion_constraint` keyboard gate), `cursor_warp.rs`, `handlers.rs` (warp global) | DONE-UNVERIFIED | CU; input/tests.rs warp tests not written per g11 |
| G13 cursor geometry/hotspot | cursor owner (g11) | `wm-wayland/src/cursor.rs` (`cursor_origin`) | DONE-UNVERIFIED | CU; 1.25/1.5 scale check NONE yet |
| G14 stationary hover refresh | pointer owner (g09) | `input/pointer.rs` refocus; `xwayland.rs` focus_revision bump (g09 hunk B) | ACTIVE | CU; stale-stretch hunk B open |
| G15 fullscreen model transitions/restore | model owner (g05, g02 next unit) | `model.rs` (`settle_fullscreen`, restore) | ACTIVE | CU; restore-to-output-rect not done |
| G16 auto policy + aspect options | presentation agent (g06) | `fullscreen_stretch.rs` (`AspectPolicy`) | ACTIVE | CU; wired to Stretch only, settings not done, no letterbox dispatch |
| G17 X11 RandR baseline/lease/focus restore | X11 desktop mode worker (g17) | `wm-x11/src/lib.rs` (`user_mode_outputs`), `display.rs`, `runtime/mod.rs`, `wm/desktop_mode.rs` | DONE-UNVERIFIED | CU; live X11 mode change NONE yet |
| G18 root framebuffer/CRTC restore ordering | unassigned (no hunk doc) | — | QUEUED | NONE |
| G19 DRM mode transaction | DRM owner (g19) | `drm/lease.rs` (`ModeLease`), `drm/mod.rs`, `drm/outputs.rs` | ACTIVE | CU; Hunk A lease hooks not wired; `DrmMode` Clone+PartialEq gate owed |
| G20 per-output ownership/spanning | unassigned (no hunk doc) | `ModeLease` per output (owner key only) | QUEUED | NONE |
| G21 hotplug/suspend/VT recovery | DRM owner (g19 Hunk A 4-5) | `drm/resume.rs`, `drm/hotplug.rs` call sites | QUEUED | NONE |
| G22 scene stacking/panel suppression | scene owner (g08) | `wm-wayland/src/scene.rs` (`covering_fullscreen`, hidden stack) | DONE-UNVERIFIED | CU; frame capture NONE yet |
| G23 X11 shortcut/grab switcher parity | unassigned (no hunk doc) | — | QUEUED | NONE |
| G24 Wayland Alt+Tab shortcut/modifiers/grab | switcher owner (g24) | `control/switcher.rs`, `input/shortcuts.rs`, `input/keyboard.rs` (`KEYSYM_ESCAPE`) | DONE-UNVERIFIED | CU; live Alt+Tab NONE yet |
| G25 switcher state/IPC wakeups | switcher owner (g24 finding 5) | `control/switcher.rs` `emit_signal` | QUEUED | NONE; live bus unverified |
| G26 shell switcher immediate feedback | shell/switcher owner (g26) | `control/switcher.rs` (first open `true`), `flamewm-shell/src/app/timers.rs` | DONE-UNVERIFIED | CU; g24 "first open false" is superseded by tree |
| G27 async bounded thumbnails | switcher thumbs owner (g26 item 2) | `render/switcher_thumbs.rs` (one-shot 200 ms `REFRESH_RECHECK`) | DONE-UNVERIFIED | CU; frame timing NONE yet |
| G28 direct scanout transition for switcher | DRM owner (g19 Hunk B) | `drm/mod.rs` (`no_switcher_overlay`), `control/switcher.rs` redraw on open/close | DONE-UNVERIFIED | CU; overlay-under-switcher frame NONE yet |
| G29 focus loss/return no needless modeset | focus owner (g19, g24) | `state/focus.rs` assertion not done | QUEUED | NONE |
| G30 fullscreen damage/buffer age | render owner (g08) | `render/mod.rs` cursor-only full draw, `scene_dirty` | QUEUED | NONE; not started per g08 |
| G31 GPU scaling/plane eligibility | DRM owner (g19 Hunk C) | `drm/scaling.rs`, `outputs.rs` (plane scaling flag `false`) | ACTIVE | CU; plane query and composition path not wired |
| G32 dmabuf/explicit sync/queue bounds | unassigned (no hunk doc) | — | QUEUED | NONE |
| G33 low-end CPU hot paths | unassigned (no hunk doc) | — | QUEUED | NONE |
| G34 native X11 grid client | unassigned (no hunk doc) | — | QUEUED | NONE |
| G35 XWayland emulated-res grid client | xwayland owner (g02 next unit) | grid client screenshot | QUEUED | NONE |
| G36 native Wayland grid fixture | unassigned (no hunk doc) | — | QUEUED | NONE |
| G37 frame sequence + input oracle | unassigned (no hunk doc) | — | QUEUED | NONE |
| G38 matched FPS/latency/CPU/PSS harness | unassigned (no hunk doc) | — | QUEUED | NONE |
| G39 privacy/lock/grab/lifetime review | unassigned (no hunk doc) | — | QUEUED | NONE |
| G40 duplication audit | unassigned (no hunk doc) | — | QUEUED | NONE |
