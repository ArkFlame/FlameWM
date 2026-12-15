V21-OPEN
# L197-taskbar-hover-r2

## Ownership
EXTENDED: may edit any file under crates/flamewm-shell/src/taskbar/** and crates/flamewm-shell/src/app/*.rs for hover. Prior L188 returned no code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Trace taskbar pointer-motion to repaint: find where hover target is stored; add early return when target unchanged; on change record damage = union(old,new) rects padded; do not rebuild text/icons. Write real Edit changes with file:line.

## Evidence

- Route/version: V21 handoff §8; workspace version 0.2.48, Rust 2024/MSRV 1.89. Loaded `flamewm-source-first`, `flamewm-rust-systems`, and `flamewm-performance-proof`.
- Current panel hover is declared in `ui/shell/flamewm.css:136-138` and exposed by task controls in `ui/shell/panel.html:10-74`. The task-slot action branch in `crates/flamewm-shell/src/event_router/route.rs:625-630` acts only on release; there is no ordinary-hover shell projection to gate here. The UI/action and renderer paths own ordinary CSS hover state.
- `crates/flamewm-shell/src/app.rs:101-115` stores task drag and file-drag hover state, not ordinary pointer hover. `crates/flamewm-shell/src/taskbar/drag_hover.rs` is the intentional file-drag dwell mechanism and must remain unchanged.
- `crates/flamewm-render-x11/src/app/damage_plan.rs:1716-1744` already computes separate exact changed-command regions for interaction-only frames, but this renderer path is outside this unit's ownership. `crates/flamewm-shell/src/projection/panel.rs` owns panel projection, not pointer hover identity.
- No applicable `.vendor/**` task-manager reference was present in the checked workspace glob; no external reference was fetched or used.

## Status

Partial — no production code changed. The source trace places ordinary CSS hover target identity and repaint behavior outside the assigned paths; changing the renderer would violate ownership. No safe, complete shell-only production fix was established.

### Files changed

- `docs/fusion/v21-units/L197-taskbar-hover-r2.md` — records source trace, ownership blocker, and deferred acceptance observations.

### Blockers

- The required same-target early return and old/new padded damage belong to the UI/renderer hover owner, outside `crates/flamewm-shell/src/taskbar/**` and `crates/flamewm-shell/src/app/*.rs`. No shared-hub request was created because the correct renderer owner/API was not established.
- Git status was not inspected because the task explicitly forbids Git. No build, test, run, formatter, profile, or runtime validation was performed, as required.

### Next worst problems found

- Trace renderer-owned ordinary CSS hover state from pointer event through retained paint and X11 transport; verify the existing `diff_command_regions_at` caller and Wayland path before changing them.
- Distinguish any real ordinary-hover delay from file-drag activation, whose existing dwell state is separate.

### Future acceptance observations (not tests)

- Rapidly cross taskbar task/tray/status targets on X11 and Wayland and observe immediate target changes without repeated same-target mutation, full-panel layout/upload, ghosts, or skipped visible updates.
- Move the panel geometry under a stationary pointer and observe one correct re-hit and repaint.
- Confirm file-drag activation retains its configured dwell behavior and ordinary pointer hover does not inherit it.
