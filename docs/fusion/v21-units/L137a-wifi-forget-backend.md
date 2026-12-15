V21-DONE

# L137a Wi-Fi saved-profile Forget: API + NetworkManager backend slice

Parent order: you MAY edit every file below. Implement exactly the contract in
`docs/fusion/v21-units/L137-wifi-saved-forget.hub.md` for the backend only (shell and template are
a later unit, L137b, so do not touch `crates/flamewm-shell`).

Files you own for this unit:
- `crates/flamewm-api/src/system.rs`: add `WifiProfileSnapshot`, `NetworkSnapshot.wifi_profiles`
  (serde default empty, ordered by id then path), `SystemAction::ForgetWifiProfile` and
  `SystemAction::SetWifiProfileAutoconnect` with generation fields.
- `crates/flamewm-integrations-linux/src/network_manager/**` (`mod.rs`, `reply.rs`, and any
  sibling file you need): retain wireless profile metadata from `ListConnections`/`GetSettings`
  (wireless only: `802-11-wireless` setting present), reconcile on refresh/removal, publish only
  after current-generation replies. Forget calls
  `org.freedesktop.NetworkManager.Settings.Connection.Delete` on the exact path; autoconnect does
  `GetSettings` then `Update` preserving every unrelated setting. Reject stale generations and
  unknown paths; never report optimistic success; never publish secrets or SSID credentials.
- Every exhaustive `match` on `SystemAction` or struct literal of `NetworkSnapshot` anywhere in
  `crates/**` that the new variants/fields break: `rg -n 'SystemAction::|NetworkSnapshot \{'` and
  add the minimal arm or `..Default::default()` there (these tiny edits outside the two areas
  above are allowed).

Acceptance (source-only, nothing is compiled): the new action variants are produced nowhere yet
except by tests of the future shell, but the provider handles both end to end, every match arm is
exhaustive, no orphan helper, no unwrap/expect/panic, rustfmt 100 cols. Append Status, files
changed, and the exact enum/struct names L137b must use to your final report and to this file.

## Completion record

- Status: partial; useful shared API declarations landed, backend implementation and transport are not complete.
- Files changed:
  - `crates/flamewm-api/src/system.rs`: declares the saved Wi-Fi profile snapshot, additive snapshot field/default, and generation-fenced forget/autoconnect actions.
- Blockers: current NetworkManager provider does not retain/display saved profile metadata or implement the two actions. The control-wire snapshot/action codec and exhaustive `SystemAction` routing/matches need updates, as do existing `NetworkSnapshot` struct literals. No compile or format check was permitted.
- Next worst problems found: finish current-generation profile reconciliation and removal; implement exact-path Delete and GetSettings/Update autoconnect while preserving unrelated settings; propagate DTO/actions through control wire and integration dispatch.
- Future acceptance observations (not tests): enumerate only profiles with `802-11-wireless`, display id/path ordering, active and autoconnect values reflect native replies, stale generation/unknown paths fail, and no secret settings enter snapshots.
- Route evidence: loaded `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`, and `flamewm-reference-mining`; read workspace route table and contracts. Workspace version is 0.2.48 (from `Cargo.toml`, not by running the Python-based version script). No relevant `.vendor` plasma-nm reference was present in the searched paths.
- Exact L137b API names: `WifiProfileSnapshot`, `NetworkSnapshot.wifi_profiles`, `SystemAction::ForgetWifiProfile`, and `SystemAction::SetWifiProfileAutoconnect`.
