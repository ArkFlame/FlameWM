V21-OPEN
# L128-widgets-drag-damage

## Ownership
May edit crates/flamewm-desktop/src/widgets/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Widget drag/resize: damage only old+new card rects per move; coalesce moves to one projection per frame.

## Evidence

### Completion (partial; source-only)

- Status: partial. No production files changed; `V21-OPEN` remains.
- Skills/routes loaded: `flamewm-source-first`, `flamewm-parallel-execution`,
  `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`,
  `no-adhoc-scripts`.
- Commands/checks: none. Source inspection only; builds, tests, formatting, runtime
  checks and Git inspection were excluded by this assignment.
- Scoped anchors: `crates/flamewm-desktop/src/widgets/gesture.rs:130-142`
  consumes one pending pointer per event flush; `actions.rs:111-119` overwrites
  that pointer on motion, so motion is already coalesced. `gesture.rs:169-170`
  explicitly keeps the card stationary during motion; `gesture.rs:225-228`
  performs `sync_widgets` only on release. `render.rs:139-145` owns projection
  and skips writes when obscured. The widget path therefore does not currently
  project the card on each move; the requested card-old/new damage behavior
  cannot be repaired safely here without changing the preview/renderer ownership
  contract. `paint_test.rs:163-214` already asserts unchanged-state and single-card
  damage boundaries, but tests were not run or changed.
- No owned production fix was evidenced in this pass. `paint_test.rs:163-214`
  is the next worst local gap: it verifies a changed card's region but not
  movement old/new geometry or exact separation of those regions. Test authorship
  is forbidden here; future authorized acceptance should move/resize a card and
  prove damage covers old and new rectangles without touching another card, and
  verify multiple motions before a flush cause one projection of the final state.
- Blocker: `UiDocumentAccess` here mutates document properties; renderer damage
  is consumed through `RuntimeDocument::take_incremental_damage` in
  `paint_test.rs:144-150`, outside the owned production API. No owned caller/API
  evidence permits delivering exact old/new damage per motion without expanding
  scope.
