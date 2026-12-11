# V15 queue
See V14-QUEUE.md for history. Entries below are appended per unit: ID, provider, owner, evidence, commit, UNBUILT.

## V15-001 drm review fixes (native a622adb0758e56431) UNBUILT
mod.rs: out_path from verdict_for_image so oversize HW cursor falls to Software (plan_update uses out_path); events.rs: reset_fullscreen_on_gone_outputs moved inside on_primary_lost success block; sync.rs doc fixes. Not changed: RenderBudget comment is correct (drm/render_budget.rs:37); not restructured to legacy_wait_budget (would add .max(floor) on early path). Open: move_cursor_plane vs smithay unverified; recover_render log noise.
## Scouts running (Terra gpt-6.1-terra): mxick3zb-c58e07 wm-wayland render/state/input; mxicp717-202a2d shell/desktop idle; mxicp8v1-8a044e screenshot/portals/IPC.
