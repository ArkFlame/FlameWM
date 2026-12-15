V21-OPEN
# L687 notification toast max stack

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell notification toasts: verify the number of simultaneously visible toasts is bounded (e.g. 3-5) with oldest dropped; implement bound with a const if unbounded.

## Evidence
- `crates/flamewm-integrations-linux/src/notifications.rs:32-39, 189-204, 830-890`: provider caps active notifications at 64 (and 16 per sender), stores them in a bounded map, and upserts each accepted toast.
- `crates/flamewm-shell/src/notification_host.rs:1149-1229`: `tick_toasts` obtains active views and projects/shows only `active.into_iter().last()`; the shell creates no multi-toast stack.
- `crates/flamewm-integrations-linux/src/notifications.rs:516-548, 559-595, 612-626`: expiry, dismiss/action-close and active-view paths maintain the bounded provider state.
- Route: loaded `flamewm-source-first`, `no-adhoc-scripts`, and `lean-code`; source-first route applies. Version script not executed because its implementation invokes forbidden Python. No vendor source is needed: current production path directly establishes the bound.

## Status: partial
- Files changed:
  - `docs/fusion/v21-units/L687-toast-stack-bound.md`: records source evidence and outcome.
- No production defect found: the visible toast count is already exactly one, so no stack-bound constant or oldest-drop behavior is applicable. Functions read: `NotificationProvider::expire`, `dismiss`, `invoke_action`, `active`, `push_update`, `handle_message`, `close_notification`, module-level `push_update`, and `NotificationHost::tick_toasts`.
- Blockers: task mission expects a visible stack and oldest-drop policy, but current UI projects only one active toast; adding a stack or changing provider eviction policy would be an unrequested behavioral redesign.
- Next worst problem found: active toast projection uses the last item of a `BTreeMap`-ordered view, not explicit arrival order; investigate separately before changing selection semantics.
- Future acceptance observations (not tests): confirm product intent for one toast versus a stack; if a stack is introduced, specify its capacity, eviction order, replacement behavior, and UI projection contract.
