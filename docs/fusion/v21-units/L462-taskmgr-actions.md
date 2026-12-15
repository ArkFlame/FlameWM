V21-DONE
# L462 task manager actions

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Walk the feature list in order: for each item rg whether it already exists end to end; implement the FIRST missing one and stop. If all exist, name the evidence file:line for each. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all items are evidenced present.

## Mission
crates/flamewm-task-manager features in order: (1) End task with confirm text for system-owned PIDs; (2) Ctrl+F or / focuses a name filter; (3) Escape clears filter then selection; (4) column sort indicator arrow in header text; (5) Copy PID/command to clipboard action on selected row via the existing clipboard facade.

## Status
- Landed feature 2: Ctrl+F now activates the existing process-name filter; slash behavior remains unchanged.
- Changed: `crates/flamewm-task-manager/src/app.rs` — recognize Ctrl+F before modal key routing, activate search, dismiss context menu.
- Blockers: none for the first missing feature; features 3–5 were not scanned by ordered-stop rule.
- Next worst problems: features 3–5 remain unassessed.
- Future acceptance observations: send press events with `f` plus Ctrl and verify the search caret appears; ensure `/` still activates search and a release event does not.
- Reference consulted: `.vendor/kwin-master`, search found no applicable Ctrl+F filter precedent; no source/revision/license finding was used.
- Validation: source review only; no build or tests run.
