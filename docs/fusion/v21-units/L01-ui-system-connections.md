V21-DONE
# L01-ui-system-connections

## Ownership
Shared UI components/tokens/templates (find them: crates/flamewm-shell quick_controls, crates/flamewm-render-*, ui/**, templates) and the Connections popup shell UI. New files allowed.

## Mission
Build reusable compact PopupHeader/Tabs/IconButton/SwitchRow/RangeRow/ListRow/SectionLabel/InlineStatus/ScrollViewport using the existing document/compiler/renderer (audit supported layout features first). Then the unified Connections popup (Wi-Fi | Bluetooth tabs), reachable from both network and Bluetooth tray icons on the right tab, search, refresh, radio toggles, airplane row bound to the backend DTOs the NM/BlueZ owners expose. Negotiate DTOs by reading their unit files.

## Handoff sections
3, 4, 5

## Evidence

- Read `docs/fusion/V21-HANDOFF.md` sections 3–12 and the L02/L03 unit
  ownership/mission. Required routed skills loaded: `flamewm-source-first`,
  `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`.
- Current sources: `ui/shell/network.html`; `crates/flamewm-shell/src/projection/network.rs`
  (`project_bluetooth_row`, `bluetooth_trust_action`); `crates/flamewm-shell/src/quick_controls/host/projection.rs`;
  `crates/flamewm-shell/src/quick_controls/protocol.rs`; `crates/flamewm-shell/src/quick_controls/host/snapshot.rs`;
  `crates/flamewm-api/src/system.rs`; `crates/flamewm-shell/src/popup_role.rs`.
- The network template labeled a row “Bluetooth” but attached `bluetooth.trust.toggle`,
  whose implementation toggles trust on an implicit primary device. The UI did not
  disclose that action or provide a device selector. Changed it to a non-actionable
  status row rather than presenting a misleading trust control.
- `SystemSnapshot` contains a basic `BluetoothSnapshot`, but the quick-control
  host has no Bluetooth tab or device action workflow. Existing pairing UI is a
  separate prompt card (`ui/shell/bluetooth.html`), not the requested device
  manager. The required shared OPEN/surface-routing integration is recorded in
  `L01-ui-system-connections.hub.md`; L02/L03 DTOs are not yet sufficiently
  specified to wire the full functionality without guessing.
- Reference-first search: `.vendor/*` is absent in this checkout, so no local
  vendor source/revision/license was available to mine. No external source was
  fetched or copied.

## Status

partial

## Files changed

- `ui/shell/network.html` — removed the undisclosed device-trust action from
  the informational Bluetooth status row.
- `docs/fusion/v21-units/L01-ui-system-connections.hub.md` — specified parent
  shared-protocol/routing and backend DTO dependencies.
- `docs/fusion/v21-units/L01-ui-system-connections.md` — recorded evidence,
  status, blockers and future acceptance observations.

## Blockers

- Unified Connections tab routing depends on parent-owned shared OPEN,
  popup-registry and surface-ownership changes; see the hub request.
- L02/L03 must publish adapter-aware DTOs and truthful asynchronous action
  contracts before their controls can be implemented.
- Shared compact components and complete Wi-Fi/Bluetooth UI are not landed.
- Static checks only are permitted by this assignment; no build or test was run.

## Next worst problems found

- The current Wi-Fi popup exposes only an implicit Bluetooth trust toggle, not
  Bluetooth device management; replacing it with a status-only row avoids a
  misleading action but leaves Bluetooth controls unavailable there.
- `SystemSnapshot::BluetoothSnapshot` lacks adapter paths, blocked/discovering
  state, per-operation pending/error state and capability detail needed for
  the requested truthful controls.
- The network popup uses hard-coded styling and does not yet share the full
  component grammar required by V21 section 3.

## Future acceptance observations (not tests)

- Both tray origins present the same Connections surface; network opens Wi-Fi,
  Bluetooth opens Bluetooth, and generic reopen retains the selected tab.
- Bluetooth controls display actual adapter/device state; actions identify an
  explicit device and reflect confirmed backend results, errors and stale
  generations without misleading status or trust behavior.
- Shared compact controls use theme/style tokens and consistent keyboard,
  focus, disabled and pending presentation across supported popup surfaces.
- Wi-Fi connected/available rows, filter, scan and secret prompt retain their
  existing behavior after the shared template changes.
