# Idle wakeups, 2026-12-06 (item 16, Bay Trail laptop)

Scope: `flamewm-wayland` (crates/flamewm-wm-wayland) and its XWayland child. Shell processes were
not measured in this pass.

## Method

- Headless nested run of the debug `flamewm-wayland` binary (`FLAMEWM_WAYLAND_HEADLESS=1`), XWayland
  started on its own display, one shared `flamewm-audio-helper` child (no PulseAudio in the sandbox).
- Wakeups counted as voluntary context-switch deltas from `/proc/<pid>/task/*/status` over 20 s
  windows, summed per process name.
- `strace` and `perf` were not available for attribution: `ptrace` and `perf_event_paranoid=4`
  refuse attach. Per-fd attribution is therefore unverified.
- The binary predates this change (battery poll 15 s). The "after" for the battery poll is by
  arithmetic, not re-measured.

## Measurements (20 s windows)

| Scenario | Process | Wakes | Wakes/s |
| --- | --- | --- | --- |
| No clients | flamewm-wayland | 4 | 0.20 |
| No clients | XWayland | 0 | 0.00 |
| No clients | flamewm-audio-helper | 1 | 0.05 |
| Static X client (xlogo) | flamewm-wayland | 5 | 0.25 |
| Static X client (xlogo) | XWayland | 0 | 0.00 |
| xclock 1 Hz + xlogo | flamewm-wayland | 11 | 0.55 |
| xclock 1 Hz + xlogo | XWayland | 20 | 1.00 |

Composition for the 1 Hz clock scenario (share of all wakes in the window): XWayland 65%, compositor
35%. Static scenario: compositor only; the battery poll is about 1 of its 5 wakes (about 27%); the
remaining 73% is not attributed.

## Sources audited (classification)

| Source | Where | Class | Action |
| --- | --- | --- | --- |
| Main loop | `main.rs` `event_loop.run(None, ...)` | needed: infinite timeout, no tick | none |
| Frame pacing | `state/frame_pacing.rs` `plan_frame` | needed: `Idle` when clean, no timer | none |
| Pointer motion | `input/pointer.rs` ~294-303, `drm/input.rs:82` | needed: cursor-only repaint when no scene change | verified by reading, not by counter |
| Battery poll | `control/mod.rs` ~287-300, `power_sysfs.rs` | not needed at 15 s | **changed to 60 s** |
| Profiler 1 s timer | `profile.rs` ~84-111 | off unless `FLAMEWM_PROFILE_COMPOSE=1` | none |
| Resize pacing timer | `state/redraw.rs` ~51-79 | needed, only during resize | none |
| Pageflip stall / retry timers | `drm/mod.rs` ~458-503 | armed per queued flip or dirty output | none |
| Startup deadline, dump timers | `main.rs` ~509-625 | one-shot / env gated | none |
| Client commit | `handlers.rs` ~136-184 -> `request_redraw` | needed for content change, full scene rebuild | follow-up (see below) |
| Frame callbacks | `drm/events.rs` `send_frame_callbacks` | sent per paint only, throttled 16 ms; skips hidden only | follow-up: skip occluded |
| Dock struts | `xwayland.rs` ~663-719 | discrete events; 3 sync X reads per dock | none |
| `after_dispatch` per turn | `control/service.rs` ~287-304 | per wake only; stat bounded to 4/s | none |

## Change

- `crates/flamewm-integrations-linux/src/power_sysfs.rs`: `POLL_INTERVAL` 15 s -> 60 s (comment
  documents the 30 s floor). Expected battery wakes fall from 0.067/s to 0.017/s.
- Test `battery_poll_is_minute_scale` pins the cadence to 30-120 s. `cargo test -p
  flamewm-integrations-linux --lib power_sysfs`: 14 passed.

## Not done and open

- Event-driven battery (netlink uevent or upower signal) to remove the poll entirely. Follow-up unit.
- Skip frame callbacks for windows fully covered by an opaque window above them. Expected to cut
  XWayland commits and compositor rebuilds for stacked windows. Not implemented: no occlusion query
  exists and the gain could not be measured here.
- Regression tests for "no pending work means next wake None" and "zero scene rebuilds per second of
  static motion" were not written in this pass.
- Real Bay Trail DRM run not performed, so GPU and paint cost are unmeasured.

## Pointer motion composition (nested compositor, 400-step motion, 5 s window)

Measured with `scripts/cpu-scenario` (`MOVE=100,100,1000,600,400,0,25`, `FLAMEWM_PROFILE_COMPOSE=1`).
Ticks are utime+stime (100/s). Compose spans are CPU inside the compositor's own span timers.

