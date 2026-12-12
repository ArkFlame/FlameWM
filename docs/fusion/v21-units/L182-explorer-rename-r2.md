V21-DONE
# L182-explorer-rename-r2

## Ownership
EXTENDED: may edit crates/flamewm-explorer/src/app/**.rs and lib.rs rename code (EditMode::Rename, commit_edit). Prior attempt L178 returned no code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer inline rename: verify F2 and slow second click enter EditMode::Rename on the selected row, Enter commits via commit_edit, Esc cancels, name conflicts set model.status; fix any gap in source with file:line.

## Evidence

- `crates/flamewm-explorer/src/app/input.rs:253-279`: row activation selected rows and opened on a second click within 500ms, but a second click after the double-click window only selected again; this left no slow-click rename path. F2 already routes through `action_menu("rename")`.
- `crates/flamewm-explorer/src/app/menus.rs:270-276`: canonical rename setup derives the extension/stem selection, sets `rename_target`, and begins `EditMode::Rename`; slow-click uses this same route.
- `crates/flamewm-explorer/src/app/input.rs:403-410`: Enter commits active rename through `commit_edit`; Escape clears both edit and target.
- `crates/flamewm-explorer/src/app/editing.rs:41-61`: validates names; errors set `model.status`. Rename worker failures also set `model.status` in `input.rs:734-750`, including destination conflicts.
- Reference search: `.vendor/**` contained no matching reference checkout, so no external precedent was available or used.

## Delivery

- Status: landed (slow second-click rename implemented; F2/Enter/Escape/conflict reporting were already wired).
- Files changed:
  - `crates/flamewm-explorer/src/app/input.rs`: distinguish a delayed repeat click on the selected row from normal selection and double-click open, reusing canonical rename setup.
  - `docs/fusion/v21-units/L182-explorer-rename-r2.md`: source evidence, scope result, and future acceptance observations.
- Blockers: none for source edit. Compilation and tests are forbidden by the brief and were not run.
- Next worst problems found: none investigated beyond the assigned rename path.
- Future acceptance observations: F2 and delayed second click focus the selected row name with the expected stem/folder selection; Enter renames; Escape restores the original name; existing target names leave a visible conflict status without overwriting either item.
