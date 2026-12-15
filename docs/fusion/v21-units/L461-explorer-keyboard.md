V21-DONE
# L461 explorer keyboard features

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Walk the feature list in order: for each item rg whether it already exists end to end; implement the FIRST missing one and stop. If all exist, name the evidence file:line for each. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all items are evidenced present.

## Mission
crates/flamewm-explorer features in order: (1) type-ahead select: typing letters in the file list jumps to the next entry whose name starts with the typed prefix (reset after 1s of idle by timestamp compare, no timer); (2) Home/End select first/last; (3) Ctrl+A select all; (4) Backspace goes to parent; (5) F5 refresh; (6) F2 rename selected.

## Evidence

- `crates/flamewm-explorer/src/app/input.rs:454-456`: printable single-character presses route to type-ahead, after modal/edit handling.
- `crates/flamewm-explorer/src/app/navigation.rs:122-145`: prefix accumulates against `Instant`, matches visible names from current selection with wrap, selects and reveals the match.
- `crates/flamewm-explorer/src/view.rs:194-236` and `crates/flamewm-explorer/src/lib.rs:620-625`: case-insensitive matching traverses the listing/filter without materializing names.
- `crates/flamewm-explorer/src/main.rs:122-123`: idle reset is now exactly one second, checked by timestamp comparison (no timer).
- Reference inspected: `.vendor/cosmic-epoch/cosmic-files/src/tab.rs:3099-3153`, prefix selection and focus behavior; local snapshot revision unavailable because this assignment forbids git. `.vendor/cosmic-epoch/cosmic-files/LICENSE` is GPL-3.0; no code copied.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-explorer/src/main.rs` — correct type-ahead idle-prefix reset from 800 ms to 1 second.
  - `docs/fusion/v21-units/L461-explorer-keyboard.md` — record source/reference evidence and completion.
- Blockers: none.
- Next worst problems found: none investigated; assignment requires stopping after the first ordered feature is complete.
- Future acceptance observations (not tests): a prefix remains active through 1 second of idle and resets after more than 1 second; matching wraps and brings the selected row into view.
