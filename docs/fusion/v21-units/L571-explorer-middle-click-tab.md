V21-DONE
# L571 explorer breadcrumb middle click

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths (hover, nth, paint); do not make error handling stricter or change which item is shown first; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: if middle-click on a folder row/breadcrumb opens it in a NEW tab (tabs max 5 via model.new_tab) and is unhandled, implement in the pointer routing using the existing new-tab-at-path fn (rg new_tab; add path param variant only if none exists, with callers).

## Evidence before edit
- `crates/flamewm-explorer/src/app/input.rs:252-255` handles breadcrumb Release only when `button==1`; middle button has no action.
- `crates/flamewm-explorer/src/app/input.rs:257-288` handles row Release only for left-button selection/open/rename; middle button is unhandled.
- `crates/flamewm-explorer/src/lib.rs:911` has only `new_tab()`, which clones the active tab path; there is no new-tab-at-path variant.
- Callers found by `rg new_tab`: `input.rs:313,477`, `menus.rs:301`, `tests/mod.rs:110`; preserve existing no-argument behavior and add a path-taking variant.
- No `.vendor` files were found for the named local desktop reference corpus; no upstream behavior was inferred.

## Completion
- Status: landed.
- `crates/flamewm-explorer/src/app/input.rs`: middle-release on a directory row or breadcrumb opens that target in a new tab, respecting the five-tab cap; existing left-click routing remains intact.
- `crates/flamewm-explorer/src/lib.rs`: added `new_tab_at(PathBuf)` and retained `new_tab()` as the current-path wrapper for existing callers.
- Blockers: compilation and behavioral verification are forbidden by this task.
- Next worst problems found: none established within the bounded source review.
- Future acceptance observations: middle-click on a folder row and each breadcrumb should activate a tab at the clicked path; attempts at five tabs should leave the model unchanged; left-click navigation and existing no-argument tab creation should remain unchanged.
- Verification: source inspection only; nothing was compiled or tested.
