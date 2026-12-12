# L12 shared-hub request: Connections entry routing

## Current-source evidence

- `crates/flamewm-shell/src/app/popups.rs` maps `"network"` to
  `QuickControlKind::Network`, uses `tray-network` as the retained anchor, and
  opens the network helper surface.
- `crates/flamewm-shell/src/quick_controls/protocol.rs` has only the
  `Network` quick-control kind; open commands carry no initial tab.
- `crates/flamewm-shell/src/quick_controls/host/surfaces.rs`,
  `host/projection.rs`, `quick_controls/popup.rs`, `popup_role.rs`,
  `event_router/dismiss.rs`, and `app/quick_popups.rs` all match the current
  kind exhaustively.
- `crates/flamewm-shell/src/taskbar/status/` has network status projection but
  no Bluetooth status entry module.
- No local `.vendor/**` reference checkout was found.

## Exact shared contract requested

The parent coordinating L01 and L12 should keep the existing `Network`
quick-control kind and its wire spelling for compatibility, but turn its
surface into the shared Connections popup. Extend its OPEN request with an
explicit initial tab (`wifi` or `bluetooth`), defaulting legacy OPEN requests
to Wi-Fi. Generic opens retain the previously selected tab in the popup host;
explicit network and Bluetooth tray actions override it to Wi-Fi and Bluetooth.
No new second manager, service subscription, or independently owned popup
surface.

Add a Bluetooth opener action/semantic route, preserving `network.open` and
existing keyboard/menu behavior. The network opener's retained anchor remains
`tray-network`; the Bluetooth opener uses `tray-bluetooth`. Both route to the
same `PopupKind::Network` lease and helper surface. The outside-dismissal
group remains the shared `"network"` group so opener dismissal/latching works
for either entry.

For real Bluetooth tray state, add an entry only from the existing authoritative
BlueZ-backed `SystemSnapshot.bluetooth` availability/adapter state. Do not
infer availability from the network row currently projected in the network
helper, and do not show an enabled/fake Bluetooth status when BlueZ state is
unknown or unavailable. Wire its projection, icon/visibility, action dispatch,
and retained anchor together; if no authoritative status contract exists yet,
leave the icon hidden/disabled rather than synthesizing state.

Shared files the parent must coordinate before editing include
`crates/flamewm-shell/src/quick_controls/protocol.rs`,
`crates/flamewm-shell/src/quick_controls/host/{surfaces,projection}.rs`,
`crates/flamewm-shell/src/quick_controls/popup.rs`,
`crates/flamewm-shell/src/popup_role.rs`,
`crates/flamewm-shell/src/app/quick_popups.rs`, and
`crates/flamewm-shell/src/event_router/dismiss.rs`, plus the L01-owned popup
document/compiler inputs. No standalone Bluetooth popup or duplicate
subscription should be introduced.

## L47 source implementation handoff

L47 implements the compatible initial-tab wire token and origin actions in its
assigned files. Parent integration remains required for the visible Bluetooth
tray entry: the common writer is
`crates/flamewm-shell/src/projection/panel.rs`, outside L47's authorized paths.
Exact integration: add a `bluetooth` visibility value to `TrayState`, derive it
only from `SystemSnapshot.bluetooth.available`, write `tray-bluetooth` visibility
and button state in `apply_tray_state`, and preserve existing network behavior.
Add the `tray-bluetooth` action button to both panel document variants so the
retained anchor exists; its action is `bluetooth.open`. Unavailable Bluetooth
must not receive a synthetic fallback.

## Route evidence

Loaded skills: `lean-code`, `no-adhoc-scripts`, `flamewm-source-first`,
`flamewm-rust-systems`, `flamewm-reference-mining`.

Required source-only restrictions were observed: no builds, tests, runs,
profiling, Python, installs, or Git operations. The version script was read but
not run because it invokes Python, which is prohibited.
