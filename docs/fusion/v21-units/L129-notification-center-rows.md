V21-OPEN
# L129-notification-center-rows

## Ownership
May edit crates/flamewm-shell/src/notification_host.rs and ui/shell/notification*.html. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Notification center: rows keyed by notification id, add/dismiss touches only the affected row, dismiss-all clears in one projection.

## Evidence

- Route: loaded `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`; L129 owns only notification host/template. Version script was read, not executed because it invokes Python prohibited by this handoff. Architecture and V21 handoff sections 3–12 read; no `.vendor` notification precedent found by filename search.
- Current flow: `NotificationHost::tick_toasts` drains provider updates, queries active views, and calls `refresh_center`; commands mutate history in provider, then refresh. `notification_center::nodes_with_focus` renders fixed group/item slot IDs. `NotificationHistory` provides monotonically increasing revision and newest-first entries. Fixed slot templates do not carry notification IDs in their DOM identity, so an insertion/removal can shift multiple slot contents.

## Status

Partial: no production code changed. Existing clear-all already mutates history once and invokes one refresh. Stable notification-ID keyed rows cannot be implemented correctly in owned host/template paths alone: the projection/action owner is `notification_center.rs`, history row identity is `seq`, and UI supports only positional fixed slots. Shared-owner request is recorded in `L129-notification-center-rows.hub.md`.

## Next

Resolve a typed dynamic row identity/projection contract within the assigned source paths, including safe slot allocation/recycling and all action routing. Current fixed-slot group/item actions remain positional and must not be mistaken for notification-ID keys.

## Future acceptance observations (not tests)

- Observe a newly added notification leaving unrelated rows unchanged.
- Observe dismissing any row retaining unaffected notification identities and actions.
- Observe dismiss-all producing one center projection and an empty state.
- Observe groups beyond the fixed visible cap and row recycling without stale action targets.

## Blockers and validation

- Follow-up source review: `crates/flamewm-shell/src/notification_host.rs:737-804` performs one provider mutation then one `refresh_center`; `:859-929` rebuilds the fixed-slot node list and applies document setters; `:1082-1094` only refreshes after queued provider changes. No independently safe row-local write can be selected because rows have no stable identity in this host projection.
- Template review: `ui/shell/notification-center.html:48-195` declares five fixed groups and fifteen fixed item rows; action values at `:60-75` and corresponding repeated blocks encode positional group/item slots. `ui/shell/notification.html:10-22` is the separate single-toast surface, not a history-row renderer.
- No additional safe host/template-only production fix was source-confirmed. Changing fixed slots or action attributes alone would mismatch `notification_center::nodes_with_focus` and positional command parsing, leaving stale or misrouted actions.
- No source-format/build/test/run was permitted; no commands were used for validation.
- No revision/license precedent was located; the local `.vendor/**/*notification*` search returned no paths.
