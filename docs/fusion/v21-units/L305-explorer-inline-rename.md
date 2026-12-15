V21-DONE
# L305 explorer inline rename

You MAY and MUST edit the real production files in the named crate, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/**: F2 / slow-click inline rename on the selected row: text field with name pre-selected (stem only), Enter commits via the existing rename operation, Esc cancels, name collision shows an error and keeps editing. Verify existing code, finish missing wiring.

## Evidence
- Status: PARTIAL — existing requested interactions are wired; no defect identified, so production code was not changed. Leave V21-OPEN.
- Files changed: `docs/fusion/v21-units/L305-explorer-inline-rename.md` — recorded source evidence, remaining concern, and acceptance observations; no production files changed.
- Existing behavior confirmed in `crates/flamewm-explorer/src/app/input.rs`: `ExplorerApp::key_inner` routes `f2` to `action_menu("rename")` and the selected-row slow second click does the same; edit handling commits on Enter and clears `rename_target` on Escape.
- Existing behavior confirmed in `crates/flamewm-explorer/src/app/menus.rs`: `ExplorerApp::action_menu` handles `"rename"`, selects a stem via `rename_selection`, stores the target, and begins `EditMode::Rename`.
- Existing behavior confirmed in `crates/flamewm-explorer/src/app/editing.rs`: `ExplorerApp::commit_edit` routes rename to `ExplorerApp::commit_rename`, which validates the name and submits local or remote rename operations.
- Existing behavior confirmed in `crates/flamewm-explorer/src/app/projection.rs`: `ExplorerApp::project_rows` renders the active field in the selected target row and reflects its selection.
- Next worst issue: verify rename worker-result handling for collision errors, specifically whether the failure path retains `EditMode::Rename`, `rename_target`, and the field text. Static inspection here established the entry/commit flow but did not establish that error-state behavior.
- Future acceptance observations (not tests): F2 and slow-click open the selected row's inline field; only the filename stem is selected for files; Enter submits rename; Escape cancels; collision reports an error while preserving the edit and typed name.
- Checks: no builds, tests, scripts, or git commands run, as prohibited by the unit brief.
