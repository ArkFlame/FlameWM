V21-OPEN
# L732 task-manager menu keynav

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid signature/return-type changes; verify every referenced symbol exists). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete/reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; do not change modified F-key passthrough in the terminal; no key-release handlers (use the same phase as sibling handlers); no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
 crates/flamewm-task-manager: verify keyboard navigation inside the open process context menu (Up/Down/Enter/Escape); add missing via existing menu selection state only.

## Evidence and result

- `crates/flamewm-task-manager/src/app.rs:1143-1295` — `Application::key` handles confirmation and search first, then ordinary task-list keys; while `self.context` is true, Up/Down continue to select process rows and Enter has no context-menu behavior. Escape closes the context menu.
- `crates/flamewm-task-manager/src/app.rs:923-985` — `paint_menus` renders labels and visibility but maintains no menu-item selection/highlight state.
- `ui/task-manager/task-manager.html:13` — context-menu actions are buttons, but there is no application-owned menu selection state to advance or activate.
- `crates/flamewm-ui-x11/src/lib.rs:102-108` — `UiKeyEvent` carries key/modifier/text only; it exposes no focused menu action or selection.

Status: partial (source-confirmed keyboard-navigation defect; no production change).
Files changed:
- `docs/fusion/v21-units/L732-tm-menu-keynav.md` — recorded source evidence and blocker.
Blocker: the mission requires implementing navigation through existing menu selection state only, but the task-manager has no menu selection state; adding one would violate that constraint. No production source edit can implement Up/Down/Enter coherently under the stated constraint.
Next worst problems found: task-manager keyboard navigation remains absent while its context menu is open.
Future acceptance observations (not tests): Up/Down visibly move among enabled menu actions; Enter activates the highlighted action; Escape closes the menu; protected processes skip hidden signal actions; key events outside an open menu retain existing list behavior.
