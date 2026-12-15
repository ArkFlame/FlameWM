V21-DONE
# L341 taskbar hover same-target dedupe (additive)

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder or move existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
 
## Evidence
- `crates/flamewm-shell/src/event_router/route.rs::ShellLoop::route_event` is the live task/tray Hover handler. Task-slot Hover is consumed before task actions; no task-slot-specific projection or damage call occurs here.
- `crates/flamewm-shell/src/app.rs::ShellLoop` owns taskbar interaction state. `async_projection/panel.rs::project_panel_scoped` reprojects task slots but has no `ShellLoop` reference, so it cannot clear this state without an ownership/API change.
- No vendor precedent was consulted: the local `.vendor` taskbar/QML glob returned no files.

## Status
- Landed: same-slot task Hover returns before downstream shell hover handling; changed slot and task-slot leave update shell-owned hover identity.
- Files changed:
  - `crates/flamewm-shell/src/app.rs` — stores and initializes the last hovered task slot.
  - `crates/flamewm-shell/src/event_router/route.rs` — skips repeated task-slot Hover handling and clears identity on task-slot leave.
- Blockers/residual risk: this handler has no projection/damage call, and task-slot reproject is owned by `project_panel_scoped`, which cannot clear `ShellLoop` state. Reproject-time invalidation and old/new slot-bounds damage need an owner-level integration path; this change does not claim those effects.
- Next worst source-confirmed problem: task-slot hover has no explicit old/new bounds damage path in the shell event handler.
- Future acceptance observations: repeated Hover on the same slot causes no downstream shell hover work; leave and taskbar reproject invalidate identity; a slot transition damages only old and new slot bounds; rapid pointer movement retains visible cadence without stale hover.
crates/flamewm-shell/src/app/taskbar*.rs and the shell hover handler: store the last hovered taskbar slot id in shell state; when a Hover for the SAME slot arrives, return before any projection/damage call (add the guard at the top of the existing taskbar hover function, do not move other code). On target change, mark only old+new slot bounds. Clear the stored id on leave and on taskbar reproject.
