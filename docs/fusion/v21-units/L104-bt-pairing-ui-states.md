V21-DONE
# L104-bt-pairing-ui-states

## Ownership
Sole writer: crates/flamewm-shell/src/bluetooth_dialog.rs and ui/shell/bluetooth.html. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Bluetooth pairing dialog: show states Requesting, ConfirmPasskey(code), EnterPin, Failed(reason), Cancelled with a single Cancel button always enabled, and restore idle on BlueZ restart (agent Cancel). Wire to the existing agent prompts in flamewm-integrations-linux/src/bluetooth_agent.rs via bluetooth_session.rs.

## Evidence

- Added a typed pairing presentation state and state changes for prompt, passkey confirmation, PIN/passkey entry, cancellation, failure, and idle.
- Connected prompt disappearance after agent cancellation/restart to a visible Cancelled card and restored idle when dismissed; projected status text and cancellation state into the Bluetooth document.
- Source-only review completed for `bluetooth_dialog.rs`, `bluetooth_session.rs`, `projection/bluetooth.rs`, and `bluetooth.html`.
- Terminal Cancelled/Failed projections clear stale status text and focus borders.
- No compilation, tests, or runtime checks performed, as required by the V21 source-only restriction.
- Known gap: agent transport failures are logged by the existing session path and are not yet mapped to `Shown::Failed(reason)`; the failure presentation type is ready, but a future owned integration change must supply that reason.
