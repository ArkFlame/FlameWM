# L166 shared-hub request

The device-list mission cannot be completed within this unit's owned files alone. Current
`BluetoothSnapshot` (`crates/flamewm-api/src/system.rs:406-425`) has no battery field, adapter
identity, discovery state, or per-device connect/disconnect operation. `BluetoothDeviceOp`
(`system.rs:283-315`) supports only `Pair`, `SetTrusted`, and `Remove`. The existing popup template
(`ui/shell/network.html:73`) contains one aggregate status row and a trust button; there are no
device-row IDs/actions to project or dispatch.

Requested coordinated shared-hub change:

1. Extend the authoritative API and BlueZ snapshot producer with adapter/device identity and
   optional real battery percentage, preserving unavailable/unknown distinctly from zero.
2. Add address/path-validated Connect and Disconnect operations to the existing BlueZ device
   action flow, retaining Remove confirmation semantics and current action revision checks.
3. Extend `crates/flamewm-shell/src/projection/network.rs` to project stable keyed paired and
   nearby sections from one device list, with connected devices listed once, battery only when
   present, truthful empty/unavailable states, and identity-safe connect/disconnect/forget actions.
4. Extend `ui/shell/network.html` with matching bounded list rows, unique row/action IDs, and
   actual action routing. Keep the existing generic Bluetooth entry point and trust behavior.
5. Add quick-control routing for those typed actions and ensure unchanged repeated Bluetooth
   snapshots do not trigger a document reprojection. Existing
   `system_reprojection_needed` in `quick_controls/host/tick.rs` already compares Bluetooth
   content equality before setting the projection decision; retain this behavior.

No changes are requested to Cargo dependencies. Parent must reconcile these changes with the
single BlueZ/API/template owners and update every producer, consumer, serializer, and exhaustive
match together.
