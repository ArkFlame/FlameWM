V21-OPEN
# L189-start-hover-ghost

## Ownership
May edit crates/flamewm-shell/src/app/start_view.rs, ui/shell/start*.html. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Start hover: single semantic fill, clear previous hover on query/category/scroll change; keyboard focus separate; cite file:line.

## Evidence

- `crates/flamewm-shell/src/app/start_view.rs:463-499`: repeated hover of the same slot is a no-op; changed valid slots update the single `ListSelection` highlight and project the delta.
- `crates/flamewm-shell/src/app/start_view.rs:502-579`: leave clears the selection; delta painting clears the previous surface/slot when switching between search rail and flyout, and the open category fill is suppressed while an app row is highlighted.
- `crates/flamewm-shell/src/app/start_view.rs:377-438`: scrolling clears the highlight before rebinding slot identities.
- `crates/flamewm-shell/src/event_router/route.rs:522-568`: each typed query edit, backspace, or query clear resets selection/scroll before reprojection.
- `crates/flamewm-shell/src/app/control.rs:272-286`: category selection resets selection/scroll before projecting the new category.
- `ui/shell/flamewm.css:117-118`: keyboard `:focus-visible` outline is independent of the projected row fill. Session rows have their own hover fill at `ui/shell/flamewm.css:119-121`.
- No production edit was warranted: the listed transitions already clear the old fill and preserve separate keyboard focus styling.

## Status

- Status: partial; no useful code was landed because the behavior is already implemented.
- Files changed: none.
- Useful behavior is already implemented in owned paths; no source files changed.
- Blockers: none for this source-only review.
- Future acceptance: rapid pointer crossings, stationary leave/enter, query/category/scroll transitions, keyboard navigation, and no ghost fill on X11 and Wayland; execute only after explicit authorization lifts the source-only ban.
- Checks: source inspection only. No compile, test, run, git, cargo, Python, sleep, or install command was performed.
