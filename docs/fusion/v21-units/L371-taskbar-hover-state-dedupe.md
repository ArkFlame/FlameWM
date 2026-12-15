V21-OPEN
# L371 taskbar hover state-only dedupe

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never discard error text/diagnostics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell: find the single function that applies a taskbar slot hover (grep task.slot hover). Add ONLY a one-line early return inside that function when the hovered slot equals the slot already stored in the existing hover field there (reuse the existing field, add no new struct field, change no router/route.rs code). Report exact file:line and the field used.

## Evidence

- Route loaded: `flamewm-source-first`; `no-adhoc-scripts` and `lean-code` were also loaded.
- Current source read: `ShellLoop::route_event` in `crates/flamewm-shell/src/event_router/route.rs`, `ShellLoop::route_task_drag` in `crates/flamewm-shell/src/event_router/taskdrag.rs`, and `ShellLoop::route_file_drag_hover` in `crates/flamewm-shell/src/event_router/file_drag_hover.rs`.
- `route_event` handles `task.slot.*` for release/click and secondary actions; `route_task_drag` explicitly returns false for ordinary `Hover`. File-drag hover has its own `drag_hover` state and delayed activation, which is not ordinary hover. No existing ordinary task-hover field or function that applies taskbar slot hover was found under `crates/flamewm-shell/src`.
- The first worker added `task_hover_slot` and a generic `route_event` guard without establishing an existing hover owner. Those unsupported additions were removed from `app.rs` and `event_router/route.rs`; neither file remains part of this unit's changes.
- Blocker: the handoff's required existing hover field/apply function are absent from the inspected live source. Inventing a field or changing routing violates the one-line reuse contract. No `.vendor` precedent was needed because no implementation was designed. `scripts/version` was read but not executed because its script invokes Python, which this brief forbids.

## Status

- Status: partial (no production code landed; unit remains `V21-OPEN`).
- Files changed: `docs/fusion/v21-units/L371-taskbar-hover-state-dedupe.md` — records the source-confirmed blocker and future acceptance observations. The unsupported worker edits in `crates/flamewm-shell/src/app.rs` and `crates/flamewm-shell/src/event_router/route.rs` were removed.
- Blockers: required existing task-hover state/function is absent; see evidence above.
- Next worst source-confirmed problem: trace renderer-generated taskbar hover styling from the panel document through hit testing and paint; identify its actual state owner before proposing deduplication.
- Future acceptance observations (not tests): repeated pointer motion over one task slot causes no duplicate semantic state/layout/paint work, while crossing to another slot updates hover promptly and preserves hover appearance.
- Checks: no builds, tests, runs, git commands, or Python commands were performed, as required.
