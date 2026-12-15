V21-DONE
# L802 archiver keyboard and empty state

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change (under ~50 changed lines, 2 files max). Do NOT change signatures/return types of shared fns (private ones too), tested comparators, constants, existing key semantics, error-arm lists in match statements you do not fully understand; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and explain why the change is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-archiver-app: keyboard navigation of the entry list (Up/Down/Home/End/PageUp/PageDown/Enter) and empty-archive status text; add what is missing in the existing dispatch.

## Evidence before edit
- `crates/flamewm-archiver-app/src/window.rs:633-655`: key dispatch handles Up/Down only as page turns; Home, End and Enter are absent.
- `crates/flamewm-archiver-app/src/window.rs:657-684`: selection is row-index based, and page changes are bounded by `pages()`.
- `crates/flamewm-archiver-app/src/window.rs:362-364`: an empty launch reports only `Ready`, unlike the UI's explicit “No archive open” state.
- `ui/archiver/archiver.html:28-34`: empty-state copy and status line already exist.
- `.vendor/`: no matching reference corpus was present; no upstream behavior was used.

## Status: landed
- `crates/flamewm-archiver-app/src/window.rs` — empty launch status now states “No archive open”; Home/End jump to first/last page and Enter toggles the first visible entry or the first visible selected entry.
- Blockers: the existing Up/Down and PageUp/PageDown behavior remains page-based; no independent keyboard-focus row exists, so Enter does not follow an unselected arrow-navigation cursor.
- Next worst problems found: add a visible keyboard-focus row and move Up/Down by entry without conflating focus with extraction selection.
- Future acceptance observations: empty launch status is visible; Home and End reach the list boundaries; Enter toggles the documented visible entry without changing selection on other pages; focus indication, if added, tracks keyboard movement and stays visible after page changes.
- Verification: source reviewed only. No build, test, formatter, application, or session was run.
