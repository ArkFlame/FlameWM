# FlameWM CPU efficiency campaign — 2026-12-07

Baseline environment: Ubuntu 26.10, 12x Intel i5-11400H, Mesa Intel UHD (TGL GT1) hardware GL, Xwayland 24.1.14, `pidstat` and `perf` available. Current branch `main`, workspace 0.2.13. Driver/GPU telemetry for the user's live DRM session is not available here; nested winit and X11 evidence is labelled as such.

Contract: one workload, one second of simulated usage, scoped composition shares (not whole-system CPU). No arbitrary frame caps, effects-off wins, protocol shortcuts, or unverified claims. One Cargo owner (primary); scouts/implementers do not run Cargo unless explicitly assigned. All patches land on this checked-out branch by the primary.

## Coverage ledger (lane / owner / paths / status / evidence)

| Lane | Paths | Status | Finding / evidence |
| --- | --- | --- | --- |
| 1 baseline harness | scripts/perf*, scripts/bench*, profiler | queued | |
| 2 desktop marquee | crates/flamewm-desktop/src/{events,rubber}.rs | queued | |
| 3 UI document/layout | crates/flamewm-ui-document, ui-layout-core, ui-core | queued | |
| 4 render-x11 XWayland path | crates/flamewm-render-x11/src/app/** | queued | |
| 5 Wayland commits/roles | crates/flamewm-wm-wayland/src/{handlers.rs,state/**} | queued | |
| 6 DRM/output scheduling | crates/flamewm-wm-wayland/src/{drm/**,render/**,state/frame_pacing.rs,resize_pacing.rs} | queued | |
| 7 nested winit | crates/flamewm-wm-wayland/src/render/mod.rs (nested part) | read-only overlap with lane 6 | |
| 8 XWM/X11 requests | crates/flamewm-wm-wayland/src/xwayland.rs | queued | |
| 9 callbacks/occlusion | crates/flamewm-wm-wayland/src/{render/mod.rs,drm/events.rs,scene.rs} | overlap with 6/7 | |
| 10 glass/blur/backdrop | crates/flamewm-wm-wayland/src/render/backdrop.rs, render-core/backdrop, shell glass | queued | |
| 11 native X11 WM | crates/flamewm-wm-x11/** | queued | |
| 12 reactor/IPC/idle | crates/flamewm-reactor, dbus-reactor, control-*, integrations-* | queued | |
| 13 apps | explorer, finder, terminal, assistant, task-manager, weather, usage, archiver, settings | queued | |
| 14 upstream research | .vendor/** (read-only) | queued | |
| 15 adversarial review | all patches (read-only) | after wave 1 | |

## Upstream research (read-only, `.vendor` reference never dependency)

- Gamescope @ `4c506b0` (BSD-2-Clause): applicable ideas ranked (1) vblank-grid anchored pacing (`VBlankSchedule.h:7-73`, `PresentTiming.h:8-72`) for `state/frame_pacing.rs`; (2) damage-gated scene reuse for `render/mod.rs:74-166`; (3) FIFO commit queue ordering (`CommitQueue.h:20-40`); (4) bounded EGLFence acquire/release semantics (`Timeline.h:15-90`). Rejected: Vulkan WSI layer/swapchain protocol and direct-scanout bypass as incompatible with Smithay 0.7 GlowRenderer without a proven prototype. Evidence handed to lane 6. Full report at `.agents/runtime/` capsule of lane 14b.
- XWayland Satellite @ `6f6b617` (MPL-2.0): applicable ideas R1 latch/coalesce `SetInputFocus` (upstream `server/mod.rs:474-475,745-768`), R2 batch property/configure reads (upstream `xstate/mod.rs:840-895,409-429`), R3 skip duplicate focus re-apply on late association (`:1194-1196`), R4 bounded EAGAIN-tolerant flush (`:773-805`). Rejected: replacing Smithay XwmHandler or transplanting its ECS bridge. Evidence handed to XWM lane.
- Labwc @ `c6a55f3` (GPL-2.0) and Sway @ `c320345` (MIT): applicable ideas per-output dirty isolation (sway `desktop/output.c:236-241`, labwc `scene-helpers.c:83-89`) and delayed client frame callbacks (sway `output.c:146-190,313-369`); X11 focus-likelihood classification (labwc `xwayland.c:107-166,516-528`). Rejected as incompatible: Sway transaction timers/buffer saves, labwc magnifier damage ring, and X11 incremental region repaint (unsafe/off by default in FlameWM). Evidence handed to commit/XWM lanes.
- Jay @ `26cca10` (GPL-3.0-only, idea-only): damage transform/scale/smear mapping (`src/damage.rs:207-292`) handed to render-core lane; cursor-only cadence (`output_schedule.rs:138-215`) and direct-scanout precheck (`gfx_api.rs:1485-1604`) handed to DRM lane. JAY-01 Vulkan backend REJECTED with static API evidence: Smithay 0.7 `GlowRenderer` is concretely GLES/EGL (`third_party/smithay/src/backend/renderer/glow.rs:39,202,371-441`) and has no Vulkan trait; a parallel renderer would fork seven renderer traits and every element impl, plus GPL-3.0-only vs LGPL-2.0-only licence conflict. JAY-04 multi-GPU suitability under review. Keep GlowRenderer and reuse EGL/GLES resources instead.

## Queue

- Proven high-impact: none yet (awaiting lane reports).
- Experiments: native compositor-owned marquee overlay (only if XWayland path remains dominant after incremental fixes).
- Rejected with evidence: none yet.
