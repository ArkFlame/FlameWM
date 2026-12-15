V21-DONE
# L585 widgets edit mode escape

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-desktop/src/widgets: if Escape cancels an in-progress widget drag/resize returning to the origin cell (using the same origin the failed-release fallback uses), verify; if missing, implement in the gesture key handling.

## Evidence before edit
- `crates/flamewm-desktop/src/widgets/gesture.rs:171-194`: release mutates the widget rect, then on failed grid placement falls back to the widget's current grid cell via `place_on_grid`.
- `crates/flamewm-desktop/src/widgets/actions.rs:284-287`: widget cancellation only commits template editing and drops `gesture`; it does not undo a gesture or restore its origin.
- `crates/flamewm-desktop/src/events.rs:102-109,217-236`: Escape calls state-only widget cancellation before visual synchronization.

## Completion
- Status: landed
- Files changed:
  - `crates/flamewm-desktop/src/widgets/actions.rs`: restore gesture origin and grid cell on cancellation.
- Blockers: none for source edit; compilation and tests forbidden by brief.
- Next worst problems found: future runtime pass should verify gesture overlay cleanup on Escape.
- Future acceptance observations: Escape during move/resize leaves widget at origin; failed-release fallback and cancellation select the same origin cell.
