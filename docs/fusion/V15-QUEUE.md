# V15 queue
See V14-QUEUE.md for history. Entries below are appended per unit: ID, provider, owner, evidence, commit, UNBUILT.

## V15-001 drm review fixes (native a622adb0758e56431) UNBUILT
mod.rs: out_path from verdict_for_image so oversize HW cursor falls to Software (plan_update uses out_path); events.rs: reset_fullscreen_on_gone_outputs moved inside on_primary_lost success block; sync.rs doc fixes. Not changed: RenderBudget comment is correct (drm/render_budget.rs:37); not restructured to legacy_wait_budget (would add .max(floor) on early path). Open: move_cursor_plane vs smithay unverified; recover_render log noise.
## Scouts running (Terra gpt-6.1-terra): mxick3zb-c58e07 wm-wayland render/state/input; mxicp717-202a2d shell/desktop idle; mxicp8v1-8a044e screenshot/portals/IPC.

## V15-002 desktop hidden-write gate (native a8c7cd7bb878ffa1e) UNBUILT
rename_hidden_written/drag_ghost_hidden_written on DesktopState (state.rs); closed-state visible(false) writes in rename.rs/drag.rs skip when already hidden; flags clear on open/show, start false; predicate hidden_write_due in refresh.rs + 2 tests. sync_rename_editor now takes &mut DesktopState (callers already pass &mut). Scope widened to state.rs and widgets/paint_test.rs. Risk: document rebuild paths must clear the flags (writer checked construction only; re-verify on first build).

## V15-003 lock relaunch race (native a68d7a3ae8eb7faf9) UNBUILT
drm/init.rs: pure lock_poll_decision (KeepPolling/Relaunch/Stop); exit latched (take_exited clears on read) so a reaper exit before surface teardown no longer drops the relaunch; relaunch only when surface gone + allowed; stops on unlock (client not killed); parse_lock_on_sleep doc restored; 5 tests. From Terra review mxict2dd-ceea19 (2 more behavior findings + 1 scope mismatch not recovered: re-read its log).
## V15 Terra scouts done: render/state (mxick3zb), shell idle (mxicp717), screenshot (mxicp8v1), text/cache (mxicqxrf), xwayland (mxicqy14). Writers running: dock_backdrop mxicuzs3, render/mod mxicv1u2, xwayland mxicv3w0, widgets-proc mxicvlc9, screenshot-buf mxicvne9.

## V15-004 sleep-hold timer generation (native a2edc7273b5e2e93e) UNBUILT
drm/init.rs: held-sleep timer carries a generation captured at Prepare; Resumed arm bumps the counter first; timer drops itself when stale; pure sleep_generation_current(armed,current) + sleep_generation_tests. Flags unchanged. Reviewer mxict2dd finding 3 (X11 tile plan Desktop-role gate) -> Terra mxicynia-158852 running.
