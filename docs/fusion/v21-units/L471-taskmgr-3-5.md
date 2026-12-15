V21-DONE
# L471 taskmgr items 3-5

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks, fuzzy or word-boundary matching, or change existing feature semantics; never change constants/strings asserted by existing tests and never change a tested count or order (rg tests for the symbol first, including array lengths like ACTIONS.len()); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Place new key arms inside the existing match for the right mode (not before modal/confirm checks). Edit only templates the code actually loads. Walk the listed items in order starting at the stated one: for each rg whether it already exists end to end; implement the FIRST missing one and stop. If all remaining exist, name file:line evidence. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all remaining items are evidenced present.

## Mission
crates/flamewm-task-manager, start at item 3: (3) Escape clears filter then selection (the filter-clear arm exists at app.rs ~1185; add selection clear as the second Escape press when the query is empty); (4) header sort indicator arrow in the sorted column title; (5) copy PID / command of the selected row to the clipboard via the existing clipboard facade (rg clipboard in the workspace; reuse, do not add a dependency).

## Evidence

- Current source: `crates/flamewm-task-manager/src/app.rs`, `Application::key` normal-mode Escape arm clears a nonempty query and invalidates hits; when the query is already empty, it now clears `selected`. This implements item 3; items 4-5 were intentionally not reached.
- Reference mining: none; no vendor material was used.
- Status: landed (source-only; not compiled or tested).
- Files changed:
  - `crates/flamewm-task-manager/src/app.rs` — make Escape clear selection after the filter has been cleared.
- Blockers: none.
- Next worst problems found: not investigated because the assigned unit requires stopping after the first missing item.
- Future acceptance observations (not tests): after a nonempty filter is cleared, selection remains until the next Escape, then disappears; repeated Escape with neither filter nor selection stays safe. Verify visual selection clearing and search-mode Escape behavior when validation is authorized.
