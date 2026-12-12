V21-OPEN
# L116-bt-device-list

## Ownership
May edit crates/flamewm-shell/src/projection/network.rs, ui/shell/network.html, integrations-linux/src/bluetooth.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Bluetooth tab device rows: Paired section then Available, per-row connect/disconnect/forget actions, battery percent if BlueZ reports it, stable ordering by name then address, connected first.

## Evidence
