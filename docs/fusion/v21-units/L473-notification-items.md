V21-DONE
# L473 notification items 1 3 4

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks, fuzzy or word-boundary matching, or change existing feature semantics; never change constants/strings asserted by existing tests and never change a tested count or order (rg tests for the symbol first, including array lengths like ACTIONS.len()); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Place new key arms inside the existing match for the right mode (not before modal/confirm checks). Edit only templates the code actually loads. Walk the listed items in order starting at the stated one: for each rg whether it already exists end to end; implement the FIRST missing one and stop. If all remaining exist, name file:line evidence. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all remaining items are evidenced present.

## Mission
crates/flamewm-shell notification center/toasts, items: (1) per-app grouping header with count in the center list; (3) toast action buttons route the action id back to the sender via the existing notification provider API (rg ActionInvoked or invoke_action); (4) toast hover pauses expiry (rg toast expiry deadline; pause by extending the deadline while hovered, resume on leave). Item 2 (DND tooltip) already landed.

Status: landed (source-only; nothing compiled or tested).
Files changed:
- `crates/flamewm-integrations-linux/src/notifications.rs`: added checked expiry-deadline extension for an active notification.
- `crates/flamewm-shell/src/notification_host.rs`: track toast hover/motion and extend the visible notification's deadline across hover ticks and on leave.
- `docs/fusion/v21-units/L473-notification-items.md`: recorded completion and source evidence.
Items already present: grouping/count projection in `notification_center.rs:150-156, 166-213, 369-370` and rendered header/count in `ui/shell/notification-center.html:54-58`; toast action routing in `notification_host.rs:613-633` and provider signaling in `notifications.rs:573-594`.
Blockers: none identified statically.
Next worst problem found: verify renderer hover/motion delivery and toast coordinate transforms during pause/resume on X11 and Wayland.
Future acceptance observations: hovering beyond the normal expiry retains the toast until leave, then remaining lifetime runs normally; non-expiring and critical notifications stay unaffected; replacing/dismissing a toast during hover does not extend a different notification.
