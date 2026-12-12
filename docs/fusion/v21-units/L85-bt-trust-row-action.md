V21-OPEN
# L85-bt-trust-row-action

## Ownership
Sole writer: crates/flamewm-shell/src/projection/bluetooth.rs, ui/shell/bluetooth.html. Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
BT trust row has no data-action so trust/untrust cannot be clicked from the Connections Bluetooth tab: add a keyed trust toggle per paired device row in the html and projection, routed to the existing BluetoothAction trust variant (rg Trust in flamewm-api and shell bluetooth_session.rs).

## Evidence
