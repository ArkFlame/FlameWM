# L116 shared Bluetooth hub request

The assigned files cannot implement the device-list contract end to end with the
current shared API:

- `BluetoothDevice` in `crates/flamewm-api/src/system.rs` has no battery
  property, so the projection cannot show reported battery percentage.
- `BluetoothDeviceOp` has `Pair`, `SetTrusted`, and `Remove`, but no `Connect`
  or `Disconnect`. Both `crates/flamewm-control-wire/src/action.rs` and
  `crates/flamewm-integrations-linux/src/bluetooth.rs` exhaustively encode and
  dispatch this enum.
- `ui/shell/network.html` provides only one summary row, not the repeated,
  identity-keyed device rows required to render separate Paired and Available
  sections and per-device controls.

Parent-owned shared changes requested:

1. Add `battery_percent: Option<u8>` to `BluetoothDevice`. Parse the actual
   BlueZ `Battery1.Percentage` property in
   `crates/flamewm-integrations-linux/src/bluetooth.rs`; keep absent,
   malformed, or out-of-range values as `None`.
2. Add `Connect` and `Disconnect` to `BluetoothDeviceOp`, encode/decode stable
   wire operation names in `crates/flamewm-control-wire/src/action.rs`, and
   dispatch to the matching `org.bluez.Device1` methods in the Linux
   integration. Preserve current validated address/action routing.
3. Define and register the document/action projection path for repeated
   identity-bound device rows in both compositor backends. Keep row identity
   independent of display name/order and route connect, disconnect, pair, and
   confirmed forget to the exact selected device. Provide a bounded visible
   list and stable Paired/Available section nodes in the network template.
4. Keep `crates/flamewm-api/src/system.rs`, the control wire, both backend
   action dispatchers, and relevant snapshots/callers in sync. Parent owns
   these shared paths; this worker does not edit them.

No API or backend changes are implied by this request until the parent applies
the shared contract.
