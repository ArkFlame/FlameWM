V21-OPEN
# L47-connections-entry-routing

## Ownership
You are authorized to edit all files named in L12-network-bt-tray-entry.hub.md (quick_controls/protocol.rs, host/{surfaces,projection}.rs, popup.rs, popup_role.rs, app/quick_popups.rs, app/popups.rs, event_router/dismiss.rs, taskbar/status/*, ui templates for the popup tab state). Re-read each before editing; other workers (L23, L35, L22) edit nearby files.

## Mission
APPLY the request in L12-network-bt-tray-entry.hub.md and L23-connections-popup-r2.hub.md yourself, end to end: keep QuickControlKind::Network + wire spelling, add an explicit initial tab (wifi|bluetooth) to the OPEN request defaulting to Wi-Fi, host remembers last tab for generic opens, add Bluetooth tray opener action routed to the same PopupKind::Network lease with retained anchor tray-bluetooth and the shared "network" dismissal group, and a Bluetooth tray status entry only from SystemSnapshot.bluetooth authoritative state (hidden when unknown/unavailable). Update every exhaustive match you touch. Then do two more SCAN->LAND cycles on the Connections popup tab switching (arrow keys, stable content region).

## Handoff sections
4, 11 (U05)

## Evidence

- Loaded routes: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`; read workspace
  governance, V21 handoff sections 3–12, architecture, and both shared hub specs.
- `.vendor/**`: no local reference checkout; no revision/license evidence
  available. No external reference fetched.
- Scan -> land cycle 1: inspected `decode_line`/`encode_command`; extended OPEN
  with `wifi|bluetooth|last`, retained `network` kind/wire value, accepted legacy
  14-field payloads as Wi-Fi and scoped/unscoped 15-field payloads explicitly.
- Scan -> land cycle 2: traced the helper key route and popup projection; added
  left/right tab switching and fixed-height Wi-Fi/Bluetooth content containers
  with separate tab selection indicators.
- Implemented shared Network popup dispatch, explicit tray-origin tab override,
  and the common `"network"` dismissal latch. Generic opens encode `last` and
  host state retains the selected tab; explicit requests change the host state.
- Added a status projection based only on `SystemSnapshot.bluetooth.available`
  and powered state.
- Reverted out-of-scope edits to `app/control.rs`, `runtime/dispatch.rs`,
  `taskbar/intent.rs`, and `taskbar/status/mod.rs`; their exact parent contract
  is captured in the L47 hub.
- Remaining ownership blocker: the tray node visibility/action projection is
  owned by `crates/flamewm-shell/src/projection/panel.rs`, not in this unit's
  authorized paths. Exact parent integration is recorded in
  `L47-connections-entry-routing.hub.md`.
- The attempted tray button edits were removed because without the authorized
  `TrayState` writer they would render unconditionally; panel button/anchor and
  visibility integration are explicitly handed to the parent in the L47 hub.
- No source formatter or build/check/test was run. Source changes remain
  unverified.
- Next-worst: parent integrates Bluetooth tray visibility and retained anchor
  through the panel status writer; then independently review the complete diff
  and perform authorized verification later.
- Future acceptance: legacy OPEN decodes as Wi-Fi, explicit origins override,
  generic open retains tab, both entry points share the Network popup lease and
  network dismissal latch, unknown/unavailable Bluetooth remains hidden; verify
  arrow switching and stable content geometry in the authorized verification
  phase.
