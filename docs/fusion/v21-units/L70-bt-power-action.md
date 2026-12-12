V21-DONE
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

- `crates/flamewm-api/src/system.rs`: `SystemAction::SetBluetoothPowered` and its redacted-safe
  `Debug` arm.
- `crates/flamewm-control-wire/src/action.rs`: `system_action_request` validates the bool and
  expected revision; `system_action_call` encodes the action.
- `crates/flamewm-control-wire/src/reply.rs` and
  `crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml`: action reply recognition and
  matching D-Bus method signature.
- `crates/flamewm-integrations-linux/src/bluetooth.rs`:
  `BluetoothDeviceControl::set_powered` writes `org.bluez.Adapter1.Powered` through the existing
  `BusPump`; observed state remains signal-authoritative and existing `on_ready` logs error replies.
  Missing or rfkill-blocked adapter is ignored.
- `crates/flamewm-integrations-linux/src/lib.rs`: action routed to the BlueZ owner.
- `crates/flamewm-wm-x11/src/runtime/mod.rs` and
  `crates/flamewm-wm-wayland/src/control/service.rs`: action forwarding in both backends.
- `crates/flamewm-shell/src/app/control.rs` and
  `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`: Bluetooth power action routes
  carry the current system revision. No Bluetooth-tab switch row was added because no existing
  switch-row control was found in that tab.
- `.vendor/**`: no local reference files were available through repository globbing; no upstream
  behavior was used.
- `docs/fusion/v21-units/L52-radio-airplane.hub.md`: records remaining airplane-intent and
  compare-before-restore work.

## Status

Landed useful source changes; no verification was permitted.

### Files changed

- `crates/flamewm-api/src/system.rs` — added the typed Bluetooth power action.
- `crates/flamewm-control-wire/src/action.rs` — added action encode/decode.
- `crates/flamewm-control-wire/src/reply.rs` — recognizes the method reply.
- `crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml` — declared the D-Bus method.
- `crates/flamewm-integrations-linux/src/bluetooth.rs` — added BlueZ adapter Powered request.
- `crates/flamewm-integrations-linux/src/lib.rs` — routed the action to Bluetooth integration.
- `crates/flamewm-shell/src/app/control.rs` — forwarded Bluetooth power toggle actions.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` — forwarded quick-control toggle.
- `crates/flamewm-wm-x11/src/runtime/mod.rs` — routed action through X11 integration.
- `crates/flamewm-wm-wayland/src/control/service.rs` — routed action through Wayland integration.
- `docs/fusion/v21-units/L52-radio-airplane.hub.md` — documented airplane follow-up.
- `docs/fusion/v21-units/L70-bt-power-action.md` — recorded evidence and handoff status.

### Blockers

- No compilation or tests were permitted; Rust exhaustiveness and wire integration remain unverified.
- The Bluetooth tab has no existing switch-row component, so no UI control was added.

### Next worst problems found

- Complete airplane intent coordination and compare-before-restore across observed Wi-Fi and
  Bluetooth state; do not infer success from requested properties.
- Add an actual Bluetooth power switch only when a suitable existing tab row component is available.

### Future acceptance observations (not tests)

- A current-revision request for on/off reaches the default adapter; stale requests are rejected by
  the existing system action revision gate.
- Missing adapter and rfkill-blocked states produce no false state transition; BlueZ errors are
  visible through the existing error logging path.
- Adapter `Powered` changes only after BlueZ state signals, including service restart/reconnect.
