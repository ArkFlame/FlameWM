V21-DONE
# L725 notification center keyboard navigation

## Source evidence before edit
- `crates/flamewm-shell/src/notification_center.rs:453-475`: `key_action` maps Tab, Delete, and Enter but not Up/Down.
- `crates/flamewm-shell/src/focus_keys.rs:27-42`: `list_focus_after` already implements clamped vertical list focus, including first-row focus when none is selected.
- `crates/flamewm-shell/src/notification_host.rs:869-899`: `center_key` applies `KeyAction::Focus` by storing the focused index and refreshing the projection; it also handles dismissal.

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid return-type/signature changes). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete or reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; never touch flamewm-render-x11 or damage logic; no larger cache restructures. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell notification center: verify Up/Down move a focus between items and Delete dismisses the focused one; add missing mapping only where the model has a focused index.

## Status
- Status: landed.
- `crates/flamewm-shell/src/notification_center.rs`: map Up/Down through the existing clamped list-focus helper before existing Tab/Delete/Enter handling.
- `crates/flamewm-shell/src/notification_host.rs`: keep the keyboard behavior comment aligned with the new vertical navigation.
- Blockers: no implementation blocker; source-only constraints excluded execution checks.
- Next worst problems found: none within this bounded keyboard-navigation review.
- Future acceptance observations: with the notification center open, Up/Down focus adjacent rows, clamp at list ends, initialize focus on the first row, and Delete dismisses only the focused row.
