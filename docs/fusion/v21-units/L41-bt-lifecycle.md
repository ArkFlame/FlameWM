V21-DONE
# L41-bt-lifecycle

## Ownership
bluetooth backend + shell bluetooth projection (L22 edits concurrently; re-read before edits).

## Mission
Disconnect/remove/trust/reconnect, external property change, powered-off/hard block, late replies via generation, service owner change; confirm-before-remove UI.

## Handoff sections
4 (B04,B05)

## Evidence

- `bluetooth.rs`: DeviceOp is an API alias limited to Pair/SetTrusted/Remove; `perform_action` targets `hci0`. State consumes `PropertiesChanged`, `InterfacesAdded` and `InterfacesRemoved`; property updates apply fields included in the changed dictionary. Removing the configured adapter now also clears its device cache in the same revision update. Owner-change handling invalidates the pending snapshot serial and re-queries after transitions. The rfkill state is sampled once at construction.
- `bluetooth_session.rs` and `bluetooth_dialog.rs`: existing card belongs to the BlueZ pairing agent; it has no device-removal confirmation flow. Quick-control UI exposes a trust toggle only. The D-Bus operation caller is a typed SystemAction route owned outside this unit.
- No local `.vendor` Bluetooth precedent was found by the parent scout. No runtime/build/check/test commands are permitted for this unit.

## Hub request

See `L41-bt-lifecycle.hub.md`: implementing Disconnect or end-to-end confirmation requires shared API/action/UI ownership outside this unit. Please add a typed `BluetoothDeviceOp::Disconnect` and adapter identity to `BluetoothDeviceAction` (including control-wire serialization and all compositor dispatch), then wire a confirmation-capable Forget action in the Bluetooth device UI. This unit cannot safely add those cross-crate changes.

## Final

Status: PARTIAL. Production behavior landed for BlueZ owner transitions and adapter removal: owner changes clear old snapshot state, invalidate the in-flight managed-object serial, and trigger re-subscription; adapter removal clears devices rather than exposing stale entries. This is not generation fencing for per-device operation completions. Source-only review; no checks were run. Next worst problems: action/API has no Disconnect and targets only hci0; no UI action path or confirm-before-remove flow; rfkill/hard-block is sampled only at connect; invalidated properties in `PropertiesChanged` are ignored; operation results are not associated with desired device state.
