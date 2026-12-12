# L87 multi-adapter shared hub request

The Bluetooth source currently models one `adapter_path` (`bluetooth.rs`:
`BluetoothState`, `from_managed_objects`, signal handling and `snapshot`),
filters devices to that path, and initializes the production facade with
`DEFAULT_ADAPTER == "hci0"`. `BluetoothSnapshot` in `flamewm-api/src/system.rs`
has only singular `available`, `powered` and `devices` fields. The control-wire
codec constructs that DTO in both directions; the Network Bluetooth projection
and its fixtures also consume/construct the singular snapshot.

Required shared changes before a safe end-to-end adapter implementation:

1. Add an additive `BluetoothAdapter` API DTO containing the exact BlueZ object
   `path`, interface `name` (e.g. `hci0`), and confirmed `powered` state. Add
   `adapters: Vec<BluetoothAdapter>` to `BluetoothSnapshot`, retaining existing
   fields for compatibility and defining their value as the deterministic
   first adapter only if existing consumers require them.
2. Extend `crates/flamewm-control-wire/src/system.rs` encoding/decoding and
   `crates/flamewm-control-wire/src/tests.rs` snapshot fixture for the additive
   field. Preserve the existing wire protocol's compatibility rules.
3. Route Bluetooth list projection through the existing `network.html` /
   `projection/network.rs` surface, not `projection/bluetooth.rs` (which
   currently only projects pairing-agent dialog text). Add a label row only
   when `adapters.len() > 1`; derive the displayed interface label from the
   selected adapter DTO.
4. Define adapter selection and operation routing before exposing a selector:
   current power and device-action paths are hard-coded to the `hci0`-based
   singleton. Device operations must derive and validate their adapter from
   the selected adapter/device identity, not silently target `hci0`.

These paths are shared with other integration/UI work and are not owned by this
unit. Parent must apply this hub change and coordinate the codec and projection
owners before this unit can complete the production slice. Do not infer adapter
presence from filenames or synthesize successful state.
