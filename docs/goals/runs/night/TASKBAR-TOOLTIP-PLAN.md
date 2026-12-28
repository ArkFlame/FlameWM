# Taskbar hover tooltips: plan

Unit: W12 Unit 2, the tooltip part only. Thumbnails and the group preview stay out of scope.

## Evidence (re-checked in the night worktree)

- `async_projection/task_slots.rs` already writes each task button's `title` attribute from `TaskRow.tooltip`
  (`task_tooltip`, `taskbar/hover_preview.rs`). Nothing paints it.
- The dock already has the pattern: `app/dock/sync.rs::sync_dock_label` (passthrough overlay, hover delay
  `LABEL_HOVER_DELAY`, `runtime::create_dock_label_surface`, `ui/shell/dock-label.html`).
- Task hover arrives as `ActionPhase::Hover` on `task-slot-N` / `task.slot.N`. Leave (`inside == false`) is
  sent to the old node before the new node's enter (`flamewm-render-x11/src/app/events/event_loop.rs`).
- Task slot ids: `ui/shell/panel.html` (`task-slot-N`, `data-action="task.slot.N"`, 1-based), container `task-slots`.

## Interfaces

| Where | Item | Role |
|---|---|---|
| `taskbar/tooltip.rs` (new, pure) | `TipHover`, `TipStep`, `SHOW_DELAY` (500 ms), `HIDE_LINGER` (150 ms), `card_rect` | Delay, linger, neighbour switch, dismiss. Placement from button, strip, edge, screen. No surfaces. |
| `taskbar/hover_preview.rs` | `card_text`, `CARD_MAX_CHARS` | Card truncation. Shares `cut_chars` with `task_tooltip`. |
| `runtime/tasks.rs` | `task_tooltip_for_slot_on_output` | Same text the projection writes as `title`, from the same `task_states_on` mapping clicks use. |
| `runtime.rs` | `create_taskbar_tip_surface` | Overlay, PassThrough, hidden. Mirrors the dock label. |
| `app/taskbar_tip.rs` (new) | `TaskbarTipStage`, `route_task_tip_hover`, `dismiss_taskbar_tip`, `tick_taskbar_tip` | Shell glue: surface, glass, text, show/hide, refresh. |
| `ui/shell/taskbar-tip.html` (new) | `#taskbar-tip`, `#taskbar-tip-text` | Card markup. Compiled by `build.rs` like `dock-label.html`. |

Shared-file touches (targeted): `app.rs` (field, init, `mod`), `app/timers.rs` (tick + wake candidate),
`event_router/route.rs` (hover hook, press dismiss), `runtime.rs` (constant + create fn),
`runtime/tasks.rs` (one method), `taskbar/mod.rs` (`pub mod tooltip`), `build.rs` (source + artifact).

## Behaviour

1. Enter a task button: the show delay starts (500 ms). Moving onto a neighbour while a card is up shows the
   neighbour at once.
2. Leave: a pending show is dropped. A shown card lingers 150 ms, so leave-then-enter reads as one hover.
3. Press, drag start, or a changed button/panel layout: the card goes. No show follows until re-enter.
4. The card sits on the screen side of the panel strip, centred on the button, clamped to the output.
5. Input: PassThrough overlay. Never takes pointer or focus.
6. Both backends use the same `SurfaceRuntime` path (the dock label already does).

## Acceptance (what the code can prove here)

- Unit tests for the delay, linger, neighbour switch, dismiss and placement math (`taskbar/tooltip.rs`).
- Truncation tests (`taskbar/hover_preview.rs`).
- Not run in this session: cargo, screenshot. Visual check is owed by the orchestrator.

## Choices and deferrals

- 500 ms delay (the unit's acceptance), not the design's 400 ms.
- Card size is authored in CSS px (300 x 30, gap 8) and scaled by the output's `panel_ui_scale`, as the
  launcher and card surfaces are: 375 x 38 device px at 125%. Text is cut to 36 chars. The layout engine has no
  `text-align`, so the card centres with flex, as the dock label does.
- Thumbnails (Unit 2 part 2) need a control-wire request and are deferred.
