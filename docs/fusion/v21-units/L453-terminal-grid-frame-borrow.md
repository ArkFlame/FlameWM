V21-DONE
# L453 terminal grid_frame row clones

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal src/app/grid.rs grid_frame clones each cached pane row into its per-frame input list. Establish by reading the consumer whether it needs ownership; if it only reads, change the input to borrow (slice of references or Arc rows) and update the consumer signature and every caller. If ownership is required, say why with file:line and make no change.

## Result

Status: landed (source-only; uncompiled and untested).

Changed paths:
- `crates/flamewm-terminal/src/app/grid.rs`: compose using borrowed cached rows; retain Arc handles only when a composed row's inputs change.
- `crates/flamewm-terminal/src/app.rs`: remove the owned per-frame input-list field.
- `crates/flamewm-terminal/src/app/tests.rs`: remove the deleted field from the existing App fixture; no test behavior was added or changed.
- `crates/flamewm-terminal/src/view.rs`: expose borrowed cached rows after updates for the composition pass.

Consumer evidence: `same_inputs` checks allocation identity and rectangle only; `compose_row` reads run data and returns an owned/composed `Row`. Neither needs an owned input list. Inputs are collected only after all cache updates finish, then borrowed through comparison and composition. Persistent `GridRow.inputs` keeps Arc ownership for reuse.

Blockers: no compilation or tests are permitted by the source-only contract.

Next worst source-confirmed problem: the temporary per-row borrowed input vectors allocate each frame; examine a lifetime-safe reusable scratch design before changing it, without compromising elimination of per-frame Arc clones.

Future acceptance observations (not tests): unchanged pane rows preserve pointer identity and composed output; changed pane rows or rectangles trigger recomposition; multi-pane clipping and single-pane row reuse retain existing semantics.
