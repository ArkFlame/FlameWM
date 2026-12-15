V21-OPEN
# L374 notification toast click default action

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never discard error text/diagnostics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/notification_host.rs: clicking a toast body invokes the notification default action (if present) then dismisses it with reason Dismissed/ActionInvoked per spec; find the toast click path and wire any missing ActionInvoked signal emission.

## Completion

Status: partial — no production edit; the reported missing signal path already exists.

Files changed:
- `docs/fusion/v21-units/L374-toast-default-action.md` — recorded the source review and future acceptance observations.

Blockers: None. `NotificationHost::handle_event` routes the toast body action to `NotificationProvider::invoke_action` when the default action is advertised. `NotificationProvider::invoke_action` validates the action, emits `ActionInvoked`, then for non-resident notifications closes the toast and emits `NotificationClosed` with reason `Dismissed`. This matches the requested behavior; adding duplicate signal emission would be incorrect.

Next worst problems found: None within this toast click path.

Future acceptance observations (not tests): with a notification advertising `default`, click the toast body and observe one `ActionInvoked(id, "default")`, followed by one `NotificationClosed(id, Dismissed)` for a non-resident notification; for a resident notification, observe the action signal without closing the toast. Clicking without a default action dismisses without an `ActionInvoked` signal.
