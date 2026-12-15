V21-OPEN
# L391 taskbar hover shell projection path

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never change constants or strings asserted by existing tests (rg tests first), never discard error text, update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
The renderer hover same-node guard already exists (L381). Trace the SHELL side: crates/flamewm-shell taskbar/panel hover (rg 'task.slot' Hover) to what it reprojects per hover event (document text/icon rewrites, thumbnails, tooltips). Find the first full-panel reprojection or tooltip rebuild triggered by Hover of an already-hovered slot or by Motion, and gate it on a changed slot id using existing state. Report file:line.

## Evidence
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`; read the V21 handoff, architecture, harness, routes, and agent contracts.
- Current route: `crates/flamewm-shell/src/event_router/route.rs:625-630` handles `task.slot.*` only on an inside `Release`; task-slot `Hover` returns without dispatch, shell state mutation, or projection. Thus repeated task-slot hover/motion does not initiate a shell task projection on this route.
- Task slot projection: `crates/flamewm-shell/src/async_projection/task_slots.rs:403-561` retains applied slot state, compares stable task content and returns without document writes when the generation/layout/progress match (`:386-399`, `:421-434`). Actual task state changes write only differing labels, icon bindings, focus/progress/visibility, or extents.
- Panel projection: `crates/flamewm-shell/src/async_projection/panel.rs:12-19` intentionally makes a full projection the cold-start/snapshot-replace fallback; `:65-85` scopes ordinary changed domains. `project_panel_scoped` (`:221-268`) invokes task slot projection only for task/workspace changes and the full path resets retained caches by design. No current caller or source evidence tied that fallback to pointer motion or repeated task-slot hover.
- `ui/shell/panel.html` defines task-slot actions and the shell CSS owns their hover styling; the route does not rebuild tooltips/thumbnails on hover.
- Reference-first check: `.vendor/plasma-desktop` exists, but the sought `MouseHandler.qml` source was not found in the bounded local search; no upstream behavior was used.
- Functions read: `ShellController::route_event` in `event_router/route.rs`; `project_panel_async`, `project_panel_for_changed`, and `project_panel_scoped` in `async_projection/panel.rs`; `applied_matches`, `project_task_slots_async`, and `TaskContent::{delta,sync}` in `async_projection/task_slots.rs`; and sync `projection::panel::project_panel`.

## Status
V21-OPEN — no source-confirmed shell defect tied to repeated task-slot hover or motion was found. Per the task's exception, no production edit was made rather than inventing a hover gate or altering valid renderer behavior.

Files changed:
- `docs/fusion/v21-units/L391-shell-taskbar-hover-projection.md` — records live call-chain findings and the exact limitation.

Blockers: the reported delay is not explained by shell task-slot hover projection in the inspected source; further isolation belongs in renderer/native event and damage paths.

Next worst problem found: none source-confirmed within this unit. Follow-up should trace renderer pointer event handling through local damage submission and verify whether task-slot CSS hover reaches X11 upload/Wayland presentation without shell projection.

Future acceptance observations (not tests): repeated pointer motion within one task slot produces no shell projection/document mutation; crossing slots changes only the old/new hover regions; stationary pointer after geometry change re-hits once; no tooltip/icon load or full panel rebuild occurs solely from hover.
