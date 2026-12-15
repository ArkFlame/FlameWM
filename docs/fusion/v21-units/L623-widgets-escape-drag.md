V21-OPEN
# L623 widgets escape cancels drag

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths (taskbar projection, hover, paint); no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads (ui/shell/panel*.html, per-app templates). Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-widgets: Escape during a widget drag should cancel and restore the original position if drag state holds the origin; implement only if origin is stored and Escape unhandled.

## Evidence
- `crates/flamewm-desktop/src/widgets/mod.rs:95-103`: `Gesture` stores the original rectangle.
- `crates/flamewm-desktop/src/widgets/gesture.rs:169-198`: live drag motion only previews; the stored rectangle is updated on release.
- `crates/flamewm-desktop/src/widgets/actions.rs:284-287`: transient cancellation drops the gesture without mutating widget placement.
- `crates/flamewm-desktop/src/events.rs:217-236`: Escape cancellation routes through `widgets::cancel_transient` and then synchronizes widgets.
- No production gap: before release the widget remains at its original position, so dropping the gesture already cancels without restoration. The named `crates/flamewm-widgets` path is absent; the active owner is `crates/flamewm-desktop/src/widgets`.

## Completion
- Status: partial; no production change justified by current source; V21-OPEN remains.
- Files changed:
  - `docs/fusion/v21-units/L623-widgets-escape-drag.md`: recorded live-source trace and completion evidence.
- Blockers: none; bounded source trace found no defect.
- Next worst: later runtime verification of Escape cleanup and overlay disappearance.
- Future acceptance: Escape during move or resize leaves the widget at its original position and ends the gesture cleanly.
