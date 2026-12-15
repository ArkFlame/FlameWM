V21-OPEN
# L634 notification center empty text

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell notification center: empty list shows 'No notifications'; verify and add if absent.

## Evidence
- `crates/flamewm-shell/src/notification_center.rs:351-356`, `nodes_with_focus`, emits
  visibility for `nc-empty` exactly when `view.groups.is_empty()`.
- `ui/shell/notification-center.html:53` defines the loaded `nc-empty` element with the exact
  text `No notifications`.
- `crates/flamewm-shell/src/notification_host.rs:972` applies the nodes from
  `nodes_with_focus`; `crates/flamewm-shell/build.rs:39,67` includes the notification-center
  template in production template handling.
- No defect found in the requested behavior; no production source change is needed.

## Result
- Status: partial (requested behavior already present; no useful code landed).
- Files changed: this unit file — records source evidence and completion status.
- Blockers: none.
- Next worst problems found: none investigated; scope was the notification-center empty text.
- Future acceptance observations (not tests): empty center visually displays `No notifications`;
  a non-empty center hides that message.
- Functions read: `nodes_with_focus`, `NotificationHost::tick_toasts` (refresh/projection
  call path); production node application at the host call site.
- Verification: source inspection only; no build or tests run, as required.
