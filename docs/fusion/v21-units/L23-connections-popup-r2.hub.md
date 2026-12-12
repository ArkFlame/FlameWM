# L23 Connections popup shared-hub request

## Required parent-owned contract

The Connections popup cannot be routed from this unit without changing the
shared quick-control OPEN protocol and popup surface owner. The current
`QuickControlKind` contract has `Network`, not a unified Connections kind, and
the helper popup role maps Network directly to the `wifi-popup` surface. Add
one typed Connections open intent with an optional explicit initial tab
(`Wi-Fi` or `Bluetooth`): generic reopen retains the last selected tab, while
the network and Bluetooth tray origins override it. Route both origins to the
same surface and preserve existing Network shortcut behavior.

These protocol, surface registry, and tray-routing files are outside L23
ownership. Parent integration should coordinate with L01/L12; do not create a
second popup or edit their owned paths here.

## Required backend contract

The current `SystemSnapshot` exposes Wi-Fi access points and Bluetooth
devices, but not the adapter-level confirmation, pending/error, discovery
lifecycle, or adapter-to-device identity needed by a truthful Connections
surface. The quick-control host has no Connections-specific Bluetooth device
list/action workflow. L02/L03 own those contracts. Publish typed snapshots and
action results before L23 binds switch, airplane, connect, pair, forget, or
refresh controls. The UI must not infer success or target an implicit primary
device.

## Source evidence

- `crates/flamewm-shell/src/quick_controls/popup.rs`: helper role maps
  `QuickControlKind::Network` to `PopupRole::Network`; common helpers use the
  role's node id for measurement and placement.
- `crates/flamewm-shell/src/quick_controls/protocol.rs`: current open-kind
  contract is owned outside L23's UI/template scope.
- `ui/shell/network.html`: current live Wi-Fi popup is a standalone
  `wifi-popup` with Wi-Fi actions and only an informational Bluetooth row.
- `crates/flamewm-shell/src/projection/network.rs`: Wi-Fi projection binds
  current scan, toggle, connection, filtering, secret prompt and visible row
  actions; replacing it with decorative controls would regress live behavior.
- `crates/flamewm-api/src/system.rs`: `NetworkAccessPointSnapshot` has display
  SSID and AP path; `BluetoothSnapshot` has adapter availability/power and a
  device vector, but no adapter-to-device mapping, discovery, or operation
  result fields.
- `.vendor/**` search found no files in this checkout; no external reference
  was fetched or copied.

## Parent action

Apply the typed open-intent/surface integration and publish the backend DTO
contracts first. L23 can then implement and wire the unified template without
editing shared protocol, routing, registry, or API ownership.
