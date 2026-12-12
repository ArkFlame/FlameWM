# L199 shared API hub request

The requested action cannot be wired wholly inside this unit's ownership. The
current shell-facing access-point snapshot exposes only `known: bool`; it does not
carry a saved profile UUID. The action enum is `flamewm_api::system::SystemAction`,
outside this unit's allowed paths. The NetworkManager integration's
`queue_delete_profile` is private and is currently used only to clean up a profile
created by a failed new-network attempt. Reusing that cleanup path would be unsafe.

Parent-owned API/integration change needed before shell wiring:

1. Add a typed `SystemAction::ForgetWifiProfile { access_point_path: String,
   generation: u64 }` in `crates/flamewm-api/src/system.rs` and handle it in the
   NetworkManager `perform_action_request` path.
2. In that handler, require the carried generation to match the current provider
   generation, then resolve the AP path to the exact saved profile using the integration's authoritative profile
   mapping. Reject missing/ambiguous mappings. Refuse deletion when the profile
   is active; do not infer identity from display SSID or the AP's `known` flag.
   Queue the existing profile `Delete` D-Bus call and report its real result.
3. Keep using the existing `ControlRequest::SystemAction` dispatch path; no new
   control-core request enum is necessary.
4. Once that contract exists, this unit can add the `network.forget.N` row action
   and handler in the shell-owned paths, dispatching by the currently visible
   AP path only for a saved, non-active row. The handler must independently
   reject `active_access_point_path` and stale/out-of-range slots.

Source evidence: `NetworkAccessPointSnapshot` has `known` but no profile identity
(`crates/flamewm-api/src/system.rs`); `connect_saved` resolves AP paths through
`profile_for_access_point` (`crates/flamewm-integrations-linux/src/network_manager/actions.rs`);
`queue_delete_profile` wraps existing profile `Delete` but is used for attempt
cleanup (`actions.rs`, `reply.rs`). The API and integration source paths are
outside this unit's ownership, so this is a hub request rather than an
unauthorized edit.