| Scenario | flamewm-wayland ticks (share) | Xwayland | Client ticks | Notes |
| --- | --- | --- | --- | --- |
| (a) empty wallpaper | 17 (100%) | 0 | 0 | render span 0.06 ms total over 40 frames |
| (b) four static clients | 60 (86%) | 8 (11%) | 2 | render span 25.4 ms over 45 frames (0.56 ms each), wayland dispatch 2.1 ms, flush 0.8 ms |
| (c) hover-reactive window | not measured | | | no hover-reactive client in the scenario set |
| (d) taskbar | not measured | | | the nested run does not start the shell |

Span composition in (b): render is about 90% of the attributed span time; the remaining compositor
CPU is not attributed to any span. Occlusion frame throttling showed no measurable change in the
motion scenario (79 vs 92 ticks, within noise) because the scripted motion covers no client window.

Hypothesis (not yet measured): on cursor-only frames the render path still collects the full element
list and runs the damage tracker for every window, so the 0.56 ms per frame is mostly element setup,
not pixels. Not implemented yet.

## Native DRM path: pointer motion (Coradir, not measured here)

Full architecture: `docs/perf/CURSOR-ARCHITECTURE-2026-12-06.md`. The nested numbers above do not describe
this path: the DRM backend has no nested surface, so no cursor-only frame is a full-output repaint there.

Findings from reading the code (before this pass, `drm/input.rs`, `drm/events.rs`, `drm/mod.rs`):

| Item | Before | After |
| --- | --- | --- |
| Client motion (`wl_pointer.motion`, `on_motion`) | sent on every `render_all` ping, so once per libinput report (up to ~1 kHz) even while a flip was in flight | sent only inside a paint that draws a frame: at most one per vblank |
| Cursor image change (`refresh_cursor_status`) | `request_redraw`: full scene rebuild per shape change | `request_cursor_paint`: cursor elements only |
| Client cursor-surface commit | `request_redraw`: full scene rebuild per commit (animated cursors) | `request_cursor_paint` when the surface is the current pointer image |
| Cursor placement | `Kind::Cursor` elements, so smithay scans them out on the cursor plane whenever the plane accepts them (`DEFAULT` flags allow it) | unchanged on the default path; `FLAMEWM_CURSOR=software` makes it composed |
| Startup log of the path | none | `flamewm-wayland: cursor output=… path=… reason=… cursor_planes=…` once |
| Counters | none for the pointer path | `FLAMEWM-WAYLAND-POINTER` line each second |

Decision table (pure, unit tested in `cursor.rs` and `drm/mod.rs`):

| Condition | Result |
| --- | --- |
| cursor plane present | hardware path, `Kind::Cursor`, flags `DEFAULT` |
| no cursor plane | software path, `Kind::Unspecified`, flags without `ALLOW_CURSOR_PLANE_SCANOUT` |
| `FLAMEWM_CURSOR=software` or `hardware` | override wins, reason `env-override` |
| motion while a flip is in flight | `Deferred`, batch kept until the vblank |
| motion, no flip in flight | `Draw`, batch applied inside that paint |
| cursor-only paint (cached scene, no scene change) | reuses the window list, rebuilds only the cursor |

Verification in this pass:

- `cargo test -p flamewm-wm-wayland --features drm --bin flamewm-wayland`: 631 passed, 0 failed.
- `cargo test -p flamewm-wm-wayland --bin flamewm-wayland` (nested): 572 passed, 0 failed. This is
  the first run of the earlier pointer-motion frame gate (`state/redraw.rs` `pointer_motion_needs_frame`
  tests), which had not been run.
- Both feature sets compile. No new warnings from the touched files.

Not verified:

- Real Coradir run: the DRM session was not started, because it would take DRM master of the user's
  display. This machine has DRM nodes (`card0`, `card1-eDP-1`) but no `vkms` module, so no virtual
  device was available either.
- Whether the Bay Trail i915 exposes a cursor plane, and the cost of its cursor-only commits.
- No CPU numbers for the DRM path. The composition output of `FLAMEWM-WAYLAND-POINTER` is the first
  thing to read on the Coradir: `motion_per_frame` should be well above 1 under fast motion, and
  `paints_full_scene_s` should be 0 during pure motion.

Not implemented, with the reason: out-of-band cursor plane moves from the input handler. `DrmCompositor`
owns the plane state, so a position written outside it can be overwritten or go stale. See the
architecture doc for the design and the next unit.
