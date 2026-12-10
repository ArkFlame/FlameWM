# Fusion gap scout: cosmic-epoch and mangowm vs FlameWM

Scope: `.vendor/cosmic-epoch/{cosmic-comp,cosmic-applets,cosmic-settings,cosmic-panel,xdg-desktop-portal-cosmic}`
and `.vendor/mangowm`. Reference only; nothing under `.vendor/` is a dependency.
Status key: **covered** (FlameWM has an equivalent), **partial**, **gap**.
No build or test was run for this scout (rule: no cargo).

| # | Mechanism | Upstream file:symbol | FlameWM equivalent | Status |
|---|-----------|----------------------|--------------------|--------|
| 1 | Damped spring motion (window/workspace animation) | `cosmic-comp/src/backend/render/animations/spring.rs` `Spring::value_at`, `Spring::duration`, `SpringParams::new` (Niri/libadwaita closed form) | none (no spring type in `crates/`) | **gap, implemented** as `crates/flamewm-wm-wayland/src/state/spring.rs` (unwired) |
| 2 | Per-output frame timing estimate (render/submit/frame time, next presentation time) | `cosmic-comp/src/backend/kms/surface/timings.rs` `Timings::next_presentation_time`, `avg_frametime`, `past_min_render_time` | `wm-wayland/src/state/frame_pacing.rs` `plan_frame`, `present_not_before`; `wm-wayland/src/presentation_scale.rs` | partial: FlameWM plans by dirty/callback/queued state but has no rolling render-time estimator to choose a present target |
| 3 | Idle output power (DPMS timers, wake on input) | `cosmic-comp/src/wayland/handlers/output_power.rs`, `cosmic-comp/src/dbus/power.rs`, `backend/kms/surface/mod.rs` DPMS | `wm-wayland/src/output_power.rs` (wlr output power, DPMS) | covered |
| 4 | Gamma control | `cosmic-comp/src/wayland/protocols/` gamma | `wm-wayland/src/protocols/gamma.rs` | covered |
| 5 | Workspace protocol (ext-workspace-v1 manager, groups, per-output workspace list) | `cosmic-comp/src/wayland/protocols/workspace/mod.rs` `WorkspaceState`, `WorkspaceGroup`; `mangowm/src/ext-protocol/ext-workspace.c`; `mangowm/include/mango/ext-protocol/ext-workspace.h` | none: no `ext_workspace` in `crates/` (only shell-internal workspace state) | **gap**: taskbars/pagers (cosmic-applets `cosmic-applet-workspaces/src/wayland.rs`, cosmic-workspaces-epoch) cannot enumerate workspaces. Large (protocol server + client event sync); next unit. |
| 6 | Output management (wlr-output-management, mode/position/scale/transform apply with test-then-apply) | `cosmic-comp/src/wayland/protocols/output_configuration/{mod.rs,handlers/wlr.rs,handlers/cosmic.rs}`; client side `cosmic-randr/lib/src/output_configuration.rs` | none (`rg output_management crates/` empty) | **gap**: needs a transactional apply path in the DRM backend. Large; next unit. |
| 7 | Tearing control (`wp_tearing_control_v1`, allow tearing per frame for fullscreen games) | `mangowm/include/mango/ext-protocol/tearing.h`; `mangowm/src/manage/monitor.c:396-425` `check_tearing_frame_allow`, `state->tearing_page_flip` | none (`rg tearing crates/` empty) | **gap**: directly useful for frame latency in games. Needs KMS async-page-flip support in `backend/kms`; next unit. |
| 8 | Animation curve table (bezier/easing lookup) | `mangowm/src/animation/common.c:46` `init_baked_points`, `:91` `find_animation_curve_at` | none beyond the spring above | **gap**, small. Candidate follow-up: baked table for the non-spring curves. |
| 9 | Layer-surface and tag animation snapshots | `mangowm/src/animation/layer.c`, `tag.c`, `common.c:125` `scene_node_snapshot` | `wm-wayland/src/render/` backing and snapshot elements | partial; no evidence yet of an equivalent for tag-switch snapshots |
| 10 | ScreenCast portal (frame delivery, consent) | `xdg-desktop-portal-cosmic/src/wayland/mod.rs` | `flamewm-frame-source` (trait), `wm-wayland/src/screencopy.rs`, portal hardening in recent commits | covered at the seam; compare consent UX before claiming parity |
| 11 | Panel/dock space reservation and exclusive zones | `cosmic-panel/cosmic-panel-bin/src/space_container/` | not searched in this pass (FlameWM dock/work-area code lives in `wm-wayland/src/state/` and `flamewm-shell`) | unverified; re-audit before claiming parity |

## Implemented this pass

- `crates/flamewm-wm-wayland/src/state/spring.rs`: self-contained spring position, settle-time scan
  (capped at 60 s, zero-stiffness safe), negative-input clamp, and host unit tests. Unwired: the
  module is not declared yet. Wiring is in `docs/fusion/hunks/spring-motion.md`.
- Tests were written but not executed (no cargo this pass). They must run through the gate scheduler
  before anything is claimed.

## Next units (ranked by user-visible gain)

1. Tearing control (row 7): smallest protocol, real game latency win.
2. ext-workspace server (row 5): unlocks taskbars and pagers.
3. Frame timing estimator (row 2): feed `state/spring.rs` durations and render times into present targets.
4. wlr-output-management (row 6): transactional apply.
