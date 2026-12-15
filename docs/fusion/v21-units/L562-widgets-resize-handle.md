V21-OPEN
# L562 widgets resize handle hit area

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Write the exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no real gap exists, record exactly what you read and leave V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-desktop/src/widgets: check resize handle hit-test: the handle should be at least 12px square at the widget bottom-right corner and take priority over the body drag; if smaller or overlapped by body hit, fix in the hit-test fn, update every caller.

## Evidence

- `crates/flamewm-desktop/build.rs:392-403`: `widget_slots` emits resize edge nodes after the widget contents, so they are later in the hit-test order; each edge has its own `widget.{n}.resize-{edge}` action.
- `ui/desktop/desktop.css:128-138`: `.widget-edge-se` is `12px` by `12px`, positioned at the card's bottom-right outer corner; the comment says corner bands are last. The body drag action is on the containing widget (`build.rs:403`).
- `crates/flamewm-desktop/src/widgets/actions.rs:22-33, 52-83`: `handle_action` resolves a child resize action and selects `GestureMode::Resize`; body action falls back to `GestureMode::Move`.
- Read `crates/flamewm-desktop/src/widgets/mod.rs` imports/module wiring and `crates/flamewm-desktop/build.rs` slot construction to bound the path. No resize hit-area defect found; no production change is justified.

## Completion

- Status: partial (source inspection found the requested bottom-right handle already meets the size and precedence requirements; left open as instructed when no defect exists).
- Files changed: this unit file — records source evidence and completion.
- Blockers: none.
- Next worst problem found: the other edge bands are only 6px thick (`ui/desktop/desktop.css:131-134`); outside this unit's bottom-right-corner acceptance.
- Future acceptance observations (not tests): observe a primary press in each 12px corner, especially bottom-right, initiating resize rather than move; confirm side-edge resize remains reachable and body presses still move.
