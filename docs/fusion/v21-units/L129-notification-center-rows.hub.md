# L129 shared-owner request

The requested stable notification-ID keyed projection is blocked by the current API boundary:

- `crates/flamewm-shell/src/notification_center.rs` owns `CenterView`, positional `Command` slots, and fixed-slot `Node` projection (`nodes_with_focus`).
- `ui/shell/notification-center.html` has only five fixed app group slots and three fixed item slots per group. Its action strings encode slot numbers, not notification IDs.
- `crates/flamewm-integrations-linux/src/notification_history.rs` already gives entries stable `seq` keys, while notification IDs identify active D-Bus notifications and can be zero/reused in history snapshots.

Requested shared-owner change (perform in an explicitly assigned follow-up):

1. Define a stable row key from history `seq` (not D-Bus notification ID); retain notification ID only for live actions.
2. Add an incremental projection contract carrying upsert/remove/clear changes keyed by `seq`, with group ordering/mute/count metadata updates separated from unchanged row content.
3. Replace positional action dispatch with opaque row-key actions resolved against the latest live `CenterView`; reject stale keys safely.
4. Give the renderer/template a supported keyed repeated-row mechanism, bounded to the visible window; avoid positional slot recycling retaining stale action identity.
5. Make clear-all one batch/clear projection.

Do not implement this by editing integration or renderer owners without their assignment. Existing `refresh_center` remains the full fixed-slot projection until the shared contract and all action callers are changed together.
