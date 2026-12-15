V21-OPEN
# L643 widgets resize handle

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits or message rewording of existing text; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 8 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-widgets: check whether widgets can be resized; if a size model exists and no handle, report the exact missing pieces in the unit and implement only the smallest wired slice (e.g. keyboard Ctrl+Arrow resize step on the focused widget) if size state and clamp exist.

## Evidence

- `crates/flamewm-widgets-core/src/widget_grid.rs:105-205`: `Edges`, allowed-span fitting and `edge_resize` implement bounded grid resizing.
- `crates/flamewm-widgets-core/src/widgets/store.rs:66-93,166-192`: placement methods enforce allowed spans, collision rules and locks.
- `crates/flamewm-desktop/src/widgets/gesture.rs:92-99,130-219`: resize preview and release use the grid model, persist the result, and restore the current placement if placement fails.
- `crates/flamewm-desktop/build.rs:395-419`: generated widget cards include named resize-edge actions and slot/ghost overlays.
- The resize path is present and wired; no source-confirmed defect found in the bounded inspection. No production source changes made.

Status: partial — resize support already exists; no useful source change identified.
Files changed:
- `docs/fusion/v21-units/L643-widgets-resize.md` — records inspected source evidence and outcome.
Blockers: none identified in inspected paths.
Next worst problems found: none source-confirmed within this bounded resize review.
Future acceptance observations: exercise each edge and corner; verify opposite-edge preservation, allowed-span snapping, collision/lock rejection, and persistence through work-area reflow. Nothing compiled or tested.
