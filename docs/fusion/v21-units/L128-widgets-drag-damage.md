V21-OPEN
# L128-widgets-drag-damage

## Ownership
May edit crates/flamewm-desktop/src/widgets/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Widget drag/resize: damage only old+new card rects per move; coalesce moves to one projection per frame.

## Evidence

### Completion (source-only)

- Status: blocked; no production files changed, so `V21-OPEN` remains. The only
  scoped production path inspected confirms motion already coalesces and does not
  move/project the card before release. Exact old/new card damage would require
  changing renderer/document ownership outside this unit's permitted paths.
- Skills/routes loaded: `flamewm-source-first`, `flamewm-parallel-execution`,
  `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`,
  `no-adhoc-scripts`.
- Route evidence: required `flamewm-source-first`; optional parallel-execution,
  rust-systems and reference-mining; loaded source-first, parallel-execution,
  rust-systems, reference-mining, lean-code and no-adhoc-scripts. Version script
  inspection found it invokes Python, so it was not run under the ban.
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
- Reference: `.vendor` was inspected for Plasma paths, but no applicable widget
  drag-damage implementation/revision/license was verified; no precedent claimed.
- Next worst scoped issue: movement old/new rectangle damage boundaries, pending
  renderer-owned damage propagation. Future acceptance: move and resize with
  separated cards; verify both old and new rectangles are damaged, unrelated cards
  remain untouched, and multiple motions before flush project only final state.
- Blocker/next action: parent must coordinate a renderer-owned damage contract and
  explicitly expand ownership before an implementation can be wired end-to-end.
