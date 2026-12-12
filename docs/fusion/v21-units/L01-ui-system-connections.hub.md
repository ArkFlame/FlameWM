# L01 UI/System Connections shared-hub request

## Required parent-owned integration

The Bluetooth tray entry must open the same Connections popup as the network
tray entry, with Bluetooth selected; the network entry must select Wi-Fi.
`QuickControlKind` currently has only `Network`, and the helper owns popup
surfaces by kind. Add an explicit initial-tab field to the shared OPEN contract
(or an equivalent typed activation value) and route both tray entries to one
Connections surface. Do not add a second competing popup or infer the selected
tab from a device snapshot.

This change touches the shared protocol, parent popup routing/registry, and
quick-control surface ownership. Those paths are outside L01 ownership for
this assignment. Preserve the existing Wi-Fi shortcut, and make repeated opens
of the generic Connections control retain the prior tab while explicit tray
origins override it.

## Backend DTO contract still needed

L02 and L03 own NetworkManager and BlueZ; their unit files promise DTOs but do
not yet specify adapter identity, radio operation state, scan/discovery
lifecycle, or operation results. Before wiring controls, publish the exact
read-only snapshots and typed action/ack contract for each backend. Current
`SystemSnapshot` exposes `network` and `bluetooth` snapshots, but does not
provide the adapter-level and pending/error details required by the V21
Connections contract.
