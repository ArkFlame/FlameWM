V21-DONE
# L185-widgets-calendar

## Ownership
May edit crates/flamewm-shell/src/** calendar popup code, ui/shell/clock*.html. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Clock popup calendar: month grid built once per month, today highlighted, prev/next month without full rebuild.

## Evidence

- `crates/flamewm-shell/src/calendar.rs`: `CalendarState::grid` rebuilt all 42 `CalendarCell`s on
  every projection and day selection. It now retains the grid for the displayed year/month; changing
  month replaces the cached grid. The cache is interior-mutability owned by the popup state.
- `crates/flamewm-shell/src/projection/calendar.rs`: today is derived from the current date during
  projection, so a retained grid still moves the highlight when the date changes.
- `crates/flamewm-shell/src/quick_controls/host/run.rs`: reprojection detection compares semantic
  calendar fields and does not include the cache.
- `.vendor` search found no relevant calendar implementation used as precedent; no upstream code
  was copied.
- Route: `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`,
  `flamewm-reference-mining`; version source `Cargo.toml` is `0.2.48`, MSRV `1.89`.

## Status: landed

- `crates/flamewm-shell/src/calendar.rs` — cache the generated grid for the currently displayed
  month and clone it on same-month reads.
- `crates/flamewm-shell/src/projection/calendar.rs` — compute today's marker from the live date
  instead of the cached cell flag.
- `crates/flamewm-shell/src/quick_controls/host/run.rs` — detect calendar changes from visible
  semantic fields, excluding the cache.
- `docs/fusion/v21-units/L185-widgets-calendar.md` — record implementation evidence and follow-up.

Blockers: none for source implementation. Build/test verification is prohibited by the task brief.

Next worst source-confirmed problem: calendar projection still rewrites all 42 day labels and their
foreground/background state on each calendar projection, even when the displayed month is unchanged.

Future acceptance observations (not tests): repeated day actions and calendar projections in one
month reuse the same computed cell layout; month navigation changes the 42 dates; the today marker
moves on a date change without requiring a month change; current grid text and adjacent-month
styling remain correct across year boundaries.
