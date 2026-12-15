V21-OPEN
# L12-network-bt-tray-entry

## Ownership

Tray/status entry points and routing for Connections: `crates/flamewm-shell`
taskbar/status network + bluetooth entries, quick_controls routing, hotkey/menu
links. Coordinate with L01 (UI) via its unit file; do not edit its popup
component files.

## Mission

U05: network icon opens Connections on Wi-Fi tab, Bluetooth icon on Bluetooth
tab, same surface, previous-tab memory for generic opens, existing
shortcuts/menu links preserved, closing cancels UI-only waits, no second
manager, no duplicate subscriptions. Tray icon visibility/state must derive
from real backend state only.

## Handoff sections

4, 11 (U05)

## Route evidence

- Required skills loaded: `flamewm-source-first`,
  `flamewm-semantic-modularization`, `flamewm-rust-systems`.
- Source route: trace current taskbar projection, action dispatch, popup
  session, quick-control protocol, and helper tab state before changing code.
- Constraints: source-only; no build, test, run, test authoring, git, install,
  or runtime verification.

## Evidence

- `crates/flamewm-shell/src/taskbar/status/bluetooth.rs`: tray visibility and
  intent are based on `BluetoothSnapshot.available`; powered state and label
  are projected from the same authoritative snapshot.
- `crates/flamewm-shell/src/projection/panel.rs`: tray visibility includes
  the Bluetooth entry only when available and projects network/Bluetooth
  buttons from the current system snapshot.
- `ui/shell/panel.html` and `ui/shell/panel-vertical.html`: both panel
  layouts expose `network.open` and `bluetooth.open` actions on separate
  tray anchors.
- `crates/flamewm-shell/src/app/control.rs` and `app/popups.rs`: both actions
  route to one `QuickControlKind::Network` popup session; explicit routes set
  Wi-Fi or Bluetooth initial tab and select the corresponding retained tray
  anchor. The route replaces an already-open network quick control so an
  explicit tab selection is not lost to a session `Keep`.
- `crates/flamewm-shell/src/quick_controls/protocol.rs`:
  `OpenRequest.initial_tab` supports Wi-Fi, Bluetooth, and `None` for
  preserving host tab state. `quick_controls/host/tick.rs` applies only an
  explicit initial tab; generic opens retain the existing helper state.
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs` routes tab
  changes within the shared surface.
- Current source already contains the expected entry-point and tab-routing
  implementation; no production-code gap was confirmed during this pass.
- `.vendor/**` lookup returned no local reference files; no external
  precedent was used.

## Status: partial

### Files changed

- `docs/fusion/v21-units/L12-network-bt-tray-entry.md` — corrected the
  source evidence to match current implementation and recorded scope,
  restrictions, and future acceptance observations.

### Blockers

- No confirmed production-code change remained after tracing current source.
  Runtime behavior cannot be established under the source-only restriction;
  no claim is made that the feature has passed runtime acceptance.
- The unit file does not identify the exact current L01 unit interface.
  No shared hub contract was changed because current source already exposes
  the needed tab and routing fields.

### Next worst source-confirmed problems

- No additional tray-entry defect was confirmed in the scoped source pass.
- When runtime validation is authorized, establish that helper close cancels
  UI-only waits without affecting persistent connections, and that repeated
  open/close cycles do not duplicate subscriptions.

### Future acceptance observations (not tests)

- Opening from the network tray shows the shared Connections surface on Wi-Fi;
  opening from Bluetooth shows that same surface on Bluetooth.
- A generic reopen retains the last selected tab; explicit tray routes
  override it, while existing network shortcuts and menus continue to work.
- One shared surface/lease and one backend event owner remain in use; closing
  cancels only UI-transient work and does not stop persistent connections.
- Bluetooth tray presence and state follow actual backend availability and
  powered/blocked state; unknown or unavailable state is not represented as
  success.
- Both entry anchors resolve to the correct current taskbar geometry after
  panel/output changes.
