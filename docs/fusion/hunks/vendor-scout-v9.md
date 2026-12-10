# V9 vendor scout (scheduling, scanout, fences, cursor)

Read-only scout of `.vendor/` (symbols verified by reading). Revisions: jay 26cca107, gamescope 4c506b04,
kwin b5e89065, wlroots efb9f030, labwc c6a55f3b, sway c3203452, cosmic-epoch e98f8289, mangowm 39e26f27;
smithay-master is a snapshot without git.
Licenses: MIT/BSD (smithay, wlroots, sway, gamescope BSD-2) are safe code sources. GPL (jay GPL-3, kwin GPL-2+,
labwc GPL-2, cosmic GPL-3, mangowm GPL-3) are idea-only references: reimplement, do not copy, until FlameWM's
own license compatibility is checked.

## Ports recommended (crates/flamewm-wm-wayland/src/drm)
1. Render-time journal: KWin `renderjournal.cpp` (time-weighted mean + 2x variance, expected = min(result+margin,
   2*vblank)) into frame_clock `plan` render_ns; VRR rolling-max-with-decay from gamescope
   `vblankmanager.cpp:UpdateLastDrawTime`. Jay `present.rs` uses a per-second decaying max margin.
2. Invalid scanout: wlroots test-then-commit (`wlr_scene.c:2217`) plus jay same-frame retry with composition
   (`present.rs:344-370`) and a per-element failed cache like smithay `failed_planes.primary`
   (`compositor/mod.rs:3000`), cleared on modeset.
3. IN_FENCE_FD: gamescope retries once with -1 on EPERM then disables globally (`DRMBackend.cpp:3089-3103`);
   Nvidia rejects IN_FENCE_FD (smithay `compositor/mod.rs:1183`).
4. Errno policy: EACCES = VT/not master -> drop frame, no teardown (jay `present.rs:386`); EBUSY/EINTR/EAGAIN
   temporary (smithay `drm/error.rs:92-113`); only ENODEV/ENXIO/EIO/ESHUTDOWN = device lost (FlameWM
   `fence_tracker::classify_errno` already matches). KWin 1 s pageflip watchdog is log-only
   (`drm_commit_thread.cpp:41`).
5. Cursor: jay `cursor_changed` gating (`present.rs:647-651`), size-gated set/move like wlroots
   (`drm.c:1129,1207`), disable cursor plane while tearing/async (KWin `drm_output.cpp`).
   `drm/cursor_plane.rs` had no production callers at scout time; wiring is in progress.
6. NVIDIA workaround: cosmic `timings.rs` returns zero prediction for vendor 0x10de.
