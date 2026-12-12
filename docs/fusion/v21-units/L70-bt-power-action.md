V21-OPEN
# L70-bt-power-action

## Why split
L52 and L61 both returned BLOCKED because airplane mode needs shared DTOs. Do NOT wait for L35/L22: they are editing nearby files, so you only ADD new items and never change an existing field, variant or signature. Re-read each file right before editing it; append, do not rewrite.

## Mission: a typed Bluetooth adapter power action, end to end (edit all of these, no notes-only return)
1. crates/flamewm-api/src/system.rs: add `SystemAction::SetBluetoothPowered { powered: bool }` next to `SetWifiEnabled`. Fix every exhaustive `match` on SystemAction that breaks (rg `SetWifiEnabled` in crates/ and mirror each site).
2. crates/flamewm-control-core + crates/flamewm-control-dbus: encode/decode the new action the same way SetWifiEnabled is (mutations.rs, lib.rs). Copy the existing pattern verbatim.
3. crates/flamewm-integrations-linux/src/bluetooth.rs (plus bluetooth_agent.rs if it owns the call path): handle the action by setting org.bluez.Adapter1 `Powered` on the default adapter via the existing zbus connection, generation-fenced like the other requests; report failure through the existing error/notice path; ignore when no adapter.
4. crates/flamewm-shell: where SystemAction::SetWifiEnabled is dispatched/forwarded (rg it), route the new action the same way. Add one Bluetooth power switch row to the Bluetooth tab ONLY if a switch row component already exists there; otherwise stop at step 3.
5. Update the "## Evidence" section with exact symbols and files. Then ALSO append a section "Airplane next slice" to docs/fusion/v21-units/L52-radio-airplane.hub.md stating what remains (airplane intent + compare-before-restore) now that the typed BT power action exists.

## Handoff sections
4, 11 (N03, N04)

## Evidence
