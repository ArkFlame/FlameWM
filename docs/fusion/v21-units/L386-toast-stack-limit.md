V21-OPEN
# L386 toast stack limit

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never discard error text, never change strings asserted by existing tests (rg tests first), update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/notification_host.rs: visible toast count must be capped (e.g. 4) with the oldest collapsed into the center, never growing the toast surface unbounded. Find toast spawn and enforce.

## Evidence
- `NotificationHost::connect` creates one toast surface at `crates/flamewm-shell/src/notification_host.rs:359-375`.
- `NotificationHost::tick_toasts` projects only `active.into_iter().last()` into that single surface at `crates/flamewm-shell/src/notification_host.rs:1167-1219`; it shows that surface for a notification and hides it when none is active. It does not spawn toast surfaces per notification, so the live toast-surface count is already fixed at one and cannot grow unbounded.
- Provider `active()` returns cloned views from the bounded `notifications` map at `crates/flamewm-integrations-linux/src/notifications.rs:612-617`; provider capacity is 64 (`MAX_NOTIFICATIONS`, line 32). Older active notifications are retained for the notification center, not represented by additional toast surfaces.
- `.vendor/**` contained no files in the scoped glob; no reference precedent was available.
- Route/contract files requested by workspace governance (`.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`) were not present in this checkout.

## Status
Status: partial (no production change; source-confirmed surface cap means the assigned unbounded-surface defect is absent in the current implementation).

Files changed:
- `docs/fusion/v21-units/L386-toast-stack-limit.md` — records the source trace and why the requested cap is already structurally enforced.

Blockers: The brief's requested behavior of showing up to four simultaneous stacked toast cards is not implemented: the current template/runtime has one reusable toast surface and projects only the newest active notification. Changing this would require a multi-card template and stack layout, not a cap fix; the mission specifically frames the defect as unbounded surface growth, which does not exist in the inspected path.

Next worst problems found: Active toast entries can number up to 64 while only the latest is projected. Confirm whether that is intended queue/history behavior before changing notification semantics.

Future acceptance observations (not tests): Confirm UX decision for simultaneous stacked cards versus the current single-card latest-notification presentation; if stacking is required, observe at most four cards, older items represented in the notification center, and unchanged dismissal/action/expiry behavior.
