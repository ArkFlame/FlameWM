V21-OPEN
# L164-taskbar-window-buttons

## Ownership
May edit crates/flamewm-shell/src/taskbar/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Taskbar window buttons: title change repaints only that button; reorder moves retained nodes; no full strip rebuild per window event.

## Evidence

Inspected `crates/flamewm-shell/src/taskbar/tasks/mod.rs:90-137` and its
taskbar callers: this owned module exposes click/reorder intent only; it does
not own window-event projection, rendered button nodes, or repaint behavior.
`icon_geometry.rs:61-95` tracks only X11 icon-geometry property writes and
cannot provide retained button updates. No production source change was
justified within this ownership boundary.

## Files and purpose

- This ledger: records the source-confirmed ownership boundary and next step.

## Blockers

The live window-event to taskbar document/render path is outside
`crates/flamewm-shell/src/taskbar/**`; changing it would exceed assigned scope.
No build, test, or runtime verification was permitted or performed.

## Next worst source-confirmed problems

Trace the caller that consumes `PanelsSnapshot` and compiles/replaces the task
strip, then assign that owner the retained-node/title-only update work. Current
taskbar sources do not establish that a full strip rebuild occurs per event.

## Future acceptance observations (not tests)

- A title change updates only the matching retained button's displayed title.
- Reordering preserves button nodes and moves them to the new order.
- Unrelated window events do not rebuild the task strip.

## Status: partial

## Files changed

- `docs/fusion/v21-units/L164-taskbar-window-buttons.md`: records the verified taskbar ownership boundary and follow-up.

## Blockers

Source scan confirmed this unit cannot safely implement its mission within its
owned paths. `tasks/mod.rs` consumes `PanelsSnapshot` for click intent and
reorder intent; it does not project window events or render buttons.
`icon_geometry.rs` writes X11 icon geometry only. No taskbar source inspected
establishes a per-window-event full-strip rebuild, so adding retained-node
machinery here would be an orphan and would not fix the reported path.

Inspected current taskbar task, context-menu, drag, icon-geometry, app-volume,
workspace, status and module-composition sources. The local `.vendor` reference
scan found no files to consult; no upstream precedent or license/revision was
used. Architecture/handoff review found no basis to widen ownership. The
workspace version is 0.2.48, edition 2024, MSRV 1.89. `scripts/version` was
read but not executed because its implementation invokes prohibited Python.
No build, test, runtime, Git, or Python command was run.

## Next worst source-confirmed problems

The requested next step remains to assign the consumer of `PanelsSnapshot` and
the task-strip document/render path. Trace that owner to determine whether
window events rebuild the strip before implementing title-only updates and
retained-node reordering. No separate production issue inside the assigned
taskbar paths was sufficiently established to justify a speculative change.

## Future acceptance observations (not tests)

- A title change updates only the matching retained button's displayed title.
- Reordering preserves button nodes and moves them to the new order.
- Unrelated window events do not rebuild the task strip.
- Changes arrive on the next feasible refresh without reducing visible update
  cadence or changing drag-hover dwell behavior.
