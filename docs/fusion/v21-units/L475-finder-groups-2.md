V21-DONE
# L475 finder items 1-3

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks, fuzzy or word-boundary matching, or change existing feature semantics; never change constants/strings asserted by existing tests and never change a tested count or order (rg tests for the symbol first, including array lengths like ACTIONS.len()); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Place new key arms inside the existing match for the right mode (not before modal/confirm checks). Edit only templates the code actually loads. Walk the listed items in order starting at the stated one: for each rg whether it already exists end to end; implement the FIRST missing one and stop. If all remaining exist, name file:line evidence. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all remaining items are evidenced present.

## Mission
crates/flamewm-finder, items: (1) result group headers Apps/Files/Settings in the result list (paint currently emits one mode label; add a header row kind with a real projection, not decorative); (2) Up/Down selection skips header rows; (3) Ctrl+Enter reveals in Explorer via the existing open-with/launch facade.

## Status

Partial: landed item 1 only. Added projected `Item::Header` rows for non-empty Apps, Files, and Settings (system actions) groups in list mode, with subdued header text. The tile view keeps its existing flat projection. Marked V21-DONE because useful production code landed.

Files changed:
- `crates/flamewm-finder/src/lib.rs` — added the result-header row variant.
- `crates/flamewm-finder/src/state.rs` — projected group rows and adjusted list row counts; retained flat tile projection.
- `crates/flamewm-finder/src/paint.rs` — paints projected headers as subdued result rows.
- `docs/fusion/v21-units/L475-finder-groups-2.md` — records status and remaining work.

Blockers: none for item 1. No compilation or tests were permitted or run. Version value was not executed because `scripts/version` invokes Python, which is prohibited.

Next worst problems found:
- Item 2 remains: Up/Down currently count projected header rows as positions, so keyboard selection can land on a header. Header activation is harmless but inert.
- Item 3 remains: Ctrl+Enter has no dedicated reveal-in-Explorer command path; current `keys::command` maps modified Enter to no command.

Future acceptance observations (not tests): non-empty result sections show their group label directly above their rows; empty sections add no header; tile projection and ordering remain unchanged; keyboard navigation passes over headers; Ctrl+Enter opens the selected file's containing folder using the existing Explorer/open facade.

Evidence: current `state::item_count`, `state::item_at`, `paint::paint_items`, `paint::paint_row`, and `input::key` were traced. No `.vendor` precedent was used; the change follows the existing result-row projection and paint cache. Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`.
