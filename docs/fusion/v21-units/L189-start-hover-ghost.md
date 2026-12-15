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
- Current-source confirmation: `crates/flamewm-shell/src/app/start_view.rs:473-511` returns immediately for a repeated same-slot hover, validates slot bounds, and updates only on a changed semantic selection. `:514-589` clears the prior highlighted surface when switching rail/flyout and suppresses category fill while an app row is highlighted.
- Current-source confirmation: scrolling clears selection before slot identities are rebound (`start_view.rs:376-449`); query edits/backspace/clear reset selection and scroll (`event_router/route.rs:522-569`); the category transition begins in `app/control.rs:272-299`. CSS keeps focus-visible separate from projected fill (`ui/shell/flamewm.css:116-121`).
- Route evidence: loaded `flamewm-source-first` and `lean-code`; no reference mining was needed because no implementation was proposed. Workspace version was not executed because `scripts/version` invokes Python, forbidden by this task.
- No production edit was warranted: current source already provides same-target no-op, transition clearing, and separate keyboard focus styling.

## Status

- Status: partial; no useful production code was landed because the assigned behavior is already implemented in inspected current source.
- Files changed: `docs/fusion/v21-units/L189-start-hover-ghost.md` — refreshed evidence and recorded source-only status.
- Blockers: no source-confirmed defect to fix; dynamic pointer transitions cannot be validated under the source-only ban.
- Next worst problem found: none established from this scoped source review; determine any real residual ghost via the permitted future interaction observations rather than infer one from static code.
- Future acceptance: rapid pointer crossings, stationary leave/enter, query/category/scroll transitions, keyboard navigation, and no ghost fill on X11 and Wayland; execute only after explicit authorization lifts the source-only ban.
- Checks: bounded source reads only. No compile, test, run, git, cargo, Python, sleep, or install command was performed.
