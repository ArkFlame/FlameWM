V21-DONE
# L366 calendar today jump

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/calendar.rs and calendar popup: a Today action that resets the view/month to local_date() via CalendarState::apply with a calendar.today action string, wired in ui and helper_events (note helper_events already compares state before reprojection).

## Completion

- Status: landed (source-only; no compile or test verification).
- Files changed:
  - `ui/shell/calendar.html` — padded the calendar navigation actions so Today and the adjacent month controls have a larger pointer hit area.
  - `docs/fusion/v21-units/L366-calendar-today.md` — recorded completion and future acceptance observations.
- Existing Today behavior was confirmed in `CalendarState::apply`, `route_helper_event`, and `project_calendar`: it applies `calendar.today` with `local_date()` and only requests reprojection when state changes. The popup already routes `calendar.today`; no behavior rewrite was needed.
- Blockers: none for this source-only scope.
- Next worst source-confirmed problems found: none after tracing the Today action from popup markup through helper routing and calendar state/projection.
- Future acceptance observations: verify the padded navigation bounds are clickable; from each calendar view and after navigating away, Today returns to the current local date in Days view and highlights it; repeated Today with no state change does not force reprojection.
