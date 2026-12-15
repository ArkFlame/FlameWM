V21-DONE
# L466 start menu search

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Walk the feature list in order: for each item rg whether it already exists end to end; implement the FIRST missing one and stop. If all exist, name the evidence file:line for each. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all items are evidenced present.

## Mission
crates/flamewm-shell start menu features in order: (1) search ranks exact prefix of app name above substring above generic-name/keyword match; (2) recently launched apps shown first when the query is empty, persisted via the existing settings store; (3) Enter launches the highlighted result; (4) typing while the menu is open focuses the search without a click.

Status: landed (feature 1 implemented; stopped at first missing feature).
Changed paths:
- `crates/flamewm-shell-core/src/start_menu.rs`: rank app-name prefix, then app-name substring, ahead of metadata matches.
Blockers: none.
Next worst problems: recently launched apps are not yet shown first for empty queries or persisted through settings.
Future acceptance observations (not tests): confirm prefix > substring > generic-name/keyword ranking in the opened Start menu; then investigate recent-launch persistence.
