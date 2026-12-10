# KDE vendor scout: gaps against FlameWM

Scope: `.vendor/kwin-master`, `.vendor/plasma-workspace`, `.vendor/plasma-desktop`,
`.vendor/polkit-kde-agent-1`. Reference only; nothing here is a runtime dependency.
Method: `rg` symbol probes plus a direct read of `renderloop.cpp`. No cargo was run.

## Mapping table

| Area | Upstream file:symbol | FlameWM equivalent | Status |
| --- | --- | --- | --- |
| Compositing schedule | `kwin-master/src/core/renderloop.cpp:37` `RenderLoopPrivate::scheduleNextRepaint`, `:51` `scheduleRepaint` (VSync/Async/AdaptiveSync targets, triple-buffer hysteresis) | `crates/flamewm-wm-wayland/src/drm/sync.rs` `render_budget`, `frame_sync_wait`; `drm/events.rs` | Gap: no vblank-target policy. Ported now, see below. |
| Render loop class | `kwin-master/src/core/renderloop.h` `RenderLoop`, `setRefreshRate`, `scheduleRepaint`, `nextPresentationTimestamp` | none as a named type | Gap, addressed by `drm/pacing.rs` `plan_frame` |
| VRR delayed timer | `renderloop.cpp:297` `s_delayVrrTimer` (1000/30 ms) | none | Gap, not ported (needs VRR timer in the loop) |
| Effects blur cache | `kwin-master/src/plugins/blur/blur.cpp`, `blur.h:52` `BlurEffect`, `:90` `blurRegion`, `:94` `updateBlurRegion` | `crates/flamewm-image-core/src/blur.rs` `BlurScratch`, `BlurPassTable`; `flamewm-render-x11/src/accel/gles.rs` `GpuBlur`; `flamewm-wm-wayland/src/render/backdrop.rs` | Partial: blur kernels and scratch exist; no per-window region cache keyed on geometry |
| Shadow cache | `kwin-master/src/shadow.h` `DecorationShadow` | `flamewm-render-x11/src/text_shadow_cache.rs` `ShadowKey`, `ShadowRef` (text only) | Gap for window decoration shadows; text shadow cache is the nearest pattern |
| Window rules | `kwin-master/src/rules.h` `Rules`, `src/rulebooksettings.h` `RuleBookSettings`, `src/rules.cpp` | `crates/flamewm-window-core/src/window_rules.rs` `WindowRule`, `parse_rules`, `match_rule` (app_id only) | Partial: match is app_id only. KWin also matches title, role, class, machine, type |
| Activities | `kwin-master/src/activities.h` (`Activities`, `VirtualDesktop` forward decls) | no activities concept found in `crates/` | Gap. No `activit` match in any window or workspace module |
| Notifications | not in vendor (plasma-workspace notification library absent from this checkout) | `crates/flamewm-shell/src/notification_host.rs`, `crates/flamewm-integrations-linux/src/notification_history.rs` | FlameWM has its own; nothing to port from this vendor set |
| Idle / DPMS | `kwin-master/src/idle_inhibition.h` `IdleInhibition`; DRM DPMS in `src/backends/drm/drm_output.cpp` | `crates/flamewm-lock/src/run/idle.rs`, `power.rs`, `screensaver.rs`; `crates/flamewm-wm-wayland/src/output_power.rs` (`dpms_value`, `ConnectorDpms`) | Covered. PowerDevil itself is not vendored, so no upstream idle-policy reference |
| Screen locking | not in vendor (kscreenlocker absent) | `crates/flamewm-lock/src/run.rs`, `session.rs`, `pam.rs`, `fail_safe.rs` | Covered by FlameWM's own lock crate |
| Polkit agent | `polkit-kde-agent-1/policykitlistener.cpp`, `QuickAuthDialog.cpp`, `IdentitiesModel.cpp` | not checked in depth in this scout | Unverified. Left for a separate scout |
| KRunner-like search | `plasma-workspace/runners/` (directory exists, runner plugins not read in depth) | `crates/flamewm-shell-core/src/start_menu.rs` `StartSearchBuffers`; `crates/flamewm-shell/src/weather_host.rs` `LocationSearch` | Partial. No general runner plugin interface found in FlameWM |
| Session manager | `plasma-workspace/ksmserver`, `kwin-master/src/sm.h` `SessionManager` | `crates/flamewm-session-core/` | Not compared in depth |

## Gaps ranked by user-visible impact

1. Frame pacing (vblank target, pageflips in advance, triple-buffer hysteresis). Upstream
   symbol: `renderloop.cpp` `scheduleRepaint`. Implemented as a pure module, not yet wired.
2. Window rules matching beyond app_id (title, role, window type). Upstream:
   `rules.cpp`. Status: pure resolver and settings shape written (`flamewm-window-core::rules`,
   `flamewm-api::rules` `[[window_rule]]` with `text_mode`, `role`, `window_types`, `transient`,
   `policy`, `class`). Not compiled or run (no cargo under this job). Backend wiring not done:
   X11 `manage` and Wayland/XWayland call sites are specified in
   `docs/fusion/hunks/window-rules-wire.md`. Open: X11 window type and role reads.
3. Activities. No equivalent. Large feature; not started.
4. Decoration shadow cache. Upstream: `shadow.h` `DecorationShadow`. Not started.

## Implemented in this pass

- `crates/flamewm-wm-wayland/src/drm/pacing.rs`: port of `scheduleRepaint` for
  VSync, Async, AdaptiveSync and AdaptiveAsync. Pure arithmetic, no DRM, no timers.
  Tests are included but were not run (no cargo under this job's rules).
- Shared-file change not applied: `docs/fusion/hunks/drm-pacing-mod.md` (one `mod` line
  in `drm/mod.rs`, plus the call-site contract).

## Self-review

Pass 1: checked each branch of `plan_frame` against `renderloop.cpp:37-151` line by line.
Found the KeepExisting test was weak (it accepted either outcome). Rewrote it to force
the KeepExisting branch with concrete values (pending next 0, hint 2 ms, new hint 1.5 ms).

Pass 2: re-derived expected values for every test (VSync origin, long-idle gap, adaptive,
async, same-cycle hint) against the code. Conversions: KWin's `1e12/mHz` equals `1e9/Hz` here.
No unresolved issues known. Compilation remains unverified.
