V21-OPEN
# L381 renderer hover state owner

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never discard error text, never change strings asserted by existing tests (rg tests first), update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
Trace panel/taskbar pointer hover from crates/flamewm-ui-x11 or flamewm-render-core input to the node :hover style application. Find where a hover change on the SAME node is re-applied (restyle/damage) and add a same-node guard at that single point (compare previous hovered node id; return early if equal). Report file:line.

## Evidence

- Route: loaded `flamewm-source-first`, `lean-code`, and `no-adhoc-scripts`; inspected the V21 handoff sections 3–12, architecture, unit brief, and repository route table. Version was not executed because `scripts/version` invokes forbidden `python3`; its source is Python-only.
- `crates/flamewm-render-core/src/hover.rs:47-54` already returns an empty change when previous and next node IDs are equal.
- `crates/flamewm-render-x11/src/app/render/frame.rs:142-156` compares the hit result with `interaction.hover` before changing hover state, updating the cursor, queuing a transition, or requesting a follow-up paint.
- `crates/flamewm-render-x11/src/app/events/event_loop.rs:618-627` updates the hover ID and cursor only when the node changed; `motion_needs_repaint` at 1226-1228 also returns false for an unchanged node.
- The same event loop deliberately dispatches position-sensitive hover actions every motion (`HOVER_OWNERS_TRACK_POSITION` at 1230-1238). Do not suppress these globally: `crates/flamewm-shell/src/app/dock.rs:1280-1287` consumes pointer coordinates for dock hover behavior. Start-row handling independently fast-paths an identical highlight before counting rows in `crates/flamewm-shell/src/app/start_view.rs:479-486`.
- Therefore no source-confirmed repeated `:hover` restyle/damage exists to fix at the requested guard point. A blanket early return would break position-sensitive hover behavior. No production source was changed.

## Status

- Status: partial (investigation complete; no production defect found for this unit).
- Files changed:
  - `docs/fusion/v21-units/L381-renderer-hover-same-node.md` — recorded source evidence and why no safe production change is justified.
- Blockers: none; the specified same-node transition and repaint guards already exist. Version command was not run because it executes forbidden Python.
- Next worst source-confirmed problems: none established within this unit's scope.
- Future acceptance observations (not tests): repeated pointer motion over one node should preserve position-sensitive consumers while causing no hover transition, cursor recomputation, or repaint solely from the unchanged node; verify real behavior on X11 and Wayland when runtime verification is authorized.
