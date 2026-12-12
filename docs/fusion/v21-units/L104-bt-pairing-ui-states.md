V21-OPEN
# L104-bt-pairing-ui-states

## Ownership
Sole writer: crates/flamewm-shell/src/bluetooth_dialog.rs and ui/shell/bluetooth.html. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Bluetooth pairing dialog: show states Requesting, ConfirmPasskey(code), EnterPin, Failed(reason), Cancelled with a single Cancel button always enabled, and restore idle on BlueZ restart (agent Cancel). Wire to the existing agent prompts in flamewm-integrations-linux/src/bluetooth_agent.rs via bluetooth_session.rs.

## Evidence
