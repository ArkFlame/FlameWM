# L137 Shared Hub Request

## Required API contract

In `crates/flamewm-api/src/system.rs`, add:

- `WifiProfileSnapshot { path: String, id: String, autoconnect: bool, active: bool }`
- `NetworkSnapshot.wifi_profiles: Vec<WifiProfileSnapshot>`, defaulting to empty.
- `SystemAction::ForgetWifiProfile { profile_path: String, generation: u64 }`
- `SystemAction::SetWifiProfileAutoconnect { profile_path: String, autoconnect: bool, generation: u64 }`

`path` is the NetworkManager settings-connection object path and is the stable action identity;
`id` is display-only and may be duplicated. The generation fences actions after service restart.
Keep profiles ordered by display id then path, and only publish wireless profiles. Never publish
SSID credentials or secret settings.

## Required shell routing

The saved section must be projected from `SystemSnapshot.network.wifi_profiles`, with an explicit
empty state. Each profile row exposes an accessible Forget action and a confirmed autoconnect
toggle. Route row actions through `SystemAction` above; do not use display text or a recycled slot
as identity. Update the owning action parsers/dispatchers in
`crates/flamewm-shell/src/quick_controls/host/audio_input.rs`,
`crates/flamewm-shell/src/quick_controls/host/helper_events.rs`, and
`crates/flamewm-shell/src/app/control.rs` as applicable.

## Integration contract

The NetworkManager provider must retain wireless profile metadata from `ListConnections` /
`GetSettings`, reconcile it on refresh/removal, and publish only after current-generation replies.
Forget invokes `org.freedesktop.NetworkManager.Settings.Connection.Delete` on the exact path.
Autoconnect updates the existing `connection.autoconnect` setting via `GetSettings` followed by
`Update`, preserving every unrelated setting. Do not report success optimistically; refresh from
the resulting native reply/reconciliation, and reject stale generations or unknown profile paths.
