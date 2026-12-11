# V19 checkpoint (SOURCE-ONLY FUSION, UNBUILT/UNTESTED)

Rules: zero builds/tests/test authoring until the user authorizes. Baseline 0.2.47 (9c2c37b81) preserved. V18 ledger: docs/fusion/V18-QUEUE.md, V18-CHECKPOINT.md.
Pool: OpenCode MCP, model openai/gpt-6.1-terra (verified listed+healthy), shared checkout, forbid git/cargo/rustc/make/python/sleep. Native Claude agent fallback on quota.

## Workers launched (10), owned paths
| run_id | brief | owns |
|---|---|---|
| mxj1ubol-e14f54 | W-OCC compositor | wm-wayland xwayland*.rs, model/occlusion.rs, new xwayland_desktop_cover.rs |
| mxj1udse-c7684c | W-OCC render-x11 | render-x11 events/event_loop.rs, ui-x11 lib.rs |
| mxj1ui7j-3ab27f | gaming callbacks/pacing | wm-wayland state/frame_pacing.rs, drm/events.rs, drm/frame_result.rs |
| mxj1umm7-810edd | Start ghost | render-x11 surface_backdrop/window_backdrop/paint_region, shell start_view |
| mxj1ur1t-512b9b | dock/tray hover | shell app/dock.rs, timers.rs, shell-core dock.rs, flamewm-tray |
| mxj1uv26-ba442f | Explorer exact rows | flamewm-explorer |
| mxj1uzau-c803e0 | terminal T3/T4/T5 | flamewm-terminal |
| mxj1v33g-7a2b61 | idle apps | finder, settings, task-manager, imageviewer, assistant |
| mxj1v7xc-2a126d | scanout vetoes | wm-wayland drm/scanout_overlay_veto.rs + new drm files |
| mxj1vcmx-81af0e | cross-review+repair | render-core hover.rs, shell event_router, app/control.rs, desktop widgets |

## Landed since V18 checkpoint
- 62ac4ce10..d26e527f5 V18 slices; e3c8e2399 drm dirty-guard fn; 1e9c4c470 explorer release point; a53ee5798/d26e527f5 Esc/FocusLost cancel; render-x11 lost-release path (V19 commit).
- Caveat: V18 slices added test code before the no-tests rule; no new tests are authored from here.

## Ready briefs (20+ queue) after the current ten
hub integration of drm/mod.rs edits reported by gaming workers; dock region-vs-full equivalence by reading; compositor HW cursor plane path; XWayland copy audit; blur/gamma capture cost; notification/OSD/autohide timers; flamewm-shell-core autohide; Start menu keyboard-selection vs hover visual; settings panels per-frame cost; widgets shared-sampler decision; wm Alt+Tab/capture hidden work; .vendor KWin/COSMIC frame scheduling comparison; icon loader/thumbnail workers; clipboard/DnD paths; session startup heap trim.
