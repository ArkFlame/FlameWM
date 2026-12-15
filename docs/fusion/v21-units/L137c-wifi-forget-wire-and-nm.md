V21-DONE

# L137c Wi-Fi saved-profile Forget: finish backend, wire and every exhaustive match

Parent order: you MAY edit every file below. L137a already landed in `crates/flamewm-api/src/system.rs`:
`WifiProfileSnapshot { path, id, autoconnect, active }`, `NetworkSnapshot.wifi_profiles`,
`SystemAction::ForgetWifiProfile { profile_path, generation }` and
`SystemAction::SetWifiProfileAutoconnect { profile_path, autoconnect, generation }`. The parent already
added `wifi_profiles: Vec::new()` to the two exhaustive `NetworkSnapshot` literals in
`crates/flamewm-control-wire/src/{system.rs,tests.rs}`. Do NOT touch `crates/flamewm-shell` (later unit L137b).
Contract: `docs/fusion/v21-units/L137-wifi-saved-forget.hub.md`.

Do ALL of these (nothing is compiled, so each exhaustive match must be read, not assumed):
1. `crates/flamewm-control-wire/src/action.rs`: the encoder `match` on `SystemAction` (around line 330-380, the
   arm for `VpnConnection` shows the shape) needs arms for both new variants, plus the decoder
   (`"ForgetWifiProfile"`, `"SetWifiProfileAutoconnect"` wire names, around lines 58-130). Include generation.
2. `crates/flamewm-control-wire/src/system.rs` and `encode.rs`: encode/decode `wifi_profiles` as an optional
   array (absent = empty, like `vpnProfiles`); never put secrets on the wire.
3. `crates/flamewm-control-core/src/mutations.rs` `retryable_system_action`: add both new variants to the
   network-generation arm (`*generation == snapshot.network.generation`).
4. Route the new actions to the network manager in each place that lists `SystemAction::VpnConnection(_)`:
   `crates/flamewm-integrations-linux/src/lib.rs` (~344), `crates/flamewm-wm-x11/src/runtime/mod.rs` (~523),
   `crates/flamewm-wm-wayland/src/control/service.rs` (~168), and `crates/flamewm-platform/src/system.rs`
   (~205 validation: reject unknown profile path or stale generation like the other network actions).
5. `crates/flamewm-integrations-linux/src/network_manager/{mod.rs,reply.rs,actions.rs}`: retain wireless profile
   metadata (only connections with an `802-11-wireless` setting) from `ListConnections`/`GetSettings`, reconcile
   on refresh and `ConnectionRemoved`, publish via `snapshot()` only after current-generation replies, ordered
   by id then path. `ForgetWifiProfile` calls `org.freedesktop.NetworkManager.Settings.Connection.Delete` on the
   exact path; `SetWifiProfileAutoconnect` does `GetSettings` then `Update` preserving every unrelated setting.
   Reject stale generations and unknown paths; no optimistic success.
6. `rg -n 'SystemAction::|match .*action'` once more across `crates/**` and fix any other exhaustive match.

Acceptance (source-only): every `match` on `SystemAction` stays exhaustive, no orphan helper, no
unwrap/expect/panic, rustfmt 100 cols. Append Status, files changed, and anything left to this file; replace
`V21-OPEN` with `V21-DONE` only if all six items landed.

## Source status

Status: source implementation complete; build and runtime behavior remain unverified by instruction.

Changed paths:
- `crates/flamewm-control-wire/src/{action.rs,system.rs,encode.rs,lib.rs}` — add action codecs and profile snapshot wire fields without secret settings.
- `crates/flamewm-control-core/src/mutations.rs` — fence profile actions by network generation.
- `crates/flamewm-platform/src/system.rs` — reject stale generations and unknown snapshot paths.
- `crates/flamewm-integrations-linux/src/{lib.rs,network_manager/mod.rs,network_manager/actions.rs,network_manager/reply.rs}` — route/profile metadata/action operations.
- `crates/flamewm-wm-x11/src/runtime/mod.rs`, `crates/flamewm-wm-wayland/src/control/service.rs` — route the actions.

Reference evidence: `.vendor/coconut-main/integrations/network-manager/src/lib.rs` uses `ListConnections` followed by per-profile `GetSettings`; `.vendor/coconut-main/integrations/network-manager/Cargo.toml` declares `Apache-2.0`. No revision marker or `.git` metadata exists in the local corpus, so revision is unavailable; no code copied.

`Removed` settings-connection signals now remove the exact profile and trigger reconciliation. A refresh stages wireless data under both service generation and refresh ID, then publishes the ordered result only when all current-list settings replies complete; stale overlapping refresh replies are ignored. Autoconnect target is carried in its own pending request, avoiding a shared per-path target race. No source blocker remains.

Future acceptance (not tests authored/run): forget/autoconnect success and D-Bus errors, service generation change mid-request, profile removal during refresh, duplicate display IDs ordered by id then path, and absence of secret-bearing wire/log output. No build, test, or runtime check was run.
