V21-OPEN
# L97-airplane-apply

## Ownership
You own and may edit: crates/flamewm-api/src/system.rs, crates/flamewm-control-wire/src/action.rs, crates/flamewm-control-wire/src/reply.rs, crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml, crates/flamewm-integrations-linux/src/lib.rs, crates/flamewm-integrations-linux/src/airplane.rs (new), crates/flamewm-shell/src/quick_controls/host/audio_input.rs, ui/shell/network.html, crates/flamewm-shell/src/projection/network.rs. Re-read each file before editing (other units are finished there). Never stop for permission.

## Mission
Read L52-radio-airplane.hub.md and L70-bt-power-action.md (SetBluetoothPowered already landed end to end: copy that exact route for a new SystemAction::SetAirplaneMode(bool)). Implement airplane.rs: on enable, record which radios were on (Wi-Fi via the existing NM set-wireless action, Bluetooth via SetBluetoothPowered) in a small state file under the runtime dir, power both off; on disable, restore only the radios airplane turned off; report partial failure per radio. Add an Airplane toggle button to the Connections popup (network.html) with data-action network.airplane.toggle routed in audio_input.rs like bluetooth.trust.toggle, and project its pressed state from snapshot (derive: both radios off and state file present). Mark V21-DONE listing files; nothing compiled.

## Evidence
