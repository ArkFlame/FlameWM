V21-DONE
# L563 notification toast max stack

## Evidence before edit
- `crates/flamewm-shell/src/notification_host.rs:1171-1174`: `tick_toasts` clones all provider-active notifications and chooses `.last()` from the vector, so the highest current map key is shown instead of the earliest accepted active toast.
- `crates/flamewm-integrations-linux/src/notifications.rs:32-34, 833-845`: active notifications are capped at 64 globally/16 per sender, but excess incoming requests are rejected and are not queued.
- `crates/flamewm-integrations-linux/src/notification_history.rs:76-78, 142-167`: history separately caps at 200 entries and evicts its oldest entry; this is not a presentation queue.
- `.vendor` search found no notification reference source. No reference behavior was used.

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Write the exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no real gap exists, record exactly what you read and leave V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/notification_host.rs + notification_center.rs: verify queued toasts do not stack unbounded (visible one at a time, rest queued in order) and that queue length is capped with oldest-dropped-from-history semantics rather than lost; if unbounded, add the cap using the existing history store.

## Completion
- Status: partial (useful ordering fix landed; a true deferred-toast queue was not added).
- Files changed:
  - `crates/flamewm-shell/src/notification_host.rs` — selects the earliest currently active notification ID for the single visible toast rather than the latest.
  - `docs/fusion/v21-units/L563-notification-queue-cap.md` — records source evidence, result, blockers, and future acceptance observations.
- Blockers: active-notification limit rejects excess requests (rather than queuing them), so those requests are not retained in history; adding deferred presentation requires lifecycle/expiry policy beyond the existing active map.
- Next worst problems found: no explicit presentation queue; ID ordering can diverge from receipt order after ID wrap or replacement.
- Future acceptance observations (not tests): only one toast surface is visible; accepted active toasts advance in receipt order after the visible one closes; global/per-sender bounds remain enforced; overflow behavior is explicit and history retention/eviction remains oldest-first.
