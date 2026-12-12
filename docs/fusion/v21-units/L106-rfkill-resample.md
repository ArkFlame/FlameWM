V21-OPEN
# L106-rfkill-resample

## Ownership
Sole writer: crates/flamewm-integrations-linux/src/rfkill.rs (create if absent) and its single caller in lib.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery.

## Mission
Resample rfkill state after any SetBluetoothPowered or Wi-Fi radio action and on /dev/rfkill events, emit one snapshot revision bump only when soft/hard block flags changed.

## Evidence
