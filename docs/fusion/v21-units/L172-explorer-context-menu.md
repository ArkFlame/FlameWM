V21-DONE
# L172-explorer-context-menu

## Ownership
May edit crates/flamewm-explorer/src/app/** context menu code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer context menu: open on press without full relayout, items built once per target type, closes on any outside press.

## Outcome
- `crates/flamewm-explorer/src/app/input.rs`: background, entry, and sidebar-place context menus now open on right-button press; entry selection and batch preservation remain unchanged. Existing outside-press dismissal remains in the shared press path.
- Menu IDs are allocated once in `projection.rs`'s `IdTables`; enabled-item vectors are cached by target/context in `menu_enabled`, and hidden-menu projection already skips the item pass. No shared-hub change required.
- Reference: `.vendor/vela-main/docs/renderer.md` §14 describes a shared shell-owned menu component (path/choice only; not transplanted). Exact revision unavailable in the permitted source-only inspection; `.vendor/vela-main/LICENSE` identifies GPL version 3.
- Status: source implementation complete; uncompiled and untested as required by the V21 no-build/no-test policy. Future acceptance: verify right-press opening for background/entry/place and outside-press dismissal; check menu action activation remains release-based.

## Evidence
