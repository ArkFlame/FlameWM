V21-DONE
# L372 calendar today button

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never discard error text/diagnostics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
ui/shell/calendar.html + crates/flamewm-shell/src/calendar.rs: add a Today button (data-action=calendar.today) in the calendar nav and handle 'calendar.today' in CalendarState::apply resetting to local_date. Use existing nav button classes/tokens, no new CSS rules.

## Evidence
- `crates/flamewm-shell/src/calendar.rs`: `CalendarState::apply` already handles `calendar.today` by restoring year/month/selection from the supplied local date and returning to Days view; existing unit coverage exercises that behavior.
- `ui/shell/calendar.html`: converted the existing Today action element into a semantic button and reused the existing `.settings-button` style. No CSS or Rust change was needed.
- No vendor precedent used; the existing FlameWM button class was sufficient.

## Completion
- Status: landed.
- Files changed:
  - `ui/shell/calendar.html` — made the Today navigation action a styled semantic button.
  - `docs/fusion/v21-units/L372-calendar-today-button.md` — recorded source evidence and completion.
- Blockers: none.
- Next worst problems found: none investigated beyond this scoped calendar button work.
- Future acceptance observations (not tests): activate Today after navigating to another month/year and confirm it returns to the current local-date month, selects today, and shows the Days view.
- Nothing was compiled or tested, as required by the source-only brief.
