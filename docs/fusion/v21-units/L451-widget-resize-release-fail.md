V21-DONE
# L451 widget resize release failure

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-desktop/src/widgets/gesture.rs: the resize-release path ignores a failed place_nearest, leaving the widget at the dragged rect. Mirror the drop fix in commit 72958632d (place_on_grid back to the current cell): on failure restore the widget to its pre-gesture cell and size via the existing grid placement API. Read that commit first (git show is not allowed for you; rg the drop_on_grid failure branch in the same file for the pattern).

## Evidence
- Status: landed.
- Changed: `crates/flamewm-desktop/src/widgets/gesture.rs` — restore the current grid placement when resize placement fails.
- Blockers: none.
- Next worst problem found: none confirmed in the bounded widget-source scan. Inspected `actions.rs` (`handle_action`, menu/gallery/config dispatch and media controls), `lifecycle.rs` (`set_obscured`, `poll`, `refresh_after_change`, media drain), `sync.rs` (parsed-markup cache, graph cache and widget-kind sync paths), and `sampling.rs` (`arm`, `sample`, custom placeholder needs). The traced paths preserve their documented gating/cache ownership and no clear defect was confirmed from source alone.
- Future acceptance observations: source inspection shows resize-release now handles `place_nearest` failure like move-release; no runtime or test verification was permitted.
