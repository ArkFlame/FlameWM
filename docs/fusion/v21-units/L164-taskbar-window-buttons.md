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
