V21-DONE
# L393 start menu keyboard focus separate from hover

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never change constants or strings asserted by existing tests (rg tests first), never discard error text, update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/app/start_view.rs: keyboard selection highlight and pointer hover fill must be independent; arrow keys move only selection, pointer motion must not overwrite keyboard selection until it moves to a different row. Find where hover writes the selection and gate it on the hovered row id changing.

## Evidence
- `crates/flamewm-shell/src/event_router/route.rs:595-605` routes `start.app.*` Hover events to `hover_start_slot`; leaving the list calls `reset_start_selection`.
- `crates/flamewm-shell/src/app/start_view.rs:240-289` moves keyboard selection via `start_selection.step` and repaints it.
- `crates/flamewm-shell/src/app/start_view.rs:475-519` previously let repeated hover events replace keyboard ownership after arrow movement; it now returns early when hover matches the currently keyboard-highlighted row, while a different hovered row still follows the existing hover path.

Status: landed root fix; checks intentionally not run per contract.
Changed paths: `crates/flamewm-shell/src/app/start_view.rs` (gate repeated same-row hover after keyboard movement); `docs/fusion/v21-units/L393-start-hover-vs-keyboard.md` (record evidence and completion).
