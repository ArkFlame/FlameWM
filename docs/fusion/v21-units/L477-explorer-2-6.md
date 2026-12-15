V21-DONE
# L477 explorer items 2-6

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks, fuzzy or word-boundary matching, or change existing feature semantics; never change constants/strings asserted by existing tests and never change a tested count or order (rg tests for the symbol first, including array lengths like ACTIONS.len()); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Place new key arms inside the existing match for the right mode (not before modal/confirm checks). Edit only templates the code actually loads. Walk the listed items in order starting at the stated one: for each rg whether it already exists end to end; implement the FIRST missing one and stop. If all remaining exist, name file:line evidence. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all remaining items are evidenced present.

## Mission
crates/flamewm-explorer, items: (2) Home/End select first/last; (3) Ctrl+A select all; (4) Backspace goes to parent; (5) F5 refresh; (6) F2 rename selected. Type-ahead already exists: do not touch TYPEAHEAD_RESET.

## Status: landed
- Production changes: none; all remaining requested behaviors were already present end-to-end.
- Evidence: `src/app/input.rs:458-490` dispatches F5 to `scan`, F2 to `action_menu("rename")`, Backspace to `history_navigation(Tab::up)`, Ctrl+A to `select_all_filtered`, and Home/End keysyms to first/last filtered selection. `src/app/input.rs:372-493` confirms these routes are behind the key-press, chooser, edit, and modal handling.
- Supporting owners: `src/app/navigation.rs:147-153` clears transient drag state and requests a listing on scan; `src/app/navigation.rs:280-284` applies parent navigation through a navigation candidate; `src/app/menus.rs:229-274` routes rename to the inline rename flow; `src/lib.rs:447-459` selects all filtered entries and updates selection/anchor.
- Files changed: this unit file — recorded source evidence and completion status.
- Blockers: none. No useful vendor precedent was needed because no implementation change was required.
- Next worst problems found: none investigated; per unit scope, stop after confirming items 2–6 are present.
- Future acceptance observations (not tests): verify Home/End and Ctrl+A with filtered and empty listings; Backspace with parent/history boundaries and pending navigation; F5 while a listing and watcher refresh are active; F2 with single, multiple, and no selection, including remote folders.
- Verification: source inspection only. Nothing was compiled or tested.
