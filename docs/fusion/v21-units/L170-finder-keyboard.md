V21-DONE
# L170-finder-keyboard

## Ownership
May edit crates/flamewm-finder/src/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Finder keyboard: Up/Down/PageUp/PageDown/Home/End move selection with scroll-into-view, Enter opens, Esc closes; repaint only changed rows.

## Evidence

- Current keyboard path: `crates/flamewm-finder/src/input.rs` maps navigation keys to selection changes; `state.rs::select` clamps and scrolls the selected row into the eight-row viewport; `paint.rs::paint_items` keys each visible row independently so only changed rows are projected.
- Reference inspected: `.vendor/plasma-desktop/applets/kickoff/AbstractKickoffItemDelegate.qml`; checked-in revision is unknown, SPDX license is GPL-2.0-or-later. No implementation copied; no additional keyboard mechanism was needed from this reference.
- Implemented command-palette row caching in `crates/flamewm-finder/src/paint.rs`. Command rows are static; their key excludes file-index revisions and wall-clock metadata, allowing selection changes to repaint only affected visible rows. Scope rows remain uncached because they reflect live filesystem directories.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-finder/src/paint.rs` — cache stable command-palette rows and avoid unrelated file-index/time invalidations.
  - `docs/fusion/v21-units/L170-finder-keyboard.md` — record source evidence, reference provenance, result, and deferred observations.
- Blockers: no compilation or tests permitted; repository version was not executed because `scripts/version` invokes prohibited Python.
- Next worst source-confirmed problem: scope palette navigation rebuilds folder choices from live filesystem state on each paint (`paint.rs::paint_items`, `palette.rs::scope_choices`); any cache needs an explicit filesystem-change invalidation owner.
- Future acceptance observations (not tests): in command mode, move selection across rows and verify visual selection/scrolling stays correct while unchanged rows remain untouched; in scope mode, verify newly created or removed supported folders remain reflected.
