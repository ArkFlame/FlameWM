V21-DONE
# L675 task-manager ctrl+f focus search

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits or rewording of existing text. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: verify Ctrl+F focuses the search field; add if absent using the existing search focus function.

## Evidence before edit

- `crates/flamewm-task-manager/src/app.rs:1101-1104`: mouse search action sets `search_active` and clears
  the context menu.
- `crates/flamewm-task-manager/src/app.rs:1155-1188`: key handler routes input while `search_active`;
  Ctrl+F currently sets only the flag and does not set the document focus node.
- `ui/task-manager/task-manager.html:2`: the search control's node id is `search`.
- `crates/flamewm-ui-document/src/template.rs:183-191`: `UiDocumentAccess::set_focus_node` is the
  established focus-ring API.
- `.vendor/plasma-desktop/applets/taskmanager/qml/TaskList.qml`: inspected; taskbar window-list
  behavior is not a process-search analogue, so no precedent was applied.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-task-manager/src/app.rs`: route Ctrl+F, F3, slash and the search button through
    one focus-state helper; set/clear the document search focus node and dismiss the context menu.
- Blockers: none. Nothing compiled or tested, as required.
- Next worst problem found: `ui/task-manager/task-manager.css:9-10` gives `.search` hover styling but
  no explicit `:focus-visible` style; the active search cursor still provides an in-field indicator.
- Future acceptance observations: Ctrl+F and the search button place keyboard input in the search
  mode and identify the search node; Enter/Escape leave it; focus styling and input behavior should
  be observed in a later authorized runtime phase.
