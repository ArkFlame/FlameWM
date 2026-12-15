V21-OPEN
# L786 notification toast timer

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, caches, constants, existing key semantics; no per-item scans in hot paths; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell notification toasts: verify expiry uses one timer not per-toast polling; if polling per frame, switch to deadline compare using existing Instant fields.

## Evidence
- `crates/flamewm-shell/src/notification_host.rs:1130-1250`: `tick` exits before expiry work during game mode; otherwise it runs `tick_toasts` and publishes one provider deadline through the supplied reactor wake. `tick_toasts` calls `expire` only once the provider's earliest deadline is due, then refreshes the toast/center.
- `crates/flamewm-integrations-linux/src/notifications.rs:225-231,515-548,597-604`: `earliest_deadline` coalesces active toast deadlines; `expire` skips the toast scan until that deadline is due; `next_deadline` combines toast, history, and image deadlines.
- `crates/flamewm-integrations-linux/src/notifications/tests.rs:484-538`: source includes coverage for coalescing the earliest toast expiry.
- Reference check: `.vendor/cosmic-epoch/cosmic-notifications/src/app.rs:283-291` handles the notification timeout, but does not supply relevant timer-coalescing evidence. Revision and license were not established; no reference behavior was adopted.

## Status
- Status: partial (requested timer behavior is already present; no production defect identified).
- Files changed: `docs/fusion/v21-units/L786-toast-expiry.md` — records source evidence and remaining limitation.
- Blockers: none for inspection; no safe production change identified.
- Next worst problems found: none established in the toast expiry path.
- Future acceptance observations: when ordinary notifications are active, the reactor wake should be the earliest provider deadline; after that wake, expired entries should close and the next earliest deadline should remain armed. Empty/non-expiring active sets should not arm a toast timer. Game-mode expiry remains intentionally deferred until exit.
- Functions read: `NotificationHost::tick`, `NotificationHost::tick_toasts`, `NotificationHost::publish_toast_deadline`, `earliest_deadline`, `NotificationProvider::expire`, and `NotificationProvider::next_deadline`.
- Verification: source inspection only; build/tests were explicitly prohibited.
