# L137b shared state request

The saved-profile Forget confirmation needs transient state in
`crates/flamewm-shell/src/quick_controls/host/snapshot.rs`, which is outside this
unit's owned paths. Add:

```rust
pub network_forget_confirmation: Option<(String, u64)>,
```

The tuple is `(profile_path, network_generation)`. Initialize it to `None`.
The helper must require a second activation of the same saved-profile identity
in the same NetworkManager generation before dispatching
`SystemAction::ForgetWifiProfile`; a different row replaces the pending
confirmation. Clear the state after confirmation, on network-generation change,
when the profile disappears, and when the network popup closes. Reject active
profiles regardless of confirmation state. The UI should expose a Confirm
label/state for the pending matching row and otherwise show Forget.
