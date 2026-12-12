V21-OPEN
# L87-bt-multi-adapter

## Ownership
Sole writer: crates/flamewm-integrations-linux/src/bluetooth.rs and crates/flamewm-shell/src/projection/bluetooth.rs. Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
Bluetooth assumes hci0: track every org.bluez.Adapter1 path, expose adapter list with interface name in the snapshot DTO field already present or add additively in flamewm-api/src/system.rs, and project an adapter label row when more than one adapter exists.

## Evidence
