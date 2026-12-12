# L41 Bluetooth shared-boundary request

The Linux integration currently aliases `BluetoothDeviceOp` from `flamewm-api`; adding disconnect locally is not possible without changing the shared public contract. Please add `BluetoothDeviceOp::Disconnect` and adapter identity to `BluetoothDeviceAction`, then update control-wire serialization and every compositor dispatch. The shell unit currently exposes only the existing pairing card and a quick-controls trust toggle; provide a device-list action route and a confirm-before-Remove interaction so the Linux backend can be wired without a fake UI action.

Until those shared owners land, backend operations remain Pair/SetTrusted/Remove and `perform_action` targets `hci0`. Do not report B04 complete.
