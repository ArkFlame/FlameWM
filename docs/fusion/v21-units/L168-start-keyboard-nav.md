V21-DONE
# L168-start-keyboard-nav

## Ownership
May edit crates/flamewm-shell/src/app/start_view.rs, event_router/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Start menu keyboard: arrow/Tab moves one selection fill across rows and categories, Enter launches, Escape closes; no ghost highlight with pointer.

## Evidence

## Status
Source change landed; UNBUILT / UNTESTED as required by the V21 handoff.

## Files
- `crates/flamewm-shell/src/event_router/route.rs`: Tab/Shift+Tab now moves the Start application selection forward/backward using the existing bounded visible-row navigation.

## Blockers
- No compilation, tests, runtime, or formatting checks were run; explicitly prohibited for this assignment.

## Next problems
- Extend keyboard selection to Start category rows; current category movement still uses the existing Right/Left flyout path.
- Verify pointer motion clears/replaces keyboard selection, including transitions between rail and flyout.

## Future acceptance observations
- Exercise Tab, Shift+Tab, and ISO_Left_Tab across row boundaries and scroll edges; Enter must launch the selected app, Escape must close/return through existing behavior, and pointer movement must leave no stale keyboard fill.
- Runtime acceptance remains deferred under V21 handoff section 12.
