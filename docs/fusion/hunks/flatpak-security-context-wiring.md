# flatpak-security-context-wiring: hunk for the compositor binary (not applied)

Owner: `crates/flamewm-wm-wayland` (many files modified by other agents right now:
`handlers.rs` is not in that list, but `state/mod.rs`, `main.rs`, `screencopy.rs` need care).

Done here: `crates/flamewm-wm-wayland/src/protocols/security_context.rs` (pure policy, host-testable)
and `pub mod security_context;` in `protocols/mod.rs`. Nothing in the registry changes yet.

Wiring the owner must add, in this order:

1. `state/mod.rs` `ClientState`: add `pub kind: crate::protocols::security_context::ClientKind`
   (default `Unsandboxed`). `Default` derive keeps working because `ClientKind` gets the default
   through a manual `impl Default` or `#[default]` on the variant.
2. `main.rs` accept loop (around line 478): keep `insert_client(client, Arc::new(ClientState::default()))`
   for the main socket. For the listener source from `SecurityContextHandler::context_created`, insert
   each accepted stream with `ClientState { kind: ClientKind::Sandboxed(SandboxInfo { .. }), .. }`
   copied from the `SecurityContext` fields `sandbox_engine`, `app_id`, `instance_id`.
3. `handlers.rs`: `impl SecurityContextHandler for State` with `context_created` that inserts the
   `SecurityContextListenerSource` into the calloop handle (its `EventSource` yields streams).
   Then `smithay::delegate_security_context!(State);`.
   Create the global with `SecurityContextState::new::<State, _>(&dh, |client| {
   client.get_data::<ClientState>().map_or(true, |d| matches!(d.kind, ClientKind::Unsandboxed)) })`
   (the filter must exclude sandboxed clients, per the smithay doc comment).
4. Privileged globals: smithay's own globals (layer shell, session lock, data control, foreign
   toplevel, virtual input, gamma, output power) are created without a visibility filter today.
   Each `GlobalDispatch` impl needs `fn can_view(client: Client, _: &GlobalData) -> bool` that calls
   `may_see_global(&kind, INTERFACE)` with the interface name. Confirm the smithay version exposes
   `can_view` on each delegate (check `third_party/smithay/src` before writing).

Verification the owner must run (not done here): `cargo test -p flamewm-wm-wayland security_context`
and a real Flatpak client connecting through a listener socket (see docs/fusion/gaps-flatpak.md).
